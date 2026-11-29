use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, InstallerFactory, InstallerSpec, JsonReceiptStore, Manifest, ReceiptStore, RiskKind,
    RiskLevel, RiskPolicy, Session,
};

const MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.bin" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "custom", name = "my-installer", args = ["--silent"] }
"#;

struct CountingFetcher {
    bytes: Vec<u8>,
    calls: AtomicUsize,
}

impl CountingFetcher {
    fn new(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.to_vec(),
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Fetcher for CountingFetcher {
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

impl MarkerInstaller {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        "custom"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let InstallerSpec::Custom(spec) = &ctx.artifact.installer else {
            return Err(Error::Installer(
                "expected a custom installer spec".to_owned(),
            ));
        };
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join(format!("{}.marker", spec.name));
        std::fs::write(&marker, spec.args.join(" "))?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

struct RecordingFactory {
    installer: Arc<MarkerInstaller>,
    calls: AtomicUsize,
    spec: Mutex<Option<(String, Vec<String>)>>,
}

impl RecordingFactory {
    fn new(installer: Arc<MarkerInstaller>) -> Self {
        Self {
            installer,
            calls: AtomicUsize::new(0),
            spec: Mutex::new(None),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn spec(&self) -> Option<(String, Vec<String>)> {
        self.spec.lock().expect("spec lock").clone()
    }
}

impl InstallerFactory for RecordingFactory {
    fn from_spec(&self, spec: &InstallerSpec) -> Result<Arc<dyn Installer>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let InstallerSpec::Custom(custom) = spec else {
            return Err(Error::Installer(
                "factory expected a custom installer spec".to_owned(),
            ));
        };
        *self.spec.lock().expect("spec lock") = Some((custom.name.clone(), custom.args.clone()));
        Ok(self.installer.clone())
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    store: Arc<JsonReceiptStore>,
    fetcher: Arc<CountingFetcher>,
    base_root: PathBuf,
}

impl Fixture {
    fn new(policy: RiskPolicy, factory: Option<Arc<RecordingFactory>>, registered: bool) -> Self {
        let root = tempfile::tempdir().expect("root");
        let receipt_dir = tempfile::tempdir().expect("receipt dir");
        let work_dir = tempfile::tempdir().expect("work dir");
        let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
        let fetcher = Arc::new(CountingFetcher::new(b"hello"));

        let mut builder = Session::builder()
            .fetcher(fetcher.clone())
            .receipt_store(store.clone())
            .risk_policy(policy)
            .work_dir(work_dir.path());

        if registered {
            builder = builder.installer(Arc::new(MarkerInstaller::new()));
        }
        if let Some(factory) = factory {
            builder = builder.installer_factory(factory);
        }

        let session = builder.build().expect("session");

        Self {
            base_root: root.path().to_path_buf(),
            _root: root,
            _receipt_dir: receipt_dir,
            _work_dir: work_dir,
            session,
            store,
            fetcher,
        }
    }

    fn plan(&self) -> larder_core::InstallPlan {
        Manifest::from_toml(MANIFEST)
            .expect("manifest")
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }

    fn install_root(&self) -> PathBuf {
        self.base_root.join("demo-app").join("1.0.0")
    }
}

fn allow_run_script() -> RiskPolicy {
    RiskPolicy::default().with(RiskKind::RunScript, RiskLevel::Allow)
}

#[test]
fn manifest_parses_a_custom_installer_spec() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plan = manifest.plan("demo-app").expect("software");
    let artifact = &plan.software().artifacts[0];

    assert_eq!(artifact.installer.kind(), "custom");
    match &artifact.installer {
        InstallerSpec::Custom(spec) => {
            assert_eq!(spec.name, "my-installer");
            assert_eq!(spec.args, ["--silent"]);
        }
        other => panic!("expected a custom spec, got {other:?}"),
    }
}

#[tokio::test]
async fn custom_installers_are_denied_by_the_default_policy() {
    let installer = Arc::new(MarkerInstaller::new());
    let factory = Arc::new(RecordingFactory::new(installer.clone()));
    let fixture = Fixture::new(RiskPolicy::default(), Some(factory.clone()), false);

    let error = fixture
        .session
        .install(fixture.plan())
        .await
        .expect_err("custom installers are denied by default");

    assert!(
        matches!(
            error,
            Error::RiskDenied {
                kind: RiskKind::RunScript
            }
        ),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.fetcher.calls(), 0);
    assert_eq!(factory.calls(), 0);
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn custom_installers_install_through_the_factory() {
    let installer = Arc::new(MarkerInstaller::new());
    let factory = Arc::new(RecordingFactory::new(installer.clone()));
    let fixture = Fixture::new(allow_run_script(), Some(factory.clone()), false);

    let outcome = fixture
        .session
        .install(fixture.plan())
        .await
        .expect("install succeeds");

    assert_eq!(outcome.installed, ["app"]);
    assert_eq!(factory.calls(), 1);
    assert_eq!(
        factory.spec(),
        Some(("my-installer".to_owned(), vec!["--silent".to_owned()]))
    );
    assert_eq!(installer.calls.load(Ordering::SeqCst), 1);

    let marker = fixture.install_root().join("my-installer.marker");
    assert_eq!(
        std::fs::read_to_string(&marker).expect("marker"),
        "--silent"
    );

    let receipt = fixture
        .store
        .load(outcome.receipt_id.as_deref().expect("receipt id"))
        .await
        .expect("receipt loads");
    assert!(
        receipt.uninstall.is_empty(),
        "custom installers have no vendor uninstall descriptor"
    );

    fixture
        .session
        .uninstall(&receipt.install_id)
        .await
        .expect("uninstall succeeds");
    assert!(!marker.exists(), "custom files are removed by hash match");
}

#[tokio::test]
async fn registered_installers_take_precedence_over_the_factory() {
    let factory_installer = Arc::new(MarkerInstaller::new());
    let factory = Arc::new(RecordingFactory::new(factory_installer.clone()));
    let fixture = Fixture::new(allow_run_script(), Some(factory.clone()), true);

    let outcome = fixture
        .session
        .install(fixture.plan())
        .await
        .expect("install succeeds");

    assert_eq!(outcome.installed, ["app"]);
    assert_eq!(factory.calls(), 0, "the registry must win");
    assert_eq!(factory_installer.calls.load(Ordering::SeqCst), 0);
    assert!(
        fixture.install_root().join("my-installer.marker").exists(),
        "the registered installer must run"
    );
}
