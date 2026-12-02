use std::sync::Arc;

use async_trait::async_trait;
use larder::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, ElevationAction, ElevationPlan, Error,
    FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallOutcome, InstalledArtifact,
    Installer, Manifest, Session,
};
use larder_blocking::BlockingSession;

const MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "needs-elevation"
name = "Needs Elevation"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "elevated-main"
source = { url = "https://example.com/elevated.pkg" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "macos.pkg" }

[[software]]
id = "plain"
name = "Plain"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "plain-main"
source = { url = "https://example.com/plain.zip" }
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

struct ElevatingInstaller;

#[async_trait]
impl Installer for ElevatingInstaller {
    fn kind(&self) -> &'static str {
        "macos.pkg"
    }

    fn elevation_actions(&self, _ctx: &InstallCtx<'_>) -> Result<Option<ElevationPlan>, Error> {
        Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: std::env::temp_dir().join("larder-blocking-elevation-many-test"),
        }])))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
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

struct AllowAll;

#[async_trait]
impl ApprovalBroker for AllowAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approve
    }
}

#[test]
fn blocking_session_runs_install_many_with_elevation() {
    let elevated_root = tempfile::tempdir().expect("elevated root");
    let plain_root = tempfile::tempdir().expect("plain root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(HelloFetcher))
        .installer(Arc::new(ElevatingInstaller))
        .installer(Arc::new(NoopInstaller))
        .approval_broker(Arc::new(AllowAll))
        .work_dir(work_dir.path())
        .build()
        .expect("session");
    let blocking = BlockingSession::new(session).expect("runtime");

    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plans = vec![
        manifest
            .plan("needs-elevation")
            .expect("needs-elevation")
            .private_root(elevated_root.path()),
        manifest
            .plan("plain")
            .expect("plain")
            .private_root(plain_root.path()),
    ];

    let results = blocking.install_many_with_elevation(plans);

    assert_eq!(results.len(), 2);
    match &results[0] {
        Ok(InstallOutcome::AwaitingElevation(_)) => {}
        other => panic!("expected an elevation handoff, got {other:?}"),
    }
    match &results[1] {
        Ok(InstallOutcome::Done(outcome)) => assert_eq!(outcome.installed, ["plain-main"]),
        other => panic!("expected a completed install, got {other:?}"),
    }
}
