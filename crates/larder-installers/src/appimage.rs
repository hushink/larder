use std::path::{Path, PathBuf};

use async_trait::async_trait;
use larder_core::{
    Error, InstallCtx, InstalledArtifact, InstalledFile, Installer, InstallerSpec, Result,
};

/// Installs `appimage` artifacts by copying them into the install root.
pub struct AppImageInstaller;

#[async_trait]
impl Installer for AppImageInstaller {
    fn kind(&self) -> &'static str {
        "appimage"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::AppImage(spec) => spec,
            _ => {
                return Err(Error::Installer(
                    "appimage installer received a different installer kind".to_owned(),
                ));
            }
        };

        let file_name = ctx
            .fetched
            .path
            .file_name()
            .ok_or_else(|| Error::Installer("fetched appimage has no file name".to_owned()))?;

        let destination = match &spec.install_to {
            Some(relative) => ctx.install_root.join(relative),
            None => ctx.install_root.to_path_buf(),
        };

        let mut directories = Vec::new();
        create_tracked(&destination, ctx.install_root, &mut directories)?;

        let target = destination.join(file_name);
        std::fs::copy(&ctx.fetched.path, &target)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mut permissions = std::fs::metadata(&target)?.permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&target, permissions)?;
        }

        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: target }],
            directories,
        })
    }
}

fn create_tracked(path: &Path, install_root: &Path, directories: &mut Vec<PathBuf>) -> Result<()> {
    if path.as_os_str().is_empty() || path.exists() {
        return Ok(());
    }

    if !path.starts_with(install_root) {
        return Err(Error::Installer(format!(
            "directory `{}` escapes the install root",
            path.display()
        )));
    }

    if let Some(parent) = path.parent() {
        create_tracked(parent, install_root, directories)?;
    }

    match std::fs::create_dir(path) {
        Ok(()) => {
            directories.push(path.to_path_buf());
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}
