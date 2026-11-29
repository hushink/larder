use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, EnvironmentStore, Error, FetchRequest,
    FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer, JsonReceiptStore, Manifest,
    RootPolicy, Scope, Session,
};
use larder_blocking::BlockingSession;

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "user"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
environment = { vars = { DEMO_HOME = "{install_root}/app" } }
"#;

#[derive(Default)]
struct FakeEnvironmentStore {
    values: Mutex<BTreeMap<String, String>>,
}

impl FakeEnvironmentStore {
    fn snapshot(&self) -> BTreeMap<String, String> {
        self.values.lock().expect("values lock").clone()
    }
}

#[async_trait]
impl EnvironmentStore for FakeEnvironmentStore {
    async fn get(&self, name: &str) -> Result<Option<String>, Error> {
        Ok(self.values.lock().expect("values lock").get(name).cloned())
    }

    async fn set(&self, name: &str, value: &str) -> Result<(), Error> {
        self.values
            .lock()
            .expect("values lock")
            .insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    async fn remove(&self, name: &str) -> Result<(), Error> {
        self.values.lock().expect("values lock").remove(name);
        Ok(())
    }
}

struct ApproveAll;

#[async_trait]
impl ApprovalBroker for ApproveAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approve
    }
}

struct FixedRootPolicy {
    user: PathBuf,
}

impl RootPolicy for FixedRootPolicy {
    fn root_for(&self, scope: Scope) -> Option<PathBuf> {
        match scope {
            Scope::User => Some(self.user.clone()),
            _ => None,
        }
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

struct NoopInstaller;

#[async_trait]
impl Installer for NoopInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

#[test]
fn blocking_persists_and_reverts_environment() {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let env = Arc::new(FakeEnvironmentStore::default());

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(NoopInstaller))
        .receipt_store(Arc::new(JsonReceiptStore::new(receipt_dir.path())))
        .environment_store(env.clone())
        .root_policy(Arc::new(FixedRootPolicy {
            user: root.path().to_path_buf(),
        }))
        .approval_broker(Arc::new(ApproveAll))
        .work_dir(work_dir.path())
        .build()
        .expect("session");
    let blocking = BlockingSession::new(session).expect("runtime");

    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest.plan("demo-app").expect("software");
    let outcome = blocking.install(plan).expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let persisted = blocking
        .persist_environment(&receipt_id)
        .expect("persist succeeds");
    assert_eq!(persisted.written, vec!["DEMO_HOME".to_owned()]);

    let install_root = root.path().join("demo-app").join("1.0.0");
    assert_eq!(
        env.snapshot().get("DEMO_HOME"),
        Some(&format!("{}/app", install_root.display()))
    );

    let uninstalled = blocking.uninstall(&receipt_id).expect("uninstall succeeds");
    assert_eq!(
        uninstalled.environment_reverted,
        vec!["DEMO_HOME".to_owned()]
    );
    assert_eq!(env.snapshot().get("DEMO_HOME"), None);
}
