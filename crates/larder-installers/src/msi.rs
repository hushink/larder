use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use larder_core::{
    ElevationAction, ElevationPlan, Error, InstallCtx, InstalledArtifact, Installer, InstallerSpec,
    ProcessRequest, ProcessRunner, Result, UninstallCtx, UninstallDescriptor,
};

use crate::delay::{Delay, TokioDelay};
use crate::sha256_file;

const MSI_ALREADY_RUNNING: i32 = 1618;
const MAX_RETRIES: u32 = 5;
const INITIAL_BACKOFF: Duration = Duration::from_secs(5);

/// Installs `windows.msi` artifacts through `msiexec`.
pub struct WindowsMsiInstaller {
    runner: Arc<dyn ProcessRunner>,
    delay: Arc<dyn Delay>,
    program: PathBuf,
}

impl WindowsMsiInstaller {
    pub fn new(runner: Arc<dyn ProcessRunner>) -> Self {
        Self {
            runner,
            delay: Arc::new(TokioDelay),
            program: default_msiexec_program(),
        }
    }

    /// Overrides the retry delay; tests use this to avoid real waits.
    pub fn with_delay(mut self, delay: Arc<dyn Delay>) -> Self {
        self.delay = delay;
        self
    }

    /// Overrides the elevated `msiexec` program.
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }
}

fn default_msiexec_program() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("SystemRoot")
            .map(|root| PathBuf::from(root).join("System32").join("msiexec.exe"))
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\msiexec.exe"))
    }

    #[cfg(not(windows))]
    {
        PathBuf::from("msiexec.exe")
    }
}

fn uninstall_args(product_code: &str) -> Vec<String> {
    vec![
        "/x".to_owned(),
        product_code.to_owned(),
        "/qn".to_owned(),
        "/norestart".to_owned(),
    ]
}

#[async_trait]
impl Installer for WindowsMsiInstaller {
    fn kind(&self) -> &'static str {
        "windows.msi"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::WindowsMsi(spec) => spec,
            _ => {
                return Err(Error::Installer(
                    "windows.msi installer received a different installer kind".to_owned(),
                ));
            }
        };

        let mut args = vec![
            "/i".to_owned(),
            ctx.fetched.path.display().to_string(),
            "/qn".to_owned(),
            "/norestart".to_owned(),
        ];
        args.extend(spec.args.iter().cloned());

        let mut retries = 0_u32;
        loop {
            let output = self
                .runner
                .run(ProcessRequest {
                    program: "msiexec".to_owned(),
                    args: args.clone(),
                    working_dir: None,
                })
                .await?;

            match output.status_code {
                Some(MSI_ALREADY_RUNNING) if retries < MAX_RETRIES => {
                    let backoff = INITIAL_BACKOFF * 2_u32.pow(retries);
                    self.delay.wait(backoff).await;
                    retries += 1;
                }
                Some(0) => {
                    return Ok(InstalledArtifact {
                        artifact_id: ctx.artifact.id.clone(),
                        files: Vec::new(),
                        directories: Vec::new(),
                    });
                }
                Some(3010 | 1641) => return Err(Error::RebootRequired),
                Some(1602) => return Err(Error::UserCancelled),
                Some(MSI_ALREADY_RUNNING) => {
                    return Err(Error::Installer(
                        "another installation is already in progress (1618)".to_owned(),
                    ));
                }
                Some(1603) => {
                    return Err(Error::Installer("msiexec failed with 1603".to_owned()));
                }
                Some(code) => {
                    return Err(Error::Installer(format!("msiexec exited with {code}")));
                }
                None => {
                    return Err(Error::Installer(
                        "msiexec was terminated by a signal".to_owned(),
                    ));
                }
            }
        }
    }

    async fn uninstall(&self, ctx: &UninstallCtx<'_>) -> Result<()> {
        let UninstallDescriptor::WindowsMsi { product_code, .. } = ctx.descriptor else {
            return Err(Error::Installer(
                "windows.msi installer received a different uninstall descriptor".to_owned(),
            ));
        };

        let output = self
            .runner
            .run(ProcessRequest {
                program: "msiexec".to_owned(),
                args: uninstall_args(product_code),
                working_dir: None,
            })
            .await?;

        match output.status_code {
            Some(0) => Ok(()),
            Some(3010 | 1641) => Err(Error::RebootRequired),
            Some(1602) => Err(Error::UserCancelled),
            Some(code) => Err(Error::Installer(format!(
                "msiexec uninstall exited with {code}"
            ))),
            None => Err(Error::Installer(
                "msiexec was terminated by a signal".to_owned(),
            )),
        }
    }

    fn uninstall_elevation_actions(&self, ctx: &UninstallCtx<'_>) -> Result<Option<ElevationPlan>> {
        let UninstallDescriptor::WindowsMsi { product_code, .. } = ctx.descriptor else {
            return Err(Error::Installer(
                "windows.msi installer received a different uninstall descriptor".to_owned(),
            ));
        };

        Ok(Some(ElevationPlan::new(vec![
            ElevationAction::RunProgram {
                program: self.program.clone(),
                args: uninstall_args(product_code),
                sha256: sha256_file(&self.program)?,
            },
        ])))
    }
}
