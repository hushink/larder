#![cfg(feature = "cache")]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use async_trait::async_trait;
use larder_core::{
    Artifact, CachingFetcher, Error, FetchRequest, FetchedArtifact, Fetcher, Manifest, ProgressSink,
};

const SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn manifest(size: Option<u64>) -> Manifest {
    let size_line = size
        .map(|size| format!(", size = {size}"))
        .unwrap_or_default();
    let text = format!(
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
verify = {{ sha256 = "{SHA256}"{size_line} }}
installer = {{ kind = "archive.zip" }}
"#
    );
    Manifest::from_toml(&text).expect("manifest")
}

#[derive(Default)]
struct CountingFetcher {
    calls: AtomicUsize,
}

impl CountingFetcher {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Fetcher for CountingFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request.destination_dir.join("hello.bin");
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact { path, size: 5 })
    }
}

#[derive(Default)]
struct RecordingProgress {
    bytes: AtomicU64,
    total: AtomicU64,
}

impl ProgressSink for RecordingProgress {
    fn report(&self, downloaded_bytes: u64, total_bytes: Option<u64>) {
        self.bytes.store(downloaded_bytes, Ordering::SeqCst);
        self.total
            .store(total_bytes.unwrap_or(u64::MAX), Ordering::SeqCst);
    }
}

async fn fetch_into(
    fetcher: &CachingFetcher,
    artifact: &Artifact,
    destination: &Path,
    progress: &dyn ProgressSink,
) -> Result<FetchedArtifact, Error> {
    std::fs::create_dir_all(destination)?;
    fetcher
        .fetch(FetchRequest {
            artifact,
            destination_dir: destination,
            progress,
        })
        .await
}

#[tokio::test]
async fn cache_hit_avoids_a_second_fetch() {
    let cache_dir = tempfile::tempdir().expect("cache dir");
    let inner = Arc::new(CountingFetcher::default());
    let fetcher = CachingFetcher::new(inner.clone(), cache_dir.path());
    let manifest = manifest(None);
    let artifact = &manifest.software[0].artifacts[0];
    let first_dir = tempfile::tempdir().expect("first dir");
    let second_dir = tempfile::tempdir().expect("second dir");
    let progress = RecordingProgress::default();

    let first = fetch_into(&fetcher, artifact, first_dir.path(), &progress)
        .await
        .expect("first fetch");
    assert_eq!(std::fs::read(&first.path).expect("first bytes"), b"hello");
    assert_eq!(first.size, 5);
    assert_eq!(inner.calls(), 1);
    assert_eq!(
        std::fs::read(cache_dir.path().join(SHA256)).expect("cache bytes"),
        b"hello"
    );

    let second = fetch_into(&fetcher, artifact, second_dir.path(), &progress)
        .await
        .expect("second fetch");
    assert_eq!(std::fs::read(&second.path).expect("second bytes"), b"hello");
    assert_eq!(second.size, 5);
    assert_eq!(inner.calls(), 1, "the second fetch must hit the cache");
    assert_eq!(progress.bytes.load(Ordering::SeqCst), 5);
    assert_eq!(progress.total.load(Ordering::SeqCst), 5);
}

#[tokio::test]
async fn a_corrupt_cache_entry_is_refetched_and_repaired() {
    let cache_dir = tempfile::tempdir().expect("cache dir");
    let inner = Arc::new(CountingFetcher::default());
    let fetcher = CachingFetcher::new(inner.clone(), cache_dir.path());
    let manifest = manifest(None);
    let artifact = &manifest.software[0].artifacts[0];
    let first_dir = tempfile::tempdir().expect("first dir");
    let second_dir = tempfile::tempdir().expect("second dir");
    let progress = RecordingProgress::default();

    fetch_into(&fetcher, artifact, first_dir.path(), &progress)
        .await
        .expect("first fetch");
    std::fs::write(cache_dir.path().join(SHA256), b"corrupt").expect("corrupt cache");

    let second = fetch_into(&fetcher, artifact, second_dir.path(), &progress)
        .await
        .expect("second fetch");

    assert_eq!(std::fs::read(&second.path).expect("second bytes"), b"hello");
    assert_eq!(inner.calls(), 2, "a corrupt cache entry must be refetched");
    assert_eq!(
        std::fs::read(cache_dir.path().join(SHA256)).expect("repaired cache"),
        b"hello"
    );
}

#[tokio::test]
async fn a_declared_size_mismatch_is_not_cached() {
    let cache_dir = tempfile::tempdir().expect("cache dir");
    let inner = Arc::new(CountingFetcher::default());
    let fetcher = CachingFetcher::new(inner.clone(), cache_dir.path());
    let manifest = manifest(Some(4));
    let artifact = &manifest.software[0].artifacts[0];
    let first_dir = tempfile::tempdir().expect("first dir");
    let second_dir = tempfile::tempdir().expect("second dir");
    let progress = RecordingProgress::default();

    let first = fetch_into(&fetcher, artifact, first_dir.path(), &progress)
        .await
        .expect("first fetch");
    assert_eq!(first.size, 5);
    assert_eq!(inner.calls(), 1);
    assert!(
        !cache_dir.path().join(SHA256).exists(),
        "data that fails the declared size must not be cached"
    );

    fetch_into(&fetcher, artifact, second_dir.path(), &progress)
        .await
        .expect("second fetch");
    assert_eq!(inner.calls(), 2, "the second fetch must miss the cache");
}

#[tokio::test]
async fn an_invalid_hash_bypasses_the_cache() {
    let cache_dir = tempfile::tempdir().expect("cache dir");
    let inner = Arc::new(CountingFetcher::default());
    let fetcher = CachingFetcher::new(inner.clone(), cache_dir.path());
    let mut manifest = manifest(None);
    manifest.software[0].artifacts[0].verify.sha256 = "../escape".to_owned();
    let artifact = &manifest.software[0].artifacts[0];
    let destination = tempfile::tempdir().expect("destination");
    let progress = RecordingProgress::default();

    let fetched = fetch_into(&fetcher, artifact, destination.path(), &progress)
        .await
        .expect("fetch still succeeds");

    assert_eq!(std::fs::read(&fetched.path).expect("bytes"), b"hello");
    assert_eq!(inner.calls(), 1);
    assert!(
        !cache_dir.path().parent().unwrap().join("escape").exists(),
        "an invalid hash must never become a cache path"
    );
}
