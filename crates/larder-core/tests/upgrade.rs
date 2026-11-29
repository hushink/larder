use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallPlan, InstalledArtifact,
    InstalledFile, Installer, JsonReceiptStore, Manifest, RECEIPT_SCHEMA_VERSION, Receipt,
    ReceiptStore, Scope, Session, UpgradeStrategy,
};

fn manifest(version: &str) -> Manifest {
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
installer = {{ kind = "archive.zip" }}
"#
    );
    Manifest::from_toml(&text).expect("manifest")
}

struct CountingFetcher {
    bytes: Vec<u8>,
    calls: AtomicUsize,
}

impl CountingFetcher {
    fn new(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.to_vec(),
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Fetcher for CountingFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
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

struct VersionInstaller;

#[async_trait]
impl Installer for VersionInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        let marker = ctx.install_root.join("version.txt");
        std::fs::write(&marker, ctx.software.version.to_string())?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    store: Arc<JsonReceiptStore>,
    fetcher: Arc<CountingFetcher>,
    base_root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::build(false)
    }

    fn allowing_downgrade() -> Self {
        Self::build(true)
    }

    fn build(allow_downgrade: bool) -> Self {
        let root = tempfile::tempdir().expect("root");
        let receipt_dir = tempfile::tempdir().expect("receipt dir");
        let work_dir = tempfile::tempdir().expect("work dir");
        let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
        let fetcher = Arc::new(CountingFetcher::new(b"hello"));
        let session = Session::builder()
            .fetcher(fetcher.clone())
            .installer(Arc::new(VersionInstaller))
            .receipt_store(store.clone())
            .work_dir(work_dir.path())
            .allow_downgrade(allow_downgrade)
            .build()
            .expect("session");

        Self {
            base_root: root.path().to_path_buf(),
            _root: root,
            _receipt_dir: receipt_dir,
            _work_dir: work_dir,
            session,
            store,
            fetcher,
        }
    }

    fn plan(&self, version: &str) -> InstallPlan {
        manifest(version)
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }

    fn install_root(&self, version: &str) -> PathBuf {
        self.base_root.join("demo-app").join(version)
    }

    async fn install(&self, version: &str) -> String {
        self.session
            .install(self.plan(version))
            .await
            .expect("install succeeds")
            .receipt_id
            .expect("receipt id")
    }

    fn installed_version(&self, version: &str) -> String {
        std::fs::read_to_string(self.install_root(version).join("version.txt"))
            .expect("installed version marker")
    }
}

#[tokio::test]
async fn vendor_managed_upgrade_retires_the_old_receipt_but_keeps_files() {
    let fixture = Fixture::new();
    let old_receipt = fixture.install("1.0.0").await;

    let outcome = fixture
        .session
        .upgrade_with(fixture.plan("2.0.0"), UpgradeStrategy::VendorManaged)
        .await
        .expect("vendor-managed upgrade succeeds");

    assert_eq!(fixture.installed_version("2.0.0"), "2.0.0");
    assert_eq!(
        fixture.installed_version("1.0.0"),
        "1.0.0",
        "vendor-managed upgrades leave old files to the vendor"
    );
    assert_eq!(fixture.fetcher.calls(), 2);

    let previous = outcome.previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert_eq!(previous.version, "1.0.0");
    assert!(previous.removed, "the old receipt must be retired");
    assert!(previous.error.is_none());

    fixture
        .store
        .load(&old_receipt)
        .await
        .expect("retired receipts stay readable");

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1, "only the new version may stay active");
    assert_eq!(active[0].software_version, "2.0.0");
}

#[tokio::test]
async fn in_place_upgrade_without_a_previous_version_installs_normally() {
    let fixture = Fixture::new();

    let outcome = fixture
        .session
        .upgrade_with(fixture.plan("2.0.0"), UpgradeStrategy::InPlace)
        .await
        .expect("a fresh in-place upgrade behaves like an install");

    assert!(outcome.previous.is_none());
    assert_eq!(fixture.installed_version("2.0.0"), "2.0.0");

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].software_version, "2.0.0");
}

#[tokio::test]
async fn install_refuses_while_another_version_is_active() {
    let fixture = Fixture::new();
    let active_receipt = fixture.install("1.0.0").await;

    let error = fixture
        .session
        .install(fixture.plan("2.0.0"))
        .await
        .expect_err("a second active version must be refused");

    assert!(
        matches!(error, Error::AlreadyInstalled { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.fetcher.calls(), 1, "nothing may be fetched");
    assert!(
        !fixture.install_root("2.0.0").exists(),
        "the refused version must not be staged"
    );
    assert_eq!(fixture.installed_version("1.0.0"), "1.0.0");

    let error = fixture
        .session
        .install(fixture.plan("1.0.0"))
        .await
        .expect_err("reinstalling the active version must be refused");
    assert!(
        matches!(error, Error::AlreadyInstalled { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.fetcher.calls(), 1);

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].install_id, active_receipt);
}

#[tokio::test]
async fn upgrade_refuses_a_downgrade_by_default() {
    let fixture = Fixture::new();
    let active_receipt = fixture.install("2.0.0").await;

    let error = fixture
        .session
        .upgrade(fixture.plan("1.0.0"))
        .await
        .expect_err("downgrades must be refused by default");

    match error {
        Error::DowngradeDenied {
            current, requested, ..
        } => {
            assert_eq!(current, "2.0.0");
            assert_eq!(requested, "1.0.0");
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(fixture.fetcher.calls(), 1, "nothing may be fetched");
    assert!(
        !fixture.install_root("1.0.0").exists(),
        "the refused version must not be staged"
    );
    assert_eq!(fixture.installed_version("2.0.0"), "2.0.0");

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].install_id, active_receipt);
}

#[tokio::test]
async fn upgrade_can_install_a_downgrade_when_enabled() {
    let fixture = Fixture::allowing_downgrade();
    let old_receipt = fixture.install("2.0.0").await;

    let outcome = fixture
        .session
        .upgrade(fixture.plan("1.0.0"))
        .await
        .expect("downgrades are allowed");

    assert_eq!(fixture.installed_version("1.0.0"), "1.0.0");
    assert!(!fixture.install_root("2.0.0").exists());
    let previous = outcome.previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert_eq!(previous.version, "2.0.0");
    assert!(previous.removed);
    assert!(previous.error.is_none());

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].software_version, "1.0.0");
}

