use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, ElevationAction, ElevationPlan,
    ElevationUninstallOutcome, Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx,
    InstalledArtifact, InstalledFile, Installer, JsonReceiptStore, Manifest, ReceiptStore,
    RiskKind, Scope, Session, UninstallCtx, UninstallDescriptor,
};

const PRIVATE_MSI_MACHINE_SCOPE_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
scope = "machine"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }
"#;

const PRIVATE_DMG_MACHINE_SCOPE_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
scope = "machine"
source = { url = "https://example.com/app.dmg" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "macos.dmg" }
"#;

const PRIVATE_DMG_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.dmg" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "macos.dmg" }
"#;

const PRIVATE_ARCHIVE_MACHINE_SCOPE_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
scope = "machine"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

struct BytesFetcher;

#[async_trait]
impl Fetcher for BytesFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact { path, size: 5 })
    }
}

struct ScopeRecordingInstaller {
    kind: &'static str,
    install_scopes: Mutex<Vec<Scope>>,
    uninstall_scopes: Mutex<Vec<Scope>>,
}

impl ScopeRecordingInstaller {
    fn new(kind: &'static str) -> Self {
        Self {
            kind,
            install_scopes: Mutex::new(Vec::new()),
            uninstall_scopes: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl Installer for ScopeRecordingInstaller {
    fn kind(&self) -> &'static str {
        self.kind
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.install_scopes
            .lock()
            .expect("install scopes lock")
            .push(ctx.scope);
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }

    async fn uninstall(&self, ctx: &UninstallCtx<'_>) -> Result<(), Error> {
        self.uninstall_scopes
            .lock()
            .expect("uninstall scopes lock")
            .push(ctx.scope);
        Ok(())
    }

    fn uninstall_elevation_actions(
        &self,
        ctx: &UninstallCtx<'_>,
    ) -> Result<Option<ElevationPlan>, Error> {
        self.uninstall_scopes
            .lock()
            .expect("uninstall scopes lock")
            .push(ctx.scope);
        Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: std::env::temp_dir().join("larder-artifact-scope-elevated"),
        }])))
    }
}

struct RecordingApproval {
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl RecordingApproval {
    fn new() -> Self {
        Self {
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
        ApprovalDecision::Approve
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    _work: tempfile::TempDir,
    session: Session,
    store: Arc<JsonReceiptStore>,
    installer: Arc<ScopeRecordingInstaller>,
    approval: Arc<RecordingApproval>,
}

impl Fixture {
    fn new(manifest: &str, kind: &'static str) -> (Self, larder_core::InstallPlan) {
        let root = tempfile::tempdir().expect("root");
        let receipts = tempfile::tempdir().expect("receipts");
        let work = tempfile::tempdir().expect("work");
        let store = Arc::new(JsonReceiptStore::new(receipts.path()));
        let installer = Arc::new(ScopeRecordingInstaller::new(kind));
        let approval = Arc::new(RecordingApproval::new());

        let session = Session::builder()
            .fetcher(Arc::new(BytesFetcher))
            .installer(installer.clone())
            .receipt_store(store.clone())
            .approval_broker(approval.clone())
            .work_dir(work.path())
            .build()
            .expect("session");

        let plan = Manifest::from_toml(manifest)
            .expect("manifest")
            .plan("demo-app")
            .expect("software")
            .private_root(root.path());

        (
            Self {
                _root: root,
                _receipts: receipts,
                _work: work,
                session,
                store,
                installer,
                approval,
            },
            plan,
        )
    }
}

#[tokio::test]
async fn install_context_receives_the_effective_scope() {
    let (fixture, plan) = Fixture::new(PRIVATE_MSI_MACHINE_SCOPE_MANIFEST, "windows.msi");

    fixture
        .session
        .install(plan)
        .await
        .expect("install succeeds");

    assert_eq!(
        fixture
            .installer
            .install_scopes
            .lock()
            .expect("install scopes lock")
            .as_slice(),
        &[Scope::Machine]
    );
}

#[tokio::test]
async fn a_machine_scoped_dmg_in_a_private_plan_requires_approval() {
    let (fixture, plan) = Fixture::new(PRIVATE_DMG_MACHINE_SCOPE_MANIFEST, "macos.dmg");

    fixture
        .session
        .install(plan)
        .await
        .expect("install succeeds");

    let requests = fixture.approval.requests();
    assert_eq!(requests.len(), 1, "requests: {requests:?}");
    assert!(
        requests[0]
            .risks
            .iter()
            .any(|risk| risk.kind == RiskKind::Elevation),
        "risks: {:?}",
        requests[0].risks
    );
}

#[tokio::test]
async fn a_dmg_without_a_scope_override_requires_no_approval() {
    let (fixture, plan) = Fixture::new(PRIVATE_DMG_MANIFEST, "macos.dmg");

    fixture
        .session
        .install(plan)
        .await
        .expect("install succeeds");

    assert!(
        fixture.approval.requests().is_empty(),
        "a private dmg carries no elevation risk"
    );
}

#[tokio::test]
async fn scope_overrides_are_rejected_for_artifacts_that_write_the_install_root() {
    let root = tempfile::tempdir().expect("root");
    let plan = Manifest::from_toml(PRIVATE_ARCHIVE_MACHINE_SCOPE_MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let error = plan
        .validate()
        .expect_err("archive artifacts always install into the plan root");

    assert!(
        matches!(error, Error::Plan(ref message) if message.contains("scope")),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn receipts_record_the_effective_scope_of_vendor_uninstalls() {
    let (fixture, plan) = Fixture::new(PRIVATE_MSI_MACHINE_SCOPE_MANIFEST, "windows.msi");

    let outcome = fixture
        .session
        .install(plan)
        .await
        .expect("install succeeds");
    let receipt = fixture
        .store
        .load(outcome.receipt_id.as_deref().expect("receipt id"))
        .await
        .expect("receipt");

    match receipt.uninstall.as_slice() {
        [UninstallDescriptor::WindowsMsi { scope, .. }] => assert_eq!(*scope, Scope::Machine),
        other => panic!("unexpected descriptors: {other:?}"),
    }
}

#[tokio::test]
async fn a_machine_scoped_vendor_uninstall_requires_elevation() {
    let (fixture, plan) = Fixture::new(PRIVATE_MSI_MACHINE_SCOPE_MANIFEST, "windows.msi");
    let outcome = fixture
        .session
        .install(plan)
        .await
        .expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let error = fixture
        .session
        .uninstall(&receipt_id)
        .await
        .expect_err("machine-scoped vendor uninstalls must not run unelevated");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn uninstall_elevation_receives_the_descriptor_scope() {
    let (fixture, plan) = Fixture::new(PRIVATE_MSI_MACHINE_SCOPE_MANIFEST, "windows.msi");
    let outcome = fixture
        .session
        .install(plan)
        .await
        .expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let pending = fixture
        .session
        .uninstall_with_elevation(&receipt_id)
        .await
        .expect("uninstall suspends");

    assert!(
        matches!(pending, ElevationUninstallOutcome::AwaitingElevation(_)),
        "a machine-scoped descriptor must suspend for elevation"
    );
    assert_eq!(
        fixture
            .installer
            .uninstall_scopes
            .lock()
            .expect("uninstall scopes lock")
            .as_slice(),
        &[Scope::Machine]
    );
}
