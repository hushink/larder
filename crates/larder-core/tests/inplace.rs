use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, ReceiptStore, Session, UpgradeStrategy,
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

struct VersionedInstaller {
    fail_v2: bool,
}

#[async_trait]
impl Installer for VersionedInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        let version = ctx.software.version.to_string();
        if self.fail_v2 && version == "2.0.0" {
            return Err(Error::Installer("v2 install failed".to_owned()));
        }

        std::fs::create_dir_all(ctx.install_root)?;
        let shared = ctx.install_root.join("shared.txt");
        std::fs::write(&shared, b"shared")?;
        let mut files = vec![InstalledFile { path: shared }];

        if version == "1.0.0" {
            let old_only = ctx.install_root.join("old-only.txt");
            std::fs::write(&old_only, b"old")?;
            files.push(InstalledFile { path: old_only });
        }

        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files,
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
    base_root: std::path::PathBuf,
    old_receipt: String,
}

async fn installed(fail_v2: bool) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(VersionedInstaller { fail_v2 }))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest("1.0.0")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());
    let outcome = session.install(plan).await.expect("install succeeds");

    Fixture {
        base_root: root.path().to_path_buf(),
        _root: root,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
        store,
        old_receipt: outcome.receipt_id.expect("receipt id"),
    }
}

impl Fixture {
    fn plan(&self, version: &str) -> larder_core::InstallPlan {
        manifest(version)
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }

    fn old_root(&self) -> std::path::PathBuf {
        self.base_root.join("demo-app").join("1.0.0")
    }
}

#[tokio::test]
async fn in_place_upgrade_reuses_the_directory_and_cleans_old_files() {
    let fixture = installed(false).await;

    let outcome = fixture
        .session
        .upgrade_with(fixture.plan("2.0.0"), UpgradeStrategy::InPlace)
        .await
        .expect("in-place upgrade succeeds");

    let previous = outcome.previous.expect("previous version");
    assert!(previous.removed);
    assert!(previous.error.is_none());

    assert!(
        fixture.old_root().join("shared.txt").exists(),
        "the new version must overwrite the old directory"
    );
    assert!(
        !fixture.old_root().join("old-only.txt").exists(),
        "orphaned matching old files must be cleaned up"
    );
    assert!(
        !fixture.base_root.join("demo-app").join("2.0.0").exists(),
        "in-place upgrades must not create a versioned directory"
    );

    let new_receipt = fixture
        .store
        .load(outcome.outcome.receipt_id.as_deref().expect("new receipt"))
        .await
        .expect("new receipt loads");
    assert_eq!(new_receipt.software_version, "2.0.0");
    assert_eq!(new_receipt.install_root, fixture.old_root());

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].software_version, "2.0.0");
}

#[tokio::test]
async fn in_place_cleanup_keeps_modified_old_files() {
    let fixture = installed(false).await;
    let modified = fixture.old_root().join("old-only.txt");
    std::fs::write(&modified, b"user changed this").expect("modify old file");

    fixture
        .session
        .upgrade_with(fixture.plan("2.0.0"), UpgradeStrategy::InPlace)
        .await
        .expect("in-place upgrade succeeds");

    assert!(
        modified.exists(),
        "modified old files must be kept by the hash check"
    );
}

#[tokio::test]
async fn in_place_failure_keeps_the_old_receipt() {
    let fixture = installed(true).await;

    let error = fixture
        .session
        .upgrade_with(fixture.plan("2.0.0"), UpgradeStrategy::InPlace)
        .await
        .expect_err("failed install must fail the upgrade");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
    assert!(fixture.old_root().join("shared.txt").exists());

    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].install_id, fixture.old_receipt);
    assert_eq!(active[0].software_version, "1.0.0");
}
