use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, EnvironmentStore, Error, FetchRequest,
    FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile, Installer,
    JsonReceiptStore, Manifest, RiskKind, RiskLevel, RiskPolicy, RootPolicy, Scope, Session,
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
installer = { kind = "archive.zip", install_to = "app" }
environment = { path = ["app/bin"], vars = { DEMO_HOME = "{install_root}/app" } }
"#;

#[derive(Default)]
struct FakeEnvironmentStore {
    values: Mutex<BTreeMap<String, String>>,
}

impl FakeEnvironmentStore {
    fn preload(&self, name: &str, value: &str) {
        self.values
            .lock()
            .expect("values lock")
            .insert(name.to_owned(), value.to_owned());
    }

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

struct FixedBroker {
    decision: ApprovalDecision,
    requests: Mutex<Vec<ApprovalRequest>>,
}

#[async_trait]
impl ApprovalBroker for FixedBroker {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        self.decision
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

struct MarkerInstaller;

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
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

struct Fixture {
    _root: tempfile::TempDir,
    _receipt_dir: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    session: Session,
    env: Arc<FakeEnvironmentStore>,
    broker: Arc<FixedBroker>,
    receipt_dir: PathBuf,
    base_root: PathBuf,
    receipt_id: String,
}

async fn installed_with_policy(
    scope: &str,
    decision: ApprovalDecision,
    policy: RiskPolicy,
) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let env = Arc::new(FakeEnvironmentStore::default());
    env.preload("DEMO_HOME", "old-home");
    let host_path = std::env::join_paths([PathBuf::from("host-bin")])
        .expect("host path")
        .into_string()
        .expect("utf-8 host path");
    env.preload("PATH", &host_path);

    let broker = Arc::new(FixedBroker {
        decision,
        requests: Mutex::new(Vec::new()),
    });

    let manifest = Manifest::from_toml(&TEMPLATE.replace("__SCOPE__", scope)).expect("manifest");
    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(store)
        .environment_store(env.clone())
        .root_policy(Arc::new(FixedRootPolicy {
            user: root.path().to_path_buf(),
        }))
        .approval_broker(broker.clone())
        .risk_policy(policy)
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = match scope {
        "private" => manifest
            .plan("demo-app")
            .expect("software")
            .private_root(root.path()),
        _ => manifest.plan("demo-app").expect("software"),
    };
    let outcome = session.install(plan).await.expect("install succeeds");

    Fixture {
        base_root: root.path().to_path_buf(),
        receipt_dir: receipt_dir.path().to_path_buf(),
        receipt_id: outcome.receipt_id.expect("receipt id"),
        _root: root,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        session,
        env,
        broker,
    }
}

async fn installed(scope: &str, decision: ApprovalDecision) -> Fixture {
    installed_with_policy(scope, decision, RiskPolicy::default()).await
}

#[tokio::test]
async fn persist_writes_vars_and_path_after_approval() {
    let fixture = installed("user", ApprovalDecision::Approve).await;

    let outcome = fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect("persist succeeds");

    assert_eq!(
        outcome.written,
        vec!["DEMO_HOME".to_owned(), "PATH".to_owned()]
    );

    let install_root = fixture.base_root.join("demo-app").join("1.0.0");
    let values = fixture.env.snapshot();
    let expected_home = format!("{}/app", install_root.display());
    assert_eq!(
        values.get("DEMO_HOME").map(String::as_str),
        Some(expected_home.as_str())
    );

    let entries: Vec<PathBuf> =
        std::env::split_paths(values.get("PATH").expect("PATH written").as_str()).collect();
    assert_eq!(entries.first(), Some(&PathBuf::from("host-bin")));
    assert!(entries.contains(&install_root.join("app/bin")));

    assert!(
        fixture
            .receipt_dir
            .join(&fixture.receipt_id)
            .join("environment.json")
            .exists()
    );

    let requests = fixture.broker.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].risks[0].kind, RiskKind::PersistEnvironment);
}

