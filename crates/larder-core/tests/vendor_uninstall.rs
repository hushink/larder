use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, ReceiptStore, RiskKind, RiskLevel, RiskPolicy,
    RootPolicy, Scope, Session, UninstallCtx, UninstallDescriptor,
};

const MSI_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }
"#;

const DEB_MACHINE_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "machine"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.deb" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "linux.deb", package = "demo-app" }
"#;

const DEB_MACHINE_WITHOUT_PACKAGE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "machine"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.deb" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "linux.deb" }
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

struct VendorInstaller {
    kind: &'static str,
    fail_uninstall: bool,
    uninstall_calls: AtomicUsize,
    marker_existed_at_uninstall: AtomicBool,
    descriptor: Mutex<Option<UninstallDescriptor>>,
}

impl VendorInstaller {
    fn new(kind: &'static str, fail_uninstall: bool) -> Self {
        Self {
            kind,
            fail_uninstall,
            uninstall_calls: AtomicUsize::new(0),
            marker_existed_at_uninstall: AtomicBool::new(false),
            descriptor: Mutex::new(None),
        }
    }

    fn uninstall_calls(&self) -> usize {
        self.uninstall_calls.load(Ordering::SeqCst)
    }

    fn marker_existed_at_uninstall(&self) -> bool {
        self.marker_existed_at_uninstall.load(Ordering::SeqCst)
    }

    fn descriptor(&self) -> Option<UninstallDescriptor> {
        self.descriptor.lock().expect("descriptor lock").clone()
    }
}

#[async_trait]
impl Installer for VendorInstaller {
    fn kind(&self) -> &'static str {
        self.kind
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

    async fn uninstall(&self, ctx: &UninstallCtx<'_>) -> Result<(), Error> {
        self.uninstall_calls.fetch_add(1, Ordering::SeqCst);
        self.marker_existed_at_uninstall.store(
            ctx.install_root.join("marker.txt").exists(),
            Ordering::SeqCst,
        );
        *self.descriptor.lock().expect("descriptor lock") = Some(ctx.descriptor.clone());

        if self.fail_uninstall {
            return Err(Error::Installer("vendor uninstall failed".to_owned()));
        }
        Ok(())
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    store: Arc<JsonReceiptStore>,
    installer: Arc<VendorInstaller>,
    receipt_id: String,
    marker: PathBuf,
}

async fn install_fixture(
    manifest_toml: &str,
    kind: &'static str,
    fail_uninstall: bool,
    machine_root: Option<&Path>,
) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let installer = Arc::new(VendorInstaller::new(kind, fail_uninstall));

    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(installer.clone())
        .receipt_store(store.clone())
        .risk_policy(RiskPolicy::default().with(RiskKind::SystemPackageManager, RiskLevel::Allow))
        .work_dir(work_dir.path());

    if let Some(machine_root) = machine_root {
        builder = builder.root_policy(Arc::new(FakePolicy {
            machine: machine_root.to_path_buf(),
        }));
    }

    let session = builder.build().expect("session");
    let plan = Manifest::from_toml(manifest_toml)
        .expect("manifest")
        .plan("demo-app")
        .expect("software");
    let plan = match machine_root {
        Some(_) => plan,
        None => plan.private_root(root.path()),
    };

    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let base_root = match machine_root {
        Some(machine_root) => machine_root.to_path_buf(),
        None => root.path().to_path_buf(),
    };
    let marker = base_root.join("demo-app/1.0.0/marker.txt");

    Fixture {
        _root: root,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
        store,
        installer,
        receipt_id,
        marker,
    }
}

#[tokio::test]
async fn uninstall_runs_the_vendor_uninstaller_before_deleting_files() {
    let fixture = install_fixture(MSI_MANIFEST, "windows.msi", false, None).await;
    let receipt = fixture
        .store
        .load(&fixture.receipt_id)
        .await
        .expect("receipt loads");
    assert_eq!(
        receipt.uninstall,
        [UninstallDescriptor::WindowsMsi {
            product_code: "{GUID}".to_owned(),
            scope: Scope::Private,
        }]
    );

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert_eq!(fixture.installer.uninstall_calls(), 1);
    assert!(
        fixture.installer.marker_existed_at_uninstall(),
        "the vendor uninstaller must run before file deletion"
    );
    assert_eq!(
        fixture.installer.descriptor(),
        Some(UninstallDescriptor::WindowsMsi {
            product_code: "{GUID}".to_owned(),
            scope: Scope::Private,
        })
    );
    assert_eq!(outcome.deleted, [PathBuf::from("marker.txt")]);
    assert!(!fixture.marker.exists());
    assert!(
        fixture
            .store
            .list()
            .await
            .expect("list receipts")
            .is_empty(),
        "the receipt must be retired after the vendor uninstall"
    );
}

#[tokio::test]
async fn vendor_uninstall_failure_keeps_the_receipt_and_files() {
    let fixture = install_fixture(MSI_MANIFEST, "windows.msi", true, None).await;

    let error = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect_err("vendor uninstall failure must be reported");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
    assert!(fixture.marker.exists(), "files may not be deleted");
    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1, "the receipt must stay active for a retry");
}

#[tokio::test]
async fn machine_vendor_uninstall_requires_elevation() {
    let machine_root = tempfile::tempdir().expect("machine root");
    let fixture = install_fixture(
        DEB_MACHINE_MANIFEST,
        "linux.deb",
        false,
        Some(machine_root.path()),
    )
    .await;

    let receipt = fixture
        .store
        .load(&fixture.receipt_id)
        .await
        .expect("receipt loads");
    assert_eq!(
        receipt.uninstall,
        [UninstallDescriptor::LinuxDeb {
            package: "demo-app".to_owned(),
            scope: Scope::Machine,
        }]
    );

    let error = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect_err("machine vendor uninstall must require elevation");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.installer.uninstall_calls(), 0);
    assert!(fixture.marker.exists(), "files may not be deleted");
    let active = fixture.store.list().await.expect("list receipts");
    assert_eq!(active.len(), 1);
}

#[tokio::test]
async fn machine_deb_requires_a_package_name() {
    let plan = Manifest::from_toml(DEB_MACHINE_WITHOUT_PACKAGE)
        .expect("manifest")
        .plan("demo-app")
        .expect("software");

    let error = plan
        .validate()
        .expect_err("machine linux.deb must declare a package name");

    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}
