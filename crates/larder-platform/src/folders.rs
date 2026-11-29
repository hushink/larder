//! Platform known folders.

use std::path::PathBuf;

use larder_core::KnownFolders;

/// Resolves folder names from the current platform environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct StdKnownFolders;

impl KnownFolders for StdKnownFolders {
    fn folder(&self, name: &str) -> Option<PathBuf> {
        match name {
            "appdata" => app_data(),
            "local_appdata" => local_app_data(),
            "home" => home(),
            _ => None,
        }
    }
}

#[cfg(windows)]
fn app_data() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}

#[cfg(windows)]
fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

#[cfg(windows)]
fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

#[cfg(target_os = "linux")]
fn data_home() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg));
    }

    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
}

#[cfg(target_os = "linux")]
fn app_data() -> Option<PathBuf> {
    data_home()
}

#[cfg(target_os = "linux")]
fn local_app_data() -> Option<PathBuf> {
    data_home()
}

#[cfg(target_os = "linux")]
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn app_data() -> Option<PathBuf> {
    home().map(|home| home.join("Library/Application Support"))
}

#[cfg(target_os = "macos")]
fn local_app_data() -> Option<PathBuf> {
    app_data()
}

#[cfg(target_os = "macos")]
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn app_data() -> Option<PathBuf> {
    None
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn local_app_data() -> Option<PathBuf> {
    None
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn home() -> Option<PathBuf> {
    None
}
