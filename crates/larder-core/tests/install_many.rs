use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallPlan, InstalledArtifact,
    Installer, Manifest, Session,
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

[[software]]
id = "gamma"
name = "Gamma"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "gamma-main"
source = { url = "https://example.com/gamma.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }

[[software]]
id = "delta"
name = "Delta"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "delta-main"
source = { url = "https://example.com/delta.zip" }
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

struct PlainFetcher {
    bytes: Vec<u8>,
}

#[async_trait]
impl Fetcher for PlainFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        write_staged(request, &self.bytes)
    }
}

/// A fetcher that holds every download until the test releases the gate,
/// recording how many downloads overlap.
struct GatedFetcher {
    bytes: Vec<u8>,
    started: AtomicUsize,
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
    released: AtomicBool,
    change: Notify,
}

impl GatedFetcher {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            started: AtomicUsize::new(0),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            released: AtomicBool::new(false),
            change: Notify::new(),
        }
    }

    async fn wait_started(&self, count: usize) {
        loop {
            let notified = self.change.notified();
            if self.started.load(Ordering::SeqCst) >= count {
                return;
            }
            notified.await;
        }
    }

    async fn wait_until_released(&self) {
        loop {
            let notified = self.change.notified();
            if self.released.load(Ordering::SeqCst) {
                return;
            }
            notified.await;
        }
    }

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.change.notify_waiters();
    }
}

#[async_trait]
impl Fetcher for GatedFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(current, Ordering::SeqCst);
        self.started.fetch_add(1, Ordering::SeqCst);
        self.change.notify_waiters();

        self.wait_until_released().await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);

        write_staged(request, &self.bytes)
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

struct PanicOnAlpha;

#[async_trait]
impl Installer for PanicOnAlpha {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        if ctx.software.id == "alpha" {
            panic!("installer exploded");
        }
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

fn plan(manifest: &Manifest, software_id: &str, root: &Path) -> InstallPlan {
    manifest
        .plan(software_id)
        .expect("software exists")
        .private_root(root)
}

fn four_roots() -> Vec<tempfile::TempDir> {
    (0..4)
        .map(|_| tempfile::tempdir().expect("install root"))
        .collect()
}

#[tokio::test]
async fn install_many_installs_all_and_preserves_order() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let roots = four_roots();
    let plans: Vec<InstallPlan> = ["alpha", "beta", "gamma", "delta"]
        .iter()
        .zip(roots.iter())
        .map(|(software, root)| plan(&manifest, software, root.path()))
        .collect();

    let work_dir = tempfile::tempdir().expect("work dir");
    let session = Session::builder()
        .fetcher(Arc::new(PlainFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let results = session.install_many(plans).await;

    assert_eq!(results.len(), 4);
    let expected = ["alpha-main", "beta-main", "gamma-main", "delta-main"];
    for (result, artifact) in results.iter().zip(expected) {
        let outcome = result.as_ref().expect("install succeeds");
        assert_eq!(outcome.installed, vec![artifact.to_owned()]);
    }
}

#[tokio::test]
async fn concurrency_is_capped() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let roots = four_roots();
    let plans: Vec<InstallPlan> = ["alpha", "beta", "gamma", "delta"]
        .iter()
        .zip(roots.iter())
        .map(|(software, root)| plan(&manifest, software, root.path()))
        .collect();

    let fetcher = Arc::new(GatedFetcher::new(b"hello".to_vec()));
    let work_dir = tempfile::tempdir().expect("work dir");
    let session = Arc::new(
        Session::builder()
            .fetcher(fetcher.clone())
            .installer(Arc::new(NoopInstaller))
            .max_concurrency(2)
            .work_dir(work_dir.path())
            .build()
            .expect("session"),
    );

    let task = tokio::spawn({
        let session = session.clone();
        async move { session.install_many(plans).await }
    });

    tokio::time::timeout(Duration::from_secs(5), fetcher.wait_started(2))
        .await
        .expect("two jobs should start");
    assert_eq!(fetcher.in_flight.load(Ordering::SeqCst), 2);

    fetcher.release();
    let results = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("install_many completes")
        .expect("task joins");

    assert!(results.iter().all(|result| result.is_ok()));
    assert_eq!(fetcher.max_in_flight.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn same_root_installs_are_serialized() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let root = tempfile::tempdir().expect("install root");
    let plans = vec![
        plan(&manifest, "alpha", root.path()),
        plan(&manifest, "beta", root.path()),
    ];

    let fetcher = Arc::new(GatedFetcher::new(b"hello".to_vec()));
    let work_dir = tempfile::tempdir().expect("work dir");
    let session = Arc::new(
        Session::builder()
            .fetcher(fetcher.clone())
            .installer(Arc::new(NoopInstaller))
            .max_concurrency(4)
            .work_dir(work_dir.path())
            .build()
            .expect("session"),
    );

    let task = tokio::spawn({
        let session = session.clone();
        async move { session.install_many(plans).await }
    });

    tokio::time::timeout(Duration::from_secs(5), fetcher.wait_started(1))
        .await
        .expect("one job should start");
    let second = tokio::time::timeout(Duration::from_millis(200), fetcher.wait_started(2)).await;
    assert!(second.is_err(), "a second job must wait for the root lock");
    assert_eq!(fetcher.in_flight.load(Ordering::SeqCst), 1);

    fetcher.release();
    let results = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("install_many completes")
        .expect("task joins");

    assert!(results.iter().all(|result| result.is_ok()));
    assert_eq!(fetcher.max_in_flight.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn same_software_installs_are_serialized() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let first_root = tempfile::tempdir().expect("first root");
    let second_root = tempfile::tempdir().expect("second root");
    let plans = vec![
        plan(&manifest, "alpha", first_root.path()),
        plan(&manifest, "alpha", second_root.path()),
    ];

    let fetcher = Arc::new(GatedFetcher::new(b"hello".to_vec()));
    let work_dir = tempfile::tempdir().expect("work dir");
    let session = Arc::new(
        Session::builder()
            .fetcher(fetcher.clone())
            .installer(Arc::new(NoopInstaller))
            .max_concurrency(4)
            .work_dir(work_dir.path())
            .build()
            .expect("session"),
    );

    let task = tokio::spawn({
        let session = session.clone();
        async move { session.install_many(plans).await }
    });

    tokio::time::timeout(Duration::from_secs(5), fetcher.wait_started(1))
        .await
        .expect("one job should start");
    let second = tokio::time::timeout(Duration::from_millis(200), fetcher.wait_started(2)).await;
    assert!(
        second.is_err(),
        "a second job for the same software must wait"
    );
    assert_eq!(fetcher.in_flight.load(Ordering::SeqCst), 1);

    fetcher.release();
    let results = tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("install_many completes")
        .expect("task joins");

    assert!(results.iter().all(|result| result.is_ok()));
    assert_eq!(fetcher.max_in_flight.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn panicking_job_is_reported_and_others_complete() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let first_root = tempfile::tempdir().expect("first root");
    let second_root = tempfile::tempdir().expect("second root");
    let plans = vec![
        plan(&manifest, "alpha", first_root.path()),
        plan(&manifest, "beta", second_root.path()),
    ];

    let work_dir = tempfile::tempdir().expect("work dir");
    let session = Session::builder()
        .fetcher(Arc::new(PlainFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(PanicOnAlpha))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let results = session.install_many(plans).await;

    assert_eq!(results.len(), 2);
    match &results[0] {
        Err(Error::Internal(_)) => {}
        other => panic!("expected an internal error, got {other:?}"),
    }
    assert!(results[1].is_ok(), "the other job must still complete");
}
