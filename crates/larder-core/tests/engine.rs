use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, Error, Event, EventSink, FetchRequest,
    FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer, Manifest, Phase, RiskKind,
    RiskLevel, RiskPolicy, Session,
};
use tokio_util::sync::CancellationToken;

const VALID_SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = '__SHA256__' }
installer = { kind = "archive.zip", install_to = "app" }
"#;

fn manifest_with_sha256(sha256: &str) -> String {
    TEMPLATE.replace("__SHA256__", sha256)
}

const TWO_ARTIFACTS: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = '__SHA256__' }
installer = { kind = "archive.zip", install_to = "app" }
depends_on = ["runtime"]

[[software.artifacts]]
id = "runtime"
source = { url = "https://example.com/runtime.zip" }
verify = { sha256 = '__SHA256__' }
installer = { kind = "archive.zip", install_to = "runtime" }
"#;

fn manifest_with_two_artifacts(sha256: &str) -> String {
    TWO_ARTIFACTS.replace("__SHA256__", sha256)
}

const MSI_TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = '__SHA256__' }
installer = { kind = "windows.msi", product_code = "{GUID}", args = ["/qn"] }
"#;

fn msi_manifest(sha256: &str) -> String {
    MSI_TEMPLATE.replace("__SHA256__", sha256)
}

struct FakeFetcher {
    bytes: Vec<u8>,
}

#[async_trait]
impl Fetcher for FakeFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        write_staged(request, &self.bytes)
    }
}

struct CountingFetcher {
    bytes: Vec<u8>,
    calls: AtomicUsize,
}

#[async_trait]
impl Fetcher for CountingFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        write_staged(request, &self.bytes)
    }
}

struct CancellingFetcher {
    bytes: Vec<u8>,
    token: CancellationToken,
}

#[async_trait]
impl Fetcher for CancellingFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        let fetched = write_staged(request, &self.bytes)?;
        self.token.cancel();
        Ok(fetched)
    }
}

fn write_staged(request: FetchRequest<'_>, bytes: &[u8]) -> Result<FetchedArtifact, Error> {
    std::fs::create_dir_all(request.destination_dir)?;
    let path = request
        .destination_dir
        .join(format!("{}.bin", request.artifact.id));
    std::fs::write(&path, bytes)?;
    Ok(FetchedArtifact {
        path,
        size: bytes.len() as u64,
    })
}

struct FakeInstaller {
    kind: &'static str,
    calls: AtomicUsize,
    order: std::sync::Mutex<Vec<String>>,
}

