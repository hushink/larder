use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    CancellationToken, ElevationAction, ElevationPlan, ElevationResult, Error, FetchRequest,
    FetchedArtifact, Fetcher, InstallCtx, InstallPlan, InstalledArtifact, InstalledFile, Installer,
    JsonReceiptStore, Manifest, ReceiptStore, RiskKind, RiskLevel, RiskPolicy, Session,
    UpgradeElevationOutcome, UpgradeStrategy,
};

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
            path: std::env::temp_dir().join("larder-upgrade-elevation-test"),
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
        Self::build(None)
    }

    fn with_cancel(token: CancellationToken) -> Self {
        Self::build(Some(token))
    }

    fn build(cancel: Option<CancellationToken>) -> Self {
        let root = tempfile::tempdir().expect("root");
        let receipt_dir = tempfile::tempdir().expect("receipt dir");
        let work_dir = tempfile::tempdir().expect("work dir");
        let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

        let mut builder = Session::builder()
            .fetcher(Arc::new(BytesFetcher))
            .installer(Arc::new(VersionInstaller))
            .installer(Arc::new(ElevatingInstaller))
            .receipt_store(store.clone())
            .risk_policy(RiskPolicy::default().with(RiskKind::RunScript, RiskLevel::Allow))
            .work_dir(work_dir.path());
        if let Some(token) = cancel {
            builder = builder.cancel_token(token);
        }

        Self {
            base_root: root.path().to_path_buf(),
            _root: root,
            _receipt_dir: receipt_dir,
            _work_dir: work_dir,
            session: builder.build().expect("session"),
            store,
        }
    }

    fn plan(&self, version: &str, elevated: bool) -> InstallPlan {
        manifest(version, elevated)
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }

    async fn install(&self, version: &str) -> String {
        self.session
            .install(self.plan(version, false))
            .await
            .expect("install succeeds")
            .receipt_id
            .expect("receipt id")
    }
}

#[tokio::test]
async fn side_by_side_upgrade_suspends_for_elevation_then_retires_the_previous_version() {
    let fixture = Fixture::new();
    let previous_id = fixture.install("1.0.0").await;

    let handoff = match fixture
        .session
        .upgrade_with_elevation(fixture.plan("2.0.0", true), UpgradeStrategy::SideBySide)
        .await
        .expect("upgrade suspends")
    {
        UpgradeElevationOutcome::AwaitingElevation(handoff) => handoff,
        _ => panic!("expected an elevation handoff"),
    };

    assert_eq!(handoff.previous_receipt_id(), Some(previous_id.as_str()));
    assert!(!handoff.install_id().is_empty());
    let actions = handoff.envelope().plan.actions.len();

    let outcome = fixture
        .session
        .resume_upgrade_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: actions,
            },
        )
        .await
        .expect("upgrade resumes");

    match outcome {
        UpgradeElevationOutcome::Done(upgrade) => {
            assert_eq!(upgrade.outcome.installed, vec!["app".to_owned()]);
            let previous = upgrade.previous.expect("previous version");
            assert!(previous.removed, "the old version must be retired");
            assert_eq!(previous.receipt_id, previous_id);
            assert_eq!(previous.version, "1.0.0");
            assert!(previous.error.is_none());
        }
        _ => panic!("expected a completed upgrade"),
    }

    let active = fixture
        .store
        .active_for_root(&fixture.base_root)
        .await
        .expect("active receipts");
    assert!(
        active
            .iter()
            .all(|receipt| receipt.software_version != "1.0.0"),
        "the old version must no longer be active"
    );
    assert!(
        active
            .iter()
            .any(|receipt| receipt.software_version == "2.0.0"),
        "the new version must be active"
    );
}

#[tokio::test]
async fn retiring_is_skipped_when_the_previous_receipt_is_no_longer_active() {
    let fixture = Fixture::new();
    let previous_id = fixture.install("1.0.0").await;

    let handoff = match fixture
        .session
        .upgrade_with_elevation(fixture.plan("2.0.0", true), UpgradeStrategy::SideBySide)
        .await
        .expect("upgrade suspends")
    {
        UpgradeElevationOutcome::AwaitingElevation(handoff) => handoff,
        _ => panic!("expected an elevation handoff"),
    };

    // Simulate another task retiring the old version while elevation is pending.
    fixture
        .store
        .mark_removed(&previous_id)
        .await
        .expect("mark previous removed");

    let actions = handoff.envelope().plan.actions.len();
    let outcome = fixture
        .session
        .resume_upgrade_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: actions,
            },
        )
        .await
        .expect("upgrade resumes");

    match outcome {
        UpgradeElevationOutcome::Done(upgrade) => {
            assert_eq!(upgrade.outcome.installed, vec!["app".to_owned()]);
            let previous = upgrade.previous.expect("previous version");
            assert!(
                !previous.removed,
                "an already retired receipt must not be retired again"
            );
            assert!(
                previous.error.is_some(),
                "the caller must learn that the previous version was not retired"
            );
        }
        _ => panic!("expected a completed upgrade"),
    }
}

#[tokio::test]
async fn vendor_managed_upgrade_retires_the_receipt_without_uninstalling() {
    let fixture = Fixture::new();
    let previous_id = fixture.install("1.0.0").await;

    let handoff = match fixture
        .session
        .upgrade_with_elevation(fixture.plan("2.0.0", true), UpgradeStrategy::VendorManaged)
        .await
        .expect("upgrade suspends")
    {
        UpgradeElevationOutcome::AwaitingElevation(handoff) => handoff,
        _ => panic!("expected an elevation handoff"),
    };

    let actions = handoff.envelope().plan.actions.len();
    let outcome = fixture
        .session
        .resume_upgrade_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: actions,
            },
        )
        .await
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

#[tokio::test]
async fn upgrade_with_elevation_still_rejects_a_downgrade() {
    let fixture = Fixture::new();
    fixture.install("1.0.0").await;

    let error = fixture
        .session
        .upgrade_with_elevation(fixture.plan("0.9.0", false), UpgradeStrategy::SideBySide)
        .await
        .expect_err("downgrades are rejected");

    assert!(
        matches!(error, Error::DowngradeDenied { .. }),
        "expected DowngradeDenied, got {error:?}"
    );
}

#[tokio::test]
async fn cancelling_while_waiting_for_elevation_stops_the_resume() {
    let token = CancellationToken::new();
    let fixture = Fixture::with_cancel(token.clone());
    fixture.install("1.0.0").await;

    let handoff = match fixture
        .session
        .upgrade_with_elevation(fixture.plan("2.0.0", true), UpgradeStrategy::SideBySide)
        .await
        .expect("upgrade suspends")
    {
        UpgradeElevationOutcome::AwaitingElevation(handoff) => handoff,
        _ => panic!("expected an elevation handoff"),
    };

    token.cancel();
    let actions = handoff.envelope().plan.actions.len();
    let error = fixture
        .session
        .resume_upgrade_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: actions,
            },
        )
        .await
        .expect_err("a cancelled job must not finish");

    assert!(
        matches!(error, Error::Cancelled),
        "expected Cancelled, got {error:?}"
    );
}
