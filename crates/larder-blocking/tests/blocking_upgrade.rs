use std::sync::Arc;

use async_trait::async_trait;
use larder::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, ReceiptStore, Session, UpgradeStrategy,
};
use larder_blocking::BlockingSession;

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

#[test]
fn blocking_session_upgrades_to_the_new_version() {
    let install_root = tempfile::tempdir().expect("install root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(VersionInstaller))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");
    let blocking = BlockingSession::new(session).expect("runtime");

    let old_receipt = blocking
        .install(
            manifest("1.0.0")
                .plan("demo-app")
                .expect("software")
                .private_root(install_root.path()),
        )
        .expect("install succeeds")
        .receipt_id
        .expect("receipt id");

    let outcome = blocking
        .upgrade(
            manifest("2.0.0")
                .plan("demo-app")
                .expect("software")
                .private_root(install_root.path()),
        )
        .expect("blocking upgrade succeeds");

    let previous = outcome.previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert!(previous.removed);
    assert!(!install_root.path().join("demo-app/1.0.0").exists());
    assert_eq!(
        std::fs::read_to_string(install_root.path().join("demo-app/2.0.0/version.txt"))
            .expect("installed version marker"),
        "2.0.0"
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let active = runtime.block_on(store.list()).expect("list receipts");
    assert_eq!(active.len(), 1);
}

#[test]
fn blocking_session_can_use_vendor_managed_upgrades() {
    let install_root = tempfile::tempdir().expect("install root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(VersionInstaller))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");
    let blocking = BlockingSession::new(session).expect("runtime");

    let old_receipt = blocking
        .install(
            manifest("1.0.0")
                .plan("demo-app")
                .expect("software")
                .private_root(install_root.path()),
        )
        .expect("install succeeds")
        .receipt_id
        .expect("receipt id");

    let outcome = blocking
        .upgrade_with(
            manifest("2.0.0")
                .plan("demo-app")
                .expect("software")
                .private_root(install_root.path()),
            UpgradeStrategy::VendorManaged,
        )
        .expect("vendor-managed upgrade succeeds");

    let previous = outcome.previous.expect("previous version");
    assert_eq!(previous.receipt_id, old_receipt);
    assert!(previous.removed);
    assert_eq!(
        std::fs::read_to_string(install_root.path().join("demo-app/1.0.0/version.txt"))
            .expect("old version marker"),
        "1.0.0",
        "vendor-managed upgrades leave old files alone"
    );
    assert_eq!(
        std::fs::read_to_string(install_root.path().join("demo-app/2.0.0/version.txt"))
            .expect("new version marker"),
        "2.0.0"
    );

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let active = runtime.block_on(store.list()).expect("list receipts");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].software_version, "2.0.0");
}
