use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest, ProcessOutput,
    ProcessRequest, ProcessRunner, QuarantineCtx, Scope, SignatureReport, SignatureStatus,
    VerifyCtx,
};
use larder_installers::MacosDmgInstaller;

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
source = { url = "https://example.com/Demo.dmg" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = { kind = "macos.dmg", install_to = "app" }
"#;

fn mount_point(args: &[String]) -> Option<PathBuf> {
    args.iter()
        .position(|arg| arg == "-mountpoint")
        .and_then(|index| args.get(index + 1))
        .map(PathBuf::from)
}

struct FakeRunner {
    attach_code: i32,
    detach_code: i32,
    codesign_code: i32,
    xattr_code: i32,
    create_app: bool,
    requests: Mutex<Vec<ProcessRequest>>,
}

impl FakeRunner {
    fn new(attach_code: i32, detach_code: i32, create_app: bool) -> Self {
        Self {
            attach_code,
            detach_code,
            codesign_code: 0,
            xattr_code: 0,
            create_app,
            requests: Mutex::new(Vec::new()),
        }
    }

    fn with_codesign(mut self, codesign_code: i32) -> Self {
        self.codesign_code = codesign_code;
        self
    }

    fn with_xattr(mut self, xattr_code: i32) -> Self {
        self.xattr_code = xattr_code;
        self
    }
}

#[async_trait]
impl ProcessRunner for FakeRunner {
    async fn run(&self, request: ProcessRequest) -> Result<ProcessOutput, Error> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());

        if request.args.first().map(String::as_str) == Some("attach") {
            if self.attach_code == 0
                && self.create_app
                && let Some(mount) = mount_point(&request.args)
            {
                let app = mount.join("Demo.app");
                std::fs::create_dir_all(app.join("Contents/MacOS"))?;
                std::fs::create_dir_all(app.join("Contents/Resources"))?;
                std::fs::write(app.join("Contents/MacOS/Demo"), b"binary")?;
                std::fs::write(app.join("Contents/Info.plist"), b"plist")?;
            }

            return Ok(ProcessOutput {
                status_code: Some(self.attach_code),
                stdout: String::new(),
                stderr: String::new(),
            });
        }

        if request.program == "codesign" {
            return Ok(ProcessOutput {
                status_code: Some(self.codesign_code),
                stdout: String::new(),
                stderr: String::new(),
            });
        }

        if request.program == "xattr" {
            return Ok(ProcessOutput {
                status_code: Some(self.xattr_code),
                stdout: String::new(),
                stderr: String::new(),
            });
        }

        if request.args.first().map(String::as_str) == Some("detach") {
            if self.detach_code == 0
                && let Some(mount) = request.args.get(1)
            {
                let _ = std::fs::remove_dir_all(Path::new(mount).join("Demo.app"));
            }

            return Ok(ProcessOutput {
                status_code: Some(self.detach_code),
                stdout: String::new(),
                stderr: String::new(),
            });
        }

        Ok(ProcessOutput {
            status_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

async fn install_dmg(
    runner: Arc<FakeRunner>,
    dmg_path: &Path,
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
        path: dmg_path.to_path_buf(),
        size: 0,
    };

    MacosDmgInstaller::new(runner)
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

async fn verify_dmg(
    runner: Arc<FakeRunner>,
    dmg_path: &Path,
    install_root: &Path,
) -> Result<SignatureReport, Error> {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: dmg_path.to_path_buf(),
        size: 0,
    };

    MacosDmgInstaller::new(runner)
        .verify(&VerifyCtx {
            software,
            artifact,
            fetched: &fetched,
            install_root,
            scope: Scope::Private,
        })
        .await
}

#[tokio::test]
async fn verify_checks_the_signed_app_and_detaches() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    let dmg_path = base.path().join("Demo.dmg");

    let runner = Arc::new(FakeRunner::new(0, 0, true));
    let report = verify_dmg(runner.clone(), &dmg_path, &install_root)
        .await
        .expect("verify succeeds");

    assert_eq!(report.status, SignatureStatus::Verified);
    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].args[0], "attach");
    assert_eq!(requests[1].program, "codesign");
    assert_eq!(requests[1].args[0..3], ["--verify", "--deep", "--strict"]);
    assert_eq!(requests[2].args[0], "detach");
    assert!(
        !install_root.join(".larder-dmg-verify-app").exists(),
        "the verification mount must be cleaned up"
    );
}

