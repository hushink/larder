use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, Error, Event, EventSeverity, EventSink,
    FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer, Manifest,
    Session,
};

const WARNING_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
requires_system = ["vcredist-2015"]
"#;

const OPTIONAL_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "required"
source = { url = "https://example.com/required.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }

[[software.artifacts]]
id = "optional"
optional = true
source = { url = "https://example.com/optional.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const RISKY_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }
"#;

struct BytesFetcher;

#[async_trait]
impl Fetcher for BytesFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        let bytes: &[u8] = if request.artifact.id == "optional" {
            b"wrong bytes"
        } else {
            b"hello"
        };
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
}

struct NoopInstaller;

#[async_trait]
impl Installer for NoopInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

struct MsiInstaller;

#[async_trait]
impl Installer for MsiInstaller {
    fn kind(&self) -> &'static str {
        "windows.msi"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<Event>>,
}

impl RecordingSink {
    fn codes(&self) -> Vec<(EventSeverity, Option<&'static str>)> {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .map(|event| (event.severity, event.code))
            .collect()
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: Event) {
        self.events.lock().expect("events lock").push(event);
    }
}

struct AllowAll {
    requests: Mutex<Vec<ApprovalRequest>>,
}

#[async_trait]
impl ApprovalBroker for AllowAll {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        ApprovalDecision::Approve
    }
}

#[tokio::test]
async fn warning_events_carry_a_stable_code() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let sink = Arc::new(RecordingSink::default());

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(NoopInstaller))
        .event_sink(sink.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(WARNING_MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    session.install(plan).await.expect("install succeeds");

    assert!(
        sink.codes()
            .contains(&(EventSeverity::Warning, Some("requires_system"))),
        "codes: {:?}",
        sink.codes()
    );
}

#[tokio::test]
async fn skipped_optional_artifacts_carry_a_stable_code() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let sink = Arc::new(RecordingSink::default());

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(NoopInstaller))
        .event_sink(sink.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(OPTIONAL_MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    session.install(plan).await.expect("install succeeds");

    assert!(
        sink.codes()
            .contains(&(EventSeverity::Warning, Some("optional_skipped"))),
        "codes: {:?}",
        sink.codes()
    );
}

#[tokio::test]
async fn approval_requests_carry_a_summary_code() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let broker = Arc::new(AllowAll {
        requests: Mutex::new(Vec::new()),
    });

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(MsiInstaller))
        .approval_broker(broker.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(RISKY_MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    session.install(plan).await.expect("install succeeds");

    let requests = broker.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].summary_code, "install");
    assert!(
        !requests[0].summary.is_empty(),
        "the English fallback must remain available"
    );
}
