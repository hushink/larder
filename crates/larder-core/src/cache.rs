use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;

use crate::hash::sha256_file;
use crate::{FetchRequest, FetchedArtifact, Fetcher, Result};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Wraps a [`Fetcher`] with a verified, content-addressed download cache.
///
/// Entries are keyed by `verify.sha256` and re-verified on every hit; only
/// fetched data that matches the declared hash (and size, when present) is
/// stored. Cache failures never fail the job: a miss, unreadable entry, or
/// write error falls back to the wrapped fetcher. The cache directory is not
/// pruned automatically.
pub struct CachingFetcher {
    inner: Arc<dyn Fetcher>,
    cache_dir: PathBuf,
}

impl CachingFetcher {
    /// Creates a cache in `cache_dir` in front of `inner`.
    pub fn new(inner: Arc<dyn Fetcher>, cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            inner,
            cache_dir: cache_dir.into(),
        }
    }

    async fn try_cache_hit(
        &self,
        request: &FetchRequest<'_>,
        key: &str,
    ) -> Option<FetchedArtifact> {
        let cache_path = self.cache_dir.join(key);
        let check_path = cache_path.clone();
        let check_key = key.to_owned();
        let expected_size = request.artifact.verify.size;
        let valid = tokio::task::spawn_blocking(move || {
            file_matches(&check_path, &check_key, expected_size)
        })
        .await
        .ok()?
        .ok()?;
        if !valid {
            let _ = tokio::fs::remove_file(&cache_path).await;
            return None;
        }

        let destination = request.destination_dir.join(format!("cached-{key}"));
        let target = destination.clone();
        let size = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&cache_path, &target)
        })
        .await
        .ok()?
        .ok()?;

        request.progress.report(size, Some(size));
        Some(FetchedArtifact {
            path: destination,
            size,
        })
    }

    async fn store(&self, source: &Path, key: &str) {
        let cache_dir = self.cache_dir.clone();
        let source = source.to_path_buf();
        let key = key.to_owned();
        // Cache writes are best-effort; a failed store must not fail the job.
        let _ = tokio::task::spawn_blocking(move || store_cache(&cache_dir, &source, &key)).await;
    }
}

#[async_trait]
impl Fetcher for CachingFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact> {
        let Some(key) = cache_key(&request.artifact.verify.sha256) else {
            // Defensive: plan validation already requires a SHA-256, but never
            // turn unvalidated input into a cache path.
            return self.inner.fetch(request).await;
        };

        if let Some(hit) = self.try_cache_hit(&request, &key).await {
            return Ok(hit);
        }

        let expected_size = request.artifact.verify.size;
        let fetched = self.inner.fetch(request).await?;
        let source = fetched.path.clone();
        let check_key = key.clone();
        let should_cache = tokio::task::spawn_blocking(move || {
            file_matches(&source, &check_key, expected_size).unwrap_or(false)
        })
        .await
        .unwrap_or(false);

        if should_cache {
            self.store(&fetched.path, &key).await;
        }

        Ok(fetched)
    }
}

fn cache_key(sha256: &str) -> Option<String> {
    if sha256.len() == 64 && sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(sha256.to_ascii_lowercase())
    } else {
        None
    }
}

fn file_matches(path: &Path, key: &str, expected_size: Option<u64>) -> std::io::Result<bool> {
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Ok(false);
    }
    if let Some(expected) = expected_size
        && metadata.len() != expected
    {
        return Ok(false);
    }

    let actual = sha256_file(path).map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(actual.eq_ignore_ascii_case(key))
}

fn store_cache(cache_dir: &Path, source: &Path, key: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(cache_dir)?;
    let destination = cache_dir.join(key);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = cache_dir.join(format!(".tmp-{key}-{}-{counter}", std::process::id()));

    let result = (|| {
        std::fs::copy(source, &temp)?;
        match std::fs::rename(&temp, &destination) {
            Ok(()) => Ok(()),
            Err(_) if destination.exists() => {
                // Another writer won the race; its entry was verified first.
                let _ = std::fs::remove_file(&temp);
                Ok(())
            }
            Err(error) => Err(error),
        }
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}
