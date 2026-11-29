//! Facade crate for larder.
//!
//! Re-exports the core engine, built-in installers, and platform adapters so
//! host applications only depend on `larder`.

pub use larder_core::*;
pub use larder_installers::*;
pub use larder_platform::*;
