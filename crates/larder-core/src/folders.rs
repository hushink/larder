use std::path::PathBuf;

/// Resolves platform folder names used by `user_data` declarations.
pub trait KnownFolders: Send + Sync {
    /// The folder for `name`, or `None` when the platform has no such folder.
    fn folder(&self, name: &str) -> Option<PathBuf>;
}
