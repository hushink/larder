use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, ElevationAction, ElevationActionExecutor,
    ElevationPlan, ElevationResult, ElevationUninstallOutcome, Error, FetchRequest,
    FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile, Installer,
    JsonReceiptStore, Manifest, ReceiptStore, RiskKind, RiskLevel, RiskPolicy, RootPolicy, Scope,
    Session, UninstallCtx, execute_elevation,
};

const DEB_MACHINE_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "machine"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.deb" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "linux.deb", package = "demo-app" }
"#;

const MSI_PRIVATE_MANIFEST: &str = r#"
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

struct FakePolicy {
    machine: PathBuf,
}

impl RootPolicy for FakePolicy {
    fn root_for(&self, scope: Scope) -> Option<PathBuf> {
        (scope == Scope::Machine).then(|| self.machine.clone())
    }
}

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

#[derive(Clone)]
enum ElevationMode {
    OneAction(PathBuf),
    Empty,
    Missing,
}

struct VendorInstaller {
    kind: &'static str,
    mode: ElevationMode,
    uninstall_calls: AtomicUsize,
    elevation_actions_calls: AtomicUsize,
}

impl VendorInstaller {
    fn new(kind: &'static str, mode: ElevationMode) -> Self {
        Self {
            kind,
            mode,
            uninstall_calls: AtomicUsize::new(0),
            elevation_actions_calls: AtomicUsize::new(0),
        }
    }

    fn uninstall_calls(&self) -> usize {
        self.uninstall_calls.load(Ordering::SeqCst)
    }

    fn elevation_actions_calls(&self) -> usize {
        self.elevation_actions_calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Installer for VendorInstaller {
    fn kind(&self) -> &'static str {
        self.kind
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }

    async fn uninstall(&self, _ctx: &UninstallCtx<'_>) -> Result<(), Error> {
        self.uninstall_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn uninstall_elevation_actions(
        &self,
        _ctx: &UninstallCtx<'_>,
    ) -> Result<Option<ElevationPlan>, Error> {
        self.elevation_actions_calls.fetch_add(1, Ordering::SeqCst);
        match &self.mode {
            ElevationMode::OneAction(path) => {
                Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
                    path: path.clone(),
                }])))
            }
            ElevationMode::Empty => Ok(Some(ElevationPlan::new(Vec::new()))),
            ElevationMode::Missing => Ok(None),
        }
    }
}

struct RecordingApproval {
    decision: ApprovalDecision,
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl RecordingApproval {
    fn new(decision: ApprovalDecision) -> Self {
        Self {
            decision,
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<ApprovalRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

#[async_trait]
impl ApprovalBroker for RecordingApproval {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        self.decision
    }
}

#[derive(Default)]
struct RecordingExecutor {
    actions: Mutex<Vec<ElevationAction>>,
}

impl RecordingExecutor {
    fn actions(&self) -> Vec<ElevationAction> {
        self.actions.lock().expect("actions lock").clone()
    }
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
    installer: Arc<VendorInstaller>,
    approval: Option<Arc<RecordingApproval>>,
    receipt_id: String,
    marker: PathBuf,
}

fn elevated_action_path() -> PathBuf {
    std::env::temp_dir().join(format!("larder-elevated-uninstall-{}", std::process::id()))
}

async fn install_fixture(
    manifest_toml: &str,
    kind: &'static str,
    mode: ElevationMode,
    approval: Option<ApprovalDecision>,
    policy: RiskPolicy,
    machine_root: Option<&Path>,
) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let installer = Arc::new(VendorInstaller::new(kind, mode));
    let approval = approval.map(|decision| Arc::new(RecordingApproval::new(decision)));

    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(installer.clone())
        .receipt_store(store.clone())
        .risk_policy(policy)
        .work_dir(work_dir.path());

    if let Some(approval) = &approval {
        builder = builder.approval_broker(approval.clone());
    }
    if let Some(machine_root) = machine_root {
        builder = builder.root_policy(Arc::new(FakePolicy {
            machine: machine_root.to_path_buf(),
        }));
    }

    let session = builder.build().expect("session");
    let plan = Manifest::from_toml(manifest_toml)
        .expect("manifest")
        .plan("demo-app")
        .expect("software");
    let plan = match machine_root {
        Some(_) => plan,
        None => plan.private_root(root.path()),
    };

    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let base_root = match machine_root {
        Some(machine_root) => machine_root.to_path_buf(),
        None => root.path().to_path_buf(),
    };
    let marker = base_root.join("demo-app/1.0.0/marker.txt");

    Fixture {
        _root: root,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
        store,
        installer,
        approval,
        receipt_id,
        marker,
    }
}

fn base_policy() -> RiskPolicy {
    RiskPolicy::default().with(RiskKind::SystemPackageManager, RiskLevel::Allow)
}

async fn machine_fixture(
    mode: ElevationMode,
    approval: Option<ApprovalDecision>,
    policy: RiskPolicy,
) -> (Fixture, tempfile::TempDir) {
    let machine_root = tempfile::tempdir().expect("machine root");
    let fixture = install_fixture(
        DEB_MACHINE_MANIFEST,
        "linux.deb",
        mode,
        approval,
        policy,
        Some(machine_root.path()),
    )
    .await;
    (fixture, machine_root)
}

#[tokio::test]
async fn machine_uninstall_suspends_and_resume_completes() {
    let (fixture, _machine_root) = machine_fixture(
        ElevationMode::OneAction(elevated_action_path()),
        Some(ApprovalDecision::Approve),
        base_policy(),
    )
    .await;

    let pending = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect("uninstall suspends");

    let ElevationUninstallOutcome::AwaitingElevation(handoff) = pending else {
        panic!("expected an elevation handoff");
    };

    assert_eq!(handoff.envelope().plan.actions.len(), 1);
    assert_eq!(handoff.install_id(), fixture.receipt_id);
    assert_eq!(fixture.installer.uninstall_calls(), 0);
    assert_eq!(fixture.installer.elevation_actions_calls(), 1);
    assert!(
        fixture.marker.exists(),
        "nothing may be deleted before elevation"
    );
    assert_eq!(fixture.store.list().await.expect("list receipts").len(), 1);

    let requests = fixture
        .approval
        .as_ref()
        .expect("approval broker")
        .requests();
    assert_eq!(
        requests.len(),
        1,
        "elevation must be approved before suspending"
    );
    assert_eq!(requests[0].risks[0].kind, RiskKind::Elevation);

    let executor = RecordingExecutor::default();
    let result = execute_elevation(handoff.envelope(), None, &executor)
        .await
        .expect("elevated actions execute");
    assert_eq!(executor.actions().len(), 1);

    let outcome = fixture
        .session
        .resume_uninstall_after_elevation(*handoff, result)
        .await
        .expect("uninstall resumes");

    assert_eq!(outcome.deleted, [PathBuf::from("marker.txt")]);
    assert!(!fixture.marker.exists());
    assert_eq!(
        fixture.installer.uninstall_calls(),
        0,
        "the vendor uninstaller must not run again on resume"
    );
    assert!(
        fixture
            .store
            .list()
            .await
            .expect("list receipts")
            .is_empty(),
        "the receipt must be retired after a resumed uninstall"
    );
}

#[tokio::test]
async fn resume_rejects_a_mismatched_result() {
    let (fixture, _machine_root) = machine_fixture(
        ElevationMode::OneAction(elevated_action_path()),
        Some(ApprovalDecision::Approve),
        base_policy(),
    )
    .await;

    let pending = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect("uninstall suspends");
    let ElevationUninstallOutcome::AwaitingElevation(handoff) = pending else {
        panic!("expected an elevation handoff");
    };

    let error = fixture
        .session
        .resume_uninstall_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: 0,
            },
        )
        .await
        .expect_err("a mismatched result must be rejected");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert!(fixture.marker.exists());
    assert_eq!(fixture.store.list().await.expect("list receipts").len(), 1);
}

