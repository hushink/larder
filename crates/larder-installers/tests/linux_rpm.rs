use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ElevationAction, Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest,
    ProcessOutput, ProcessRequest, ProcessRunner, Scope, UninstallCtx, UninstallDescriptor,
};
use larder_installers::LinuxRpmInstaller;
use sha2::{Digest, Sha256};

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "machine"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.rpm" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = { kind = "linux.rpm", package = "demo-app" }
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

async fn install_rpm(
    installer: &LinuxRpmInstaller,
    rpm_path: &Path,
    install_root: &Path,
    scope: Scope,
) -> Result<InstalledArtifact, Error> {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: rpm_path.to_path_buf(),
        size: 0,
    };

    installer
        .install(&InstallCtx {
            software,
            artifact,
            fetched: &fetched,
            install_root,
            staging_root: &install_root.join(".larder-staging"),
            scope,
        })
        .await
}

#[tokio::test]
async fn machine_rpm_uses_rpm_install() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    let rpm_path = base.path().join("app.rpm");

    let runner = Arc::new(FakeRunner::new(0));
    let installer = LinuxRpmInstaller::new(runner.clone());

    let installed = install_rpm(&installer, &rpm_path, &install_root, Scope::Machine)
        .await
        .expect("install succeeds");

    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].program, "rpm");
    assert_eq!(
        requests[0].args,
        ["-i".to_owned(), rpm_path.display().to_string()]
    );
    assert!(installed.files.is_empty());
}

#[tokio::test]
async fn non_machine_rpm_is_rejected() {
    let base = tempfile::tempdir().expect("base");
    let rpm_path = base.path().join("app.rpm");
    let installer = LinuxRpmInstaller::new(Arc::new(FakeRunner::new(0)));

    let error = install_rpm(&installer, &rpm_path, base.path(), Scope::Private)
        .await
        .expect_err("linux.rpm is only supported for machine scope");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn machine_rpm_uninstall_uses_rpm_remove() {
    let base = tempfile::tempdir().expect("base");
    let runner = Arc::new(FakeRunner::new(0));
    let installer = LinuxRpmInstaller::new(runner.clone());
    let descriptor = UninstallDescriptor::LinuxRpm {
        package: "demo-app".to_owned(),
        scope: Scope::Machine,
    };

    installer
        .uninstall(&UninstallCtx {
            software_id: "demo-app",
            version: "1.0.0",
            scope: Scope::Machine,
            install_root: base.path(),
            descriptor: &descriptor,
        })
        .await
        .expect("uninstall succeeds");

    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].program, "rpm");
    assert_eq!(requests[0].args, ["-e".to_owned(), "demo-app".to_owned()]);
}

#[tokio::test]
async fn machine_rpm_uninstall_elevation_plan_uses_rpm() {
    let base = tempfile::tempdir().expect("base");
    let program = base.path().join("rpm");
    std::fs::write(&program, b"fake rpm").expect("program");
    let installer =
        LinuxRpmInstaller::new(Arc::new(FakeRunner::new(0))).with_program(program.as_path());
    let descriptor = UninstallDescriptor::LinuxRpm {
        package: "demo-app".to_owned(),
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
            assert_eq!(args, &["-e".to_owned(), "demo-app".to_owned()]);
            let mut hasher = Sha256::new();
            hasher.update(b"fake rpm");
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
async fn nonzero_rpm_exit_is_reported() {
    let base = tempfile::tempdir().expect("base");
    let rpm_path = base.path().join("app.rpm");
    let installer = LinuxRpmInstaller::new(Arc::new(FakeRunner::new(1)));

    let error = install_rpm(&installer, &rpm_path, base.path(), Scope::Machine)
        .await
        .expect_err("failure must be reported");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}
