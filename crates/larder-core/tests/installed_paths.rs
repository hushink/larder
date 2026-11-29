use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, Manifest, Session,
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

struct TwoFileInstaller;

#[async_trait]
impl Installer for TwoFileInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        std::fs::create_dir_all(ctx.install_root)?;
        let first = ctx.install_root.join("first.txt");
        let second = ctx.install_root.join("second.txt");
        std::fs::write(&first, b"one")?;
        std::fs::write(&second, b"two")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![
                InstalledFile { path: first },
                InstalledFile { path: second },
            ],
            directories: Vec::new(),
        })
    }
}

#[tokio::test]
async fn outcome_reports_the_absolute_installed_paths() {
    let root = tempfile::tempdir().expect("root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(TwoFileInstaller))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(TEMPLATE)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());
    let outcome = session.install(plan).await.expect("install succeeds");

    let install_root = root.path().join("demo-app").join("1.0.0");
    assert_eq!(outcome.paths.install_root, install_root);
    assert_eq!(
        outcome.paths.files,
        [
            install_root.join("first.txt"),
            install_root.join("second.txt"),
        ]
    );
}
