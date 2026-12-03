//! Built-in installer implementations for larder.

mod appimage;
mod deb;
mod delay;
mod exe;
mod macos_dmg;
mod macos_pkg;
mod msi;
mod portable;
mod rpm;
#[cfg(feature = "sevenz")]
mod sevenz;
mod tar_gz;
mod tar_xz;

pub use appimage::AppImageInstaller;
pub use deb::LinuxDebInstaller;
pub use delay::{Delay, TokioDelay};
pub use exe::WindowsExeInstaller;
pub use macos_dmg::MacosDmgInstaller;
pub use macos_pkg::MacosPkgInstaller;
pub use msi::WindowsMsiInstaller;
pub use portable::WindowsPortableInstaller;
pub use rpm::LinuxRpmInstaller;
#[cfg(feature = "sevenz")]
pub use sevenz::Archive7zInstaller;
pub use tar_gz::ArchiveTarGzInstaller;
pub use tar_xz::ArchiveTarXzInstaller;

use std::collections::BTreeSet;
use std::io;
#[cfg(unix)]
use std::io::Read;
#[cfg(unix)]
use std::path::Component;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use larder_core::{
    Error, InstallCtx, InstalledArtifact, InstalledFile, Installer, InstallerSpec, Result,
};
use zip::ZipArchive;

/// Safety limits applied before extracting an archive.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveLimits {
    pub max_entries: u64,
    pub max_file_size: u64,
    pub max_total_size: u64,
    /// Maximum expansion ratio for a single entry above `compression_ratio_min_size`.
    pub max_compression_ratio: u64,
    /// Entries at or below this size skip the compression-ratio check.
    pub compression_ratio_min_size: u64,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            max_entries: 100_000,
            max_file_size: 8 * 1024 * 1024 * 1024,
            max_total_size: 16 * 1024 * 1024 * 1024,
            max_compression_ratio: 100,
            compression_ratio_min_size: 64 * 1024 * 1024,
        }
    }
}

impl ArchiveLimits {
    /// The default limits.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_max_entries(mut self, max_entries: u64) -> Self {
        self.max_entries = max_entries;
        self
    }

    pub fn with_max_file_size(mut self, max_file_size: u64) -> Self {
        self.max_file_size = max_file_size;
        self
    }

    pub fn with_max_total_size(mut self, max_total_size: u64) -> Self {
        self.max_total_size = max_total_size;
        self
    }

    pub fn with_compression_ratio(mut self, max_compression_ratio: u64) -> Self {
        self.max_compression_ratio = max_compression_ratio;
        self
    }

    pub fn with_compression_ratio_min_size(mut self, compression_ratio_min_size: u64) -> Self {
        self.compression_ratio_min_size = compression_ratio_min_size;
        self
    }
}

/// Installs `archive.zip` artifacts by extracting them into the install root.
#[derive(Debug, Clone, Default)]
pub struct ArchiveZipInstaller {
    limits: ArchiveLimits,
}

impl ArchiveZipInstaller {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(limits: ArchiveLimits) -> Self {
        Self { limits }
    }
}

#[async_trait]
impl Installer for ArchiveZipInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::ArchiveZip(spec) => spec,
            _ => {
                return Err(Error::Archive(
                    "archive.zip installer received a different installer kind".to_owned(),
                ));
            }
        };

        let destination = match &spec.install_to {
            Some(relative) => ctx.install_root.join(relative),
            None => ctx.install_root.to_path_buf(),
        };

        // Extraction is CPU and disk bound; run it off the async runtime so a
        // large archive cannot starve the host's other tasks. The archive is
        // unpacked into the job's staging root first and moved into place only
        // after every entry passed its checks.
        let archive_path = ctx.fetched.path.clone();
        let staging = ctx.staging_root.join(&ctx.artifact.id);
        let strip_components = spec.strip_components as usize;
        let limits = self.limits.clone();
        let (files, directories) = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&staging)?;
            let (files, directories) =
                extract(&archive_path, &staging, &staging, strip_components, &limits)?;
            move_staged(&staging, &destination, &files, &directories)
        })
        .await
        .map_err(|error| Error::Archive(format!("zip extraction task failed: {error}")))??;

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

/// Moves everything under `staging` into `destination` and maps the staged
/// paths to their final locations.
pub(crate) fn move_staged(
    staging: &Path,
    destination: &Path,
    files: &[PathBuf],
    directories: &[PathBuf],
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let destination_existed = destination.exists();
    std::fs::create_dir_all(destination)?;
    move_tree(staging, destination)?;

    let map = |path: &PathBuf| {
        path.strip_prefix(staging)
            .map(|relative| destination.join(relative))
            .map_err(|_| {
                Error::Archive(format!(
                    "staged path `{}` is outside the staging root",
                    path.display()
                ))
            })
    };
    let files = files.iter().map(map).collect::<Result<Vec<_>>>()?;
    let mut directories = directories.iter().map(map).collect::<Result<Vec<_>>>()?;
    if !destination_existed {
        directories.push(destination.to_path_buf());
    }

    Ok((files, directories))
}

fn move_tree(source: &Path, destination: &Path) -> Result<()> {
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        move_entry(&entry.path(), &destination.join(entry.file_name()))?;
    }
    std::fs::remove_dir(source)?;
    Ok(())
}

