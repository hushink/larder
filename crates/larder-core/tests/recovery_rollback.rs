use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, Error, FetchRequest, FetchedArtifact,
    Fetcher, InstallCtx, InstalledArtifact, InstalledFile, Installer, JsonReceiptStore, Manifest,
    ReceiptFile, ReceiptStore, RiskKind, RiskLevel, RiskPolicy, Session,
};

const TWO_ARTIFACTS: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "first"
source = { url = "https://example.com/first.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }

[[software.artifacts]]
id = "second"
depends_on = ["first"]
source = { url = "https://example.com/second.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

struct BytesFetcher;

#[async_trait]
impl Fetcher for BytesFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact { path, size: 5 })
    }
}

struct FailOnSecond;

#[async_trait]
impl Installer for FailOnSecond {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        if ctx.artifact.id == "second" {
            return Err(Error::Installer("second fails".to_owned()));
        }

        let directory = ctx.install_root.join(&ctx.artifact.id);
        std::fs::create_dir_all(&directory)?;
        let marker = directory.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: vec![directory],
        })
    }
}

struct RecordingBroker {
    requests: Mutex<Vec<ApprovalRequest>>,
    approve: bool,
}

#[async_trait]
impl ApprovalBroker for RecordingBroker {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        if self.approve {
            ApprovalDecision::Approve
        } else {
            ApprovalDecision::Reject
        }
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    root: std::path::PathBuf,
    store: Arc<JsonReceiptStore>,
    installer: Arc<FailOnSecond>,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("install root");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));
    Fixture {
        root: root.path().to_path_buf(),
        _root: root,
        _receipts: receipts,
        store,
        installer: Arc::new(FailOnSecond),
    }
}

fn session(fixture: &Fixture, policy: RiskPolicy) -> Session {
    let work = tempfile::tempdir().expect("work dir");
    let work_path = work.path().to_path_buf();
    std::mem::forget(work);
    Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(fixture.installer.clone())
        .receipt_store(fixture.store.clone())
        .work_dir(work_path)
        .risk_policy(policy)
        .build()
        .expect("session")
}

fn plan(fixture: &Fixture) -> larder_core::InstallPlan {
    Manifest::from_toml(TWO_ARTIFACTS)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(&fixture.root)
}

fn allow_delete() -> RiskPolicy {
    RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::Allow)
}

async fn failed_install(fixture: &Fixture, policy: RiskPolicy) -> String {
    session(fixture, policy)
        .install(plan(fixture))
        .await
        .expect_err("the second artifact fails");
    fixture
        .store
        .orphan_journals()
        .await
        .expect("journals")
        .remove(0)
        .install_id
}

#[tokio::test]
async fn rollback_deletes_recorded_files_and_clears_the_journal() {
    let fixture = fixture();
    let install_id = failed_install(&fixture, allow_delete()).await;
    let install_root = fixture.root.join("demo-app").join("1.0.0");
    assert!(install_root.join("first").join("marker.txt").exists());

    let report = session(&fixture, allow_delete())
        .rollback_recovery(&install_id)
        .await
        .expect("rollback succeeds");

    assert_eq!(
        report.deleted,
        [std::path::PathBuf::from("first").join("marker.txt")]
    );
    assert_eq!(
        report.removed_directories,
        [std::path::PathBuf::from("first")]
    );
    assert!(report.install_root_removed);
    assert!(!install_root.exists(), "the install root must be removed");
    assert!(
        fixture
            .store
            .orphan_journals()
            .await
            .expect("journals")
            .is_empty(),
        "rollback clears the journal"
    );
}

#[tokio::test]
async fn rollback_keeps_modified_files() {
    let fixture = fixture();
    let install_id = failed_install(&fixture, allow_delete()).await;
    let marker = fixture
        .root
        .join("demo-app")
        .join("1.0.0")
        .join("first")
        .join("marker.txt");
    std::fs::write(&marker, b"changed").expect("modify marker");

    let report = session(&fixture, allow_delete())
        .rollback_recovery(&install_id)
        .await
        .expect("rollback succeeds");

    assert_eq!(
        report.kept,
        [std::path::PathBuf::from("first").join("marker.txt")]
    );
    assert!(marker.exists(), "modified files are never deleted");
    assert!(!report.install_root_removed);
    assert!(
        fixture
            .store
            .orphan_journals()
            .await
            .expect("journals")
            .is_empty()
    );
}

