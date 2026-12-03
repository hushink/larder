//! Pure helpers shared by the job, uninstall, and recovery flows.

use super::*;

pub(super) fn resolve_user_data_path(
    template: &str,
    folders: &dyn KnownFolders,
) -> Result<PathBuf> {
    let mut resolved = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(start) = rest.find('{') {
        let Some(end_offset) = rest[start..].find('}') else {
            return Err(Error::Plan(format!(
                "unterminated placeholder in user data path `{template}`"
            )));
        };
        let end = start + end_offset;
        resolved.push_str(&rest[..start]);

        let name = &rest[start + 1..end];
        let folder = folders.folder(name).ok_or_else(|| {
            Error::Plan(format!(
                "unknown folder `{{{name}}}` in user data path `{template}`"
            ))
        })?;
        resolved.push_str(&folder.to_string_lossy());

        rest = &rest[end + 1..];
    }

    resolved.push_str(rest);
    Ok(PathBuf::from(resolved))
}

pub(super) fn validate_user_data_path(path: &Path, install_root: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(Error::Plan(format!(
            "user data path `{}` is not absolute",
            path.display()
        )));
    }

    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(Error::Plan(format!(
            "user data path `{}` contains `..`",
            path.display()
        )));
    }

    if install_root.starts_with(path) {
        return Err(Error::Plan(format!(
            "user data path `{}` contains the install root",
            path.display()
        )));
    }

    Ok(())
}

pub(super) fn validate_receipt_paths(receipt: &Receipt) -> Result<()> {
    for file in &receipt.files {
        if !is_safe_receipt_path(&file.path) {
            return Err(Error::UnsafeReceiptPath {
                path: file.path.display().to_string(),
            });
        }
    }

    for directory in &receipt.directories {
        if !is_safe_receipt_path(directory) {
            return Err(Error::UnsafeReceiptPath {
                path: directory.display().to_string(),
            });
        }
    }

    Ok(())
}

pub(super) fn owned_state(receipt: &Receipt) -> Result<Option<StateFile>> {
    Ok(read_state(&receipt.install_root)?.filter(|state| state.install_id == receipt.install_id))
}

pub(super) async fn shared_files(
    receipt: &Receipt,
    store: &dyn ReceiptStore,
) -> Result<HashSet<PathBuf>> {
    let mut shared = HashSet::new();

    for other in store.list().await? {
        if other.install_id == receipt.install_id || other.install_root != receipt.install_root {
            continue;
        }

        for file in &other.files {
            let owned_with_same_hash = receipt
                .files
                .iter()
                .any(|own| own.path == file.path && own.sha256.eq_ignore_ascii_case(&file.sha256));
            if owned_with_same_hash {
                shared.insert(file.path.clone());
            }
        }
    }

    Ok(shared)
}

#[cfg(feature = "shims")]
pub(super) fn create_shims(
    artifact: &Artifact,
    install_root: &Path,
) -> Result<(Vec<InstalledFile>, Vec<PathBuf>)> {
    use std::io::Write as _;

    if artifact.expose.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let bin = install_root.join("bin");
    let mut directories = Vec::new();
    create_install_dir(&bin, install_root, &mut directories)?;

    let mut files = Vec::new();
    for expose in &artifact.expose {
        let target = install_root.join(&expose.path);

        #[cfg(windows)]
        let (name, contents) = (
            format!("{}.cmd", expose.command),
            format!("@echo off\r\n\"{}\" %*\r\n", target.display()),
        );
        #[cfg(not(windows))]
        let (name, contents) = (
            expose.command.clone(),
            format!("#!/bin/sh\nexec \"{}\" \"$@\"\n", target.display()),
        );

        let path = bin.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    Error::Plan(format!("shim `{}` already exists", path.display()))
                } else {
                    Error::Io(error)
                }
            })?;
        file.write_all(contents.as_bytes())?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mut permissions = file.metadata()?.permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&path, permissions)?;
        }

        files.push(InstalledFile { path });
    }

    Ok((files, directories))
}