#[tokio::test]
async fn upgrade_installs_when_no_version_is_active() {
    let fixture = Fixture::new();

    let outcome = fixture
        .session
        .upgrade(fixture.plan("1.0.0"))
        .await
        .expect("upgrade behaves like an install");

    assert!(outcome.outcome.receipt_id.is_some());
    assert!(outcome.previous.is_none(), "there is no version to replace");
    assert_eq!(fixture.installed_version("1.0.0"), "1.0.0");

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1);
}

#[tokio::test]
async fn upgrade_survives_a_failed_old_version_removal() {
    let fixture = Fixture::new();
    let old_receipt = fixture.install("1.0.0").await;

    let receipt_path = fixture
        ._receipt_dir
        .path()
        .join(&old_receipt)
        .join("receipt.json");
    let mut receipt: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&receipt_path).expect("read old receipt"))
            .expect("parse old receipt");
    receipt["files"] = serde_json::json!([{
        "path": "../escape.txt",
        "size": 1,
        "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
    }]);
    std::fs::write(
        &receipt_path,
        serde_json::to_vec(&receipt).expect("encode receipt"),
    )
    .expect("write damaged receipt");

    let outcome = fixture
        .session
        .upgrade(fixture.plan("2.0.0"))
        .await
        .expect("the new version must install");

    assert_eq!(fixture.installed_version("2.0.0"), "2.0.0");
    assert_eq!(
        fixture.installed_version("1.0.0"),
        "1.0.0",
        "the old version must stay untouched"
    );

    let previous = outcome.previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert!(!previous.removed, "the old version could not be retired");
    match previous.error.expect("removal error") {
        Error::UnsafeReceiptPath { .. } => {}
        other => panic!("unexpected error: {other}"),
    }

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(
        active.len(),
        2,
        "a failed retirement must leave the old version active"
    );
}

#[tokio::test]
async fn upgrade_refuses_ambiguous_active_versions() {
    let fixture = Fixture::new();
    fixture.install("1.0.0").await;

    fixture
        .store
        .save(&Receipt {
            schema_version: RECEIPT_SCHEMA_VERSION,
            install_id: "manual-0.9.0".to_owned(),
            software_id: "demo-app".to_owned(),
            software_version: "0.9.0".to_owned(),
            scope: Scope::Private,
            install_root: fixture.install_root("0.9.0"),
            files: Vec::new(),
            directories: Vec::new(),
            uninstall: Vec::new(),
            installed_at_unix: 0,
        })
        .await
        .expect("save manual receipt");

    let error = fixture
        .session
        .upgrade(fixture.plan("2.0.0"))
        .await
        .expect_err("ambiguous active versions must be refused");

    assert!(
        matches!(error, Error::Unsupported(_)),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.fetcher.calls(), 1, "nothing may be fetched");
}

#[tokio::test]
async fn upgrade_installs_without_a_receipt_store() {
    let root = tempfile::tempdir().expect("root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let session = Session::builder()
        .fetcher(Arc::new(CountingFetcher::new(b"hello")))
        .installer(Arc::new(VersionInstaller))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest("1.0.0")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());
    let outcome = session.upgrade(plan).await.expect("upgrade succeeds");

    assert!(outcome.outcome.receipt_id.is_none());
    assert!(outcome.previous.is_none());
    assert_eq!(
        std::fs::read_to_string(root.path().join("demo-app/1.0.0/version.txt"))
            .expect("installed version marker"),
        "1.0.0"
    );
}

#[tokio::test]
async fn upgrade_installs_the_new_version_and_retires_the_old_one() {
    let fixture = Fixture::new();
    let old_receipt = fixture.install("1.0.0").await;

    let outcome = fixture
        .session
        .upgrade(fixture.plan("2.0.0"))
        .await
        .expect("upgrade succeeds");

    let new_receipt = outcome.outcome.receipt_id.clone().expect("new receipt id");
    assert_ne!(new_receipt, old_receipt);
    assert_eq!(fixture.installed_version("2.0.0"), "2.0.0");
    assert!(
        !fixture.install_root("1.0.0").exists(),
        "the old version must be removed"
    );
    assert_eq!(fixture.fetcher.calls(), 2);

    let previous = outcome.previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert_eq!(previous.version, "1.0.0");
    assert!(previous.removed, "the old version must be retired");
    assert!(previous.error.is_none());

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1, "only one version may stay active");
    assert_eq!(active[0].install_id, new_receipt);
    assert_eq!(active[0].software_version, "2.0.0");
}
