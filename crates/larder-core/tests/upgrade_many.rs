use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    ElevationAction, ElevationPlan, ElevationResult, Error, FetchRequest, FetchedArtifact, Fetcher,
    InstallCtx, InstallPlan, InstalledArtifact, InstalledFile, Installer, JsonReceiptStore,
    Manifest, ReceiptStore, RiskKind, RiskLevel, RiskPolicy, Session, UpgradeElevationOutcome,
    UpgradeRequest, UpgradeStrategy,
};

fn manifest(id: &str, version: &str, elevated: bool) -> Manifest {
    let installer = if elevated {
        r#"{ kind = "custom", name = "elevated" }"#
    } else {
        r#"{ kind = "archive.zip" }"#
    };
    let text = format!(
        r#"
schema_version = 1

[[software]]
id = "{id}"
name = "{id}"
version = "{version}"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/{id}.zip" }}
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
            path: std::env::temp_dir().join("larder-upgrade-many-elevation-test"),
        }])))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        write_marker(ctx)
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

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    store: Arc<JsonReceiptStore>,
    base_root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("root");
        let receipt_dir = tempfile::tempdir().expect("receipt dir");
        let work_dir = tempfile::tempdir().expect("work dir");
        let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

        let session = Session::builder()
            .fetcher(Arc::new(BytesFetcher))
            .installer(Arc::new(VersionInstaller))
            .installer(Arc::new(ElevatingInstaller))
            .receipt_store(store.clone())
            .risk_policy(RiskPolicy::default().with(RiskKind::RunScript, RiskLevel::Allow))
            .work_dir(work_dir.path())
            .build()
            .expect("session");

        Self {
            base_root: root.path().to_path_buf(),
            _root: root,
            _receipt_dir: receipt_dir,
            _work_dir: work_dir,
            session,
            store,
        }
    }

    fn plan(&self, id: &str, version: &str, elevated: bool) -> InstallPlan {
        manifest(id, version, elevated)
            .plan(id)
            .expect("software")
            .private_root(&self.base_root)
    }

    async fn install(&self, id: &str, version: &str) -> String {
        self.session
            .install(self.plan(id, version, false))
            .await
            .expect("install succeeds")
            .receipt_id
            .expect("receipt id")
    }

    async fn active(&self) -> Vec<larder_core::Receipt> {
        self.store
            .active_for_root(&self.base_root)
            .await
            .expect("active receipts")
    }
}

async fn receipt_software_id(
    store: &JsonReceiptStore,
    upgrade: &larder_core::UpgradeOutcome,
) -> String {
    let receipt_id = upgrade
        .outcome
        .receipt_id
        .as_deref()
        .expect("new receipt id");
    store
        .load(receipt_id)
        .await
        .expect("new receipt")
        .software_id
}

#[tokio::test]
async fn upgrade_many_upgrades_every_plan_and_preserves_input_order() {
    let fixture = Fixture::new();
    fixture.install("alpha", "1.0.0").await;
    fixture.install("beta", "1.0.0").await;

    let results = fixture
        .session
        .upgrade_many(vec![
            UpgradeRequest::new(
                fixture.plan("beta", "2.0.0", false),
                UpgradeStrategy::SideBySide,
            ),
            UpgradeRequest::new(
                fixture.plan("alpha", "2.0.0", false),
                UpgradeStrategy::SideBySide,
            ),
        ])
        .await;

    assert_eq!(results.len(), 2);
    assert!(results[0].is_ok(), "beta upgrade failed: {:?}", results[0]);
    assert!(results[1].is_ok(), "alpha upgrade failed: {:?}", results[1]);

    let beta = results[0].as_ref().expect("beta upgrade");
    let alpha = results[1].as_ref().expect("alpha upgrade");
    assert_eq!(receipt_software_id(&fixture.store, beta).await, "beta");
    assert_eq!(receipt_software_id(&fixture.store, alpha).await, "alpha");
    assert!(beta.previous.as_ref().expect("beta previous").removed);
    assert!(alpha.previous.as_ref().expect("alpha previous").removed);

    let active = fixture.active().await;
    assert_eq!(active.len(), 2);
    assert!(
        active
            .iter()
            .all(|receipt| receipt.software_version == "2.0.0")
    );
}

#[tokio::test]
async fn upgrade_many_with_elevation_suspends_only_the_elevated_item() {
    let fixture = Fixture::new();
    fixture.install("alpha", "1.0.0").await;
    fixture.install("beta", "1.0.0").await;

    let results = fixture
        .session
        .upgrade_many_with_elevation(vec![
            UpgradeRequest::new(
                fixture.plan("alpha", "2.0.0", true),
                UpgradeStrategy::SideBySide,
            ),
            UpgradeRequest::new(
                fixture.plan("beta", "2.0.0", false),
                UpgradeStrategy::SideBySide,
            ),
        ])
        .await;

    assert_eq!(results.len(), 2);
    let handoff = match &results[0] {
        Ok(UpgradeElevationOutcome::AwaitingElevation(handoff)) => handoff,
        other => panic!("expected alpha to suspend for elevation, got {other:?}"),
    };
    assert_eq!(handoff.previous_version(), Some("1.0.0"));
    match &results[1] {
        Ok(UpgradeElevationOutcome::Done(done)) => {
            assert!(done.previous.as_ref().expect("beta previous").removed);
        }
        other => panic!("expected beta to finish, got {other:?}"),
    }

    let handoff = match results.into_iter().next().expect("alpha result") {
        Ok(UpgradeElevationOutcome::AwaitingElevation(handoff)) => handoff,
        other => panic!("expected an elevation handoff, got {other:?}"),
    };
    let actions = handoff.envelope().plan.actions.len();
    let resumed = fixture
        .session
        .resume_upgrade_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: actions,
            },
        )
        .await
        .expect("alpha upgrade resumes");
    match resumed {
        UpgradeElevationOutcome::Done(done) => {
            assert!(done.previous.as_ref().expect("alpha previous").removed);
        }
        _ => panic!("expected alpha to finish"),
    }

    let active = fixture.active().await;
    assert_eq!(active.len(), 2);
    assert!(
        active
            .iter()
            .all(|receipt| receipt.software_version == "2.0.0")
    );
}

#[tokio::test]
async fn upgrade_many_isolates_a_failed_plan_and_keeps_input_order() {
    let fixture = Fixture::new();
    fixture.install("alpha", "1.0.0").await;
    fixture.install("beta", "1.0.0").await;

    let results = fixture
        .session
        .upgrade_many(vec![
            UpgradeRequest::new(
                fixture.plan("alpha", "0.9.0", false),
                UpgradeStrategy::SideBySide,
            ),
            UpgradeRequest::new(
                fixture.plan("beta", "2.0.0", false),
                UpgradeStrategy::SideBySide,
            ),
        ])
        .await;

    assert_eq!(results.len(), 2);
    assert!(
        matches!(results[0], Err(Error::DowngradeDenied { .. })),
        "expected alpha to be rejected, got {:?}",
        results[0]
    );
    assert!(results[1].is_ok(), "beta upgrade failed: {:?}", results[1]);

    let active = fixture.active().await;
    assert_eq!(active.len(), 2);
    assert!(
        active
            .iter()
            .any(|receipt| receipt.software_id == "alpha" && receipt.software_version == "1.0.0"),
        "the failed plan must keep its previous version"
    );
    assert!(
        active
            .iter()
            .any(|receipt| receipt.software_id == "beta" && receipt.software_version == "2.0.0"),
        "the successful plan must be upgraded"
    );
}
