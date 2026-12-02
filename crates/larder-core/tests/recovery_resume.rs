use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallOutcome, InstalledArtifact,
    InstalledFile, Installer, JsonReceiptStore, Manifest, ReceiptFile, ReceiptStore, Session,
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

/// Fails the first attempt at `fail_once`; later attempts succeed.
struct FlakyInstaller {
    calls: Mutex<Vec<String>>,
    attempts: AtomicUsize,
    fail_once: &'static str,
}

impl FlakyInstaller {
    fn new(fail_once: &'static str) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            attempts: AtomicUsize::new(0),
            fail_once,
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls lock").clone()
    }
}

#[async_trait]
impl Installer for FlakyInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls
            .lock()
            .expect("calls lock")
            .push(ctx.artifact.id.clone());

        if ctx.artifact.id == self.fail_once && self.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(Error::Installer("first attempt failed".to_owned()));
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

struct Fixture {
    _root: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    receipt_root: std::path::PathBuf,
    root: std::path::PathBuf,
    store: Arc<JsonReceiptStore>,
    installer: Arc<FlakyInstaller>,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("install root");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));
    let installer = Arc::new(FlakyInstaller::new("second"));
    Fixture {
        receipt_root: receipts.path().to_path_buf(),
        root: root.path().to_path_buf(),
        _root: root,
        _receipts: receipts,
        store,
        installer,
    }
}

fn session(fixture: &Fixture) -> Session {
    let work = tempfile::tempdir().expect("work dir");
    // Leak the temp dir so the session's work directory outlives this helper.
    let work_path = work.path().to_path_buf();
    std::mem::forget(work);
    Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(fixture.installer.clone())
        .receipt_store(fixture.store.clone())
        .work_dir(work_path)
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

#[tokio::test]
async fn resume_installs_only_the_unfinished_artifacts() {
    let fixture = fixture();
    session(&fixture)
        .install(plan(&fixture))
        .await
        .expect_err("the first attempt fails on the second artifact");

    let install_id = fixture
        .store
        .orphan_journals()
        .await
        .expect("journals")
        .remove(0)
        .install_id;

    let outcome = session(&fixture)
        .resume_recovery(plan(&fixture), &install_id)
        .await
        .expect("resume succeeds");
    let InstallOutcome::Done(outcome) = outcome else {
        panic!("resume must not suspend for elevation");
    };

    assert_eq!(outcome.installed, ["first", "second"]);
    assert_eq!(
        fixture.installer.calls(),
        ["first", "second", "second"],
        "the finished artifact must not be installed twice"
    );

    let receipt_id = outcome.receipt_id.expect("receipt id");
    assert_eq!(receipt_id, install_id, "resume keeps the install id");
    let receipt = fixture.store.load(&receipt_id).await.expect("receipt");
    let files: Vec<std::path::PathBuf> =
        receipt.files.iter().map(|file| file.path.clone()).collect();
    assert_eq!(
        files,
        [
            std::path::PathBuf::from("first").join("marker.txt"),
            std::path::PathBuf::from("second").join("marker.txt"),
        ]
    );
    assert!(
        fixture
            .store
            .orphan_journals()
            .await
            .expect("journals")
            .is_empty(),
        "a successful resume clears the journal"
    );
}

#[tokio::test]
async fn resume_rejects_a_plan_for_a_different_root() {
    let fixture = fixture();
    session(&fixture)
        .install(plan(&fixture))
        .await
        .expect_err("the first attempt fails");

    let install_id = fixture
        .store
        .orphan_journals()
        .await
        .expect("journals")
        .remove(0)
        .install_id;

    let other_root = tempfile::tempdir().expect("other root");
    let other_plan = Manifest::from_toml(TWO_ARTIFACTS)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(other_root.path());

    let error = session(&fixture)
        .resume_recovery(other_plan, &install_id)
        .await
        .expect_err("a different root must be rejected");
    assert!(
        matches!(error, Error::Plan(ref message) if message.contains("root")),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn resume_after_a_commit_crash_only_rewrites_the_state_file() {
    let fixture = fixture();
    let install_root = fixture.root.join("demo-app").join("1.0.0");
    let marker = install_root.join("first").join("marker.txt");
    std::fs::create_dir_all(marker.parent().expect("parent")).expect("marker dir");
    std::fs::write(&marker, b"hello").expect("marker");

    let install_id = "install-committed";
    fixture
        .store
        .save(&larder_core::Receipt {
            schema_version: larder_core::RECEIPT_SCHEMA_VERSION,
            install_id: install_id.to_owned(),
            software_id: "demo-app".to_owned(),
            software_version: "1.0.0".to_owned(),
            scope: larder_core::Scope::Private,
            install_root: install_root.clone(),
            files: vec![ReceiptFile {
                path: std::path::PathBuf::from("first/marker.txt"),
                size: 5,
                sha256: HELLO_SHA256.to_owned(),
            }],
            directories: vec![std::path::PathBuf::from("first")],
            uninstall: Vec::new(),
            installed_at_unix: 1,
        })
        .await
        .expect("save receipt");

    let mut journal = larder_core::Journal {
        schema_version: larder_core::JOURNAL_SCHEMA_VERSION,
        install_id: install_id.to_owned(),
        software_id: "demo-app".to_owned(),
        software_version: "1.0.0".to_owned(),
        created_at_unix: 1,
        base_root: Some(fixture.root.clone()),
        install_root: Some(install_root.clone()),
        phase: larder_core::JournalPhase::Committing,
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
        directories: vec![std::path::PathBuf::from("first")],
    });
    fixture
        .store
        .save_journal(&journal)
        .await
        .expect("save journal");

    let outcome = session(&fixture)
        .resume_recovery(plan(&fixture), install_id)
        .await
        .expect("resume finishes the commit");
    let InstallOutcome::Done(outcome) = outcome else {
        panic!("commit recovery must be done");
    };

    assert_eq!(outcome.installed, ["first"]);
    assert!(
        fixture.installer.calls().is_empty(),
        "nothing may be installed again after the receipt was committed"
    );
    assert!(
        install_root.join("state.json").exists(),
        "the state file must be written"
    );
    assert!(
        fixture
            .store
            .orphan_journals()
            .await
            .expect("journals")
            .is_empty(),
        "the journal must be cleared"
    );
}

#[tokio::test]
async fn resume_refuses_legacy_journals() {
    let fixture = fixture();
    let legacy_dir = fixture.receipt_root.join("legacy-1");
    std::fs::create_dir_all(&legacy_dir).expect("legacy dir");
    std::fs::write(
        legacy_dir.join("journal.json"),
        br#"{"schema_version":1,"install_id":"legacy-1","software_id":"demo-app","software_version":"1.0.0","created_at_unix":1}"#,
    )
    .expect("write legacy journal");

    let error = session(&fixture)
        .resume_recovery(plan(&fixture), "legacy-1")
        .await
        .expect_err("legacy journals cannot be resumed");
    assert!(
        matches!(error, Error::Unsupported(ref message) if message.contains("journal")),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn resume_rejects_unknown_install_ids() {
    let fixture = fixture();
    let error = session(&fixture)
        .resume_recovery(plan(&fixture), "does-not-exist")
        .await
        .expect_err("unknown install ids are rejected");
    assert!(
        matches!(error, Error::Receipt(_)),
        "unexpected error: {error}"
    );
}
