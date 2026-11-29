use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, Error, FetchRequest, FetchedArtifact,
    Fetcher, InstallCtx, InstalledArtifact, InstalledFile, Installer, JsonReceiptStore,
    KnownFolders, Manifest, RiskKind, RiskLevel, RiskPolicy, Session, UserDataBroker, UserDataCtx,
    UserDataDecision,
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

[[software.user_data]]
path = "__PATH__"
on_uninstall = "__RULE__"
"#;

struct FakeFolders {
    appdata: PathBuf,
}

impl KnownFolders for FakeFolders {
    fn folder(&self, name: &str) -> Option<PathBuf> {
        (name == "appdata").then(|| self.appdata.clone())
    }
}

struct FixedUserDataBroker {
    decision: UserDataDecision,
}

#[async_trait]
impl UserDataBroker for FixedUserDataBroker {
    async fn decide(&self, _path: &Path) -> UserDataDecision {
        self.decision
    }
}

struct FixedApproval {
    decision: ApprovalDecision,
    requests: Mutex<Vec<ApprovalRequest>>,
}

#[async_trait]
impl ApprovalBroker for FixedApproval {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        self.decision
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
    _appdata: tempfile::TempDir,
    session: Session,
    receipt_id: String,
    user_data: PathBuf,
    marker: PathBuf,
}

#[allow(clippy::too_many_arguments)]
async fn installed(
    path: &str,
    rule: &str,
    policy: RiskPolicy,
    approval: Option<Arc<dyn ApprovalBroker>>,
    user_data_broker: Option<Arc<dyn UserDataBroker>>,
    with_folders: bool,
) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let work_dir = tempfile::tempdir().expect("work dir");
    let appdata = tempfile::tempdir().expect("appdata");

    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(Arc::new(JsonReceiptStore::new(receipt_dir.path())))
        .risk_policy(policy)
        .work_dir(work_dir.path());

    if let Some(approval) = approval {
        builder = builder.approval_broker(approval);
    }
    if let Some(user_data_broker) = user_data_broker {
        builder = builder.user_data_broker(user_data_broker);
    }
    if with_folders {
        builder = builder.known_folders(Arc::new(FakeFolders {
            appdata: appdata.path().to_path_buf(),
        }));
    }

    let session = builder.build().expect("session");
    let manifest =
        Manifest::from_toml(&TEMPLATE.replace("__PATH__", path).replace("__RULE__", rule))
            .expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());
    let outcome = session.install(plan).await.expect("install succeeds");
    let receipt_id = outcome.receipt_id.expect("receipt id");

    let install_root = root.path().join("demo-app").join("1.0.0");
    let marker = install_root.join("marker.txt");
    let user_data = appdata.path().join("DemoApp");
    std::fs::create_dir_all(&user_data).expect("user data dir");
    std::fs::write(user_data.join("data.txt"), b"user").expect("user data file");

    Fixture {
        user_data,
        marker,
        receipt_id,
        session,
        _root: root,
        _receipt_dir: receipt_dir,
        _work_dir: work_dir,
        _appdata: appdata,
    }
}

#[tokio::test]
async fn keep_rule_preserves_user_data() {
    let fixture = installed(
        "{appdata}/DemoApp",
        "keep",
        RiskPolicy::default(),
        None,
        None,
        true,
    )
    .await;

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(fixture.user_data.join("data.txt").exists());
    assert_eq!(
        outcome.user_data_kept.as_slice(),
        std::slice::from_ref(&fixture.user_data)
    );
    assert!(outcome.user_data_deleted.is_empty());
    assert!(!fixture.marker.exists());
}

#[tokio::test]
async fn delete_rule_is_denied_by_the_default_policy() {
    let fixture = installed(
        "{appdata}/DemoApp",
        "delete",
        RiskPolicy::default(),
        None,
        None,
        true,
    )
    .await;

    let error = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect_err("default policy denies destructive deletes");

    assert!(
        matches!(
            error,
            Error::RiskDenied {
                kind: RiskKind::DestructiveDelete
            }
        ),
        "unexpected error: {error}"
    );
    assert!(fixture.user_data.join("data.txt").exists());
    assert!(
        fixture.marker.exists(),
        "nothing may be deleted before the policy decision"
    );
}

#[tokio::test]
async fn delete_rule_deletes_user_data_after_approval() {
    let broker = Arc::new(FixedApproval {
        decision: ApprovalDecision::Approve,
        requests: Mutex::new(Vec::new()),
    });
    let policy =
        RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::RequireApproval);
    let fixture = installed(
        "{appdata}/DemoApp",
        "delete",
        policy,
        Some(broker.clone()),
        None,
        true,
    )
    .await;

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(!fixture.user_data.exists());
    assert_eq!(
        outcome.user_data_deleted.as_slice(),
        std::slice::from_ref(&fixture.user_data)
    );
    assert!(outcome.user_data_kept.is_empty());

    let requests = broker.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].risks[0].kind, RiskKind::DestructiveDelete);
}

