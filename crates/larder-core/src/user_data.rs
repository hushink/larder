use std::path::Path;

use async_trait::async_trait;

/// The caller's decision for one user-data path.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserDataDecision {
    Keep,
    Delete,
}

/// Context for a user-data decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserDataCtx<'a> {
    pub software_id: &'a str,
    pub install_id: &'a str,
    pub path: &'a Path,
}

/// Decides whether a `user_data` path with `on_uninstall = "ask"` is kept or deleted.
#[async_trait]
pub trait UserDataBroker: Send + Sync {
    async fn decide(&self, path: &Path) -> UserDataDecision;

    /// Context-aware variant. Defaults to [`UserDataBroker::decide`].
    async fn decide_with(&self, ctx: &UserDataCtx<'_>) -> UserDataDecision {
        self.decide(ctx.path).await
    }
}
