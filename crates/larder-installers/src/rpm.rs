use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    ElevationAction, ElevationPlan, Error, InstallCtx, InstalledArtifact, Installer, InstallerSpec,
    ProcessRequest, ProcessRunner, Result, Scope, UninstallCtx, UninstallDescriptor,
};

use crate::sha256_file;

/// Installs `linux.rpm` artifacts through `rpm`.
///
/// Only Machine scope is supported; the caller is responsible for elevation.
pub struct LinuxRpmInstaller {
    runner: Arc<dyn ProcessRunner>,
    program: PathBuf,
}

impl LinuxRpmInstaller {
    pub fn new(runner: Arc<dyn ProcessRunner>) -> Self {
        Self {
            runner,
            program: PathBuf::from("/usr/bin/rpm"),
        }
    }

    /// Overrides the elevated `rpm` program.
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }
}

fn remove_args(package: &str) -> Vec<String> {
    vec!["-e".to_owned(), package.to_owned()]
}

#[async_trait]
impl Installer for LinuxRpmInstaller {
    fn kind(&self) -> &'static str {
        "linux.rpm"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        if !matches!(&ctx.artifact.installer, InstallerSpec::LinuxRpm(_)) {
            return Err(Error::Installer(
                "linux.rpm installer received a different installer kind".to_owned(),
            ));
        }

        if ctx.scope != Scope::Machine {
            return Err(Error::Installer(
                "linux.rpm is only supported for machine scope".to_owned(),
            ));
        }

        let output = self
            .runner
            .run(ProcessRequest {
                program: "rpm".to_owned(),
                args: vec!["-i".to_owned(), ctx.fetched.path.display().to_string()],
                working_dir: None,
            })
            .await?;
        ensure_success("rpm", output.status_code)?;

        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }

    async fn uninstall(&self, ctx: &UninstallCtx<'_>) -> Result<()> {
        let UninstallDescriptor::LinuxRpm { package, .. } = ctx.descriptor else {
            return Err(Error::Installer(
                "linux.rpm installer received a different uninstall descriptor".to_owned(),
            ));
        };

        let output = self
            .runner
            .run(ProcessRequest {
                program: "rpm".to_owned(),
                args: remove_args(package),
                working_dir: None,
            })
            .await?;
        ensure_success("rpm", output.status_code)
    }

    fn uninstall_elevation_actions(&self, ctx: &UninstallCtx<'_>) -> Result<Option<ElevationPlan>> {
        let UninstallDescriptor::LinuxRpm { package, .. } = ctx.descriptor else {
            return Err(Error::Installer(
                "linux.rpm installer received a different uninstall descriptor".to_owned(),
            ));
        };

        Ok(Some(ElevationPlan::new(vec![
            ElevationAction::RunProgram {
                program: self.program.clone(),
                args: remove_args(package),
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
