use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use larder_core::{
    CancellationToken, Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx,
    InstalledArtifact, Installer, JsonReceiptStore, Manifest, Session,
};
use tokio::sync::Notify;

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

fn write_staged(request: FetchRequest<'_>, bytes: &[u8]) -> Result<FetchedArtifact, Error> {
    std::fs::create_dir_all(request.destination_dir)?;
    let path = request
        .destination_dir
        .join(format!("{}.bin", request.artifact.id));
    std::fs::write(&path, bytes)?;
    Ok(FetchedArtifact {
        path,
        size: bytes.len() as u64,
    })
}

struct PlainFetcher;

#[async_trait]
impl Fetcher for PlainFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        write_staged(request, b"hello")
    }
}

/// Blocks on alpha-main so the test can cancel just that job.
struct BlockingAlphaFetcher {
    started: Arc<Notify>,
}

#[async_trait]
impl Fetcher for BlockingAlphaFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        if request.artifact.id == "alpha-main" {
            self.started.notify_one();
            std::future::pending::<Result<FetchedArtifact, Error>>().await
        } else {
            write_staged(request, b"hello")
        }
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
async fn start_returns_a_handle_whose_id_matches_the_receipt() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");

    let session = Session::builder()
        .fetcher(Arc::new(PlainFetcher))
        .installer(Arc::new(NoopInstaller))
        .receipt_store(Arc::new(JsonReceiptStore::new(receipts.path())))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("alpha")
        .expect("alpha")
        .private_root(install_root.path());

    let handle = session.start(plan);
    let id = handle.id().as_str().to_owned();
    assert!(!id.is_empty(), "the job id must not be empty");

    let outcome = handle.wait().await.expect("job succeeds");

    assert_eq!(outcome.installed, ["alpha-main"]);
    assert_eq!(
        outcome.receipt_id.as_deref(),
        Some(id.as_str()),
        "the handle id must be the engine install id"
    );
}

#[tokio::test]
async fn cancelling_one_handle_does_not_cancel_another_job() {
    let alpha_root = tempfile::tempdir().expect("alpha root");
    let beta_root = tempfile::tempdir().expect("beta root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let started = Arc::new(Notify::new());

    let session = Session::builder()
        .fetcher(Arc::new(BlockingAlphaFetcher {
            started: started.clone(),
        }))
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let alpha = session.start(
        manifest
            .plan("alpha")
            .expect("alpha")
            .private_root(alpha_root.path()),
    );
    let beta = session.start(
        manifest
            .plan("beta")
            .expect("beta")
            .private_root(beta_root.path()),
    );

    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("the alpha fetch must start");

    alpha.cancel();

    let beta_outcome = tokio::time::timeout(Duration::from_secs(2), beta.wait())
        .await
        .expect("beta must finish without waiting for alpha")
        .expect("beta succeeds");
    assert_eq!(beta_outcome.installed, ["beta-main"]);

    let alpha_result = tokio::time::timeout(Duration::from_secs(2), alpha.wait())
        .await
        .expect("the cancelled job must return");
    assert!(
        matches!(alpha_result, Err(Error::Cancelled)),
        "alpha must be cancelled, got {alpha_result:?}"
    );
}

#[tokio::test]
async fn cancelling_the_session_stops_started_jobs() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let started = Arc::new(Notify::new());
    let cancel = CancellationToken::new();

    let session = Session::builder()
        .fetcher(Arc::new(BlockingAlphaFetcher {
            started: started.clone(),
        }))
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path())
        .cancel_token(cancel.clone())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("alpha")
        .expect("alpha")
        .private_root(install_root.path());

    let handle = session.start(plan);
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("the fetch must start");

    cancel.cancel();

    let result = tokio::time::timeout(Duration::from_secs(2), handle.wait())
        .await
        .expect("a session cancel must reach child jobs");
    assert!(
        matches!(result, Err(Error::Cancelled)),
        "the job must be cancelled, got {result:?}"
    );
}