fn move_entry(from: &Path, to: &Path) -> Result<()> {
    let metadata = std::fs::symlink_metadata(from)?;
    if metadata.is_dir() {
        std::fs::create_dir_all(to).map_err(|error| {
            Error::Archive(format!("cannot create `{}`: {error}", to.display()))
        })?;
        move_tree(from, to)?;
        return Ok(());
    }

    if let Ok(existing) = std::fs::symlink_metadata(to) {
        if existing.is_dir() {
            return Err(Error::Archive(format!(
                "cannot replace directory `{}` with a file",
                to.display()
            )));
        }
        std::fs::remove_file(to)?;
    }
    std::fs::rename(from, to)?;
    Ok(())
}

fn extract(
    zip_path: &Path,
    destination: &Path,
    install_root: &Path,
    strip_components: usize,
    limits: &ArchiveLimits,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let file = std::fs::File::open(zip_path)?;
    let mut archive = ZipArchive::new(file).map_err(|error| Error::Archive(error.to_string()))?;

    check_limits(&mut archive, limits)?;

    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();

    create_tracked(destination, install_root, &mut directories)?;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| Error::Archive(error.to_string()))?;
        let name = entry
            .name()
            .map_err(|error| Error::Archive(error.to_string()))?
            .into_owned();

        let enclosed = entry
            .enclosed_name()
            .map(|path| path.to_path_buf())
            .ok_or_else(|| {
                Error::Archive(format!("zip entry `{name}` escapes the archive root"))
            })?;

        let relative: PathBuf = enclosed.components().skip(strip_components).collect();
        if relative.as_os_str().is_empty() {
            continue;
        }

        let target = destination.join(&relative);
        if !target.starts_with(destination) || !target.starts_with(install_root) {
            return Err(Error::Archive(format!(
                "zip entry `{name}` escapes the install root"
            )));
        }

        if entry.is_dir() {
            create_tracked(&target, install_root, &mut directories)?;
            continue;
        }

        if entry.is_symlink() {
            #[cfg(unix)]
            {
                let mut link_bytes = Vec::new();
                entry.read_to_end(&mut link_bytes)?;
                let link_target = std::str::from_utf8(&link_bytes).map_err(|_| {
                    Error::Archive(format!("symlink entry `{name}` has a non-UTF-8 target"))
                })?;
                let link_target = Path::new(link_target);

                if link_target.is_absolute() || link_target.as_os_str().is_empty() {
                    return Err(Error::Archive(format!(
                        "symlink entry `{name}` has an unsafe target"
                    )));
                }

                let link_parent = target.parent().unwrap_or(destination);
                let resolved = normalize_path(&link_parent.join(link_target)).ok_or_else(|| {
                    Error::Archive(format!("symlink entry `{name}` escapes the install root"))
                })?;
                if !resolved.starts_with(install_root) {
                    return Err(Error::Archive(format!(
                        "symlink entry `{name}` escapes the install root"
                    )));
                }

                if let Some(parent) = target.parent() {
                    create_tracked(parent, install_root, &mut directories)?;
                }

                std::os::unix::fs::symlink(link_target, &target)?;
                files.insert(target);
                continue;
            }

            #[cfg(not(unix))]
            {
                return Err(Error::Archive(format!(
                    "zip entry `{name}` is a symlink; symlinks are not supported on this platform"
                )));
            }
        }

        if let Some(parent) = target.parent() {
            create_tracked(parent, install_root, &mut directories)?;
        }

        let mut output = std::fs::File::create(&target)?;
        io::copy(&mut entry, &mut output)?;
        files.insert(target);
    }

    Ok((
        files.into_iter().collect(),
        directories.into_iter().collect(),
    ))
}

fn check_limits(archive: &mut ZipArchive<std::fs::File>, limits: &ArchiveLimits) -> Result<()> {
    let count = archive.len() as u64;
    if count > limits.max_entries {
        return Err(Error::Archive(format!(
            "archive has {count} entries; limit is {}",
            limits.max_entries
        )));
    }

    let mut total = 0_u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| Error::Archive(error.to_string()))?;
        let name = entry
            .name()
            .map_err(|error| Error::Archive(error.to_string()))?
            .into_owned();
        let size = entry.size();

        if size > limits.max_file_size {
            return Err(Error::Archive(format!(
                "zip entry `{name}` is {size} bytes; limit is {}",
                limits.max_file_size
            )));
        }

        let compressed = entry.compressed_size();
        if size > limits.compression_ratio_min_size
            && compressed > 0
            && size / compressed > limits.max_compression_ratio
        {
            return Err(Error::Archive(format!(
                "zip entry `{name}` has a compression ratio of {}:1; limit is {}:1",
                size / compressed,
                limits.max_compression_ratio
            )));
        }

        total = total
            .checked_add(size)
            .ok_or_else(|| Error::Archive("archive size overflow".to_owned()))?;
        if total > limits.max_total_size {
            return Err(Error::Archive(format!(
                "archive expands to at least {total} bytes; limit is {}",
                limits.max_total_size
            )));
        }
    }

    Ok(())
}

fn create_tracked(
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

pub(crate) fn sha256_file(path: &Path) -> Result<String> {
    use sha2::Digest as _;
    use std::io::Read as _;

    let mut file = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];

    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }

    Ok(encode_hex(&hasher.finalize()))
}

/// Lowercase hexadecimal encoding (`digest` 0.11 dropped `LowerHex`).
pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut encoded, "{byte:02x}").expect("writing to a String cannot fail");
    }
    encoded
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