#[tokio::test]
async fn verify_reports_an_invalid_signature_and_still_detaches() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    let dmg_path = base.path().join("Demo.dmg");

    let runner = Arc::new(FakeRunner::new(0, 0, true).with_codesign(1));
    let report = verify_dmg(runner.clone(), &dmg_path, &install_root)
        .await
        .expect("verify succeeds");

    assert_eq!(report.status, SignatureStatus::Invalid);
    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].args[0], "detach");
}

#[tokio::test]
async fn verify_reports_unavailable_when_mounting_fails() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    let dmg_path = base.path().join("bad.dmg");

    let runner = Arc::new(FakeRunner::new(1, 0, true));
    let report = verify_dmg(runner.clone(), &dmg_path, &install_root)
        .await
        .expect("verify succeeds");

    assert_eq!(report.status, SignatureStatus::Unavailable);
    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
}

async fn strip_quarantine(runner: Arc<FakeRunner>, install_root: &Path) -> Result<(), Error> {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let installed = InstalledArtifact {
        artifact_id: "app".to_owned(),
        files: Vec::new(),
        directories: Vec::new(),
    };

    MacosDmgInstaller::new(runner)
        .strip_quarantine(&QuarantineCtx {
            artifact,
            install_root,
            installed: &installed,
        })
        .await
}

#[tokio::test]
async fn strip_quarantine_removes_the_attribute() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");

    let runner = Arc::new(FakeRunner::new(0, 0, false));
    strip_quarantine(runner.clone(), &install_root)
        .await
        .expect("strip succeeds");

    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].program, "xattr");
    assert_eq!(
        requests[0].args,
        [
            "-dr".to_owned(),
            "com.apple.quarantine".to_owned(),
            install_root.join("app").display().to_string(),
        ]
    );
}

#[tokio::test]
async fn strip_quarantine_reports_failure() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");

    let runner = Arc::new(FakeRunner::new(0, 0, false).with_xattr(1));
    let error = strip_quarantine(runner, &install_root)
        .await
        .expect_err("failure must be reported");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn mounts_copies_and_detaches() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    let dmg_path = base.path().join("Demo.dmg");

    let runner = Arc::new(FakeRunner::new(0, 0, true));
    let installed = install_dmg(runner.clone(), &dmg_path, &install_root)
        .await
        .expect("install succeeds");

    let app = install_root.join("app").join("Demo.app");
    assert_eq!(
        std::fs::read(app.join("Contents/MacOS/Demo")).expect("read binary"),
        b"binary"
    );
    assert_eq!(
        std::fs::read(app.join("Contents/Info.plist")).expect("read plist"),
        b"plist"
    );
    assert!(
        installed
            .files
            .iter()
            .any(|file| file.path == app.join("Contents/MacOS/Demo"))
    );
    assert!(installed.directories.contains(&install_root.join("app")));
    assert!(installed.directories.contains(&app));

    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].program, "hdiutil");
    assert_eq!(requests[0].args[0], "attach");
    assert_eq!(requests[1].args[0], "detach");
    assert_eq!(requests[1].args[1], requests[0].args[4]);
}

#[tokio::test]
async fn detaches_even_when_app_is_missing() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    let dmg_path = base.path().join("empty.dmg");

    let runner = Arc::new(FakeRunner::new(0, 0, false));
    let error = install_dmg(runner.clone(), &dmg_path, &install_root)
        .await
        .expect_err("missing app must fail");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].args[0], "detach");
}

#[tokio::test]
async fn attach_failure_does_not_detach() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    let dmg_path = base.path().join("bad.dmg");

    let runner = Arc::new(FakeRunner::new(1, 0, true));
    let error = install_dmg(runner.clone(), &dmg_path, &install_root)
        .await
        .expect_err("attach failure must fail");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
    let requests = runner.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].args[0], "attach");
}

#[tokio::test]
async fn detach_failure_is_reported() {
    let base = tempfile::tempdir().expect("base");
    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    let dmg_path = base.path().join("Demo.dmg");

    let runner = Arc::new(FakeRunner::new(0, 1, true));
    let error = install_dmg(runner, &dmg_path, &install_root)
        .await
        .expect_err("detach failure must be reported");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}
