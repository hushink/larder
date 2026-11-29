use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    ElevationAction, ElevationPlan, Error, InstallCtx, InstalledArtifact, InstalledFile, Installer,
    InstallerSpec, ProcessRequest, ProcessRunner, Result, Scope, UninstallCtx, UninstallDescriptor,
};

use crate::sha256_file;

/// Installs `linux.deb` artifacts.
///
/// Private/User scopes extract the package payload with `dpkg-deb -x` and never
/// touch the system package database. Machine scope runs `dpkg -i`; the caller
/// is responsible for elevation.
pub struct LinuxDebInstaller {
    runner: Arc<dyn ProcessRunner>,
    program: PathBuf,
}

impl LinuxDebInstaller {
    pub fn new(runner: Arc<dyn ProcessRunner>) -> Self {
        Self {
            runner,
            program: PathBuf::from("/usr/bin/dpkg"),
        }
    }

    /// Overrides the elevated `dpkg` program.
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }
}

fn uninstall_args(package: &str) -> Vec<String> {
    vec!["-r".to_owned(), package.to_owned()]
}

#[async_trait]
impl Installer for LinuxDebInstaller {
    fn kind(&self) -> &'static str {
        "linux.deb"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::LinuxDeb(spec) => spec,
            _ => {
                return Err(Error::Installer(
                    "linux.deb installer received a different installer kind".to_owned(),
                ));
            }
        };

        match ctx.scope {
            Scope::Machine => {
                let output = self
                    .runner
                    .run(ProcessRequest {
                        program: "dpkg".to_owned(),
                        args: vec!["-i".to_owned(), ctx.fetched.path.display().to_string()],
                        working_dir: None,
                    })
                    .await?;
                ensure_success("dpkg", output.status_code)?;

                Ok(InstalledArtifact {
                    artifact_id: ctx.artifact.id.clone(),
                    files: Vec::new(),
                    directories: Vec::new(),
                })
            }
            Scope::Private | Scope::User => {
                let destination = match &spec.install_to {
                    Some(relative) => ctx.install_root.join(relative),
                    None => ctx.install_root.to_path_buf(),
                };
                let existed = destination.exists();
                std::fs::create_dir_all(&destination)?;

                let output = self
                    .runner
                    .run(ProcessRequest {
                        program: "dpkg-deb".to_owned(),
                        args: vec![
                            "-x".to_owned(),
                            ctx.fetched.path.display().to_string(),
                            destination.display().to_string(),
                        ],
                        working_dir: None,
                    })
                    .await?;
                ensure_success("dpkg-deb", output.status_code)?;

                let (files, mut directories) = collect_tree(&destination)?;
                if !existed && destination.as_path() != ctx.install_root {
                    directories.push(destination);
                }

                Ok(InstalledArtifact {
                    artifact_id: ctx.artifact.id.clone(),
                    files,
                    directories,
                })
            }
        }
    }

    async fn uninstall(&self, ctx: &UninstallCtx<'_>) -> Result<()> {
        let UninstallDescriptor::LinuxDeb { package, .. } = ctx.descriptor else {
            return Err(Error::Installer(
                "linux.deb installer received a different uninstall descriptor".to_owned(),
            ));
        };

        let output = self
            .runner
            .run(ProcessRequest {
                program: "dpkg".to_owned(),
                args: uninstall_args(package),
                working_dir: None,
            })
            .await?;
        ensure_success("dpkg", output.status_code)
    }

    fn uninstall_elevation_actions(&self, ctx: &UninstallCtx<'_>) -> Result<Option<ElevationPlan>> {
        let UninstallDescriptor::LinuxDeb { package, .. } = ctx.descriptor else {
            return Err(Error::Installer(
                "linux.deb installer received a different uninstall descriptor".to_owned(),
            ));
        };

        Ok(Some(ElevationPlan::new(vec![
            ElevationAction::RunProgram {
                program: self.program.clone(),
                args: uninstall_args(package),
                sha256: sha256_file(&self.program)?,
            },
        ])))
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

fn collect_tree(root: &Path) -> Result<(Vec<InstalledFile>, Vec<PathBuf>)> {
    let mut files = Vec::new();
    let mut directories = Vec::new();

    if !root.exists() {
        return Ok((files, directories));
    }

    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;

            if file_type.is_dir() {
                directories.push(path.clone());
                stack.push(path);
            } else if file_type.is_file() || file_type.is_symlink() {
                files.push(InstalledFile { path });
            }
        }
    }

    files.sort_by(|left, right| left.path.cmp(&right.path));
    directories.sort();
    Ok((files, directories))
}
