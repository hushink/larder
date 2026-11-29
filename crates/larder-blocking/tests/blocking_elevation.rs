use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, ElevationAction, ElevationActionExecutor,
    ElevationPlan, Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallOutcome,
    InstalledArtifact, Installer, Manifest, Session, execute_elevation,
};
use larder_blocking::BlockingSession;

const MANIFEST: &str = r#"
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
depends_on = ["runtime"]

[[software.artifacts]]
id = "runtime"
source = { url = "https://example.com/runtime.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

struct HelloFetcher;

#[async_trait]
impl Fetcher for HelloFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact { path, size: 5 })
    }
}

struct CountingInstaller {
    kind: &'static str,
    calls: AtomicUsize,
}

#[async_trait]
impl Installer for CountingInstaller {
    fn kind(&self) -> &'static str {
        self.kind
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

struct ElevatingInstaller {
    calls: AtomicUsize,
}

#[async_trait]
impl Installer for ElevatingInstaller {
    fn kind(&self) -> &'static str {
        "macos.pkg"
    }

    fn elevation_actions(&self, _ctx: &InstallCtx<'_>) -> Result<Option<ElevationPlan>, Error> {
        Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: std::env::temp_dir().join("larder-blocking-elevation"),
        }])))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

#[derive(Default)]
struct RecordingExecutor;

#[async_trait]
impl ElevationActionExecutor for RecordingExecutor {
    async fn execute(&self, _action: &ElevationAction) -> Result<(), Error> {
        Ok(())
    }
}

struct ApproveAll;

#[async_trait]
impl ApprovalBroker for ApproveAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approve
    }
}

#[test]
fn blocking_suspends_and_resumes_elevated_installs() {
    let root = tempfile::tempdir().expect("root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let zip = Arc::new(CountingInstaller {
        kind: "archive.zip",
        calls: AtomicUsize::new(0),
    });
    let pkg = Arc::new(ElevatingInstaller {
        calls: AtomicUsize::new(0),
    });
    let session = Session::builder()
        .fetcher(Arc::new(HelloFetcher))
        .installer(zip.clone())
        .installer(pkg.clone())
        .approval_broker(Arc::new(ApproveAll))
        .work_dir(work_dir.path())
        .build()
        .expect("session");
    let blocking = BlockingSession::new(session).expect("runtime");

    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let pending = blocking.install_with_elevation(plan).expect("job suspends");
    let InstallOutcome::AwaitingElevation(handoff) = pending else {
        panic!("expected an elevation handoff");
    };

    let result = {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime
            .block_on(execute_elevation(
                handoff.envelope(),
                None,
                &RecordingExecutor,
            ))
            .expect("elevated actions execute")
    };

    let outcome = blocking
        .resume_after_elevation(*handoff, result)
        .expect("job resumes");

    assert_eq!(
        outcome.installed,
        vec!["runtime".to_owned(), "app".to_owned()]
    );
    assert_eq!(zip.calls.load(Ordering::SeqCst), 1);
    assert_eq!(pkg.calls.load(Ordering::SeqCst), 0);
}
