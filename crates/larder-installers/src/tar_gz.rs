use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use larder_core::{
    Error, InstallCtx, InstalledArtifact, InstalledFile, Installer, InstallerSpec, Result,
};
use tar::EntryType;

use crate::ArchiveLimits;

/// Installs `archive.tar.gz` artifacts with path and size checks.
#[derive(Debug, Clone, Default)]
pub struct ArchiveTarGzInstaller {
    limits: ArchiveLimits,
}

impl ArchiveTarGzInstaller {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(limits: ArchiveLimits) -> Self {
        Self { limits }
    }
}

#[async_trait]
impl Installer for ArchiveTarGzInstaller {
    fn kind(&self) -> &'static str {
        "archive.tar.gz"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::ArchiveTarGz(spec) => spec,
            _ => {
                return Err(Error::Archive(
                    "archive.tar.gz installer received a different installer kind".to_owned(),
                ));
            }
        };

        let destination = match &spec.install_to {
            Some(relative) => ctx.install_root.join(relative),
            None => ctx.install_root.to_path_buf(),
        };

        // Extraction is CPU and disk bound; run it off the async runtime. The
        // archive is unpacked into staging first and moved into place only
        // after every entry passed its checks.
        let archive_path = ctx.fetched.path.clone();
        let staging = ctx.staging_root.join(&ctx.artifact.id);
        let strip_components = spec.strip_components as usize;
        let limits = self.limits.clone();
        let (files, directories) = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&staging)?;
            let (files, directories) =
                extract(&archive_path, &staging, &staging, strip_components, &limits)?;
            crate::move_staged(&staging, &destination, &files, &directories)
        })
        .await
        .map_err(|error| Error::Archive(format!("tar.gz extraction task failed: {error}")))??;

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

fn extract(
    tar_path: &Path,
    destination: &Path,
    install_root: &Path,
    strip_components: usize,
    limits: &ArchiveLimits,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let file = std::fs::File::open(tar_path)?;
    let decoder = flate2::read::GzDecoder::new(file);
    extract_tar(decoder, destination, install_root, strip_components, limits)
}

pub(crate) fn extract_tar<R: Read>(
    reader: R,
    destination: &Path,
    install_root: &Path,
    strip_components: usize,
    limits: &ArchiveLimits,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut archive = tar::Archive::new(reader);

    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    create_tracked(destination, install_root, &mut directories)?;

    let mut entry_count = 0_u64;
    let mut total_size = 0_u64;

    for entry in archive.entries().map_err(archive_error)? {
        let mut entry = entry.map_err(archive_error)?;

        entry_count += 1;
        if entry_count > limits.max_entries {
            return Err(Error::Archive(format!(
                "archive has more than {} entries",
                limits.max_entries
            )));
        }

        let entry_type = entry.header().entry_type();
        if matches!(entry_type, EntryType::Regular | EntryType::Continuous) {
            let size = entry.header().size().map_err(archive_error)?;
            if size > limits.max_file_size {
                return Err(Error::Archive(format!(
                    "tar entry is {size} bytes; limit is {}",
                    limits.max_file_size
                )));
            }

            total_size = total_size
                .checked_add(size)
                .ok_or_else(|| Error::Archive("archive size overflow".to_owned()))?;
            if total_size > limits.max_total_size {
                return Err(Error::Archive(format!(
                    "archive expands to at least {total_size} bytes; limit is {}",
                    limits.max_total_size
                )));
            }
        }

        let raw_path = entry.path().map_err(archive_error)?.into_owned();
        let relative: PathBuf = raw_path.components().skip(strip_components).collect();
        if relative.as_os_str().is_empty() {
            continue;
        }

        if !is_safe_relative(&relative) {
            return Err(Error::Archive(format!(
                "tar entry `{}` escapes the archive root",
                raw_path.display()
            )));
        }

        let target = destination.join(&relative);
        if !target.starts_with(destination) || !target.starts_with(install_root) {
            return Err(Error::Archive(format!(
                "tar entry `{}` escapes the install root",
                raw_path.display()
            )));
        }

        match entry_type {
            EntryType::Directory => {
                create_tracked(&target, install_root, &mut directories)?;
            }
            EntryType::Regular | EntryType::Continuous => {
                if let Some(parent) = target.parent() {
                    create_tracked(parent, install_root, &mut directories)?;
                }

                let mut output = std::fs::File::create(&target)?;
                io::copy(&mut entry, &mut output)?;
                drop(output);

                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;

                    let mode = entry.header().mode().map_err(archive_error)? & 0o777;
                    let mut permissions = std::fs::metadata(&target)?.permissions();
                    permissions.set_mode(mode);
                    std::fs::set_permissions(&target, permissions)?;
                }

                files.insert(target);
            }
            EntryType::Symlink => {
                #[cfg(unix)]
                {
                    let link_name = entry.link_name().map_err(archive_error)?.ok_or_else(|| {
                        Error::Archive(format!(
                            "tar symlink `{}` has no target",
                            raw_path.display()
                        ))
                    })?;

                    if link_name.is_absolute() || link_name.as_os_str().is_empty() {
                        return Err(Error::Archive(format!(
                            "tar symlink `{}` has an unsafe target",
                            raw_path.display()
                        )));
                    }

                    let parent = target.parent().unwrap_or(destination);
                    let resolved = normalize_path(&parent.join(&link_name)).ok_or_else(|| {
                        Error::Archive(format!(
                            "tar symlink `{}` escapes the install root",
                            raw_path.display()
                        ))
                    })?;
                    if !resolved.starts_with(install_root) {
                        return Err(Error::Archive(format!(
                            "tar symlink `{}` escapes the install root",
                            raw_path.display()
                        )));
                    }

                    if let Some(parent) = target.parent() {
                        create_tracked(parent, install_root, &mut directories)?;
                    }
                    std::os::unix::fs::symlink(&link_name, &target)?;
                    files.insert(target);
                }
                #[cfg(not(unix))]
                {
                    return Err(Error::Archive(format!(
                        "tar symlink `{}` is not supported on this platform",
                        raw_path.display()
                    )));
                }
            }
            other => {
                return Err(Error::Archive(format!(
                    "tar entry `{}` has unsupported type {:?}",
                    raw_path.display(),
                    other
                )));
            }
        }
    }

    Ok((
        files.into_iter().collect(),
        directories.into_iter().collect(),
    ))
}

fn archive_error(error: impl std::fmt::Display) -> Error {
    Error::Archive(error.to_string())
}

fn is_safe_relative(path: &Path) -> bool {
    !path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

pub(crate) fn create_tracked(
    path: &Path,
    install_root: &Path,
    directories: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    if path.as_os_str().is_empty() || path.exists() {
        return Ok(());
    }

    if !path.starts_with(install_root) {
        return Err(Error::Archive(format!(
            "directory `{}` escapes the install root",
            path.display()
        )));
    }

    if let Some(parent) = path.parent() {
        create_tracked(parent, install_root, directories)?;
    }

    match std::fs::create_dir(path) {
        Ok(()) => {
            directories.insert(path.to_path_buf());
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn normalize_path(path: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::Normal(part) => normalized.push(part),
            Component::ParentDir => {
                if !normalized.pop() {
                    return None;
                }
            }
        }
    }

    Some(normalized)
}
