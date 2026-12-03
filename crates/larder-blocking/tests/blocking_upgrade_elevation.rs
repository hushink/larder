use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use larder::{
    ElevationAction, ElevationPlan, ElevationResult, Error, FetchRequest, FetchedArtifact, Fetcher,
    InstallCtx, InstallPlan, InstalledArtifact, InstalledFile, Installer, JsonReceiptStore,
    Manifest, RiskKind, RiskLevel, RiskPolicy, Session, UpgradeElevationOutcome, UpgradeRequest,
    UpgradeStrategy,
};
use larder_blocking::BlockingSession;

fn manifest(version: &str, elevated: bool) -> Manifest {
    let installer = if elevated {
        r#"{ kind = "custom", name = "elevated" }"#
    } else {
        r#"{ kind = "archive.zip" }"#
    };
    let text = format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "{version}"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/app.zip" }}
verify = {{ sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }}
installer = {installer}
"#
    );
    Manifest::from_toml(&text).expect("manifest")
}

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

fn write_marker(ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
    let marker = ctx.install_root.join("version.txt");
    std::fs::write(&marker, ctx.software.version.to_string())?;
    Ok(InstalledArtifact {
        artifact_id: ctx.artifact.id.clone(),
        files: vec![InstalledFile { path: marker }],
        directories: Vec::new(),
    })
}

struct VersionInstaller;

#[async_trait]
impl Installer for VersionInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        write_marker(ctx)
    }
}

struct ElevatingInstaller;

#[async_trait]
impl Installer for ElevatingInstaller {
    fn kind(&self) -> &'static str {
        "custom"
    }

    fn elevation_actions(&self, _ctx: &InstallCtx<'_>) -> Result<Option<ElevationPlan>, Error> {
        Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: std::env::temp_dir().join("larder-blocking-upgrade-elevation-test"),
        }])))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        write_marker(ctx)
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    blocking: BlockingSession,
    base_root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("root");
        let receipt_dir = tempfile::tempdir().expect("receipt dir");
        let work_dir = tempfile::tempdir().expect("work dir");

        let session = Session::builder()
            .fetcher(Arc::new(BytesFetcher))
            .installer(Arc::new(VersionInstaller))
            .installer(Arc::new(ElevatingInstaller))
            .receipt_store(Arc::new(JsonReceiptStore::new(receipt_dir.path())))
            .risk_policy(RiskPolicy::default().with(RiskKind::RunScript, RiskLevel::Allow))
            .work_dir(work_dir.path())
            .build()
            .expect("session");

        Self {
            base_root: root.path().to_path_buf(),
            _root: root,
            _receipt_dir: receipt_dir,
            _work_dir: work_dir,
            blocking: BlockingSession::new(session).expect("runtime"),
        }
    }

    fn plan(&self, version: &str, elevated: bool) -> InstallPlan {
        manifest(version, elevated)
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }

    fn install(&self, version: &str) -> String {
        self.blocking
            .install(self.plan(version, false))
            .expect("install succeeds")
            .receipt_id
            .expect("receipt id")
    }
}

#[test]
fn blocking_session_resumes_an_elevated_upgrade() {
    let fixture = Fixture::new();
    let previous_id = fixture.install("1.0.0");

    let handoff = match fixture
        .blocking
        .upgrade_with_elevation(fixture.plan("2.0.0", true), UpgradeStrategy::SideBySide)
        .expect("upgrade suspends")
    {
        UpgradeElevationOutcome::AwaitingElevation(handoff) => handoff,
        _ => panic!("expected an elevation handoff"),
    };

    let actions = handoff.envelope().plan.actions.len();
    let outcome = fixture
        .blocking
        .resume_upgrade_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: actions,
            },
        )
        .expect("upgrade resumes");

    match outcome {
        UpgradeElevationOutcome::Done(upgrade) => {
            assert_eq!(upgrade.outcome.installed, vec!["app".to_owned()]);
            let previous = upgrade.previous.expect("previous version");
            assert!(previous.removed);
            assert_eq!(previous.receipt_id, previous_id);
        }
        _ => panic!("expected a completed upgrade"),
    }
}

#[test]
fn blocking_session_upgrades_many_plans() {
    let fixture = Fixture::new();
    fixture.install("1.0.0");

    let results = fixture.blocking.upgrade_many(vec![UpgradeRequest::new(
        fixture.plan("2.0.0", false),
        UpgradeStrategy::SideBySide,
    )]);

    assert_eq!(results.len(), 1);
    let done = results
        .into_iter()
        .next()
        .expect("one result")
        .expect("upgrade succeeds");
    let previous = done.previous.expect("previous version");
    assert!(previous.removed);
}

#[test]
fn blocking_session_batches_elevated_upgrades() {
    let fixture = Fixture::new();
    let previous_id = fixture.install("1.0.0");

    let results = fixture
        .blocking
        .upgrade_many_with_elevation(vec![UpgradeRequest::new(
            fixture.plan("2.0.0", true),
            UpgradeStrategy::SideBySide,
        )]);

    assert_eq!(results.len(), 1);
    let handoff = match results
        .into_iter()
        .next()
        .expect("one result")
        .expect("upgrade")
    {
        UpgradeElevationOutcome::AwaitingElevation(handoff) => handoff,
        _ => panic!("expected an elevation handoff"),
    };

    let actions = handoff.envelope().plan.actions.len();
    let outcome = fixture
        .blocking
        .resume_upgrade_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: actions,
            },
        )
        .expect("upgrade resumes");

    match outcome {
        UpgradeElevationOutcome::Done(upgrade) => {
            let previous = upgrade.previous.expect("previous version");
            assert!(previous.removed);
            assert_eq!(previous.receipt_id, previous_id);
        }
        _ => panic!("expected a completed upgrade"),
    }
}
