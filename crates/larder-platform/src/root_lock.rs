//! Cross-process advisory lock for install roots.

use std::path::Path;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use larder_core::{Error, Result, RootLock, RootLockGuard};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Locks `<root>/.larder.lock` with the platform's advisory file lock.
#[derive(Debug, Clone)]
pub struct StdRootLock {
    timeout: Duration,
}

impl Default for StdRootLock {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl StdRootLock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Overrides how long acquiring the lock may wait. Defaults to 30 seconds.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

struct RootLockFile {
    file: std::fs::File,
}

impl Drop for RootLockFile {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[async_trait]
impl RootLock for StdRootLock {
    async fn acquire(&self, root: &Path) -> Result<RootLockGuard> {
        tokio::fs::create_dir_all(root).await?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(root.join(".larder.lock"))?;

        let deadline = Instant::now() + self.timeout;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Box::new(RootLockFile { file })),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
            }
            if Instant::now() >= deadline {
                return Err(Error::Locked {
                    root: root.to_path_buf(),
                });
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }
}