#[cfg(feature = "shims")]
fn create_install_dir(path: &Path, install_root: &Path, created: &mut Vec<PathBuf>) -> Result<()> {
    if path.exists() {
        return Ok(());
    }

    if !path.starts_with(install_root) {
        return Err(Error::Plan(format!(
            "directory `{}` escapes the install root",
            path.display()
        )));
    }

    if let Some(parent) = path.parent() {
        create_install_dir(parent, install_root, created)?;
    }

    std::fs::create_dir(path)?;
    created.push(path.to_path_buf());
    Ok(())
}

pub(super) fn build_environment(
    plan: &InstallPlan,
    install_root: &Path,
    entries: &[JournalArtifact],
) -> EnvironmentPlan {
    let root = install_root.display().to_string();
    let installed_ids: HashSet<&str> = entries
        .iter()
        .map(|entry| entry.artifact_id.as_str())
        .collect();
    let mut environment = EnvironmentPlan::default();
    let mut seen_paths = std::collections::HashSet::new();

    for artifact in plan.artifacts_in_install_order() {
        if !installed_ids.contains(artifact.id.as_str()) {
            continue;
        }
        let Some(spec) = &artifact.environment else {
            continue;
        };

        for (name, value) in &spec.vars {
            environment
                .vars
                .insert(name.clone(), value.replace("{install_root}", &root));
        }

        for path in &spec.path {
            let resolved = install_root.join(path);
            if seen_paths.insert(resolved.clone()) {
                environment.path.push(resolved);
            }
        }
    }

    #[cfg(feature = "shims")]
    if plan
        .software()
        .artifacts
        .iter()
        .any(|artifact| installed_ids.contains(artifact.id.as_str()) && !artifact.expose.is_empty())
    {
        let bin = install_root.join("bin");
        if seen_paths.insert(bin.clone()) {
            environment.path.push(bin);
        }
    }

    environment
}

pub(super) fn build_receipt(
    install_id: String,
    plan: &InstallPlan,
    software: &Software,
    install_root: &Path,
    entries: &[JournalArtifact],
) -> Result<Receipt> {
    let mut files = Vec::new();
    let mut directories = Vec::new();

    for entry in entries {
        files.extend(entry.files.iter().cloned());
        directories.extend(entry.directories.iter().cloned());
    }

    Ok(Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        install_id,
        software_id: software.id.clone(),
        software_version: software.version.to_string(),
        scope: plan.scope(),
        install_root: install_root.to_path_buf(),
        files,
        directories,
        uninstall: uninstall_descriptors(plan, entries),
        installed_at_unix: unix_now(),
    })
}

/// Installer kinds that can write outside the install root.
pub(super) fn is_system_install_kind(kind: &str) -> bool {
    matches!(
        kind,
        "windows.msi" | "windows.exe" | "macos.pkg" | "macos.dmg" | "linux.deb" | "linux.rpm"
    )
}

/// Journal paths must be plain relative components (no roots, no `..`).
pub(super) fn is_safe_journal_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
}

/// Records one finished artifact in journal/receipt form: root-relative files
/// with the hash they had at install time, plus their directories.
pub(super) fn journal_artifact(
    artifact: &Artifact,
    installed: &InstalledArtifact,
    install_root: &Path,
) -> Result<JournalArtifact> {
    let mut files = Vec::new();
    for file in &installed.files {
        let relative = relative_to_root(&file.path, install_root)?;
        let metadata = std::fs::metadata(&file.path)?;
        let sha256 = sha256_file(&file.path)?;
        files.push(ReceiptFile {
            path: relative,
            size: metadata.len(),
            sha256,
        });
    }

    let directories = installed
        .directories
        .iter()
        .map(|directory| relative_to_root(directory, install_root))
        .collect::<Result<Vec<_>>>()?;

    Ok(JournalArtifact {
        artifact_id: installed.artifact_id.clone(),
        kind: artifact.installer.kind().to_owned(),
        files,
        directories,
    })
}

