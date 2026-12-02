use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use larder::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallOutcome, InstalledArtifact,
    Installer, JsonReceiptStore, Manifest, ReceiptStore, RiskKind, RiskLevel, RiskPolicy, Session,
};
use larder_blocking::BlockingSession;
use tokio::runtime::Runtime;

const MANIFEST: &str = r#"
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

fn test_runtime() -> Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn session(store: Arc<JsonReceiptStore>, work_dir: &Path, bytes: &[u8]) -> Session {
    Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: bytes.to_vec(),
        }))
        .installer(Arc::new(NoopInstaller))
        .receipt_store(store)
        .risk_policy(RiskPolicy::default().with(RiskKind::DestructiveDelete, RiskLevel::Allow))
        .work_dir(work_dir)
        .build()
        .expect("session")
}

/// Runs an install whose fetch completes but whose hash does not match, leaving a journal.
fn crashed_install(
    store: &Arc<JsonReceiptStore>,
    work_dir: &Path,
    install_root: &Path,
) -> (Manifest, String) {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);

    let blocking =
        BlockingSession::new(session(store.clone(), work_dir, b"wrong bytes")).expect("runtime");
    blocking
        .install(plan)
        .expect_err("the hash mismatch must fail the install");

    let runtime = test_runtime();
    let journals = runtime.block_on(store.orphan_journals()).expect("journals");
    assert_eq!(journals.len(), 1, "a failed install must leave one journal");
    (manifest, journals[0].install_id.clone())
}

#[test]
fn blocking_session_abandons_a_crashed_install() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));

    let (_manifest, install_id) = crashed_install(&store, work_dir.path(), install_root.path());

    let blocking =
        BlockingSession::new(session(store.clone(), work_dir.path(), b"hello")).expect("runtime");
    blocking
        .abandon_recovery(&install_id)
        .expect("abandon succeeds");

    let runtime = test_runtime();
    assert!(
        runtime
            .block_on(store.orphan_journals())
            .expect("journals")
            .is_empty(),
        "abandon must clear the journal"
    );
}

#[test]
fn blocking_session_resumes_a_crashed_install() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));

    let (manifest, install_id) = crashed_install(&store, work_dir.path(), install_root.path());
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let blocking =
        BlockingSession::new(session(store.clone(), work_dir.path(), b"hello")).expect("runtime");
    let outcome = blocking
        .resume_recovery(plan, &install_id)
        .expect("resume succeeds");

    match outcome {
        InstallOutcome::Done(outcome) => {
            assert_eq!(outcome.installed, ["app"]);
        }
        InstallOutcome::AwaitingElevation(_) => panic!("resume must not suspend for elevation"),
        _ => panic!("resume must finish the install"),
    }
}

#[test]
fn blocking_session_rolls_back_a_crashed_install() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));

    let (_manifest, install_id) = crashed_install(&store, work_dir.path(), install_root.path());

    let blocking =
        BlockingSession::new(session(store.clone(), work_dir.path(), b"hello")).expect("runtime");
    let report = blocking
        .rollback_recovery(&install_id)
        .expect("rollback succeeds");

    assert!(
        report.deleted.is_empty(),
        "no artifact was installed before the failure"
    );
    let runtime = test_runtime();
    assert!(
        runtime
            .block_on(store.orphan_journals())
            .expect("journals")
            .is_empty(),
        "rollback must clear the journal"
    );
}
