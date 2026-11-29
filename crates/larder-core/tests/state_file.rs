use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, Session,
};

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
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

struct MarkerInstaller;

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

struct Fixture {
    _base: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    base_root: PathBuf,
    install_root: PathBuf,
    receipt_id: String,
}

async fn installed() -> Fixture {
    let base = tempfile::tempdir().expect("base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(store)
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(base.path());
    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    Fixture {
        base_root: base.path().to_path_buf(),
        install_root: base.path().join("demo-app").join("1.0.0"),
        _base: base,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
        receipt_id,
    }
}

fn read_state(install_root: &Path) -> serde_json::Value {
    serde_json::from_slice(
        &std::fs::read(install_root.join("state.json")).expect("state.json readable"),
    )
    .expect("state.json parses")
}

#[tokio::test]
async fn install_writes_state_file() {
    let fixture = installed().await;
    let state = read_state(&fixture.install_root);

    assert_eq!(state["schema_version"], 1);
    assert_eq!(
        state["install_id"].as_str(),
        Some(fixture.receipt_id.as_str())
    );
    assert_eq!(state["software_id"].as_str(), Some("demo-app"));
    assert_eq!(state["software_version"].as_str(), Some("1.0.0"));
    assert_eq!(state["scope"].as_str(), Some("private"));
    assert_eq!(
        state["base_root"].as_str(),
        Some(fixture.base_root.to_str().expect("utf-8 base root"))
    );
}

#[tokio::test]
async fn uninstall_removes_the_layout_directory_when_empty() {
    let fixture = installed().await;

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(outcome.install_root_removed);
    assert!(!fixture.install_root.exists());
}

#[tokio::test]
async fn uninstall_keeps_the_layout_directory_when_files_remain() {
    let fixture = installed().await;
    let leftover = fixture.install_root.join("user-file.txt");
    std::fs::write(&leftover, b"keep").expect("leftover");

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(!outcome.install_root_removed);
    assert!(leftover.exists(), "unknown files must never be touched");
    assert!(
        fixture.install_root.join("state.json").exists(),
        "the layout marker must stay for a later cleanup"
    );
}

#[tokio::test]
async fn mismatched_state_file_blocks_layout_removal() {
    let fixture = installed().await;
    let state_path = fixture.install_root.join("state.json");
    let mut state = read_state(&fixture.install_root);
    state["install_id"] = serde_json::Value::String("someone-else".to_owned());
    std::fs::write(&state_path, serde_json::to_vec(&state).expect("encode")).expect("write state");

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(!outcome.install_root_removed);
    assert!(state_path.exists());
    assert!(fixture.install_root.exists());
}

#[tokio::test]
async fn corrupt_state_file_blocks_layout_removal() {
    let fixture = installed().await;
    let state_path = fixture.install_root.join("state.json");
    std::fs::write(&state_path, b"not a state file").expect("write corrupt state");

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(!outcome.install_root_removed);
    assert!(state_path.exists());
    assert!(fixture.install_root.exists());
}
