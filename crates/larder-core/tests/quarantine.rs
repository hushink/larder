use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, Error, FetchRequest, FetchedArtifact,
    Fetcher, InstallCtx, InstalledArtifact, InstalledFile, Installer, JsonReceiptStore, Manifest,
    QuarantineCtx, ReceiptStore, RiskKind, RiskLevel, RiskPolicy, Session,
};

const DMG_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/Demo.dmg" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "macos.dmg" }
"#;

struct BytesFetcher {
    bytes: Vec<u8>,
}

#[async_trait]
impl Fetcher for BytesFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, &self.bytes)?;
        Ok(FetchedArtifact {
            path,
            size: self.bytes.len() as u64,
        })
    }
}

struct DmgInstaller {
    strip_result: Result<(), Error>,
    install_calls: AtomicUsize,
    strip_calls: AtomicUsize,
}

impl DmgInstaller {
    fn new(strip_result: Result<(), Error>) -> Self {
        Self {
            strip_result,
            install_calls: AtomicUsize::new(0),
            strip_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl Installer for DmgInstaller {
    fn kind(&self) -> &'static str {
        "macos.dmg"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.install_calls.fetch_add(1, Ordering::SeqCst);
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }

    async fn strip_quarantine(&self, _ctx: &QuarantineCtx<'_>) -> Result<(), Error> {
        self.strip_calls.fetch_add(1, Ordering::SeqCst);
        match &self.strip_result {
            Ok(()) => Ok(()),
            Err(Error::Installer(message)) => Err(Error::Installer(message.clone())),
            Err(_) => Err(Error::Installer("strip failed".to_owned())),
        }
    }
}

struct FixedApproval {
    decision: ApprovalDecision,
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl FixedApproval {
    fn new(decision: ApprovalDecision) -> Self {
        Self {
            decision,
            requests: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ApprovalBroker for FixedApproval {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        self.decision
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    store: Arc<JsonReceiptStore>,
    installer: Arc<DmgInstaller>,
    base_root: std::path::PathBuf,
}

impl Fixture {
    fn plan(&self) -> larder_core::InstallPlan {
        Manifest::from_toml(DMG_MANIFEST)
            .expect("manifest")
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }
}

async fn fixture(
    strip: bool,
    strip_result: Result<(), Error>,
    policy: RiskPolicy,
    broker: Option<Arc<FixedApproval>>,
) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let installer = Arc::new(DmgInstaller::new(strip_result));

    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(installer.clone())
        .receipt_store(store.clone())
        .risk_policy(policy)
        .strip_quarantine(strip)
        .work_dir(work_dir.path());

    if let Some(broker) = broker {
        builder = builder.approval_broker(broker);
    }

    let session = builder.build().expect("session");

    Fixture {
        base_root: root.path().to_path_buf(),
        _root: root,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
        store,
        installer,
    }
}

fn allow_attributes() -> RiskPolicy {
    RiskPolicy::default().with(RiskKind::SecurityAttributeChange, RiskLevel::Allow)
}

#[tokio::test]
async fn quarantine_is_kept_by_default() {
    let fixture = fixture(false, Ok(()), RiskPolicy::default(), None).await;

    fixture
        .session
        .install(fixture.plan())
        .await
        .expect("install succeeds");

    assert_eq!(fixture.installer.strip_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn strip_quarantine_calls_the_installer_after_install() {
    let fixture = fixture(true, Ok(()), allow_attributes(), None).await;

    let outcome = fixture
        .session
        .install(fixture.plan())
        .await
        .expect("install succeeds");

    assert_eq!(fixture.installer.install_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.installer.strip_calls.load(Ordering::SeqCst), 1);
    assert!(outcome.receipt_id.is_some());
}

#[tokio::test]
async fn strip_quarantine_requires_an_approval_broker() {
    let fixture = fixture(true, Ok(()), RiskPolicy::default(), None).await;

    let error = fixture
        .session
        .install(fixture.plan())
        .await
        .expect_err("approval is required");

    assert!(
        matches!(error, Error::MissingApprovalBroker),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.installer.install_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.installer.strip_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn rejected_attribute_change_has_no_side_effects() {
    let broker = Arc::new(FixedApproval::new(ApprovalDecision::Reject));
    let fixture = fixture(true, Ok(()), RiskPolicy::default(), Some(broker.clone())).await;

    let error = fixture
        .session
        .install(fixture.plan())
        .await
        .expect_err("rejected approval must fail");

    assert!(
        matches!(error, Error::ApprovalDenied { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.installer.install_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        broker.requests.lock().expect("requests lock")[0].risks[0].kind,
        RiskKind::SecurityAttributeChange
    );
}

#[tokio::test]
async fn strip_failure_fails_the_job_without_a_receipt() {
    let fixture = fixture(
        true,
        Err(Error::Installer("xattr failed".to_owned())),
        allow_attributes(),
        None,
    )
    .await;

    let error = fixture
        .session
        .install(fixture.plan())
        .await
        .expect_err("strip failure must fail");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.installer.strip_calls.load(Ordering::SeqCst), 1);
    assert!(
        fixture
            .store
            .list()
            .await
            .expect("list receipts")
            .is_empty(),
        "no receipt may be written"
    );
}
