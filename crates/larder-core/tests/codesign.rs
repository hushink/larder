use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, CodesignPolicy, ElevationAction,
    ElevationActionExecutor, ElevationPlan, Error, FetchRequest, FetchedArtifact, Fetcher,
    InstallCtx, InstallOutcome, InstalledArtifact, InstalledFile, Installer, JsonReceiptStore,
    Manifest, ReceiptStore, Session, SignatureReport, VerifyCtx, execute_elevation,
};

const ARCHIVE_MANIFEST: &str = r#"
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
"#;

const PKG_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.pkg" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "macos.pkg" }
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

struct VerifyingInstaller {
    kind: &'static str,
    report: SignatureReport,
    elevate: bool,
    verify_calls: AtomicUsize,
    install_calls: AtomicUsize,
}

impl VerifyingInstaller {
    fn new(kind: &'static str, report: SignatureReport, elevate: bool) -> Self {
        Self {
            kind,
            report,
            elevate,
            verify_calls: AtomicUsize::new(0),
            install_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl Installer for VerifyingInstaller {
    fn kind(&self) -> &'static str {
        self.kind
    }

    fn elevation_actions(&self, _ctx: &InstallCtx<'_>) -> Result<Option<ElevationPlan>, Error> {
        if self.elevate {
            Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
                path: std::env::temp_dir()
                    .join(format!("larder-codesign-elevated-{}", std::process::id())),
            }])))
        } else {
            Ok(None)
        }
    }

    async fn verify(&self, _ctx: &VerifyCtx<'_>) -> Result<SignatureReport, Error> {
        self.verify_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.report.clone())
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
}

struct AllowAll;

#[async_trait]
impl ApprovalBroker for AllowAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approve
    }
}

#[derive(Default)]
struct RecordingExecutor {
    actions: Mutex<Vec<ElevationAction>>,
}

#[async_trait]
impl ElevationActionExecutor for RecordingExecutor {
    async fn execute(&self, action: &ElevationAction) -> Result<(), Error> {
        self.actions
            .lock()
            .expect("actions lock")
            .push(action.clone());
        Ok(())
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    store: Arc<JsonReceiptStore>,
    installer: Arc<VerifyingInstaller>,
    base_root: PathBuf,
    marker: PathBuf,
}

impl Fixture {
    fn plan(&self, manifest: &str) -> larder_core::InstallPlan {
        Manifest::from_toml(manifest)
            .expect("manifest")
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }
}

async fn fixture(
    policy: CodesignPolicy,
    report: SignatureReport,
    kind: &'static str,
    elevate: bool,
    broker: bool,
) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let installer = Arc::new(VerifyingInstaller::new(kind, report, elevate));

    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(installer.clone())
        .receipt_store(store.clone())
        .codesign_policy(policy)
        .work_dir(work_dir.path());

    if broker {
        builder = builder.approval_broker(Arc::new(AllowAll));
    }

    let session = builder.build().expect("session");
    let marker = root.path().join("demo-app/1.0.0/marker.txt");

    Fixture {
        base_root: root.path().to_path_buf(),
        _root: root,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
        store,
        installer,
        marker,
    }
}

#[tokio::test]
async fn enforce_blocks_install_before_any_side_effects() {
    let fixture = fixture(
        CodesignPolicy::Enforce,
        SignatureReport::invalid("unsigned artifact"),
        "archive.zip",
        false,
        false,
    )
    .await;

    let error = fixture
        .session
        .install(fixture.plan(ARCHIVE_MANIFEST))
        .await
        .expect_err("Enforce must reject an invalid signature");

    match error {
        Error::Signature { reason } => assert_eq!(reason, "unsigned artifact"),
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(fixture.installer.verify_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.installer.install_calls.load(Ordering::SeqCst), 0);
    assert!(!fixture.marker.exists(), "nothing may be installed");
    assert!(
        fixture
            .store
            .list()
            .await
            .expect("list receipts")
            .is_empty()
    );
}

#[tokio::test]
async fn warn_reports_an_invalid_signature_and_continues() {
    let fixture = fixture(
        CodesignPolicy::Warn,
        SignatureReport::invalid("unsigned artifact"),
        "archive.zip",
        false,
        false,
    )
    .await;

    let outcome = fixture
        .session
        .install(fixture.plan(ARCHIVE_MANIFEST))
        .await
        .expect("Warn must continue");

    assert_eq!(outcome.warnings, ["unsigned artifact".to_owned()]);
    assert_eq!(fixture.installer.install_calls.load(Ordering::SeqCst), 1);
    assert!(fixture.marker.exists());
    assert_eq!(fixture.store.list().await.expect("list receipts").len(), 1);
}

#[tokio::test]
async fn skip_does_not_verify() {
    let fixture = fixture(
        CodesignPolicy::Skip,
        SignatureReport::invalid("unsigned artifact"),
        "archive.zip",
        false,
        false,
    )
    .await;

    let outcome = fixture
        .session
        .install(fixture.plan(ARCHIVE_MANIFEST))
        .await
        .expect("Skip must not verify");

    assert!(outcome.warnings.is_empty());
    assert_eq!(fixture.installer.verify_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.installer.install_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn verified_signatures_do_not_warn() {
    let fixture = fixture(
        CodesignPolicy::Warn,
        SignatureReport::verified(),
        "archive.zip",
        false,
        false,
    )
    .await;

    let outcome = fixture
        .session
        .install(fixture.plan(ARCHIVE_MANIFEST))
        .await
        .expect("install succeeds");

    assert!(outcome.warnings.is_empty());
    assert_eq!(fixture.installer.verify_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unavailable_verification_fails_enforce() {
    let fixture = fixture(
        CodesignPolicy::Enforce,
        SignatureReport::unavailable("codesign not found"),
        "archive.zip",
        false,
        false,
    )
    .await;

    let error = fixture
        .session
        .install(fixture.plan(ARCHIVE_MANIFEST))
        .await
        .expect_err("Enforce must reject unavailable verification");

    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.installer.install_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn warnings_survive_elevation_resume() {
    let fixture = fixture(
        CodesignPolicy::Warn,
        SignatureReport::invalid("unsigned pkg"),
        "macos.pkg",
        true,
        true,
    )
    .await;

    let pending = fixture
        .session
        .install_with_elevation(fixture.plan(PKG_MANIFEST))
        .await
        .expect("job suspends");
    let InstallOutcome::AwaitingElevation(handoff) = pending else {
        panic!("expected an elevation handoff");
    };
    assert_eq!(fixture.installer.verify_calls.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.installer.install_calls.load(Ordering::SeqCst), 0);

    let executor = RecordingExecutor::default();
    let result = execute_elevation(handoff.envelope(), None, &executor)
        .await
        .expect("elevated actions execute");
    let outcome = fixture
        .session
        .resume_after_elevation(*handoff, result)
        .await
        .expect("job resumes");

    assert_eq!(outcome.warnings, ["unsigned pkg".to_owned()]);
    assert_eq!(outcome.installed, ["app"]);
}