#[tokio::test]
async fn rollback_refuses_when_a_receipt_still_owns_the_root() {
    let fixture = fixture();
    let install_root = fixture.root.join("demo-app").join("1.0.0");
    let marker = install_root.join("first").join("marker.txt");
    std::fs::create_dir_all(marker.parent().expect("parent")).expect("marker dir");
    std::fs::write(&marker, b"hello").expect("marker");

    fixture
        .store
        .save(&larder_core::Receipt {
            schema_version: larder_core::RECEIPT_SCHEMA_VERSION,
            install_id: "install-old".to_owned(),
            software_id: "demo-app".to_owned(),
            software_version: "0.9.0".to_owned(),
            scope: larder_core::Scope::Private,
            install_root: install_root.clone(),
            files: vec![ReceiptFile {
                path: std::path::PathBuf::from("first/marker.txt"),
                size: 5,
                sha256: HELLO_SHA256.to_owned(),
            }],
            directories: Vec::new(),
            uninstall: Vec::new(),
            installed_at_unix: 1,
        })
        .await
        .expect("save receipt");

    let mut journal = larder_core::Journal {
        schema_version: larder_core::JOURNAL_SCHEMA_VERSION,
        install_id: "install-new".to_owned(),
        software_id: "demo-app".to_owned(),
        software_version: "1.0.0".to_owned(),
        created_at_unix: 2,
        base_root: Some(fixture.root.clone()),
        install_root: Some(install_root.clone()),
        phase: larder_core::JournalPhase::Installing,
        completed: Vec::new(),
        staging_root: None,
    };
    journal.completed.push(larder_core::JournalArtifact {
        artifact_id: "first".to_owned(),
        kind: "archive.zip".to_owned(),
        files: vec![ReceiptFile {
            path: std::path::PathBuf::from("first/marker.txt"),
            size: 5,
            sha256: HELLO_SHA256.to_owned(),
        }],
        directories: Vec::new(),
    });
    fixture
        .store
        .save_journal(&journal)
        .await
        .expect("save journal");

    let error = session(&fixture, allow_delete())
        .rollback_recovery("install-new")
        .await
        .expect_err("the old receipt owns the root");
    assert!(
        matches!(error, Error::Conflict(ref message) if message.contains("install-old")),
        "unexpected error: {error}"
    );
    assert!(
        fixture
            .store
            .load_journal("install-new")
            .await
            .expect("journal")
            .is_some(),
        "the journal must survive a refused rollback"
    );
}

#[tokio::test]
async fn rollback_refuses_system_level_vendor_installs() {
    let fixture = fixture();
    let install_root = fixture.root.join("demo-app").join("1.0.0");
    std::fs::create_dir_all(&install_root).expect("install root");
    let journal = larder_core::Journal {
        schema_version: larder_core::JOURNAL_SCHEMA_VERSION,
        install_id: "install-msi".to_owned(),
        software_id: "demo-app".to_owned(),
        software_version: "1.0.0".to_owned(),
        created_at_unix: 1,
        base_root: Some(fixture.root.clone()),
        install_root: Some(install_root),
        phase: larder_core::JournalPhase::Installing,
        completed: vec![larder_core::JournalArtifact {
            artifact_id: "app".to_owned(),
            kind: "windows.msi".to_owned(),
            files: Vec::new(),
            directories: Vec::new(),
        }],
        staging_root: None,
    };
    fixture
        .store
        .save_journal(&journal)
        .await
        .expect("save journal");

    let error = session(&fixture, allow_delete())
        .rollback_recovery("install-msi")
        .await
        .expect_err("system installs cannot be rolled back from file records");
    assert!(
        matches!(error, Error::Unsupported(ref message) if message.contains("windows.msi")),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn rollback_requires_destructive_delete_approval() {
    let fixture = fixture();
    let install_id = failed_install(&fixture, RiskPolicy::default()).await;
    let marker = fixture
        .root
        .join("demo-app")
        .join("1.0.0")
        .join("first")
        .join("marker.txt");

    let error = session(&fixture, RiskPolicy::default())
        .rollback_recovery(&install_id)
        .await
        .expect_err("the default policy denies destructive deletes");
    assert!(
        matches!(
            error,
            Error::RiskDenied {
                kind: RiskKind::DestructiveDelete
            }
        ),
        "unexpected error: {error}"
    );
    assert!(marker.exists(), "a denied rollback deletes nothing");
    assert!(
        fixture
            .store
            .load_journal(&install_id)
            .await
            .expect("journal")
            .is_some(),
        "a denied rollback keeps the journal"
    );
}

#[tokio::test]
async fn rollback_asks_the_approval_broker_when_the_policy_requires_it() {
    let fixture = fixture();
    let policy =
        RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::RequireApproval);
    let install_id = failed_install(&fixture, policy.clone()).await;

    let broker = Arc::new(RecordingBroker {
        requests: Mutex::new(Vec::new()),
        approve: false,
    });
    let denied = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(fixture.installer.clone())
        .receipt_store(fixture.store.clone())
        .risk_policy(policy.clone())
        .approval_broker(broker.clone())
        .build()
        .expect("session")
        .rollback_recovery(&install_id)
        .await
        .expect_err("a rejected approval denies the rollback");
    assert!(
        matches!(denied, Error::ApprovalDenied { .. }),
        "unexpected error: {denied}"
    );
    assert_eq!(
        broker.requests.lock().expect("requests lock").len(),
        1,
        "the rollback asks once"
    );

    let approved = Arc::new(RecordingBroker {
        requests: Mutex::new(Vec::new()),
        approve: true,
    });
    session_with_broker(&fixture, policy, approved)
        .rollback_recovery(&install_id)
        .await
        .expect("an approved rollback proceeds");
}

fn session_with_broker(
    fixture: &Fixture,
    policy: RiskPolicy,
    broker: Arc<RecordingBroker>,
) -> Session {
    let work = tempfile::tempdir().expect("work dir");
    let work_path = work.path().to_path_buf();
    std::mem::forget(work);
    Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(fixture.installer.clone())
        .receipt_store(fixture.store.clone())
        .work_dir(work_path)
        .risk_policy(policy)
        .approval_broker(broker)
        .build()
        .expect("session")
}
