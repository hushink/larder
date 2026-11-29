use std::path::{Path, PathBuf};

use async_trait::async_trait;

use crate::Result;
use crate::model::Scope;

/// Resolves the platform default base root for user and machine scopes.
pub trait RootPolicy: Send + Sync {
    /// The base root for `scope`, or `None` when this policy has no default.
    fn root_for(&self, scope: Scope) -> Option<PathBuf>;
}

/// Held for as long as the OS-level root lock must stay acquired.
pub type RootLockGuard = Box<dyn Send + Sync + 'static>;

/// Cross-process advisory lock for one install root.
#[async_trait]
pub trait RootLock: Send + Sync {
    /// Acquires the lock, waiting up to the implementation's timeout.
    async fn acquire(&self, root: &Path) -> Result<RootLockGuard>;
}
