//! Operating-system adapters for larder.

#![deny(unsafe_op_in_unsafe_fn)]

mod defaults;
mod elevation_executor;
mod environment_d;
#[cfg(windows)]
mod environment_store;
mod folders;
mod launch_agent;
mod process_runner;
mod restart_manager;
mod root;
mod root_lock;

pub use defaults::default_environment_store;
pub use elevation_executor::StdElevationActionExecutor;
pub use environment_d::EnvironmentDStore;
#[cfg(windows)]
pub use environment_store::WindowsEnvironmentStore;
pub use folders::StdKnownFolders;
pub use launch_agent::LaunchAgentStore;
pub use process_runner::{DEFAULT_OUTPUT_LIMIT, StdProcessRunner};
pub use restart_manager::{ProcessInfo, RestartManagerInspector};
pub use root::StdRootPolicy;
pub use root_lock::StdRootLock;
