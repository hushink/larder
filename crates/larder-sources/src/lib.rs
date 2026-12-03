//! Built-in [`larder::Source`] implementations.

#![forbid(unsafe_code)]

#[cfg(feature = "github")]
mod github;

#[cfg(feature = "github")]
pub use github::{
    GitHubAsset, GitHubRelease, GitHubReleaseApi, GitHubReleaseSource, HttpGitHubApi,
};
