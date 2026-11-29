//! Platform default roots for user and machine scopes.

use std::path::PathBuf;

use larder_core::{RootPolicy, Scope};

/// Uses each platform's conventional data directories.
#[derive(Debug, Clone, Copy, Default)]
pub struct StdRootPolicy;

impl RootPolicy for StdRootPolicy {
    fn root_for(&self, scope: Scope) -> Option<PathBuf> {
        match scope {
            Scope::Private => None,
            Scope::User => user_root(),
            Scope::Machine => machine_root(),
        }
    }
}

#[cfg(windows)]
fn user_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|path| PathBuf::from(path).join("Larder"))
}

#[cfg(windows)]
fn machine_root() -> Option<PathBuf> {
    std::env::var_os("ProgramData").map(|path| PathBuf::from(path).join("Larder"))
}

#[cfg(target_os = "linux")]
fn user_root() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("larder"));
    }

    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/larder"))
}

#[cfg(target_os = "linux")]
fn machine_root() -> Option<PathBuf> {
    Some(PathBuf::from("/opt/larder"))
}

#[cfg(target_os = "macos")]
fn user_root() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join("Library/Application Support/Larder"))
}

#[cfg(target_os = "macos")]
fn machine_root() -> Option<PathBuf> {
    Some(PathBuf::from("/Library/Application Support/Larder"))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn user_root() -> Option<PathBuf> {
    None
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn machine_root() -> Option<PathBuf> {
    None
}
