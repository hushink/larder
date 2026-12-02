use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use larder_core::{
    ElevationAction, Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest,
    ProcessOutput, ProcessRequest, ProcessRunner, Scope, UninstallCtx, UninstallDescriptor,
};
use larder_installers::{Delay, WindowsMsiInstaller};
use sha2::{Digest, Sha256};

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = { kind = "windows.msi", product_code = "{GUID}", args = ['INSTALLDIR=C:\App'] }
"#;

struct FakeRunner {
    exit_code: i32,
    requests: Mutex<Vec<ProcessRequest>>,
}

impl FakeRunner {
    fn new(exit_code: i32) -> Self {
        Self {
            exit_code,
            requests: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ProcessRunner for FakeRunner {
    async fn run(&self, request: ProcessRequest) -> Result<ProcessOutput, Error> {
        self.requests.lock().expect("requests lock").push(request);
        Ok(ProcessOutput {
            status_code: Some(self.exit_code),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

struct QueuedRunner {
    codes: Mutex<VecDeque<i32>>,
    requests: Mutex<Vec<ProcessRequest>>,
}

impl QueuedRunner {
    fn new(codes: impl IntoIterator<Item = i32>) -> Self {
        Self {
            codes: Mutex::new(codes.into_iter().collect()),
            requests: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ProcessRunner for QueuedRunner {
    async fn run(&self, request: ProcessRequest) -> Result<ProcessOutput, Error> {
        self.requests.lock().expect("requests lock").push(request);
        let code = self
            .codes
            .lock()
            .expect("codes lock")
            .pop_front()
            .expect("scripted exit code");
        Ok(ProcessOutput {
            status_code: Some(code),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

#[derive(Default)]
struct RecordingDelay {
    waits: Mutex<Vec<Duration>>,
}

#[async_trait]
impl Delay for RecordingDelay {
    async fn wait(&self, duration: Duration) {
        self.waits.lock().expect("waits lock").push(duration);
    }
}

async fn install_msi(
    installer: &WindowsMsiInstaller,
    msi_path: &Path,
    install_root: &Path,
) -> Result<InstalledArtifact, Error> {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: msi_path.to_path_buf(),
        size: 0,
    };

    installer
        .install(&InstallCtx {
            software,
            artifact,
            fetched: &fetched,
            install_root,
            staging_root: &install_root.join(".larder-staging"),
            scope: Scope::Private,
        })
        .await
}

async fn uninstall_msi(
    installer: &WindowsMsiInstaller,
    descriptor: &UninstallDescriptor,
    install_root: &Path,
) -> Result<(), Error> {
    installer
        .uninstall(&UninstallCtx {
            software_id: "demo-app",
            version: "1.0.0",
            scope: Scope::Private,
            install_root,
            descriptor,
        })
        .await
}

#[tokio::test]
async fn msi_uninstall_runs_msiexec_x() {
    let base = tempfile::tempdir().expect("base");
    let runner = Arc::new(FakeRunner::new(0));
    let installer = WindowsMsiInstaller::new(runner.clone());
    let descriptor = UninstallDescriptor::WindowsMsi {
        product_code: "{GUID}".to_owned(),
        scope: Scope::Private,
    };

    uninstall_msi(&installer, &descriptor, base.path())
        .await
        .expect("uninstall succeeds");

    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].program, "msiexec");
    assert_eq!(
        requests[0].args,
        [
            "/x".to_owned(),
            "{GUID}".to_owned(),
            "/qn".to_owned(),
            "/norestart".to_owned(),
        ]
    );
}

#[tokio::test]
async fn msi_uninstall_reports_failure() {
    let base = tempfile::tempdir().expect("base");
    let installer = WindowsMsiInstaller::new(Arc::new(FakeRunner::new(1603)));
    let descriptor = UninstallDescriptor::WindowsMsi {
        product_code: "{GUID}".to_owned(),
        scope: Scope::Private,
    };

    let error = uninstall_msi(&installer, &descriptor, base.path())
        .await
        .expect_err("fatal uninstall exit code must be reported");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn msi_uninstall_elevation_plan_hashes_the_program() {
    let base = tempfile::tempdir().expect("base");
    let program = base.path().join("msiexec.exe");
    std::fs::write(&program, b"fake msiexec").expect("program");
    let installer =
        WindowsMsiInstaller::new(Arc::new(FakeRunner::new(0))).with_program(program.as_path());
    let descriptor = UninstallDescriptor::WindowsMsi {
        product_code: "{GUID}".to_owned(),
        scope: Scope::Machine,
    };

    let plan = installer
        .uninstall_elevation_actions(&UninstallCtx {
            software_id: "demo-app",
            version: "1.0.0",
            scope: Scope::Machine,
            install_root: base.path(),
            descriptor: &descriptor,
        })
        .expect("elevation plan")
        .expect("elevation is required");

    assert_eq!(plan.actions.len(), 1);
    match &plan.actions[0] {
        ElevationAction::RunProgram {
            program: action_program,
            args,
            sha256,
        } => {
            assert_eq!(action_program.as_path(), program.as_path());
            assert_eq!(
                args,
                &[
                    "/x".to_owned(),
                    "{GUID}".to_owned(),
                    "/qn".to_owned(),
                    "/norestart".to_owned(),
                ]
            );
            let mut hasher = Sha256::new();
            hasher.update(b"fake msiexec");
            let expected = hasher
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            assert_eq!(sha256.as_str(), expected.as_str());
        }
        other => panic!("expected RunProgram, got {other:?}"),
    }
}

#[tokio::test]
async fn msi_builds_expected_command_and_reports_success() {
    let base = tempfile::tempdir().expect("base");
    let msi_path = base.path().join("app.msi");
    let runner = Arc::new(FakeRunner::new(0));
    let installer = WindowsMsiInstaller::new(runner.clone());

    let installed = install_msi(&installer, &msi_path, base.path())
        .await
        .expect("msi install succeeds");

    assert_eq!(installed.artifact_id, "app");

    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].program, "msiexec");
    assert_eq!(
        requests[0].args,
        [
            "/i".to_owned(),
            msi_path.display().to_string(),
            "/qn".to_owned(),
            "/norestart".to_owned(),
            "INSTALLDIR=C:\\App".to_owned(),
        ]
    );
}

#[tokio::test]
async fn msi_reports_reboot_required() {
    for exit_code in [3010, 1641] {
        let base = tempfile::tempdir().expect("base");
        let msi_path = base.path().join("app.msi");
        let installer = WindowsMsiInstaller::new(Arc::new(FakeRunner::new(exit_code)));

        let error = install_msi(&installer, &msi_path, base.path())
            .await
            .expect_err("reboot exit code must be reported");

        assert!(
            matches!(error, Error::RebootRequired),
            "exit {exit_code} produced unexpected error: {error}"
        );
    }
}

#[tokio::test]
async fn msi_reports_user_cancellation() {
    let base = tempfile::tempdir().expect("base");
    let msi_path = base.path().join("app.msi");
    let installer = WindowsMsiInstaller::new(Arc::new(FakeRunner::new(1602)));

    let error = install_msi(&installer, &msi_path, base.path())
        .await
        .expect_err("user cancellation must be reported");

    assert!(
        matches!(error, Error::UserCancelled),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn msi_reports_fatal_failure() {
    let base = tempfile::tempdir().expect("base");
    let msi_path = base.path().join("app.msi");
    let installer = WindowsMsiInstaller::new(Arc::new(FakeRunner::new(1603)));

    let error = install_msi(&installer, &msi_path, base.path())
        .await
        .expect_err("fatal exit code must be reported");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn msi_retries_1618_until_success() {
    let base = tempfile::tempdir().expect("base");
    let msi_path = base.path().join("app.msi");
    let runner = Arc::new(QueuedRunner::new([1618, 1618, 0]));
    let delay = Arc::new(RecordingDelay::default());
    let installer = WindowsMsiInstaller::new(runner.clone()).with_delay(delay.clone());

    install_msi(&installer, &msi_path, base.path())
        .await
        .expect("retry succeeds");

    assert_eq!(runner.requests.lock().expect("requests lock").len(), 3);
    assert_eq!(
        *delay.waits.lock().expect("waits lock"),
        [Duration::from_secs(5), Duration::from_secs(10)]
    );
}

#[tokio::test]
async fn msi_exhausts_1618_retries_with_backoff() {
    let base = tempfile::tempdir().expect("base");
    let msi_path = base.path().join("app.msi");
    let runner = Arc::new(FakeRunner::new(1618));
    let delay = Arc::new(RecordingDelay::default());
    let installer = WindowsMsiInstaller::new(runner.clone()).with_delay(delay.clone());

    let error = install_msi(&installer, &msi_path, base.path())
        .await
        .expect_err("exhausted retries must fail");

    assert!(
        matches!(error, Error::Installer(ref message) if message.contains("1618")),
        "unexpected error: {error}"
    );
    assert_eq!(runner.requests.lock().expect("requests lock").len(), 6);
    assert_eq!(
        *delay.waits.lock().expect("waits lock"),
        [
            Duration::from_secs(5),
            Duration::from_secs(10),
            Duration::from_secs(20),
            Duration::from_secs(40),
            Duration::from_secs(80),
        ]
    );
}

#[tokio::test]
async fn msi_does_not_retry_other_failures() {
    let base = tempfile::tempdir().expect("base");
    let msi_path = base.path().join("app.msi");
    let runner = Arc::new(FakeRunner::new(1603));
    let delay = Arc::new(RecordingDelay::default());
    let installer = WindowsMsiInstaller::new(runner.clone()).with_delay(delay.clone());

    install_msi(&installer, &msi_path, base.path())
        .await
        .expect_err("fatal failure must not retry");

    assert_eq!(runner.requests.lock().expect("requests lock").len(), 1);
    assert!(delay.waits.lock().expect("waits lock").is_empty());
}
