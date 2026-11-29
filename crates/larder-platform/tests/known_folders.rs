use std::path::PathBuf;

use larder_core::KnownFolders;
use larder_platform::StdKnownFolders;

#[test]
fn unknown_folder_names_return_none() {
    assert_eq!(StdKnownFolders.folder("does-not-exist"), None);
}

#[cfg(windows)]
#[test]
fn windows_folders_follow_the_environment() {
    assert_eq!(
        StdKnownFolders.folder("appdata"),
        std::env::var_os("APPDATA").map(PathBuf::from)
    );
    assert_eq!(
        StdKnownFolders.folder("local_appdata"),
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    );
    assert_eq!(
        StdKnownFolders.folder("home"),
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_folders_follow_xdg_and_home() {
    let expected_data_home = match std::env::var_os("XDG_DATA_HOME") {
        Some(xdg) if !xdg.is_empty() => Some(PathBuf::from(xdg)),
        _ => std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")),
    };

    assert_eq!(StdKnownFolders.folder("appdata"), expected_data_home);
    assert_eq!(StdKnownFolders.folder("local_appdata"), expected_data_home);
    assert_eq!(
        StdKnownFolders.folder("home"),
        std::env::var_os("HOME").map(PathBuf::from)
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_folders_follow_home() {
    let expected_home = std::env::var_os("HOME").map(PathBuf::from);
    let expected_support = expected_home
        .as_ref()
        .map(|home| home.join("Library/Application Support"));

    assert_eq!(StdKnownFolders.folder("appdata"), expected_support);
    assert_eq!(StdKnownFolders.folder("local_appdata"), expected_support);
    assert_eq!(StdKnownFolders.folder("home"), expected_home);
}