#[tokio::test]
async fn persist_rejection_has_no_side_effects() {
    let fixture = installed("user", ApprovalDecision::Reject).await;
    let before = fixture.env.snapshot();

    let error = fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect_err("rejection must fail");

    assert!(
        matches!(error, Error::ApprovalDenied { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.env.snapshot(), before);
    assert!(
        !fixture
            .receipt_dir
            .join(&fixture.receipt_id)
            .join("environment.json")
            .exists()
    );
}

#[tokio::test]
async fn persist_refuses_private_scope() {
    let fixture = installed("private", ApprovalDecision::Approve).await;
    let before = fixture.env.snapshot();

    let error = fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect_err("private scope must not persist environment");

    assert!(
        matches!(error, Error::Unsupported(_)),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.env.snapshot(), before);
}

#[tokio::test]
async fn persist_twice_is_rejected() {
    let fixture = installed("user", ApprovalDecision::Approve).await;

    fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect("first persist succeeds");
    let after_first = fixture.env.snapshot();

    let error = fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect_err("second persist must be rejected");

    assert!(
        matches!(error, Error::Configuration(_)),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.env.snapshot(), after_first);
}

#[tokio::test]
async fn persist_respects_deny_policy() {
    let policy = RiskPolicy::default().with(RiskKind::PersistEnvironment, RiskLevel::Deny);
    let fixture = installed_with_policy("user", ApprovalDecision::Approve, policy).await;
    let before = fixture.env.snapshot();

    let error = fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect_err("deny policy must block persistence");

    assert!(
        matches!(
            error,
            Error::RiskDenied {
                kind: RiskKind::PersistEnvironment
            }
        ),
        "unexpected error: {error}"
    );
    assert_eq!(fixture.env.snapshot(), before);
}

#[tokio::test]
async fn persist_appends_to_the_process_path_when_no_persistent_path_exists() {
    let fixture = installed("user", ApprovalDecision::Approve).await;
    fixture.env.remove("PATH").await.expect("clear PATH");

    fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect("persist succeeds");

    let install_root = fixture.base_root.join("demo-app").join("1.0.0");
    let values = fixture.env.snapshot();
    let written: Vec<PathBuf> =
        std::env::split_paths(values.get("PATH").expect("PATH written").as_str()).collect();
    let process: Vec<PathBuf> =
        std::env::split_paths(std::env::var("PATH").unwrap_or_default().as_str()).collect();
    assert_eq!(&written[..process.len()], process.as_slice());
    assert!(written.contains(&install_root.join("app/bin")));

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert_eq!(
        outcome.environment_reverted,
        vec!["DEMO_HOME".to_owned(), "PATH".to_owned()]
    );
    assert_eq!(
        fixture.env.get("PATH").await.expect("get"),
        None,
        "a PATH that never existed persistently must be removed again"
    );
}

#[tokio::test]
async fn uninstall_reverts_untouched_environment_values() {
    let fixture = installed("user", ApprovalDecision::Approve).await;
    fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect("persist succeeds");

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert_eq!(
        outcome.environment_reverted,
        vec!["DEMO_HOME".to_owned(), "PATH".to_owned()]
    );
    assert!(outcome.environment_conflicts.is_empty());

    let values = fixture.env.snapshot();
    assert_eq!(
        values.get("DEMO_HOME").map(String::as_str),
        Some("old-home")
    );
    let entries: Vec<PathBuf> =
        std::env::split_paths(values.get("PATH").expect("PATH restored").as_str()).collect();
    assert_eq!(entries, [PathBuf::from("host-bin")]);
}

#[tokio::test]
async fn uninstall_keeps_modified_environment_values() {
    let fixture = installed("user", ApprovalDecision::Approve).await;
    fixture
        .session
        .persist_environment(&fixture.receipt_id)
        .await
        .expect("persist succeeds");
    fixture.env.preload("DEMO_HOME", "user-changed");

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert_eq!(outcome.environment_reverted, vec!["PATH".to_owned()]);
    assert_eq!(outcome.environment_conflicts, vec!["DEMO_HOME".to_owned()]);

    let values = fixture.env.snapshot();
    assert_eq!(
        values.get("DEMO_HOME").map(String::as_str),
        Some("user-changed")
    );
}
