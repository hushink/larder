use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer,
    Manifest, Session,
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

struct DropProbe(Arc<AtomicBool>);

impl Drop for DropProbe {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Never finishes, and reports when the fetch future is dropped.
struct DropProbeFetcher {
    dropped: Arc<AtomicBool>,
}

#[async_trait]
impl Fetcher for DropProbeFetcher {
    async fn fetch(&self, _request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        let _probe = DropProbe(self.dropped.clone());
        std::future::pending::<Result<FetchedArtifact, Error>>().await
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
async fn dropping_install_many_aborts_in_flight_jobs() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let dropped = Arc::new(AtomicBool::new(false));

    let session = Session::builder()
        .fetcher(Arc::new(DropProbeFetcher {
            dropped: dropped.clone(),
        }))
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let timed_out =
        tokio::time::timeout(Duration::from_millis(100), session.install_many(vec![plan])).await;
    assert!(timed_out.is_err(), "the fetch never finishes");

    tokio::time::timeout(Duration::from_secs(2), async {
        while !dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("dropping install_many must abort in-flight jobs");
}