#[tokio::test]
async fn delete_rejection_has_no_side_effects() {
    let broker = Arc::new(FixedApproval {
        decision: ApprovalDecision::Reject,
        requests: Mutex::new(Vec::new()),
    });
    let policy =
        RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::RequireApproval);
    let fixture = installed(
        "{appdata}/DemoApp",
        "delete",
        policy,
        Some(broker),
        None,
        true,
    )
    .await;

    let error = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect_err("rejection must fail");

    assert!(
        matches!(error, Error::ApprovalDenied { .. }),
        "unexpected error: {error}"
    );
    assert!(fixture.user_data.join("data.txt").exists());
    assert!(fixture.marker.exists());
}

#[tokio::test]
async fn ask_rule_keeps_when_the_broker_keeps() {
    let fixture = installed(
        "{appdata}/DemoApp",
        "ask",
        RiskPolicy::default(),
        None,
        Some(Arc::new(FixedUserDataBroker {
            decision: UserDataDecision::Keep,
        })),
        true,
    )
    .await;

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(fixture.user_data.exists());
    assert_eq!(
        outcome.user_data_kept.as_slice(),
        std::slice::from_ref(&fixture.user_data)
    );
}

#[tokio::test]
async fn ask_rule_deletes_when_the_broker_deletes() {
    let fixture = installed(
        "{appdata}/DemoApp",
        "ask",
        RiskPolicy::default(),
        None,
        Some(Arc::new(FixedUserDataBroker {
            decision: UserDataDecision::Delete,
        })),
        true,
    )
    .await;

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(!fixture.user_data.exists());
    assert_eq!(
        outcome.user_data_deleted.as_slice(),
        std::slice::from_ref(&fixture.user_data)
    );
}

#[tokio::test]
async fn unsafe_user_data_path_is_rejected_before_deletion() {
    let fixture = installed(
        "{appdata}/../escape",
        "keep",
        RiskPolicy::default(),
        None,
        None,
        true,
    )
    .await;

    let error = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect_err("escaping paths must be rejected");

    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
    assert!(
        fixture.marker.exists(),
        "nothing may be deleted before path validation"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn deleting_user_data_does_not_follow_symlinks() {
    let broker = Arc::new(FixedApproval {
        decision: ApprovalDecision::Approve,
        requests: Mutex::new(Vec::new()),
    });
    let policy =
        RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::RequireApproval);
    let fixture = installed(
        "{appdata}/DemoApp",
        "delete",
        policy,
        Some(broker),
        None,
        true,
    )
    .await;

    let outside = tempfile::tempdir().expect("outside");
    std::fs::write(outside.path().join("keep.txt"), b"keep").expect("outside file");
    std::fs::remove_dir_all(&fixture.user_data).expect("remove fixture data");
    std::os::unix::fs::symlink(outside.path(), &fixture.user_data).expect("create symlink");

    let outcome = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    assert!(!fixture.user_data.exists(), "the symlink must be removed");
    assert!(
        outside.path().join("keep.txt").exists(),
        "the symlink target must never be touched"
    );
    assert_eq!(
        outcome.user_data_deleted.as_slice(),
        std::slice::from_ref(&fixture.user_data)
    );
}

struct ContextBroker {
    seen: Mutex<Option<(String, String)>>,
}

#[async_trait]
impl UserDataBroker for ContextBroker {
    async fn decide(&self, _path: &Path) -> UserDataDecision {
        UserDataDecision::Keep
    }

    async fn decide_with(&self, ctx: &UserDataCtx<'_>) -> UserDataDecision {
        *self.seen.lock().expect("seen lock") =
            Some((ctx.software_id.to_owned(), ctx.install_id.to_owned()));
        UserDataDecision::Keep
    }
}

#[tokio::test]
async fn ask_rule_receives_the_install_context() {
    let broker = Arc::new(ContextBroker {
        seen: Mutex::new(None),
    });
    let fixture = installed(
        "{appdata}/DemoApp",
        "ask",
        RiskPolicy::default(),
        None,
        Some(broker.clone()),
        true,
    )
    .await;

    fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect("uninstall succeeds");

    let (software_id, install_id) = broker
        .seen
        .lock()
        .expect("seen lock")
        .clone()
        .expect("context recorded");
    assert_eq!(software_id, "demo-app");
    assert_eq!(install_id, fixture.receipt_id);
}

#[tokio::test]
async fn missing_known_folders_is_rejected() {
    let fixture = installed(
        "{appdata}/DemoApp",
        "keep",
        RiskPolicy::default(),
        None,
        None,
        false,
    )
    .await;

    let error = fixture
        .session
        .uninstall(&fixture.receipt_id)
        .await
        .expect_err("resolving user data requires known folders");

    assert!(
        matches!(error, Error::Configuration(_)),
        "unexpected error: {error}"
    );
    assert!(fixture.marker.exists());
}
