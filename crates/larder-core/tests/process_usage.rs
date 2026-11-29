use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallPlan, InstalledArtifact,
    InstalledFile, Installer, JsonReceiptStore, Manifest, ProcessInspector, ProcessUsage, Session,
};

fn manifest(version: &str) -> Manifest {
    let text = format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "{version}"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/app.zip" }}
verify = {{ sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }}
installer = {{ kind = "archive.zip" }}
"#
    );
    Manifest::from_toml(&text).expect("manifest")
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
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, ctx.software.version.to_string())?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

enum Inspection {
    Usages(Vec<ProcessUsage>),
    Unsupported,
}

struct FakeInspector {
    inspection: Inspection,
    paths: Mutex<Vec<PathBuf>>,
}

impl FakeInspector {
    fn usages(usages: Vec<ProcessUsage>) -> Arc<Self> {
        Arc::new(Self {
            inspection: Inspection::Usages(usages),
            paths: Mutex::new(Vec::new()),
        })
    }

    fn unsupported() -> Arc<Self> {
        Arc::new(Self {
            inspection: Inspection::Unsupported,
            paths: Mutex::new(Vec::new()),
        })
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.paths.lock().expect("paths lock").clone()
    }
}

#[async_trait]
impl ProcessInspector for FakeInspector {
    async fn processes_using(&self, paths: &[PathBuf]) -> Result<Vec<ProcessUsage>, Error> {
        *self.paths.lock().expect("paths lock") = paths.to_vec();
        match &self.inspection {
            Inspection::Usages(usages) => Ok(usages.clone()),
            Inspection::Unsupported => Err(Error::Unsupported(
                "process inspection is not available".to_owned(),
            )),
        }
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    base_root: PathBuf,
    receipt_id: String,
    marker: PathBuf,
}

impl Fixture {
    fn plan(&self, version: &str) -> InstallPlan {
        manifest(version)
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }
}

async fn installed(inspector: Option<Arc<FakeInspector>>) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(store.clone())
        .work_dir(work_dir.path());

    if let Some(inspector) = &inspector {
        builder = builder.process_inspector(inspector.clone());
    }

    let session = builder.build().expect("session");
    let plan = manifest("1.0.0")
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());
    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");
    let marker = root.path().join("demo-app/1.0.0/marker.txt");

    Fixture {
        base_root: root.path().to_path_buf(),
        _root: root,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
        receipt_id,
        marker,
    }
}

fn demo_usage() -> ProcessUsage {
    ProcessUsage {
        pid: 4242,
        name: Some("DemoApp.exe".to_owned()),
    }
}

#[tokio::test]
async fn uninstall_reports_processes_using_installed_files() {
    let inspector = FakeInspector::usages(vec![demo_usage()]);
    let fixture = installed(Some(inspector.clone())).await;

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert_eq!(outcome.processes_using, [demo_usage()]);
    assert_eq!(
        inspector.paths().as_slice(),
        std::slice::from_ref(&fixture.marker),
        "the inspector must receive the absolute receipt file paths"
    );
    assert!(!fixture.marker.exists());
}

#[tokio::test]
async fn unsupported_inspection_does_not_block_uninstall() {
    let fixture = installed(Some(FakeInspector::unsupported())).await;

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(outcome.processes_using.is_empty());
    assert!(!fixture.marker.exists());
}

#[tokio::test]
async fn missing_inspector_reports_nothing() {
    let fixture = installed(None).await;

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(outcome.processes_using.is_empty());
}

#[tokio::test]
async fn upgrade_reports_processes_using_the_retired_version() {
    let inspector = FakeInspector::usages(vec![demo_usage()]);
    let fixture = installed(Some(inspector.clone())).await;
    let old_marker = fixture.marker.clone();

    let outcome = fixture
        .session
        .upgrade(fixture.plan("2.0.0"))
        .await
        .expect("upgrade succeeds");

    let previous = outcome.previous.expect("previous version");
    assert!(previous.removed);
    assert_eq!(previous.processes_using, [demo_usage()]);
    assert_eq!(
        inspector.paths().as_slice(),
        std::slice::from_ref(&old_marker)
    );
    assert!(!old_marker.exists());
}

#[tokio::test]
async fn uninstall_with_elevation_reports_processes_using_files() {
    let inspector = FakeInspector::usages(vec![demo_usage()]);
    let fixture = installed(Some(inspector.clone())).await;

    let outcome = fixture
        .session
        .uninstall_with_elevation(&fixture.receipt_id)
        .await
        .expect("uninstall completes directly");

    let larder_core::ElevationUninstallOutcome::Done(outcome) = outcome else {
        panic!("private uninstalls must not suspend");
    };

    assert_eq!(outcome.processes_using, [demo_usage()]);
    assert_eq!(
        inspector.paths().as_slice(),
        std::slice::from_ref(&fixture.marker)
    );
}
