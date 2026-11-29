//! Platform default component factories.

use std::sync::Arc;

use larder_core::EnvironmentStore;
use larder_core::Result;

/// The environment store for the current platform.
#[cfg(windows)]
pub fn default_environment_store() -> Result<Arc<dyn EnvironmentStore>> {
    Ok(Arc::new(crate::WindowsEnvironmentStore::new()))
}

/// The environment store for the current platform.
#[cfg(target_os = "linux")]
pub fn default_environment_store() -> Result<Arc<dyn EnvironmentStore>> {
    Ok(Arc::new(crate::EnvironmentDStore::new()))
}

/// The environment store for the current platform.
#[cfg(target_os = "macos")]
pub fn default_environment_store() -> Result<Arc<dyn EnvironmentStore>> {
    Ok(Arc::new(crate::LaunchAgentStore::new()))
}

/// The environment store for the current platform.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn default_environment_store() -> Result<Arc<dyn EnvironmentStore>> {
    Err(larder_core::Error::Unsupported(
        "no default environment store for this platform".to_owned(),
    ))
}
