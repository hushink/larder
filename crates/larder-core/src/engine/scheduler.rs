//! Per-session concurrency permits and root/software locks.

use super::*;

/// Holds every lock one job needs, released in reverse order on drop.
pub(super) struct JobGuard {
    pub(super) _software: Option<OwnedMutexGuard<()>>,
    pub(super) _root: Option<OwnedMutexGuard<()>>,
    pub(super) _root_lock: Option<RootLockGuard>,
    pub(super) _permit: Option<OwnedSemaphorePermit>,
}

pub(super) struct Scheduler {
    permits: Arc<Semaphore>,
    /// Weak entries so a long-lived session does not grow one lock per root or
    /// software forever; dead entries are pruned on the next acquisition.
    software: std::sync::Mutex<HashMap<String, Weak<Mutex<()>>>>,
    roots: std::sync::Mutex<HashMap<PathBuf, Weak<Mutex<()>>>>,
}

impl Scheduler {
    pub(super) fn new(max_concurrency: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(max_concurrency)),
            software: std::sync::Mutex::new(HashMap::new()),
            roots: std::sync::Mutex::new(HashMap::new()),
        }
    }

    pub(super) async fn acquire(&self) -> Result<OwnedSemaphorePermit> {
        self.permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::Internal("scheduler semaphore was closed".to_owned()))
    }

    pub(super) async fn lock_software(&self, software_id: &str) -> OwnedMutexGuard<()> {
        let mutex = {
            let mut software = self
                .software
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            software.retain(|_, weak| weak.strong_count() > 0);
            match software.get(software_id).and_then(Weak::upgrade) {
                Some(mutex) => mutex,
                None => {
                    let mutex = Arc::new(Mutex::new(()));
                    software.insert(software_id.to_owned(), Arc::downgrade(&mutex));
                    mutex
                }
            }
        };
        mutex.lock_owned().await
    }

    pub(super) async fn lock_root(&self, root: &Path) -> OwnedMutexGuard<()> {
        let mutex = {
            let mut roots = self
                .roots
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            roots.retain(|_, weak| weak.strong_count() > 0);
            match roots.get(root).and_then(Weak::upgrade) {
                Some(mutex) => mutex,
                None => {
                    let mutex = Arc::new(Mutex::new(()));
                    roots.insert(root.to_path_buf(), Arc::downgrade(&mutex));
                    mutex
                }
            }
        };
        mutex.lock_owned().await
    }
}

pub(super) fn default_max_concurrency() -> usize {
    std::thread::available_parallelism()
        .map(|parallelism| parallelism.get())
        .unwrap_or(1)
        .min(4)
}

#[cfg(test)]
mod scheduler_tests {
    use super::*;

    #[tokio::test]
    async fn idle_software_and_root_locks_are_forgotten() {
        let scheduler = Scheduler::new(1);

        for index in 0..32 {
            let software = scheduler.lock_software(&format!("app-{index}")).await;
            let root = scheduler
                .lock_root(Path::new("root").join(index.to_string()).as_path())
                .await;
            drop(software);
            drop(root);
        }

        let probe = scheduler.lock_software("probe").await;
        drop(probe);
        let probe_root = scheduler.lock_root(Path::new("root/probe")).await;
        drop(probe_root);

        assert!(
            scheduler.software.lock().expect("software").len() <= 1,
            "the software lock table grew to {} entries",
            scheduler.software.lock().expect("software").len()
        );
        assert!(
            scheduler.roots.lock().expect("roots").len() <= 1,
            "the root lock table grew to {} entries",
            scheduler.roots.lock().expect("roots").len()
        );
    }
}
