use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, InstallCtx, InstalledArtifact, Installer, LocalFetcher, Manifest, Session,
};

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

fn manifest_for(url: &url::Url) -> String {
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
source = {{ url = "{url}" }}
verify = {{ sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }}
installer = {{ kind = "archive.zip" }}
"#
    )
}

#[tokio::test]
async fn local_fetcher_installs_from_a_file_url() {
    let source_dir = tempfile::tempdir().expect("source dir");
    let source = source_dir.path().join("app.bin");
    std::fs::write(&source, b"hello").expect("source file");
    let url = url::Url::from_file_path(&source).expect("file url");

    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(LocalFetcher))
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path())
        .allow_insecure_transport(true)
        .build()
        .expect("session");

    let plan = Manifest::from_toml(&manifest_for(&url))
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let outcome = session.install(plan).await.expect("install succeeds");

    assert_eq!(outcome.installed, ["app"]);
}

#[tokio::test]
async fn file_sources_require_the_insecure_transport_opt_in() {
    let source_dir = tempfile::tempdir().expect("source dir");
    let source = source_dir.path().join("app.bin");
    std::fs::write(&source, b"hello").expect("source file");
    let url = url::Url::from_file_path(&source).expect("file url");

    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(LocalFetcher))
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(&manifest_for(&url))
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let error = session
        .install(plan)
        .await
        .expect_err("file sources must be rejected by default");

    assert!(
        matches!(error, Error::Source(_)),
        "expected Error::Source, got {error:?}"
    );
}
