use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, ExeTemplate, InstallCtx, InstalledArtifact, Installer, InstallerSpec, ProcessRequest,
    ProcessRunner, Result,
};

/// Installs `windows.exe` artifacts through their silent-install flags.
pub struct WindowsExeInstaller {
    runner: Arc<dyn ProcessRunner>,
}

impl WindowsExeInstaller {
    pub fn new(runner: Arc<dyn ProcessRunner>) -> Self {
        Self { runner }
    }
}

#[async_trait]
impl Installer for WindowsExeInstaller {
    fn kind(&self) -> &'static str {
        "windows.exe"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact> {
        let spec = match &ctx.artifact.installer {
            InstallerSpec::WindowsExe(spec) => spec,
            _ => {
                return Err(Error::Installer(
                    "windows.exe installer received a different installer kind".to_owned(),
                ));
            }
        };

        let mut args = match spec.template {
            ExeTemplate::Nsis => vec!["/S".to_owned()],
            ExeTemplate::Inno => vec![
                "/VERYSILENT".to_owned(),
                "/SUPPRESSMSGBOXES".to_owned(),
                "/NORESTART".to_owned(),
            ],
        };
        args.extend(spec.args.iter().cloned());

        let output = self
            .runner
            .run(ProcessRequest {
                program: ctx.fetched.path.display().to_string(),
                args,
                working_dir: ctx.fetched.path.parent().map(PathBuf::from),
            })
            .await?;

        match output.status_code {
            Some(0) => Ok(InstalledArtifact {
                artifact_id: ctx.artifact.id.clone(),
                files: Vec::new(),
                directories: Vec::new(),
            }),
            Some(3010 | 1641) => Err(Error::RebootRequired),
            Some(1602 | 1223) => Err(Error::UserCancelled),
            Some(code) => Err(Error::Installer(format!("installer exited with {code}"))),
            None => Err(Error::Installer(
                "installer was terminated by a signal".to_owned(),
            )),
        }
    }
}
