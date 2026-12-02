use async_trait::async_trait;

use crate::{Error, FetchRequest, FetchedArtifact, Fetcher, Result};

/// Fetches artifacts from local `file://` URLs.
///
/// The engine still applies the source transport policy, so a host must opt in
/// with [`crate::SessionBuilder::allow_insecure_transport`] before a local
/// source is accepted. The fetcher copies the source into its per-artifact
/// work directory and never mutates the source file.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalFetcher;

#[async_trait]
impl Fetcher for LocalFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact> {
        let url = request
            .artifact
            .source
            .url
            .as_ref()
            .ok_or_else(|| Error::Fetch("artifact has no local file URL".to_owned()))?;
        let source = url
            .to_file_path()
            .map_err(|()| Error::Fetch(format!("source `{url}` is not a local file URL")))?;
        let file_name = source.file_name().ok_or_else(|| {
            Error::Fetch(format!("source `{}` has no file name", source.display()))
        })?;

        let destination_dir = request.destination_dir.join(&request.artifact.id);
        tokio::fs::create_dir_all(&destination_dir).await?;
        let destination = destination_dir.join(file_name);
        tokio::fs::copy(&source, &destination)
            .await
            .map_err(|error| {
                Error::Fetch(format!(
                    "cannot copy `{}` to `{}`: {error}",
                    source.display(),
                    destination.display()
                ))
            })?;
        let size = tokio::fs::metadata(&destination).await?.len();

        Ok(FetchedArtifact {
            path: destination,
            size,
        })
    }
}
