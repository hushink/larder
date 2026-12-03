use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use larder_core::{
    Error, InstallCtx, InstalledArtifact, InstalledFile, Installer, InstallerSpec, Result,
};
use sevenz_rust::{Password, SevenZArchiveEntry, SevenZReader};

use crate::ArchiveLimits;
use crate::tar_gz::create_tracked;

/// Installs `archive.7z` artifacts with path and size checks.
#[derive(Debug, Clone, Default)]
pub struct Archive7zInstaller {
    limits: ArchiveLimits,
}

impl Archive7zInstaller {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(limits: ArchiveLimits) -> Self {
        Self { limits }
    }
}

#[async_trait]
impl Installer for Archive7zInstaller {
    fn kind(&self) -> &'static str {
        "archive.7z"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::Archive7z(spec) => spec,
            _ => {
                return Err(Error::Archive(
                    "archive.7z installer received a different installer kind".to_owned(),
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
        .map_err(|error| Error::Archive(format!("7z extraction task failed: {error}")))??;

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
    archive_path: &Path,
    destination: &Path,
    install_root: &Path,
    strip_components: usize,
    limits: &ArchiveLimits,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut reader = SevenZReader::open(archive_path, Password::empty()).map_err(archive_error)?;
    check_limits(archive_path, reader.archive(), limits)?;

    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    create_tracked(destination, install_root, &mut directories)?;

    let mut failure = None;
    let result = reader.for_each_entries(|entry, reader| {
        match extract_entry(
            entry,
            reader,
            destination,
            install_root,
            strip_components,
            &mut files,
            &mut directories,
        ) {
            Ok(()) => Ok(true),
            Err(error) => {
                failure = Some(error);
                Err(sevenz_rust::Error::other(
                    "larder stopped the 7z extraction",
                ))
            }
        }
    });
    if let Some(error) = failure {
        return Err(error);
    }
    result.map_err(archive_error)?;

    Ok((
        files.into_iter().collect(),
        directories.into_iter().collect(),
    ))
}

fn extract_entry(
    entry: &SevenZArchiveEntry,
    reader: &mut dyn Read,
    destination: &Path,
    install_root: &Path,
    strip_components: usize,
    files: &mut BTreeSet<PathBuf>,
    directories: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    let name = entry.name();
    let relative = validate_entry_name(name)?;
    let relative: PathBuf = relative.components().skip(strip_components).collect();

    if relative.as_os_str().is_empty() {
        // Solid archives require every stream to be consumed in order, even
        // when `strip_components` removes the entry from the install.
        drain(reader, entry.size())?;
        return Ok(());
    }

    let target = destination.join(&relative);
    if !target.starts_with(destination) || !target.starts_with(install_root) {
        return Err(Error::Archive(format!(
            "7z entry `{name}` escapes the install root"
        )));
    }

    if entry.is_directory() {
        create_tracked(&target, install_root, directories)?;
        return Ok(());
    }

    if is_symlink(entry) {
        return Err(Error::Archive(format!(
            "7z entry `{name}` is a symlink; symlink entries are not supported"
        )));
    }

    if let Some(parent) = target.parent() {
        create_tracked(parent, install_root, directories)?;
    }

    let mut output = std::fs::File::create(&target)?;
    let mut bounded = reader.take(entry.size().saturating_add(1));
    let copied = io::copy(&mut bounded, &mut output)?;
    drop(output);

    if copied != entry.size() {
        return Err(Error::Archive(format!(
            "7z entry `{name}` is truncated: expected {} bytes, read {copied}",
            entry.size()
        )));
    }

    files.insert(target);
    Ok(())
}

/// Consumes an entry that is not installed so the next solid-archive entry
/// can be decoded from the correct offset.
fn drain(reader: &mut dyn Read, size: u64) -> Result<()> {
    let mut bounded = reader.take(size);
    io::copy(&mut bounded, &mut io::sink())?;
    Ok(())
}

fn check_limits(
    archive_path: &Path,
    archive: &sevenz_rust::Archive,
    limits: &ArchiveLimits,
) -> Result<()> {
    let count = archive.files.len() as u64;
    if count > limits.max_entries {
        return Err(Error::Archive(format!(
            "archive has {count} entries; limit is {}",
            limits.max_entries
        )));
    }

    let mut total = 0_u64;
    for entry in &archive.files {
        let name = entry.name();

        if entry.is_anti_item() {
            return Err(Error::Archive(format!("7z entry `{name}` is an anti-item")));
        }

        if entry.is_directory() {
            continue;
        }

        // Entries without a stream are empty files (7-Zip also uses this form
        // for hard links). They are installed as empty regular files; a hard
        // link is never recreated, so no link can escape the install root.
        if is_symlink(entry) {
            return Err(Error::Archive(format!(
                "7z entry `{name}` is a symlink; symlink entries are not supported"
            )));
        }

        let size = entry.size();
        if size > limits.max_file_size {
            return Err(Error::Archive(format!(
                "7z entry `{name}` is {size} bytes; limit is {}",
                limits.max_file_size
            )));
        }

        let compressed = entry.compressed_size;
        if size > limits.compression_ratio_min_size
            && compressed > 0
            && size / compressed > limits.max_compression_ratio
        {
            return Err(Error::Archive(format!(
                "7z entry `{name}` has a compression ratio of {}:1; limit is {}:1",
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

    // Not every 7z writer records a per-entry compressed size. Fall back to the
    // overall unpacked/packed ratio so a compression bomb is still rejected.
    if total > limits.compression_ratio_min_size {
        let archive_size = std::fs::metadata(archive_path)?.len();
        if archive_size > 0 && total / archive_size > limits.max_compression_ratio {
            return Err(Error::Archive(format!(
                "archive expands to {total} bytes from {archive_size} bytes; limit is {}:1",
                limits.max_compression_ratio
            )));
        }
    }

    Ok(())
}

fn validate_entry_name(name: &str) -> Result<PathBuf> {
    if name.is_empty() {
        return Err(Error::Archive("7z entry has an empty name".to_owned()));
    }
    if name.contains('\\') {
        return Err(Error::Archive(format!(
            "7z entry `{name}` uses a backslash path separator"
        )));
    }
    if name.contains(':') {
        return Err(Error::Archive(format!(
            "7z entry `{name}` contains a drive or alternate-stream separator"
        )));
    }
    if name.chars().any(|character| character.is_control()) {
        return Err(Error::Archive(format!(
            "7z entry `{name}` contains a control character"
        )));
    }

    let path = Path::new(name);
    if path.is_absolute() {
        return Err(Error::Archive(format!(
            "7z entry `{name}` has an absolute path"
        )));
    }

    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let part = part.to_str().ok_or_else(|| {
                    Error::Archive(format!("7z entry `{name}` is not valid UTF-8"))
                })?;
                if part.ends_with('.') || part.ends_with(' ') {
                    return Err(Error::Archive(format!(
                        "7z entry `{name}` has a component with a trailing dot or space"
                    )));
                }
                if is_windows_reserved(part) {
                    return Err(Error::Archive(format!(
                        "7z entry `{name}` uses a reserved Windows name"
                    )));
                }
                relative.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::Archive(format!(
                    "7z entry `{name}` escapes the archive root"
                )));
            }
        }
    }

    Ok(relative)
}

fn is_windows_reserved(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();

    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }

    let bytes = stem.as_bytes();
    bytes.len() == 4
        && (bytes.starts_with(b"COM") || bytes.starts_with(b"LPT"))
        && bytes[3].is_ascii_digit()
        && bytes[3] != b'0'
}

fn is_symlink(entry: &SevenZArchiveEntry) -> bool {
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

    if entry.windows_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return true;
    }

    #[cfg(unix)]
    {
        // 7z stores the Unix mode in the high 16 bits of the external attributes.
        let mode = entry.windows_attributes() >> 16;
        if mode & 0o170000 == 0o120000 {
            return true;
        }
    }

    false
}

fn archive_error(error: sevenz_rust::Error) -> Error {
    Error::Archive(error.to_string())
}
