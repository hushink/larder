use std::collections::BTreeSet;

use async_trait::async_trait;
use larder_core::{
    Error, InstallCtx, InstalledArtifact, InstalledFile, Installer, InstallerSpec, Result,
};

/// Installs `windows.portable` artifacts by copying the fetched file.
pub struct WindowsPortableInstaller;

fn safe_file_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':', '\0'])
}

fn safe_install_to(relative: &str) -> bool {
    if relative.is_empty()
        || relative.contains('\0')
        || relative.starts_with('/')
        || relative.starts_with('\\')
    {
        return false;
    }

    let bytes = relative.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }

    !relative.split(['/', '\\']).any(|segment| segment == "..")
}

#[async_trait]
impl Installer for WindowsPortableInstaller {
    fn kind(&self) -> &'static str {
        "windows.portable"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::WindowsPortable(spec) => spec,
            _ => {
                return Err(Error::Installer(
                    "windows.portable installer received a different installer kind".to_owned(),
                ));
            }
        };

        if !safe_file_name(&spec.file_name) {
            return Err(Error::UnsafeInstallPath {
                artifact: ctx.artifact.id.clone(),
                path: spec.file_name.clone(),
            });
        }

        if !ctx.install_root.exists() {
            std::fs::create_dir_all(ctx.install_root)?;
        }

        let mut directories = BTreeSet::new();
        let destination = match &spec.install_to {
            Some(relative) => {
                if !safe_install_to(relative) {
                    return Err(Error::UnsafeInstallPath {
                        artifact: ctx.artifact.id.clone(),
                        path: relative.clone(),
                    });
                }
                let directory = ctx.install_root.join(relative);
                crate::create_tracked(&directory, ctx.install_root, &mut directories)?;
                directory.join(&spec.file_name)
            }
            None => ctx.install_root.join(&spec.file_name),
        };

        if !destination.starts_with(ctx.install_root) {
            return Err(Error::UnsafeInstallPath {
                artifact: ctx.artifact.id.clone(),
                path: spec.file_name.clone(),
            });
        }

        std::fs::copy(&ctx.fetched.path, &destination)?;

        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: destination }],
            directories: directories.into_iter().collect(),
        })
    }
}