impl Default for FakeInstaller {
    fn default() -> Self {
        Self {
            kind: "archive.zip",
            calls: AtomicUsize::new(0),
            order: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl FakeInstaller {
    fn with_kind(kind: &'static str) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }
}

#[async_trait]
impl Installer for FakeInstaller {
    fn kind(&self) -> &'static str {
        self.kind
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.order
            .lock()
            .expect("order lock")
            .push(ctx.artifact.id.clone());
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

#[derive(Default)]
struct RecordingSink {
    events: std::sync::Mutex<Vec<Event>>,
}

impl EventSink for RecordingSink {
    fn emit(&self, event: Event) {
        self.events.lock().expect("events lock").push(event);
    }
}

struct FixedBroker {
    decision: ApprovalDecision,
    requests: std::sync::Mutex<Vec<ApprovalRequest>>,
}

#[async_trait]
impl ApprovalBroker for FixedBroker {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        self.decision
    }
}

#[tokio::test]
async fn successful_install_emits_phases_in_order() {
    let manifest = Manifest::from_toml(&manifest_with_sha256(HELLO_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let sink = Arc::new(RecordingSink::default());
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(Arc::new(FakeFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(FakeInstaller::default()))
        .event_sink(sink.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    session.install(plan).await.expect("install succeeds");

    let events = sink.events.lock().expect("events lock");
    let phases: Vec<Phase> = events.iter().map(|event| event.phase).collect();
    assert_eq!(
        phases,
        [
            Phase::Preflight,
            Phase::Fetching,
            Phase::Verifying,
            Phase::Staging,
            Phase::Installing,
            Phase::VerifyInstall,
            Phase::Committing,
            Phase::Cleanup,
            Phase::Done,
        ]
    );
    assert!(events.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    assert!(events.iter().all(|event| event.software_id == "demo-app"));
}

#[tokio::test]
async fn hash_mismatch_prevents_installer_invocation() {
    let manifest = Manifest::from_toml(&manifest_with_sha256(VALID_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let installer = Arc::new(FakeInstaller::default());
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(Arc::new(FakeFetcher {
            bytes: b"wrong bytes".to_vec(),
        }))
        .installer(installer.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let error = session
        .install(plan)
        .await
        .expect_err("hash mismatch must fail");

    assert!(
        matches!(error, Error::VerifyMismatch { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn matching_hash_invokes_installer() {
    let manifest = Manifest::from_toml(&manifest_with_sha256(HELLO_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let installer = Arc::new(FakeInstaller::default());
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(Arc::new(FakeFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(installer.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let outcome = session.install(plan).await.expect("install succeeds");

    assert_eq!(installer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(outcome.installed, ["app"]);
}

#[tokio::test]
async fn artifacts_install_in_dependency_order() {
    let manifest =
        Manifest::from_toml(&manifest_with_two_artifacts(HELLO_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let installer = Arc::new(FakeInstaller::default());
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(Arc::new(FakeFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(installer.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let outcome = session.install(plan).await.expect("install succeeds");

    assert_eq!(
        installer.order.lock().expect("order lock").as_slice(),
        ["runtime", "app"]
    );
    assert_eq!(outcome.installed, ["runtime", "app"]);
}

#[tokio::test]
async fn cancellation_before_start_prevents_fetch() {
    let manifest = Manifest::from_toml(&manifest_with_sha256(HELLO_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let token = CancellationToken::new();
    token.cancel();

    let fetcher = Arc::new(CountingFetcher {
        bytes: b"hello".to_vec(),
        calls: AtomicUsize::new(0),
    });
    let installer = Arc::new(FakeInstaller::default());
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(fetcher.clone())
        .installer(installer.clone())
        .cancel_token(token)
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let error = session
        .install(plan)
        .await
        .expect_err("cancelled job must fail");

    assert!(
        matches!(error, Error::Cancelled),
        "unexpected error: {error}"
    );
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 0);
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cancellation_after_fetch_prevents_install() {
    let manifest = Manifest::from_toml(&manifest_with_sha256(HELLO_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let token = CancellationToken::new();
    let installer = Arc::new(FakeInstaller::default());
    let sink = Arc::new(RecordingSink::default());
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(Arc::new(CancellingFetcher {
            bytes: b"hello".to_vec(),
            token: token.clone(),
        }))
        .installer(installer.clone())
        .event_sink(sink.clone())
        .cancel_token(token)
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let error = session
        .install(plan)
        .await
        .expect_err("cancelled job must fail");

    assert!(
        matches!(error, Error::Cancelled),
        "unexpected error: {error}"
    );
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);

    let events = sink.events.lock().expect("events lock");
    assert_eq!(
        events.last().map(|event| event.phase),
        Some(Phase::Cancelled)
    );
}

#[tokio::test]
async fn deny_policy_blocks_before_fetch() {
    let manifest = Manifest::from_toml(&msi_manifest(HELLO_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let fetcher = Arc::new(CountingFetcher {
        bytes: b"hello".to_vec(),
        calls: AtomicUsize::new(0),
    });
    let installer = Arc::new(FakeInstaller::with_kind("windows.msi"));
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(fetcher.clone())
        .installer(installer.clone())
        .risk_policy(RiskPolicy::default().with(RiskKind::SystemPackageManager, RiskLevel::Deny))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let error = session
        .install(plan)
        .await
        .expect_err("deny policy must block");

    assert!(
        matches!(
            error,
            Error::RiskDenied {
                kind: RiskKind::SystemPackageManager
            }
        ),
        "unexpected error: {error}"
    );
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 0);
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn rejected_approval_prevents_install() {
    let manifest = Manifest::from_toml(&msi_manifest(HELLO_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let fetcher = Arc::new(CountingFetcher {
        bytes: b"hello".to_vec(),
        calls: AtomicUsize::new(0),
    });
    let installer = Arc::new(FakeInstaller::with_kind("windows.msi"));
    let broker = Arc::new(FixedBroker {
        decision: ApprovalDecision::Reject,
        requests: std::sync::Mutex::new(Vec::new()),
    });
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(fetcher.clone())
        .installer(installer.clone())
        .approval_broker(broker.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let error = session
        .install(plan)
        .await
        .expect_err("rejection must fail");

    assert!(
        matches!(error, Error::ApprovalDenied { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);

    let requests = broker.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].software_id, "demo-app");
    assert_eq!(requests[0].risks[0].kind, RiskKind::SystemPackageManager);
}

#[tokio::test]
async fn approved_install_proceeds() {
    let manifest = Manifest::from_toml(&msi_manifest(HELLO_SHA256)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(std::env::temp_dir());

    let installer = Arc::new(FakeInstaller::with_kind("windows.msi"));
    let broker = Arc::new(FixedBroker {
        decision: ApprovalDecision::Approve,
        requests: std::sync::Mutex::new(Vec::new()),
    });
    let work_dir = tempfile::tempdir().expect("temp dir");
    let session = Session::builder()
        .fetcher(Arc::new(FakeFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(installer.clone())
        .approval_broker(broker)
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let outcome = session.install(plan).await.expect("approved install");

    assert_eq!(installer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(outcome.installed, ["app"]);
}
