#[cfg(not(windows))]
use std::path::PathBuf;

use larder_platform::RestartManagerInspector;

#[cfg(windows)]
#[test]
fn reports_a_process_holding_an_open_file() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("held.bin");
    std::fs::write(&path, b"data").expect("write file");
    let _held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .expect("open exclusive handle");

    let processes = RestartManagerInspector
        .processes_using(&[path])
        .expect("query succeeds");

    assert!(
        processes
            .iter()
            .any(|process| process.pid == std::process::id()),
        "our own process must be reported: {processes:?}"
    );
}

#[cfg(windows)]
#[test]
fn unrelated_files_report_no_processes() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("unused.bin");
    std::fs::write(&path, b"data").expect("write file");

    let processes = RestartManagerInspector
        .processes_using(&[path])
        .expect("query succeeds");

    assert!(processes.is_empty(), "unexpected processes: {processes:?}");
}

#[cfg(windows)]
#[tokio::test]
async fn the_inspector_implements_the_core_seam() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::Arc;

    use larder_core::ProcessInspector;

    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("held.bin");
    std::fs::write(&path, b"data").expect("write file");
    let _held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .expect("open exclusive handle");

    let inspector: Arc<dyn ProcessInspector> = Arc::new(RestartManagerInspector);
    let usages = inspector.processes_using(&[path]).await.expect("query");

    assert!(
        usages.iter().any(|usage| usage.pid == std::process::id()),
        "our own process must be reported: {usages:?}"
    );
}

#[cfg(not(windows))]
#[test]
fn restart_manager_is_unsupported_off_windows() {
    let error = RestartManagerInspector
        .processes_using(&[PathBuf::from("/tmp/unused")])
        .expect_err("Restart Manager is Windows-only");

    assert!(
        matches!(error, larder_core::Error::Unsupported(_)),
        "unexpected error: {error}"
    );
}