#[tokio::test]
async fn uninstall_with_elevation_completes_without_elevation_for_private_scopes() {
    let fixture = install_fixture(
        MSI_PRIVATE_MANIFEST,
        "windows.msi",
        ElevationMode::OneAction(elevated_action_path()),
        None,
        base_policy(),
        None,
    )
    .await;

    let outcome = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect("uninstall completes directly");

    let ElevationUninstallOutcome::Done(outcome) = outcome else {
        panic!("private-scope uninstalls must not suspend");
    };

    assert_eq!(fixture.installer.uninstall_calls(), 1);
    assert_eq!(fixture.installer.elevation_actions_calls(), 0);
    assert_eq!(outcome.deleted, [PathBuf::from("marker.txt")]);
    assert!(!fixture.marker.exists());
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
async fn elevation_uninstall_rejection_has_no_side_effects() {
    let (fixture, _machine_root) = machine_fixture(
        ElevationMode::OneAction(elevated_action_path()),
        Some(ApprovalDecision::Reject),
        base_policy(),
    )
    .await;

    let error = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect_err("rejected elevation must fail");

    assert!(
        matches!(error, Error::ApprovalDenied { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.installer.uninstall_calls(), 0);
    assert!(fixture.marker.exists());
    assert_eq!(fixture.store.list().await.expect("list receipts").len(), 1);
}

#[tokio::test]
async fn elevation_uninstall_respects_deny_policy() {
    let policy = base_policy().with(RiskKind::Elevation, RiskLevel::Deny);
    let (fixture, _machine_root) = machine_fixture(
        ElevationMode::OneAction(elevated_action_path()),
        None,
        policy,
    )
    .await;

    let error = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect_err("denied elevation must fail");

    assert!(
        matches!(
            error,
            Error::RiskDenied {
                kind: RiskKind::Elevation
            }
        ),
        "unexpected error: {error}"
    );
    assert!(fixture.marker.exists());
    assert_eq!(fixture.store.list().await.expect("list receipts").len(), 1);
}

#[tokio::test]
async fn elevation_uninstall_requires_a_broker() {
    let (fixture, _machine_root) = machine_fixture(
        ElevationMode::OneAction(elevated_action_path()),
        None,
        base_policy(),
    )
    .await;

    let error = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect_err("approval is required");

    assert!(
        matches!(error, Error::MissingApprovalBroker),
        "unexpected error: {error}"
    );
    assert!(fixture.marker.exists());
}

#[tokio::test]
async fn elevation_uninstall_rejects_an_empty_plan() {
    let (fixture, _machine_root) = machine_fixture(ElevationMode::Empty, None, base_policy()).await;

    let error = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect_err("an empty elevation plan must be rejected");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert!(fixture.marker.exists());
}

#[tokio::test]
async fn elevation_uninstall_rejects_a_missing_plan() {
    let (fixture, _machine_root) =
        machine_fixture(ElevationMode::Missing, None, base_policy()).await;

    let error = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect_err("a missing elevation plan must be rejected");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert!(fixture.marker.exists());
}
