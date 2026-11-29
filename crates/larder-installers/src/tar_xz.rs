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

        let file = std::fs::File::open(&ctx.fetched.path)?;
        let decoder = XzReader::new(file, true);
        let (files, directories) = extract_tar(
            decoder,
            &destination,
            ctx.install_root,
            spec.strip_components as usize,
            &self.limits,
        )?;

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
