use async_trait::async_trait;
use larder_core::{
    Error, InstallCtx, InstalledArtifact, InstalledFile, Installer, InstallerSpec, Result,
};
use lzma_rust2::XzReader;

use crate::ArchiveLimits;
use crate::tar_gz::extract_tar;

/// Installs `archive.tar.xz` artifacts with the same path and size checks as tar.gz.
#[derive(Debug, Clone, Default)]
pub struct ArchiveTarXzInstaller {
    limits: ArchiveLimits,
}

impl ArchiveTarXzInstaller {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(limits: ArchiveLimits) -> Self {
        Self { limits }
    }
}

#[async_trait]
impl Installer for ArchiveTarXzInstaller {
    fn kind(&self) -> &'static str {
        "archive.tar.xz"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::ArchiveTarXz(spec) => spec,
            _ => {
                return Err(Error::Archive(
                    "archive.tar.xz installer received a different installer kind".to_owned(),
                ));
            }
        };

        let destination = match &spec.install_to {
            Some(relative) => ctx.install_root.join(relative),
            None => ctx.install_root.to_path_buf(),
        };

        // Extraction is CPU and disk bound; run it off the async runtime.
        let archive_path = ctx.fetched.path.clone();
        let install_root = ctx.install_root.to_path_buf();
        let strip_components = spec.strip_components as usize;
        let limits = self.limits.clone();
        let (files, directories) = tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(&archive_path)?;
            let decoder = XzReader::new(file, true);
            extract_tar(
                decoder,
                &destination,
                &install_root,
                strip_components,
                &limits,
            )
        })
        .await
        .map_err(|error| Error::Archive(format!("tar.xz extraction task failed: {error}")))??;

        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: files
                .into_iter()
                .map(|path| InstalledFile { path })
                .collect(),
            directories,
        })
    }
}
