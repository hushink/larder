use std::path::PathBuf;

use larder_core::{RootPolicy, Scope};
use larder_platform::StdRootPolicy;

#[test]
fn private_scope_has_no_platform_root() {
    assert_eq!(StdRootPolicy.root_for(Scope::Private), None);
}

#[cfg(windows)]
#[test]
fn windows_defaults_follow_local_app_data_and_program_data() {
    let expected_user = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|path| path.join("Larder"));
    assert_eq!(StdRootPolicy.root_for(Scope::User), expected_user);

    let expected_machine = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .map(|path| path.join("Larder"));
    assert_eq!(StdRootPolicy.root_for(Scope::Machine), expected_machine);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_defaults_follow_xdg_and_opt() {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        assert_eq!(
            StdRootPolicy.root_for(Scope::User),
            Some(PathBuf::from(xdg).join("larder"))
        );
    } else if let Some(home) = std::env::var_os("HOME") {
        assert_eq!(
            StdRootPolicy.root_for(Scope::User),
            Some(PathBuf::from(home).join(".local/share/larder"))
        );
    }

    assert_eq!(
        StdRootPolicy.root_for(Scope::Machine),
        Some(PathBuf::from("/opt/larder"))
    );
}

#[cfg(target_os = "macos")]
#[test]
fn macos_defaults_follow_application_support() {
    if let Some(home) = std::env::var_os("HOME") {
        assert_eq!(
            StdRootPolicy.root_for(Scope::User),
            Some(PathBuf::from(home).join("Library/Application Support/Larder"))
        );
    }

    assert_eq!(
        StdRootPolicy.root_for(Scope::Machine),
        Some(PathBuf::from("/Library/Application Support/Larder"))
    );
}
