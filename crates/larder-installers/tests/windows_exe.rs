use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest, ProcessOutput,
    ProcessRequest, ProcessRunner, Scope,
};
use larder_installers::WindowsExeInstaller;

fn manifest_with(installer: &str) -> String {
    format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/app.exe" }}
verify = {{ sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }}
installer = {{ {installer} }}
"#
    )
}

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

async fn run_install(
    installer_spec: &str,
    exit_code: i32,
) -> (
    Result<InstalledArtifact, Error>,
    Vec<ProcessRequest>,
    PathBuf,
) {
    let base = tempfile::tempdir().expect("base");
    let exe = base.path().join("app.exe");
    let runner = Arc::new(FakeRunner::new(exit_code));
    let installer = WindowsExeInstaller::new(runner.clone());

    let manifest = Manifest::from_toml(&manifest_with(installer_spec)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(base.path());
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: exe.clone(),
        size: 0,
    };

    let result = installer
        .install(&InstallCtx {
            software,
            artifact,
            fetched: &fetched,
            install_root: base.path(),
            staging_root: &base.path().join(".larder-staging"),
            scope: Scope::Private,
        })
        .await;

    let requests = runner.requests.lock().expect("requests lock").clone();
    (result, requests, exe)
}

#[tokio::test]
async fn nsis_default_args_are_used() {
    let (result, requests, exe) = run_install(r#"kind = "windows.exe""#, 0).await;

    let installed = result.expect("install succeeds");
    assert_eq!(installed.artifact_id, "app");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].program, exe.display().to_string());
    assert_eq!(requests[0].args, ["/S"]);
}

#[tokio::test]
async fn inno_default_args_are_used() {
    let (result, requests, _) = run_install(r#"kind = "windows.exe", template = "inno""#, 0).await;

    result.expect("install succeeds");
    assert_eq!(
        requests[0].args,
        ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]
    );
}

#[tokio::test]
async fn extra_args_are_appended() {
    let (result, requests, _) = run_install(
        r#"kind = "windows.exe", template = "inno", args = ['/D=C:\App']"#,
        0,
    )
    .await;

    result.expect("install succeeds");
    assert_eq!(
        requests[0].args,
        [
            "/VERYSILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/D=C:\\App"
        ]
    );
}

#[tokio::test]
async fn reboot_exit_codes_are_reported() {
    for exit_code in [3010, 1641] {
        let (result, _, _) = run_install(r#"kind = "windows.exe""#, exit_code).await;

        let error = result.expect_err("reboot exit code must be reported");
        assert!(
            matches!(error, Error::RebootRequired),
            "exit {exit_code} produced unexpected error: {error}"
        );
    }
}

#[tokio::test]
async fn cancellation_exit_codes_are_reported() {
    for exit_code in [1602, 1223] {
        let (result, _, _) = run_install(r#"kind = "windows.exe""#, exit_code).await;

        let error = result.expect_err("cancellation exit code must be reported");
        assert!(
            matches!(error, Error::UserCancelled),
            "exit {exit_code} produced unexpected error: {error}"
        );
    }
}

#[tokio::test]
async fn fatal_exit_code_is_reported() {
    let (result, _, _) = run_install(r#"kind = "windows.exe""#, 1).await;

    let error = result.expect_err("fatal exit code must be reported");
    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}
