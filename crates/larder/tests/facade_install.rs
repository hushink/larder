use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use larder::{
    ArchiveZipInstaller, Error, FetchRequest, FetchedArtifact, Fetcher, JsonReceiptStore, Manifest,
    ReceiptStore, Session,
};
use sha2::{Digest, Sha256};

struct MemoryFetcher {
    bytes: Vec<u8>,
}

#[async_trait]
impl Fetcher for MemoryFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.zip", request.artifact.id));
        std::fs::write(&path, &self.bytes)?;
        Ok(FetchedArtifact {
            path,
            size: self.bytes.len() as u64,
        })
    }
}

fn build_zip() -> Vec<u8> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("hello.txt", options).expect("start file");
        writer.write_all(b"hello").expect("write file");
        writer.finish().expect("finish zip");
    }
    buffer.into_inner()
}

#[tokio::test]
async fn facade_installs_archive_and_writes_receipt() {
    let zip_bytes = build_zip();
    let digest = Sha256::digest(&zip_bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();

    let manifest_toml = format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/app.zip" }}
verify = {{ sha256 = "{digest}" }}
installer = {{ kind = "archive.zip", install_to = "app" }}
"#
    );

    let install_root = tempfile::tempdir().expect("install root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(MemoryFetcher { bytes: zip_bytes }))
        .installer(Arc::new(ArchiveZipInstaller::new()))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let manifest = Manifest::from_toml(&manifest_toml).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let outcome = session.install(plan).await.expect("install succeeds");

    assert_eq!(
        std::fs::read(install_root.path().join("demo-app/1.0.0/app/hello.txt"))
            .expect("read extracted file"),
        b"hello"
    );

    let receipt_id = outcome.receipt_id.expect("receipt id");
    let receipt = store.load(&receipt_id).await.expect("load receipt");
    assert!(
        receipt
            .files
            .iter()
            .any(|file| file.path == Path::new("app").join("hello.txt")),
        "receipt must record the extracted file"
    );
}
