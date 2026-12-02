use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ElevationAction, Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest,
    ProcessOutput, ProcessRequest, ProcessRunner, Scope, SignatureReport, SignatureStatus,
    VerifyCtx,
};
use larder_installers::MacosPkgInstaller;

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
source = {{ url = "https://example.com/app.pkg" }}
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
    let pkg = base.path().join("app.pkg");
    let runner = Arc::new(FakeRunner::new(exit_code));
    let installer = MacosPkgInstaller::new(runner.clone());

    let manifest = Manifest::from_toml(&manifest_with(installer_spec)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(base.path());
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: pkg.clone(),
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
    (result, requests, pkg)
}

struct FailingRunner;

#[async_trait]
impl ProcessRunner for FailingRunner {
    async fn run(&self, _request: ProcessRequest) -> Result<ProcessOutput, Error> {
        Err(Error::Process("pkgutil is missing".to_owned()))
    }
}

async fn verify_pkg(exit_code: i32) -> (SignatureReport, Vec<ProcessRequest>, PathBuf) {
    let base = tempfile::tempdir().expect("base");
    let pkg = base.path().join("app.pkg");
    let runner = Arc::new(FakeRunner::new(exit_code));
    let installer = MacosPkgInstaller::new(runner.clone());

    let manifest = Manifest::from_toml(&manifest_with(r#"kind = "macos.pkg""#)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(base.path());
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: pkg.clone(),
        size: 0,
    };

    let report = installer
        .verify(&VerifyCtx {
            software,
            artifact,
            fetched: &fetched,
            install_root: base.path(),
            scope: Scope::Private,
        })
        .await
        .expect("verify succeeds");

    let requests = runner.requests.lock().expect("requests lock").clone();
    (report, requests, pkg)
}

#[tokio::test]
async fn pkg_verify_reports_a_signed_package() {
    let (report, requests, pkg) = verify_pkg(0).await;

    assert_eq!(report.status, SignatureStatus::Verified);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].program, "pkgutil");
    assert_eq!(
        requests[0].args,
        ["--check-signature".to_owned(), pkg.display().to_string()]
    );
}

#[tokio::test]
async fn pkg_verify_reports_invalid_signature() {
    let (report, _, _) = verify_pkg(1).await;

    assert_eq!(report.status, SignatureStatus::Invalid);
    assert!(
        report
            .message
            .as_deref()
            .is_some_and(|message| message.contains('1')),
        "unexpected message: {:?}",
        report.message
    );
}

#[tokio::test]
async fn pkg_verify_reports_unavailable_when_the_runner_fails() {
    let base = tempfile::tempdir().expect("base");
    let pkg = base.path().join("app.pkg");
    let installer = MacosPkgInstaller::new(Arc::new(FailingRunner));

    let manifest = Manifest::from_toml(&manifest_with(r#"kind = "macos.pkg""#)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(base.path());
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact { path: pkg, size: 0 };

    let report = installer
        .verify(&VerifyCtx {
            software,
            artifact,
            fetched: &fetched,
            install_root: base.path(),
            scope: Scope::Private,
        })
        .await
        .expect("verify succeeds");

    assert_eq!(report.status, SignatureStatus::Unavailable);
}

#[tokio::test]
async fn pkg_builds_expected_command() {
    let (result, requests, pkg) = run_install(r#"kind = "macos.pkg""#, 0).await;

    let installed = result.expect("install succeeds");
    assert_eq!(installed.artifact_id, "app");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].program, "installer");
    assert_eq!(
        requests[0].args,
        [
            "-pkg".to_owned(),
            pkg.display().to_string(),
            "-target".to_owned(),
            "/".to_owned(),
        ]
    );
}

#[tokio::test]
async fn pkg_uses_manifest_target_and_extra_args() {
    let (result, requests, pkg) = run_install(
        r#"kind = "macos.pkg", target = "/Volumes/Data", args = ["-verbose", "-allowUntrusted"]"#,
        0,
    )
    .await;

    result.expect("install succeeds");
    assert_eq!(
        requests[0].args,
        [
            "-pkg".to_owned(),
            pkg.display().to_string(),
            "-target".to_owned(),
            "/Volumes/Data".to_owned(),
            "-verbose".to_owned(),
            "-allowUntrusted".to_owned(),
        ]
    );
}

#[tokio::test]
async fn pkg_reports_failure() {
    let (result, _, _) = run_install(r#"kind = "macos.pkg""#, 1).await;

    let error = result.expect_err("failure must be reported");
    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn pkg_elevation_plan_declares_the_installer_program() {
    const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    let base = tempfile::tempdir().expect("base");
    let pkg = base.path().join("app.pkg");
    let program = base.path().join("fake-installer");
    std::fs::write(&program, b"hello").expect("write program");

    let installer =
        MacosPkgInstaller::new(Arc::new(FakeRunner::new(0))).with_program(program.clone());

    let manifest = Manifest::from_toml(&manifest_with(
        r#"kind = "macos.pkg", target = "/Volumes/Data", args = ["-verbose"]"#,
    ))
    .expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(base.path());
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: pkg.clone(),
        size: 0,
    };

    let elevation = installer
        .elevation_actions(&InstallCtx {
            software,
            artifact,
            fetched: &fetched,
            install_root: base.path(),
            staging_root: &base.path().join(".larder-staging"),
            scope: Scope::Private,
        })
        .expect("elevation plan")
        .expect("pkg requires elevation");

    assert_eq!(
        elevation.actions,
        [ElevationAction::RunProgram {
            program,
            args: vec![
                "-pkg".to_owned(),
                pkg.display().to_string(),
                "-target".to_owned(),
                "/Volumes/Data".to_owned(),
                "-verbose".to_owned(),
            ],
            sha256: HELLO_SHA256.to_owned(),
        }]
    );
}
