use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use larder_core::{Error, ProcessOutput, ProcessRequest, ProcessRunner, Result};
use tokio::io::{AsyncRead, AsyncReadExt};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Runs external processes with stdout/stderr capture and a timeout.
#[derive(Debug, Clone)]
pub struct StdProcessRunner {
    timeout: Duration,
}

impl Default for StdProcessRunner {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl StdProcessRunner {
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }
}

#[async_trait]
impl ProcessRunner for StdProcessRunner {
    async fn run(&self, request: ProcessRequest) -> Result<ProcessOutput> {
        let mut command = tokio::process::Command::new(&request.program);
        command.args(&request.args);
        if let Some(working_dir) = &request.working_dir {
            command.current_dir(working_dir);
        }
        command.stdout(Stdio::piped()).stderr(Stdio::piped());

        #[cfg(unix)]
        command.process_group(0);

        let mut child = command.spawn().map_err(|error| {
            Error::Process(format!("failed to start `{}`: {error}", request.program))
        })?;

        let pid = child.id();
        let stdout_task = tokio::spawn(read_all(child.stdout.take()));
        let stderr_task = tokio::spawn(read_all(child.stderr.take()));

        let status = match tokio::time::timeout(self.timeout, child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(error)) => {
                stdout_task.abort();
                stderr_task.abort();
                kill_tree(pid);
                return Err(Error::Process(format!(
                    "failed to wait for `{}`: {error}",
                    request.program
                )));
            }
            Err(_) => {
                stdout_task.abort();
                stderr_task.abort();
                kill_tree(pid);
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(Error::ProcessTimeout {
                    program: request.program,
                    timeout_ms: self.timeout.as_millis() as u64,
                });
            }
        };

        let stdout = stdout_task
            .await
            .map_err(|error| Error::Process(error.to_string()))?;
        let stderr = stderr_task
            .await
            .map_err(|error| Error::Process(error.to_string()))?;

        Ok(ProcessOutput {
            status_code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

async fn read_all<R>(reader: Option<R>) -> Vec<u8>
where
    R: AsyncRead + Unpin,
{
    let mut buffer = Vec::new();
    if let Some(mut reader) = reader {
        let _ = reader.read_to_end(&mut buffer).await;
    }
    buffer
}

#[cfg(unix)]
fn kill_tree(pid: Option<u32>) {
    if let Some(pid) = pid {
        // SAFETY: the child was started as its own process group, so a
        // negative pid targets that group and nothing outside of it.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

#[cfg(windows)]
fn kill_tree(pid: Option<u32>) {
    if let Some(pid) = pid {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(not(any(unix, windows)))]
fn kill_tree(_pid: Option<u32>) {}
