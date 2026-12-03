//! Pluggable artifact source resolution.

use async_trait::async_trait;

use crate::{Artifact, Result, Software, SourceSpec};

/// Context passed to [`Source::resolve`].
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub struct SourceCtx<'a> {
    /// The software that owns the artifact.
    pub software: &'a Software,
    /// The artifact whose download locations are being resolved.
    pub artifact: &'a Artifact,
}

impl<'a> SourceCtx<'a> {
    /// Creates a context, for example when testing a [`Source`] implementation.
    pub fn new(software: &'a Software, artifact: &'a Artifact) -> Self {
        Self { software, artifact }
    }
}

/// Resolves an artifact's download locations before the fetcher runs.
///
/// Sources are tried in registration order and the first `Some` wins. When
/// every source returns `None`, the manifest's `source` is used. A resolved
/// spec must contain at least one URL and is subject to the same transport
/// policy as the manifest (HTTPS unless the host opted into insecure
/// transport).
#[async_trait]
pub trait Source: Send + Sync {
    /// Returns a replacement source for `ctx`, or `None` to defer.
    async fn resolve(&self, ctx: &SourceCtx<'_>) -> Result<Option<SourceSpec>>;
}
