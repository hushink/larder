use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, InstallCtx, InstalledArtifact, InstalledFile, Installer, InstallerSpec, ProcessRequest,
    ProcessRunner, QuarantineCtx, Result, SignatureReport, VerifyCtx,
};

/// Installs `macos.dmg` artifacts by mounting the image and copying the `.app`.
pub struct MacosDmgInstaller {
    runner: Arc<dyn ProcessRunner>,
}

impl MacosDmgInstaller {
    pub fn new(runner: Arc<dyn ProcessRunner>) -> Self {
        Self { runner }
    }
}

#[async_trait]
impl Installer for MacosDmgInstaller {
    fn kind(&self) -> &'static str {
        "macos.dmg"
    }

    async fn verify(&self, ctx: &VerifyCtx<'_>) -> Result<SignatureReport> {
        if !matches!(&ctx.artifact.installer, InstallerSpec::MacosDmg(_)) {
            return Ok(SignatureReport::not_applicable());
        }

        let mount = ctx
            .install_root
            .join(format!(".larder-dmg-verify-{}", ctx.artifact.id));
        let _ = std::fs::remove_dir_all(&mount);
        std::fs::create_dir_all(&mount)?;

        let attach = match self
            .runner
            .run(ProcessRequest {
                program: "hdiutil".to_owned(),
                args: vec![
                    "attach".to_owned(),
                    "-readonly".to_owned(),
                    "-nobrowse".to_owned(),
                    "-mountpoint".to_owned(),
                    mount.display().to_string(),
                    ctx.fetched.path.display().to_string(),
                ],
                working_dir: None,
            })
            .await
        {
            Ok(output) => output,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&mount);
                return Ok(SignatureReport::unavailable(error.to_string()));
            }
        };
        match attach.status_code {
            Some(0) => {}
            Some(code) => {
                let _ = std::fs::remove_dir_all(&mount);
                return Ok(SignatureReport::unavailable(format!(
                    "hdiutil attach exited with {code}"
                )));
            }
            None => {
                let _ = std::fs::remove_dir_all(&mount);
                return Ok(SignatureReport::unavailable(
                    "hdiutil attach was terminated by a signal".to_owned(),
                ));
            }
        }

        let app = find_app(&mount);
        let report = match &app {
            Ok(app) => match self
                .runner
                .run(ProcessRequest {
                    program: "codesign".to_owned(),
                    args: vec![
                        "--verify".to_owned(),
                        "--deep".to_owned(),
                        "--strict".to_owned(),
                        app.display().to_string(),
                    ],
                    working_dir: None,
                })
                .await
            {
                Ok(output) => match output.status_code {
                    Some(0) => SignatureReport::verified(),
                    Some(code) => SignatureReport::invalid(format!("codesign exited with {code}")),
                    None => SignatureReport::unavailable(
                        "codesign was terminated by a signal".to_owned(),
                    ),
                },
                Err(error) => SignatureReport::unavailable(error.to_string()),
            },
            Err(error) => SignatureReport::invalid(error.to_string()),
        };

        let detach = self
            .runner
            .run(ProcessRequest {
                program: "hdiutil".to_owned(),
                args: vec!["detach".to_owned(), mount.display().to_string()],
                working_dir: None,
            })
            .await;
        let _ = std::fs::remove_dir_all(&mount);
        ensure_success("hdiutil detach", detach?.status_code)?;

        Ok(report)
    }

    async fn strip_quarantine(&self, ctx: &QuarantineCtx<'_>) -> Result<()> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::MacosDmg(spec) => spec,
            _ => return Ok(()),
        };

        let destination = match &spec.install_to {
            Some(relative) => ctx.install_root.join(relative),
            None => ctx.install_root.to_path_buf(),
        };

        let output = self
            .runner
            .run(ProcessRequest {
                program: "xattr".to_owned(),
                args: vec![
                    "-dr".to_owned(),
                    "com.apple.quarantine".to_owned(),
                    destination.display().to_string(),
                ],
                working_dir: None,
            })
            .await?;
        ensure_success("xattr", output.status_code)
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::MacosDmg(spec) => spec,
            _ => {
                return Err(Error::Installer(
                    "macos.dmg installer received a different installer kind".to_owned(),
                ));
            }
        };

        let destination = match &spec.install_to {
            Some(relative) => ctx.install_root.join(relative),
            None => ctx.install_root.to_path_buf(),
        };

        let mount = ctx
            .install_root
            .join(format!(".larder-dmg-{}", ctx.artifact.id));
        if mount.exists() {
            let _ = std::fs::remove_dir(&mount);
        }
        std::fs::create_dir_all(&mount)?;

        let attach = self
            .runner
            .run(ProcessRequest {
                program: "hdiutil".to_owned(),
                args: vec![
                    "attach".to_owned(),
                    "-readonly".to_owned(),
                    "-nobrowse".to_owned(),
                    "-mountpoint".to_owned(),
                    mount.display().to_string(),
                    ctx.fetched.path.display().to_string(),
                ],
                working_dir: None,
            })
            .await;

        let attach = match attach {
            Ok(output) => output,
            Err(error) => {
                let _ = std::fs::remove_dir(&mount);
                return Err(error);
            }
        };
        if let Err(error) = ensure_success("hdiutil attach", attach.status_code) {
            let _ = std::fs::remove_dir(&mount);
            return Err(error);
        }

        let operation = find_and_copy(&mount, &destination, ctx.install_root);
        let detach = self
            .runner
            .run(ProcessRequest {
                program: "hdiutil".to_owned(),
                args: vec!["detach".to_owned(), mount.display().to_string()],
                working_dir: None,
            })
            .await;

        let _ = std::fs::remove_dir(&mount);

        let (files, directories) = operation?;
        ensure_success("hdiutil detach", detach?.status_code)?;

        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: files
                .into_iter()
                .map(|path| InstalledFile { path })
                .collect(),
            directories: directories.into_iter().collect(),
        })
    }
}

