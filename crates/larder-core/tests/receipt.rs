use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, ReceiptStore, Scope, Session,
};

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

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

struct FileInstaller;

#[async_trait]
impl Installer for FileInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        let app_dir = ctx.install_root.join("app");
        std::fs::create_dir_all(&app_dir)?;

        let hello = app_dir.join("hello.txt");
        let abc = app_dir.join("abc.txt");
        std::fs::write(&hello, b"hello")?;
        std::fs::write(&abc, b"abc")?;

        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: hello }, InstalledFile { path: abc }],
            directories: vec![app_dir],
        })
    }
}

#[tokio::test]
async fn install_writes_receipt_with_hashes() {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");

    let install_root = tempfile::tempdir().expect("install root");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let work_dir = tempfile::tempdir().expect("work dir");
    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(FileInstaller))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let receipt = store.load(&receipt_id).await.expect("receipt loads");

    assert_eq!(receipt.schema_version, 1);
    assert_eq!(receipt.install_id, receipt_id);
    assert_eq!(receipt.software_id, "demo-app");
    assert_eq!(receipt.software_version, "1.0.0");
    assert_eq!(receipt.scope, Scope::Private);
    assert_eq!(
        receipt.install_root,
        install_root.path().join("demo-app").join("1.0.0")
    );
    assert_eq!(receipt.files.len(), 2);

    let hello = receipt
        .files
        .iter()
        .find(|file| file.path == Path::new("app").join("hello.txt"))
        .expect("hello file recorded");
    assert_eq!(hello.sha256, HELLO_SHA256);
    assert_eq!(hello.size, 5);

    let abc = receipt
        .files
        .iter()
        .find(|file| file.path == Path::new("app").join("abc.txt"))
        .expect("abc file recorded");
    assert_eq!(abc.sha256, ABC_SHA256);
    assert_eq!(abc.size, 3);

    assert!(
        receipt
            .directories
            .contains(&Path::new("app").to_path_buf())
    );
}
