use larder_core::{
    ElevationAction, ElevationActionExecutor, ElevationEnvelope, ElevationPlan, Error,
    execute_elevation,
};
use larder_platform::StdElevationActionExecutor;

#[tokio::test]
async fn creates_declared_directories() {
    let root = tempfile::tempdir().expect("root");
    let directory = root.path().join("a").join("b");

    let plan = ElevationPlan::new(vec![ElevationAction::CreateDir {
        path: directory.clone(),
    }]);
    let envelope = ElevationEnvelope::new(plan, "nonce-1", u64::MAX).expect("envelope");

    execute_elevation(&envelope, None, &StdElevationActionExecutor)
        .await
        .expect("execute elevation");

    assert!(directory.is_dir());
}

#[tokio::test]
async fn writes_declared_files() {
    let root = tempfile::tempdir().expect("root");
    let directory = root.path().join("app");
    let file = directory.join("hello.txt");

    let plan = ElevationPlan::new(vec![
        ElevationAction::CreateDir {
            path: directory.clone(),
        },
        ElevationAction::WriteFile {
            path: file.clone(),
            contents: b"hello".to_vec(),
        },
    ]);
    let envelope = ElevationEnvelope::new(plan, "nonce-1", u64::MAX).expect("envelope");

    execute_elevation(&envelope, None, &StdElevationActionExecutor)
        .await
        .expect("execute elevation");

    assert_eq!(std::fs::read(&file).expect("read file"), b"hello");
}

#[cfg(windows)]
#[tokio::test]
async fn runs_declared_programs() {
    let system_root = std::env::var_os("SystemRoot").expect("SystemRoot");
    let program = std::path::PathBuf::from(system_root)
        .join("System32")
        .join("cmd.exe");

    StdElevationActionExecutor
        .execute(&ElevationAction::RunProgram {
            program,
            args: vec!["/C".to_owned(), "exit 0".to_owned()],
            sha256: String::new(),
        })
        .await
        .expect("declared program runs");
}

#[cfg(windows)]
#[tokio::test]
async fn reports_non_zero_program_exit() {
    let system_root = std::env::var_os("SystemRoot").expect("SystemRoot");
    let program = std::path::PathBuf::from(system_root)
        .join("System32")
        .join("cmd.exe");

    let error = StdElevationActionExecutor
        .execute(&ElevationAction::RunProgram {
            program,
            args: vec!["/C".to_owned(), "exit 3".to_owned()],
            sha256: String::new(),
        })
        .await
        .expect_err("non-zero exit must fail");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn runs_declared_programs() {
    StdElevationActionExecutor
        .execute(&ElevationAction::RunProgram {
            program: std::path::PathBuf::from("/bin/sh"),
            args: vec!["-c".to_owned(), "exit 0".to_owned()],
            sha256: String::new(),
        })
        .await
        .expect("declared program runs");
}

#[cfg(unix)]
#[tokio::test]
async fn reports_non_zero_program_exit() {
    let error = StdElevationActionExecutor
        .execute(&ElevationAction::RunProgram {
            program: std::path::PathBuf::from("/bin/sh"),
            args: vec!["-c".to_owned(), "exit 3".to_owned()],
            sha256: String::new(),
        })
        .await
        .expect_err("non-zero exit must fail");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn write_requires_existing_parent() {
    let root = tempfile::tempdir().expect("root");
    let file = root.path().join("missing").join("hello.txt");

    let plan = ElevationPlan::new(vec![ElevationAction::WriteFile {
        path: file.clone(),
        contents: b"hello".to_vec(),
    }]);
    let envelope = ElevationEnvelope::new(plan, "nonce-1", u64::MAX).expect("envelope");

    let error = execute_elevation(&envelope, None, &StdElevationActionExecutor)
        .await
        .expect_err("missing parent must fail");

    assert!(matches!(error, Error::Io(_)), "unexpected error: {error}");
    assert!(!file.exists());
}
