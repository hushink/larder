use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    ElevationAction, ElevationPlan, Error, InstallCtx, InstalledArtifact, Installer, InstallerSpec,
    MacosPkgSpec, ProcessRequest, ProcessRunner, Result, SignatureReport, VerifyCtx,
};

use crate::sha256_file;

/// Installs `macos.pkg` artifacts through the system `installer` tool.
pub struct MacosPkgInstaller {
    runner: Arc<dyn ProcessRunner>,
    program: PathBuf,
}

impl MacosPkgInstaller {
    pub fn new(runner: Arc<dyn ProcessRunner>) -> Self {
        Self {
            runner,
            program: PathBuf::from("/usr/sbin/installer"),
        }
    }

    /// Overrides the elevated installer program. Defaults to `/usr/sbin/installer`.
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }
}

fn pkg_args(spec: &MacosPkgSpec, pkg_path: &Path) -> Vec<String> {
    let target = spec.target.as_deref().unwrap_or("/");
    let mut args = vec![
        "-pkg".to_owned(),
        pkg_path.display().to_string(),
        "-target".to_owned(),
        target.to_owned(),
    ];
    args.extend(spec.args.iter().cloned());
    args
}

#[async_trait]
impl Installer for MacosPkgInstaller {
    fn kind(&self) -> &'static str {
        "macos.pkg"
    }

    fn elevation_actions(&self, ctx: &InstallCtx<'_>) -> Result<Option<ElevationPlan>> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::MacosPkg(spec) => spec,
            _ => {
                return Err(Error::Installer(
                    "macos.pkg installer received a different installer kind".to_owned(),
                ));
            }
        };

        Ok(Some(ElevationPlan::new(vec![
            ElevationAction::RunProgram {
                program: self.program.clone(),
                args: pkg_args(spec, &ctx.fetched.path),
                sha256: sha256_file(&self.program)?,
            },
        ])))
    }

    async fn verify(&self, ctx: &VerifyCtx<'_>) -> Result<SignatureReport> {
        if !matches!(&ctx.artifact.installer, InstallerSpec::MacosPkg(_)) {
            return Ok(SignatureReport::not_applicable());
        }

        let output = match self
            .runner
            .run(ProcessRequest {
                program: "pkgutil".to_owned(),
                args: vec![
                    "--check-signature".to_owned(),
                    ctx.fetched.path.display().to_string(),
                ],
                working_dir: None,
            })
            .await
        {
            Ok(output) => output,
            Err(error) => return Ok(SignatureReport::unavailable(error.to_string())),
        };

        match output.status_code {
            Some(0) => Ok(SignatureReport::verified()),
            Some(code) => Ok(SignatureReport::invalid(format!(
                "pkgutil exited with {code}"
            ))),
            None => Ok(SignatureReport::unavailable(
                "pkgutil was terminated by a signal".to_owned(),
            )),
        }
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::MacosPkg(spec) => spec,
            _ => {
                return Err(Error::Installer(
                    "macos.pkg installer received a different installer kind".to_owned(),
                ));
            }
        };

        let output = self
            .runner
            .run(ProcessRequest {
                program: "installer".to_owned(),
                args: pkg_args(spec, &ctx.fetched.path),
                working_dir: None,
            })
            .await?;

        match output.status_code {
            Some(0) => Ok(InstalledArtifact {
                artifact_id: ctx.artifact.id.clone(),
                files: Vec::new(),
                directories: Vec::new(),
            }),
            Some(code) => Err(Error::Installer(format!("installer exited with {code}"))),
            None => Err(Error::Installer(
                "installer was terminated by a signal".to_owned(),
            )),
        }
    }
}
