use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer,
    Manifest, RootPolicy, Scope, Session,
};

const MANIFEST: &str = r#"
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
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

struct FixedUserRoot(PathBuf);

impl RootPolicy for FixedUserRoot {
    fn root_for(&self, scope: Scope) -> Option<PathBuf> {
        (scope == Scope::User).then(|| self.0.clone())
    }
}

#[test]
fn plan_scope_can_be_selected_at_runtime() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .with_scope(Scope::User);

    assert_eq!(plan.scope(), Scope::User);
    plan.validate()
        .expect("user scope validates without a private root");
}

#[tokio::test]
async fn with_scope_installs_under_the_selected_root_policy() {
    let user_root = tempfile::tempdir().expect("user root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(MarkerInstaller))
        .root_policy(Arc::new(FixedUserRoot(user_root.path().to_path_buf())))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .with_scope(Scope::User);

    let outcome = session.install(plan).await.expect("install succeeds");

    assert!(outcome.paths.install_root.starts_with(user_root.path()));
    assert!(
        user_root
            .path()
            .join("demo-app")
            .join("1.0.0")
            .join("marker.txt")
            .exists()
    );
}
