#![cfg(feature = "shims")]

use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, ReceiptStore, Session,
};

fn manifest_with(expose: &str) -> String {
    format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/app.zip" }}
verify = {{ sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }}
installer = {{ kind = "archive.zip" }}
expose = {expose}
"#
    )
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

struct MarkerInstaller;

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

#[test]
fn unsafe_expose_command_is_rejected() {
    let root = tempfile::tempdir().expect("root");
    let plan = Manifest::from_toml(&manifest_with(
        r#"[{ command = "../evil", path = "runtime/bin/demo" }]"#,
    ))
    .expect("manifest")
    .plan("demo-app")
    .expect("software")
    .private_root(root.path());

    let error = plan
        .validate()
        .expect_err("unsafe commands must be rejected");

    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}

#[test]
fn unsafe_expose_path_is_rejected() {
    let root = tempfile::tempdir().expect("root");
    let plan = Manifest::from_toml(&manifest_with(
        r#"[{ command = "demo-runtime", path = "../escape" }]"#,
    ))
    .expect("manifest")
    .plan("demo-app")
    .expect("software")
    .private_root(root.path());

    let error = plan
        .validate()
        .expect_err("escaping expose paths must be rejected");

    assert!(
        matches!(error, Error::UnsafeInstallPath { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn duplicate_expose_commands_are_rejected() {
    let root = tempfile::tempdir().expect("root");
    let plan = Manifest::from_toml(&manifest_with(
        r#"[
    { command = "demo-runtime", path = "runtime/bin/demo" },
    { command = "demo-runtime", path = "runtime/bin/other" },
]"#,
    ))
    .expect("manifest")
    .plan("demo-app")
    .expect("software")
    .private_root(root.path());

    let error = plan
        .validate()
        .expect_err("duplicate commands must be rejected");

    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}

#[tokio::test]
async fn install_creates_an_executable_shim_and_exposes_it_on_path() {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(&manifest_with(
        r#"[{ command = "demo-runtime", path = "runtime/bin/demo" }]"#,
    ))
    .expect("manifest")
    .plan("demo-app")
    .expect("software")
    .private_root(root.path());
    let outcome = session.install(plan).await.expect("install succeeds");

    let install_root = root.path().join("demo-app").join("1.0.0");
    let bin = install_root.join("bin");

    #[cfg(windows)]
    let shim = bin.join("demo-runtime.cmd");
    #[cfg(not(windows))]
    let shim = bin.join("demo-runtime");

    assert!(shim.exists(), "the shim must be created");
    let contents = std::fs::read_to_string(&shim).expect("read shim");
    assert!(
        contents.contains(&install_root.join("runtime/bin/demo").display().to_string()),
        "the shim must point at the exposed target: {contents}"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = std::fs::metadata(&shim)
            .expect("shim metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "the shim must be executable");
    }

    assert!(
        outcome.environment.path.contains(&bin),
        "the shim directory must be added to PATH: {:?}",
        outcome.environment.path
    );
    assert!(
        outcome.paths.files.contains(&shim),
        "the shim must be reported in installed paths"
    );

    let receipt = store
        .load(outcome.receipt_id.as_deref().expect("receipt id"))
        .await
        .expect("receipt loads");
    assert!(
        receipt
            .files
            .iter()
            .any(|file| file.path.starts_with("bin")),
        "the shim must be recorded in the receipt"
    );
    assert!(
        receipt.directories.iter().any(|dir| dir == "bin"),
        "the created bin directory must be recorded"
    );
}

#[tokio::test]
async fn uninstall_removes_the_shim_and_bin_directory() {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(&manifest_with(
        r#"[{ command = "demo-runtime", path = "runtime/bin/demo" }]"#,
    ))
    .expect("manifest")
    .plan("demo-app")
    .expect("software")
    .private_root(root.path());
    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let install_root = root.path().join("demo-app").join("1.0.0");
    let bin = install_root.join("bin");
    assert!(bin.exists());

    session
        .uninstall(&receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(!bin.exists(), "the bin directory must be removed");
    assert!(
        store.list().await.expect("list receipts").is_empty(),
        "the receipt must be retired"
    );
}
