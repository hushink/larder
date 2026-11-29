use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, ReceiptStore, RiskKind, RiskLevel, RiskPolicy,
    RootPolicy, Scope, Session, UninstallDescriptor,
};

const RPM_MACHINE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "machine"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.rpm" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "linux.rpm", package = "demo-app" }
"#;

const RPM_MACHINE_WITHOUT_PACKAGE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "machine"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.rpm" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "linux.rpm" }
"#;

const RPM_PRIVATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.rpm" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "linux.rpm", package = "demo-app" }
"#;

const PORTABLE_ESCAPING: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.exe" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.portable", file_name = "../escape.exe" }
"#;

struct FakePolicy {
    machine: PathBuf,
}

impl RootPolicy for FakePolicy {
    fn root_for(&self, scope: Scope) -> Option<PathBuf> {
        (scope == Scope::Machine).then(|| self.machine.clone())
    }
}

struct BytesFetcher {
    bytes: Vec<u8>,
}

#[async_trait]
impl Fetcher for BytesFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, &self.bytes)?;
        Ok(FetchedArtifact {
            path,
            size: self.bytes.len() as u64,
        })
    }
}

struct MarkerInstaller;

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        "linux.rpm"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

#[test]
fn machine_rpm_without_package_is_rejected() {
    let plan = Manifest::from_toml(RPM_MACHINE_WITHOUT_PACKAGE)
        .expect("manifest")
        .plan("demo-app")
        .expect("software");

    let error = plan
        .validate()
        .expect_err("machine linux.rpm must declare a package name");

    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}

#[test]
fn private_rpm_is_rejected() {
    let root = tempfile::tempdir().expect("root");
    let plan = Manifest::from_toml(RPM_PRIVATE)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let error = plan
        .validate()
        .expect_err("linux.rpm is only supported for machine scope");

    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}

#[test]
fn portable_file_name_cannot_escape_the_install_root() {
    let root = tempfile::tempdir().expect("root");
    let plan = Manifest::from_toml(PORTABLE_ESCAPING)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let error = plan
        .validate()
        .expect_err("portable file names must stay inside the install root");

    assert!(
        matches!(error, Error::UnsafeInstallPath { .. }),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn machine_rpm_install_records_an_uninstall_descriptor() {
    let machine_root = tempfile::tempdir().expect("machine root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(store.clone())
        .root_policy(Arc::new(FakePolicy {
            machine: machine_root.path().to_path_buf(),
        }))
        .risk_policy(RiskPolicy::default().with(RiskKind::SystemPackageManager, RiskLevel::Allow))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(RPM_MACHINE)
        .expect("manifest")
        .plan("demo-app")
        .expect("software");
    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt = store
        .load(outcome.receipt_id.as_deref().expect("receipt id"))
        .await
        .expect("receipt loads");

    assert_eq!(
        receipt.uninstall,
        [UninstallDescriptor::LinuxRpm {
            package: "demo-app".to_owned(),
            scope: Scope::Machine,
        }]
    );
}
