use std::time::{Duration, Instant};

use larder_core::{Error, ProcessRequest, ProcessRunner};
use larder_platform::StdProcessRunner;

#[cfg(windows)]
fn shell_command(script: &str) -> ProcessRequest {
    ProcessRequest {
        program: "cmd".to_owned(),
        args: vec!["/C".to_owned(), script.to_owned()],
        working_dir: None,
    }
}

#[cfg(unix)]
fn shell_command(script: &str) -> ProcessRequest {
    ProcessRequest {
        program: "sh".to_owned(),
        args: vec!["-c".to_owned(), script.to_owned()],
        working_dir: None,
    }
}

#[cfg(windows)]
fn long_running_command() -> ProcessRequest {
    shell_command("ping -n 10 127.0.0.1 > NUL")
}

#[cfg(unix)]
fn long_running_command() -> ProcessRequest {
    shell_command("sleep 10")
}

#[tokio::test]
async fn reports_non_zero_exit_code() {
    let runner = StdProcessRunner::default();

    let output = runner
        .run(shell_command("exit 3"))
        .await
        .expect("process runs");

    assert_eq!(output.status_code, Some(3));
}

#[tokio::test]
async fn captures_stdout() {
    let runner = StdProcessRunner::default();

    let output = runner
        .run(shell_command("echo hello"))
        .await
        .expect("process runs");

    assert_eq!(output.status_code, Some(0));
    assert!(
        output.stdout.contains("hello"),
        "stdout was: {:?}",
        output.stdout
    );
}

#[tokio::test]
async fn truncates_oversized_output_and_keeps_the_tail() {
    let runner = StdProcessRunner::default().with_output_limit(1024);
    let payload = format!("{}END", "x".repeat(4096));

    let output = runner
        .run(shell_command(&format!("echo {payload}")))
        .await
        .expect("process runs");

    assert!(
        output.stdout.len() <= 1024,
        "stdout was {} bytes; the configured limit is 1024",
        output.stdout.len()
    );
    assert!(
        output.stdout.contains("END"),
        "the tail of oversized output must be kept, got: {:?}",
        &output.stdout[..output.stdout.len().min(80)]
    );
}

#[tokio::test]
async fn times_out_and_kills_process_tree() {
    let runner = StdProcessRunner::new(Duration::from_millis(100));
    let started = Instant::now();

    let error = runner
        .run(long_running_command())
        .await
        .expect_err("long process must time out");

    assert!(
        matches!(error, Error::ProcessTimeout { .. }),
        "unexpected error: {error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "timeout took {:?}",
        started.elapsed()
    );
}