fn ensure_success(program: &str, status_code: Option<i32>) -> Result<()> {
    match status_code {
        Some(0) => Ok(()),
        Some(code) => Err(Error::Installer(format!("{program} exited with {code}"))),
        None => Err(Error::Installer(format!(
            "{program} was terminated by a signal"
        ))),
    }
}

fn find_and_copy(
    mount: &Path,
    destination: &Path,
    install_root: &Path,
) -> Result<(BTreeSet<PathBuf>, BTreeSet<PathBuf>)> {
    let app = find_app(mount)?;
    let name = app
        .file_name()
        .ok_or_else(|| Error::Installer("app bundle has no name".to_owned()))?;

    let mut files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    create_tracked(destination, install_root, &mut directories)?;
    copy_tree(
        &app,
        &destination.join(name),
        &app,
        install_root,
        &mut files,
        &mut directories,
    )?;

    Ok((files, directories))
}

fn find_app(mount: &Path) -> Result<PathBuf> {
    for entry in std::fs::read_dir(mount)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry
                .path()
                .extension()
                .map(|extension| extension == "app")
                .unwrap_or(false)
        {
            return Ok(entry.path());
        }
    }

    Err(Error::Installer("dmg contains no .app bundle".to_owned()))
}

fn copy_tree(
    source: &Path,
    target: &Path,
    bundle_root: &Path,
    install_root: &Path,
    files: &mut BTreeSet<PathBuf>,
    directories: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    let file_type = std::fs::symlink_metadata(source)?.file_type();

    if file_type.is_dir() {
        create_tracked(target, install_root, directories)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_tree(
                &entry.path(),
                &target.join(entry.file_name()),
                bundle_root,
                install_root,
                files,
                directories,
            )?;
        }
    } else if file_type.is_symlink() {
        let link = std::fs::read_link(source)?;
        if link.is_absolute() || link.as_os_str().is_empty() {
            return Err(Error::Installer(format!(
                "symlink `{}` has an unsafe target",
                source.display()
            )));
        }

        let parent = source.parent().unwrap_or(bundle_root);
        let resolved = normalize_path(&parent.join(&link)).ok_or_else(|| {
            Error::Installer(format!(
                "symlink `{}` escapes the app bundle",
                source.display()
            ))
        })?;
        if !resolved.starts_with(bundle_root) {
            return Err(Error::Installer(format!(
                "symlink `{}` escapes the app bundle",
                source.display()
            )));
        }

        #[cfg(unix)]
        {
            if let Some(parent) = target.parent() {
                create_tracked(parent, install_root, directories)?;
            }
            std::os::unix::fs::symlink(&link, target)?;
            files.insert(target.to_path_buf());
        }
        #[cfg(not(unix))]
        {
            return Err(Error::Installer(format!(
                "symlink `{}` is not supported on this platform",
                source.display()
            )));
        }
    } else if file_type.is_file() {
        if let Some(parent) = target.parent() {
            create_tracked(parent, install_root, directories)?;
        }
        std::fs::copy(source, target)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mode = std::fs::metadata(source)?.permissions().mode() & 0o777;
            let mut permissions = std::fs::metadata(target)?.permissions();
            permissions.set_mode(mode);
            std::fs::set_permissions(target, permissions)?;
        }

        files.insert(target.to_path_buf());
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
            directories.insert(path.to_path_buf());
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.into()),
    }
}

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
