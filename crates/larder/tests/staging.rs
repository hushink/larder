use std::io::Write;
use std::sync::Arc;

use async_trait::async_trait;
use larder::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, ArchiveZipInstaller, Error, FetchRequest,
    FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer, JsonReceiptStore, Manifest,
    ReceiptStore, RiskKind, RiskLevel, RiskPolicy, Session,
};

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

struct FailingCustomInstaller;

#[async_trait]
impl Installer for FailingCustomInstaller {
    fn kind(&self) -> &'static str {
        "custom"
    }

    async fn install(&self, _ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        Err(Error::Installer("custom installer exploded".to_owned()))
    }
}

struct AllowAll;

#[async_trait]
impl ApprovalBroker for AllowAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approve
    }
}

fn zip_bytes() -> Vec<u8> {
    let mut buffer = Vec::new();
    {
        let cursor = std::io::Cursor::new(&mut buffer);
        let mut writer = zip::ZipWriter::new(cursor);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("hello.txt", options).expect("start file");
        writer.write_all(b"hello").expect("write file");
        writer.finish().expect("finish zip");
    }
    buffer
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;

    let digest = sha2::Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn manifest(zip_hash: &str, with_failing: bool) -> String {
    let extra = if with_failing {
        r#"
[[software.artifacts]]
id = "extra"
depends_on = ["app"]
source = { url = "https://example.com/extra.zip" }
verify = { sha256 = "HASH" }
installer = { kind = "custom", name = "fail" }
"#
        .replace("HASH", zip_hash)
    } else {
        String::new()
    };

    format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/app.zip" }}
verify = {{ sha256 = "{zip_hash}" }}
installer = {{ kind = "archive.zip", install_to = "app" }}
{extra}
"#
    )
}

struct Fixture {
    _work: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    install_root: tempfile::TempDir,
    store: Arc<JsonReceiptStore>,
    session: Session,
}

fn fixture(bytes: &[u8], with_failing: bool, auto_rollback: bool) -> Fixture {
    let work = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let install_root = tempfile::tempdir().expect("install root");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));

    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: bytes.to_vec(),
        }))
        .installer(Arc::new(ArchiveZipInstaller::new()))
        .installer(Arc::new(FailingCustomInstaller))
        .approval_broker(Arc::new(AllowAll))
        .receipt_store(store.clone())
        .risk_policy(
            RiskPolicy::default()
                .with(RiskKind::DestructiveDelete, RiskLevel::Allow)
                .with(RiskKind::RunScript, RiskLevel::Allow),
        )
        .work_dir(work.path());
    if with_failing {
        builder = builder.auto_rollback(auto_rollback);
    }

    Fixture {
        _work: work,
        _receipts: receipts,
        install_root,
        store,
        session: builder.build().expect("session"),
    }
}

fn plan(fixture: &Fixture, zip_hash: &str, with_failing: bool) -> larder::InstallPlan {
    Manifest::from_toml(&manifest(zip_hash, with_failing))
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(fixture.install_root.path())
}

#[tokio::test]
async fn successful_archives_are_staged_then_moved_and_the_staging_root_is_removed() {
    let bytes = zip_bytes();
    let hash = sha256_hex(&bytes);
    let fixture = fixture(&bytes, false, false);

    fixture
        .session
        .install(plan(&fixture, &hash, false))
        .await
        .expect("install succeeds");

    let install_root = fixture.install_root.path().join("demo-app").join("1.0.0");
    assert!(install_root.join("app").join("hello.txt").exists());
    assert!(
        !install_root.join(".larder-staging").exists(),
        "the staging root must be removed after a successful install"
    );
}

#[tokio::test]
async fn a_failed_job_keeps_its_staging_root_for_recovery() {
    let bytes = zip_bytes();
    let hash = sha256_hex(&bytes);
    let fixture = fixture(&bytes, true, false);

    fixture
        .session
        .install(plan(&fixture, &hash, true))
        .await
        .expect_err("the custom installer fails");

    let install_root = fixture.install_root.path().join("demo-app").join("1.0.0");
    assert!(
        install_root.join(".larder-staging").exists(),
        "a failed job must keep its staging root"
    );

    let journals = fixture.store.orphan_journals().await.expect("journals");
    assert_eq!(journals.len(), 1);
    let journal = &journals[0];
    assert_eq!(
        journal.staging_root.as_deref(),
        Some(install_root.join(".larder-staging").as_path()),
        "the journal must record the staging root"
    );

    fixture
        .session
        .rollback_recovery(&journal.install_id)
        .await
        .expect("rollback succeeds");

    assert!(
        !install_root.join(".larder-staging").exists(),
        "rollback must remove the staging root"
    );
    assert!(
        !install_root.join("app").join("hello.txt").exists(),
        "rollback must remove the installed files"
    );
}

#[tokio::test]
async fn abandon_removes_the_staging_root_without_touching_files() {
    let bytes = zip_bytes();
    let hash = sha256_hex(&bytes);
    let fixture = fixture(&bytes, true, false);

    fixture
        .session
        .install(plan(&fixture, &hash, true))
        .await
        .expect_err("the custom installer fails");

    let install_root = fixture.install_root.path().join("demo-app").join("1.0.0");
    let journals = fixture.store.orphan_journals().await.expect("journals");
    let install_id = journals[0].install_id.clone();

    fixture
        .session
        .abandon_recovery(&install_id)
        .await
        .expect("abandon succeeds");

    assert!(
        !install_root.join(".larder-staging").exists(),
        "abandon must remove the staging root"
    );
    assert!(
        install_root.join("app").join("hello.txt").exists(),
        "abandon must not touch installed files"
    );
}

#[tokio::test]
async fn auto_rollback_also_removes_the_staging_root_after_a_failure() {
    let bytes = zip_bytes();
    let hash = sha256_hex(&bytes);
    let fixture = fixture(&bytes, true, true);

    fixture
        .session
        .install(plan(&fixture, &hash, true))
        .await
        .expect_err("the custom installer fails");

    let install_root = fixture.install_root.path().join("demo-app").join("1.0.0");
    assert!(
        !install_root.join(".larder-staging").exists(),
        "auto rollback must remove the staging root"
    );
    assert!(
        fixture
            .store
            .orphan_journals()
            .await
            .expect("journals")
            .is_empty(),
        "auto rollback must clear the journal"
    );
}
