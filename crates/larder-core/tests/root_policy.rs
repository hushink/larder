use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JsonReceiptStore, Manifest, ReceiptStore, RootPolicy, Scope, Session,
};

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "__SCOPE__"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

fn manifest(scope: &str) -> Manifest {
    Manifest::from_toml(&TEMPLATE.replace("__SCOPE__", scope)).expect("manifest")
}

struct FakePolicy {
    user: Option<PathBuf>,
    machine: Option<PathBuf>,
}

impl RootPolicy for FakePolicy {
    fn root_for(&self, scope: Scope) -> Option<PathBuf> {
        match scope {
            Scope::Private => None,
            Scope::User => self.user.clone(),
            Scope::Machine => self.machine.clone(),
        }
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

struct MarkerInstaller {
    calls: AtomicUsize,
}

#[async_trait]
impl Installer for MarkerInstaller {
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

fn expected_root(base: &Path) -> PathBuf {
    base.join("demo-app").join("1.0.0")
}

#[tokio::test]
async fn user_scope_installs_into_the_policy_root_layout() {
    let manifest = manifest("user");
    let policy_root = tempfile::tempdir().expect("policy root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));

    let installer = Arc::new(MarkerInstaller {
        calls: AtomicUsize::new(0),
    });
    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
            calls: AtomicUsize::new(0),
        }))
        .installer(installer.clone())
        .root_policy(Arc::new(FakePolicy {
            user: Some(policy_root.path().to_path_buf()),
            machine: None,
        }))
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest.plan("demo-app").expect("software");
    let outcome = session.install(plan).await.expect("install succeeds");

    let install_root = expected_root(policy_root.path());
    assert_eq!(
        std::fs::read(install_root.join("marker.txt")).expect("marker"),
        b"hello"
    );
    assert_eq!(installer.calls.load(Ordering::SeqCst), 1);

    let receipt = store
        .load(outcome.receipt_id.as_deref().expect("receipt id"))
        .await
        .expect("receipt loads");
    assert_eq!(receipt.install_root, install_root);
    assert_eq!(receipt.scope, Scope::User);
}

#[tokio::test]
async fn machine_scope_uses_the_machine_root() {
    let manifest = manifest("machine");
    let policy_root = tempfile::tempdir().expect("policy root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
            calls: AtomicUsize::new(0),
        }))
        .installer(Arc::new(MarkerInstaller {
            calls: AtomicUsize::new(0),
        }))
        .root_policy(Arc::new(FakePolicy {
            user: None,
            machine: Some(policy_root.path().to_path_buf()),
        }))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest.plan("demo-app").expect("software");
    session.install(plan).await.expect("install succeeds");

    assert!(
        expected_root(policy_root.path())
            .join("marker.txt")
            .exists()
    );
}

#[tokio::test]
async fn private_scope_uses_the_provided_root_layout() {
    let manifest = manifest("private");
    let private_root = tempfile::tempdir().expect("private root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
            calls: AtomicUsize::new(0),
        }))
        .installer(Arc::new(MarkerInstaller {
            calls: AtomicUsize::new(0),
        }))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(private_root.path());
    session.install(plan).await.expect("install succeeds");

    assert!(
        expected_root(private_root.path())
            .join("marker.txt")
            .exists()
    );
}

#[tokio::test]
async fn missing_root_policy_is_rejected_before_fetch() {
    let manifest = manifest("user");
    let work_dir = tempfile::tempdir().expect("work dir");

    let fetcher = Arc::new(BytesFetcher {
        bytes: b"hello".to_vec(),
        calls: AtomicUsize::new(0),
    });
    let installer = Arc::new(MarkerInstaller {
        calls: AtomicUsize::new(0),
    });
    let session = Session::builder()
        .fetcher(fetcher.clone())
        .installer(installer.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest.plan("demo-app").expect("software");
    let error = session
        .install(plan)
        .await
        .expect_err("user scope without a root policy must fail");

    assert!(
        matches!(error, Error::MissingRootPolicy { scope: Scope::User }),
        "unexpected error: {error}"
    );
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 0);
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn policy_without_a_matching_root_is_rejected() {
    let manifest = manifest("machine");
    let work_dir = tempfile::tempdir().expect("work dir");

    let fetcher = Arc::new(BytesFetcher {
        bytes: b"hello".to_vec(),
        calls: AtomicUsize::new(0),
    });
    let session = Session::builder()
        .fetcher(fetcher.clone())
        .installer(Arc::new(MarkerInstaller {
            calls: AtomicUsize::new(0),
        }))
        .root_policy(Arc::new(FakePolicy {
            user: Some(std::env::temp_dir()),
            machine: None,
        }))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest.plan("demo-app").expect("software");
    let error = session
        .install(plan)
        .await
        .expect_err("missing machine root must fail");

    assert!(
        matches!(
            error,
            Error::MissingRootPolicy {
                scope: Scope::Machine
            }
        ),
        "unexpected error: {error}"
    );
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 0);
}
