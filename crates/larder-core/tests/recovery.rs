use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer,
    JsonReceiptStore, Manifest, ReceiptStore, Session,
};

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip", install_to = "app" }
"#;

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

#[tokio::test]
async fn failed_install_leaves_journal_and_blocks_next_install() {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let install_root = tempfile::tempdir().expect("install root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"wrong bytes".to_vec(),
        }))
        .installer(Arc::new(NoopInstaller))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let error = session
        .install(plan)
        .await
        .expect_err("hash mismatch must fail");
    assert!(
        matches!(error, Error::VerifyMismatch { .. }),
        "unexpected error: {error}"
    );

    let journals = store.orphan_journals().await.expect("journals");
    assert_eq!(journals.len(), 1, "failed install must leave a journal");
    let install_id = journals[0].install_id.clone();

    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());
    let error = session
        .install(plan)
        .await
        .expect_err("orphan journal must block new installs");
    let Error::RecoveryRequired { install_ids } = error else {
        panic!("expected RecoveryRequired, got: {error}");
    };
    assert_eq!(install_ids.len(), 1);
    assert_eq!(install_ids[0], install_id);

    session
        .abandon_recovery(&install_id)
        .await
        .expect("abandon recovery");
    assert!(
        store.orphan_journals().await.expect("journals").is_empty(),
        "abandon must clear the journal"
    );
}

#[tokio::test]
async fn successful_install_clears_journal() {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let install_root = tempfile::tempdir().expect("install root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(NoopInstaller))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    assert!(
        store.orphan_journals().await.expect("journals").is_empty(),
        "successful install must clear its journal"
    );
    store.load(&receipt_id).await.expect("receipt exists");
}

#[tokio::test]
async fn corrupt_receipt_is_quarantined() {
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = JsonReceiptStore::new(receipt_dir.path());

    let install_dir = receipt_dir.path().join("install-1");
    std::fs::create_dir_all(&install_dir).expect("install dir");
    let receipt_path = install_dir.join("receipt.json");
    std::fs::write(&receipt_path, b"not json").expect("write corrupt receipt");

    let error = store.load("install-1").await.expect_err("corrupt receipt");

    assert!(
        matches!(error, Error::ReceiptCorrupt { .. }),
        "unexpected error: {error}"
    );
    assert!(!receipt_path.exists(), "corrupt receipt must be moved");

    let quarantined: Vec<_> = std::fs::read_dir(&install_dir)
        .expect("read install dir")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().starts_with("receipt.json.corrupt"))
                .unwrap_or(false)
        })
        .collect();

    assert_eq!(quarantined.len(), 1, "exactly one quarantine file");
    assert_eq!(
        std::fs::read(&quarantined[0]).expect("read quarantine"),
        b"not json",
        "quarantined bytes must be preserved"
    );
}
