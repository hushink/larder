use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, Error, FetchRequest, FetchedArtifact,
    Fetcher, InstallCtx, InstalledArtifact, InstalledFile, Installer, JsonReceiptStore, Manifest,
    ReceiptStore, Session,
};

const MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "first"
source = { url = "https://example.com/first.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }

[[software.artifacts]]
id = "second"
depends_on = ["first"]
source = { url = "https://example.com/second.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const VENDOR_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "msi"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }

[[software.artifacts]]
id = "second"
depends_on = ["msi"]
source = { url = "https://example.com/second.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

struct AllowAll;

#[async_trait]
impl ApprovalBroker for AllowAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approve
    }
}

struct MsiInstaller;

#[async_trait]
impl Installer for MsiInstaller {
    fn kind(&self) -> &'static str {
        "windows.msi"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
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

/// Installs `first` and fails `second`.
struct FailingSecondInstaller;

#[async_trait]
impl Installer for FailingSecondInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        if ctx.artifact.id == "second" {
            return Err(Error::Installer("second artifact exploded".to_owned()));
        }

        let directory = ctx.install_root.join(&ctx.artifact.id);
        std::fs::create_dir_all(&directory)?;
        let marker = directory.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: vec![directory],
        })
    }
}

struct Fixture {
    _work: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    install_root: tempfile::TempDir,
    store: Arc<JsonReceiptStore>,
    session: Session,
}

fn fixture(auto_rollback: bool) -> Fixture {
    let work = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let install_root = tempfile::tempdir().expect("install root");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));

    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(FailingSecondInstaller))
        .receipt_store(store.clone())
        .work_dir(work.path());
    if auto_rollback {
        builder = builder.auto_rollback(true);
    }

    Fixture {
        _work: work,
        _receipts: receipts,
        install_root,
        store,
        session: builder.build().expect("session"),
    }
}

fn plan(fixture: &Fixture) -> larder_core::InstallPlan {
    Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(fixture.install_root.path())
}

#[tokio::test]
async fn auto_rollback_removes_files_and_the_journal_after_an_install_failure() {
    let fixture = fixture(true);

    let error = fixture
        .session
        .install(plan(&fixture))
        .await
        .expect_err("the second artifact fails");
    assert!(matches!(error, Error::Installer(_)));

    let install_root = fixture.install_root.path().join("demo-app").join("1.0.0");
    assert!(
        !install_root.join("first").join("marker.txt").exists(),
        "the first artifact's files must be removed"
    );
    assert!(
        fixture
            .store
            .orphan_journals()
            .await
            .expect("journals")
            .is_empty(),
        "the journal must be cleared after a successful rollback"
    );
}

#[tokio::test]
async fn auto_rollback_never_touches_a_vendor_install() {
    let work = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let install_root = tempfile::tempdir().expect("install root");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(MsiInstaller))
        .installer(Arc::new(FailingSecondInstaller))
        .approval_broker(Arc::new(AllowAll))
        .receipt_store(store.clone())
        .work_dir(work.path())
        .auto_rollback(true)
        .build()
        .expect("session");

    let plan = Manifest::from_toml(VENDOR_MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    session
        .install(plan)
        .await
        .expect_err("the second artifact fails");

    assert_eq!(
        store.orphan_journals().await.expect("journals").len(),
        1,
        "a vendor install must keep its journal for manual recovery"
    );
}

#[tokio::test]
async fn the_default_keeps_files_and_the_journal_for_manual_recovery() {
    let fixture = fixture(false);

    let error = fixture
        .session
        .install(plan(&fixture))
        .await
        .expect_err("the second artifact fails");
    assert!(matches!(error, Error::Installer(_)));

    let install_root = fixture.install_root.path().join("demo-app").join("1.0.0");
    assert!(
        install_root.join("first").join("marker.txt").exists(),
        "without auto rollback the first artifact stays installed"
    );
    assert_eq!(
        fixture
            .store
            .orphan_journals()
            .await
            .expect("journals")
            .len(),
        1,
        "the journal must remain for resume/rollback/abandon"
    );
}
