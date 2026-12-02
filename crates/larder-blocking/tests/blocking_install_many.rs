use std::sync::Arc;

use async_trait::async_trait;
use larder::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer,
    Manifest, Session,
};
use larder_blocking::BlockingSession;

const MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "alpha"
name = "Alpha"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "alpha-main"
source = { url = "https://example.com/alpha.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }

[[software]]
id = "beta"
name = "Beta"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "beta-main"
source = { url = "https://example.com/beta.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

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

#[test]
fn blocking_session_runs_install_many() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path())
        .build()
        .expect("session");
    let blocking = BlockingSession::new(session).expect("runtime");

    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plans = vec![
        manifest
            .plan("alpha")
            .expect("alpha")
            .private_root(install_root.path()),
        manifest
            .plan("beta")
            .expect("beta")
            .private_root(install_root.path()),
    ];

    let results = blocking.install_many(plans);

    assert_eq!(results.len(), 2);
    assert!(
        results.iter().all(Result::is_ok),
        "install_many must run every plan"
    );
}
