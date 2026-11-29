//! Default elevation action executor.

use async_trait::async_trait;
use larder_core::{ElevationAction, ElevationActionExecutor, Error, Result};

/// Executes approved elevation actions with standard filesystem operations.
#[derive(Debug, Clone, Copy, Default)]
pub struct StdElevationActionExecutor;

#[async_trait]
impl ElevationActionExecutor for StdElevationActionExecutor {
    async fn execute(&self, action: &ElevationAction) -> Result<()> {
        match action {
            ElevationAction::CreateDir { path } => {
                tokio::fs::create_dir_all(path).await?;
            }
            ElevationAction::WriteFile { path, contents } => {
                tokio::fs::write(path, contents).await?;
            }
            ElevationAction::RunProgram { program, args, .. } => {
                let status = tokio::process::Command::new(program)
                    .args(args)
                    .status()
                    .await?;
                if !status.success() {
                    let outcome = status
                        .code()
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "a signal".to_owned());
                    return Err(Error::Elevation(format!(
                        "program `{}` exited with {outcome}",
                        program.display()
                    )));
                }
            }
        }

        Ok(())
    }
}