pub(super) fn uninstall_descriptors(
    plan: &InstallPlan,
    entries: &[JournalArtifact],
) -> Vec<UninstallDescriptor> {
    let installed_ids: HashSet<&str> = entries
        .iter()
        .map(|entry| entry.artifact_id.as_str())
        .collect();
    let mut descriptors = Vec::new();

    for artifact in plan.artifacts_in_install_order() {
        if !installed_ids.contains(artifact.id.as_str()) {
            continue;
        }
        let scope = artifact.effective_scope(plan.scope());
        match &artifact.installer {
            InstallerSpec::WindowsMsi(spec) => {
                descriptors.push(UninstallDescriptor::WindowsMsi {
                    product_code: spec.product_code.clone(),
                    scope,
                });
            }
            InstallerSpec::LinuxDeb(spec) if scope == Scope::Machine => {
                if let Some(package) = &spec.package {
                    descriptors.push(UninstallDescriptor::LinuxDeb {
                        package: package.clone(),
                        scope,
                    });
                }
            }
            InstallerSpec::LinuxRpm(spec) if scope == Scope::Machine => {
                if let Some(package) = &spec.package {
                    descriptors.push(UninstallDescriptor::LinuxRpm {
                        package: package.clone(),
                        scope,
                    });
                }
            }
            _ => {}
        }
    }

    descriptors
}

/// Removes the job's staging root, but only the fixed directory the engine
/// records inside the install root. Anything else is left untouched.
pub(super) fn remove_staging_root(journal: &Journal) -> Result<()> {
    let (Some(staging), Some(install_root)) = (&journal.staging_root, &journal.install_root) else {
        return Ok(());
    };
    if staging != &install_root.join(".larder-staging") {
        return Ok(());
    }

    match std::fs::remove_dir_all(staging) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn is_safe_receipt_path(path: &Path) -> bool {
    path.to_str()
        .map(|value| !is_unsafe_relative_path(value))
        .unwrap_or(false)
}

pub(super) fn relative_to_root(path: &Path, root: &Path) -> Result<PathBuf> {
    path.strip_prefix(root).map(Path::to_path_buf).map_err(|_| {
        Error::Receipt(format!(
            "installed path `{}` is outside install root `{}`",
            path.display(),
            root.display()
        ))
    })
}

/// Downgrades a fetch/verification failure of an `optional` artifact to a
/// warning. Install-phase failures are never downgraded: they may leave files
/// behind that no receipt can prove, so the job must fail instead.
pub(super) fn skip_optional(
    artifact: &Artifact,
    error: Error,
    events: &mut EventEmitter<'_>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    if !artifact.optional || matches!(error, Error::Cancelled) {
        return Err(error);
    }

    let message = format!("optional artifact `{}` skipped: {error}", artifact.id);
    events.emit_warning(Some(&artifact.id), &message, Some("optional_skipped"));
    warnings.push(message);
    Ok(())
}

pub(super) fn risks_for(artifact: &Artifact, scope: Scope) -> &'static [RiskKind] {
    match &artifact.installer {
        InstallerSpec::ArchiveZip(_) => &[],
        InstallerSpec::WindowsMsi(_) => &[RiskKind::SystemPackageManager],
        InstallerSpec::LinuxDeb(_) => {
            if scope == Scope::Machine {
                &[RiskKind::SystemPackageManager]
            } else {
                &[]
            }
        }
        InstallerSpec::LinuxRpm(_) => {
            if scope == Scope::Machine {
                &[RiskKind::SystemPackageManager]
            } else {
                &[]
            }
        }
        InstallerSpec::WindowsPortable(_) => &[],
        InstallerSpec::Custom(_) => &[RiskKind::RunScript],
        InstallerSpec::AppImage(_) => &[],
        InstallerSpec::WindowsExe(_) => &[RiskKind::SystemPackageManager],
        InstallerSpec::MacosPkg(_) => &[RiskKind::SystemPackageManager, RiskKind::Elevation],
        InstallerSpec::ArchiveTarGz(_) => &[],
        InstallerSpec::ArchiveTarXz(_) => &[],
        InstallerSpec::Archive7z(_) => &[],
        InstallerSpec::MacosDmg(_) => {
            if scope == Scope::Machine {
                &[RiskKind::Elevation]
            } else {
                &[]
            }
        }
    }
}
