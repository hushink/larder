use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use larder::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, ElevationAction, ElevationActionExecutor,
    ElevationPlan, ElevationUninstallOutcome, Error, FetchRequest, FetchedArtifact, Fetcher,
    InstallCtx, InstalledArtifact, InstalledFile, Installer, JsonReceiptStore, Manifest,
    ReceiptStore, RiskKind, RiskLevel, RiskPolicy, RootPolicy, Scope, Session, UninstallCtx,
    execute_elevation,
};
use larder_blocking::BlockingSession;

const MANIFEST: &str = r#"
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

struct DebianInstaller {
    action: PathBuf,
}

#[async_trait]
impl Installer for DebianInstaller {
    fn kind(&self) -> &'static str {
        "linux.deb"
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

    fn uninstall_elevation_actions(
        &self,
        _ctx: &UninstallCtx<'_>,
    ) -> Result<Option<ElevationPlan>, Error> {
        Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: self.action.clone(),
        }])))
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

#[test]
fn blocking_uninstall_suspends_and_resumes() {
    let machine_root = tempfile::tempdir().expect("machine root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let action = std::env::temp_dir().join(format!(
        "larder-blocking-elevated-uninstall-{}",
        std::process::id()
    ));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(DebianInstaller {
            action: action.clone(),
        }))
        .approval_broker(Arc::new(AllowAll))
        .receipt_store(store.clone())
        .root_policy(Arc::new(FakePolicy {
            machine: machine_root.path().to_path_buf(),
        }))
        .risk_policy(RiskPolicy::default().with(RiskKind::SystemPackageManager, RiskLevel::Allow))
        .work_dir(work_dir.path())
        .build()
        .expect("session");
    let blocking = BlockingSession::new(session).expect("runtime");

    let receipt_id = blocking
        .install(
            Manifest::from_toml(MANIFEST)
                .expect("manifest")
                .plan("demo-app")
                .expect("software"),
        )
        .expect("install succeeds")
        .receipt_id
        .expect("receipt id");
    let marker = machine_root.path().join("demo-app/1.0.0/marker.txt");
    assert!(marker.exists());

    let pending = blocking
        .uninstall_with_elevation(&receipt_id)
        .expect("uninstall suspends");
    let ElevationUninstallOutcome::AwaitingElevation(handoff) = pending else {
        panic!("expected an elevation handoff");
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let executor = RecordingExecutor::default();
    let result = runtime
        .block_on(execute_elevation(handoff.envelope(), None, &executor))
        .expect("elevated actions execute");
    assert_eq!(executor.actions.lock().expect("actions lock").len(), 1);

    let outcome = blocking
        .resume_uninstall_after_elevation(*handoff, result)
        .expect("uninstall resumes");

    assert_eq!(outcome.deleted, [PathBuf::from("marker.txt")]);
    assert!(!marker.exists());
    let active = runtime.block_on(store.list()).expect("list receipts");
    assert!(active.is_empty());
}
