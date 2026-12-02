use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer,
    JsonReceiptStore, Manifest, ReceiptStore, Session,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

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

/// Announces that a fetch started, then never finishes.
struct NeverFetcher {
    started: Arc<Notify>,
}

#[async_trait]
impl Fetcher for NeverFetcher {
    async fn fetch(&self, _request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        self.started.notify_one();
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
        let _ = ctx.install_root;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

#[tokio::test]
async fn cancelling_an_in_flight_fetch_returns_cancelled_and_keeps_the_journal() {
    let work = tempfile::tempdir().expect("work dir");
    let install_root = tempfile::tempdir().expect("install root");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));
    let started = Arc::new(Notify::new());
    let cancel = CancellationToken::new();

    let session = Session::builder()
        .fetcher(Arc::new(NeverFetcher {
            started: started.clone(),
        }))
        .installer(Arc::new(NoopInstaller))
        .receipt_store(store.clone())
        .work_dir(work.path())
        .cancel_token(cancel.clone())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let task = tokio::spawn(async move { session.install(plan).await });

    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("the fetch must start before the test cancels it");
    cancel.cancel();

    let joined = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("cancellation must interrupt an in-flight fetch")
        .expect("the install task must not panic");

    assert!(
        matches!(joined, Err(Error::Cancelled)),
        "install must report Error::Cancelled, got {joined:?}"
    );

    let journals = store.orphan_journals().await.expect("journals");
    assert_eq!(
        journals.len(),
        1,
        "a cancelled job must keep its journal for recovery"
    );
    assert_eq!(journals[0].software_id, "demo-app");
    assert!(
        journals[0].completed.is_empty(),
        "nothing was installed before the cancel"
    );
    assert_eq!(
        journals[0].install_root.as_deref(),
        Some(install_root.path().join("demo-app").join("1.0.0").as_path())
    );
    let _ = Path::new("");
}
