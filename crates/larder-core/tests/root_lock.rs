use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, RootLock, RootLockGuard, Session,
};

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

struct FakeRootLock {
    acquired: Mutex<Vec<PathBuf>>,
    fails_on: Mutex<Option<PathBuf>>,
}

impl FakeRootLock {
    fn new() -> Self {
        Self {
            acquired: Mutex::new(Vec::new()),
            fails_on: Mutex::new(None),
        }
    }

    fn fail_on(&self, root: &Path) {
        *self.fails_on.lock().expect("fails_on lock") = Some(root.to_path_buf());
    }
}

#[async_trait]
impl RootLock for FakeRootLock {
    async fn acquire(&self, root: &Path) -> Result<RootLockGuard, Error> {
        self.acquired
            .lock()
            .expect("acquired lock")
            .push(root.to_path_buf());

        if self.fails_on.lock().expect("fails_on lock").as_deref() == Some(root) {
            return Err(Error::Locked {
                root: root.to_path_buf(),
            });
        }

        Ok(Box::new(()))
    }
}

struct BytesFetcher {
    bytes: Vec<u8>,
    calls: AtomicUsize,
}

#[async_trait]
impl Fetcher for BytesFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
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

struct CountingInstaller {
    calls: AtomicUsize,
}

#[async_trait]
impl Installer for CountingInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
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

fn plan(manifest: &Manifest, root: &Path) -> larder_core::InstallPlan {
    manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root)
}

struct Fixture {
    _base: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    base_root: PathBuf,
    receipt_id: String,
}

async fn installed(lock: Arc<FakeRootLock>) -> Fixture {
    let base = tempfile::tempdir().expect("base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
            calls: AtomicUsize::new(0),
        }))
        .installer(Arc::new(CountingInstaller {
            calls: AtomicUsize::new(0),
        }))
        .receipt_store(store)
        .root_lock(lock)
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let outcome = session
        .install(plan(&manifest, base.path()))
        .await
        .expect("install succeeds");

    Fixture {
        base_root: base.path().to_path_buf(),
        receipt_id: outcome.receipt_id.expect("receipt id"),
        _base: base,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
    }
}

#[tokio::test]
async fn install_acquires_the_os_lock_for_the_base_root() {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let lock = Arc::new(FakeRootLock::new());
    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
            calls: AtomicUsize::new(0),
        }))
        .installer(Arc::new(CountingInstaller {
            calls: AtomicUsize::new(0),
        }))
        .root_lock(lock.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    session
        .install(plan(&manifest, root.path()))
        .await
        .expect("install succeeds");

    assert_eq!(
        *lock.acquired.lock().expect("acquired lock"),
        [root.path().to_path_buf()]
    );
}

#[tokio::test]
async fn lock_failure_prevents_fetch_and_install() {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let fetcher = Arc::new(BytesFetcher {
        bytes: b"hello".to_vec(),
        calls: AtomicUsize::new(0),
    });
    let installer = Arc::new(CountingInstaller {
        calls: AtomicUsize::new(0),
    });
    let lock = Arc::new(FakeRootLock::new());
    lock.fail_on(root.path());

    let session = Session::builder()
        .fetcher(fetcher.clone())
        .installer(installer.clone())
        .root_lock(lock)
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let error = session
        .install(plan(&manifest, root.path()))
        .await
        .expect_err("a locked root must fail");

    assert!(
        matches!(error, Error::Locked { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 0);
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn uninstall_acquires_the_os_lock_for_the_base_root() {
    let lock = Arc::new(FakeRootLock::new());
    let fixture = installed(lock.clone()).await;
    lock.acquired.lock().expect("acquired lock").clear();

    fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert_eq!(
        lock.acquired.lock().expect("acquired lock").as_slice(),
        std::slice::from_ref(&fixture.base_root)
    );
}

#[tokio::test]
async fn uninstall_lock_failure_prevents_deletion() {
    let lock = Arc::new(FakeRootLock::new());
    let fixture = installed(lock.clone()).await;
    let marker = fixture.base_root.join("demo-app/1.0.0/marker.txt");
    assert!(marker.exists());
    lock.fail_on(&fixture.base_root);

    let error = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect_err("a locked uninstall must fail");

    assert!(
        matches!(error, Error::Locked { .. }),
        "unexpected error: {error}"
    );
    assert!(
        marker.exists(),
        "nothing may be deleted while the root is locked"
    );
}
