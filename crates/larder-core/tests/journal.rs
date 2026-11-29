use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, JournalPhase, JsonReceiptStore, Manifest, ReceiptStore, Session,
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

/// Writes one marker per artifact unless the artifact is `fail_on`.
struct FailingInstaller {
    fail_on: Option<&'static str>,
}

#[async_trait]
impl Installer for FailingInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        if self.fail_on == Some(ctx.artifact.id.as_str()) {
            return Err(Error::Installer("installer exploded".to_owned()));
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
    _install_root: tempfile::TempDir,
    _work: tempfile::TempDir,
    store: Arc<JsonReceiptStore>,
    session: Session,
    root: PathBuf,
}

fn fixture(fail_on: Option<&'static str>) -> Fixture {
    let install_root = tempfile::tempdir().expect("install root");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let work = tempfile::tempdir().expect("work dir");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"hello".to_vec(),
        }))
        .installer(Arc::new(FailingInstaller { fail_on }))
        .receipt_store(store.clone())
        .work_dir(work.path())
        .build()
        .expect("session");

    Fixture {
        root: install_root.path().to_path_buf(),
        _install_root: install_root,
        _work: work,
        store,
        session,
    }
}

#[tokio::test]
async fn failed_fetch_records_roots_and_started_phase() {
    let fixture = fixture(None);
    let plan = Manifest::from_toml(TWO_ARTIFACTS)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(&fixture.root);

    // Hash mismatch: the install stops before any installer runs.
    let bad_session = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: b"wrong bytes".to_vec(),
        }))
        .installer(Arc::new(FailingInstaller { fail_on: None }))
        .receipt_store(fixture.store.clone())
        .work_dir(fixture.root.join("work"))
        .build()
        .expect("session");
    bad_session
        .install(plan)
        .await
        .expect_err("hash mismatch must fail");

    let journals = fixture.store.orphan_journals().await.expect("journals");
    assert_eq!(journals.len(), 1);
    let journal = &journals[0];
    assert_eq!(journal.phase, JournalPhase::Started);
    assert_eq!(journal.base_root.as_deref(), Some(fixture.root.as_path()));
    assert_eq!(
        journal.install_root.as_deref(),
        Some(fixture.root.join("demo-app").join("1.0.0").as_path())
    );
    assert!(journal.completed.is_empty());
}

#[tokio::test]
async fn completed_artifacts_are_journaled_as_installing_progresses() {
    let fixture = fixture(Some("second"));
    let plan = Manifest::from_toml(TWO_ARTIFACTS)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(&fixture.root);

    fixture
        .session
        .install(plan)
        .await
        .expect_err("the second artifact fails");

    let journals = fixture.store.orphan_journals().await.expect("journals");
    assert_eq!(journals.len(), 1);
    let journal = &journals[0];
    assert_eq!(journal.phase, JournalPhase::Installing);
    assert_eq!(
        journal.completed.len(),
        1,
        "only the first artifact finished"
    );
    let completed = &journal.completed[0];
    assert_eq!(completed.artifact_id, "first");
    assert_eq!(completed.files.len(), 1);
    assert_eq!(completed.files[0].path, PathBuf::from("first/marker.txt"));
    assert_eq!(completed.files[0].size, 5);
    assert_eq!(
        completed.files[0].sha256,
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    assert_eq!(
        completed.directories,
        [PathBuf::from("first")],
        "directories are recorded relative to the install root"
    );
}

#[tokio::test]
async fn legacy_journals_load_with_recovery_fields_unset() {
    let receipts = tempfile::tempdir().expect("receipt dir");
    let install_dir = receipts.path().join("legacy-1");
    std::fs::create_dir_all(&install_dir).expect("install dir");
    std::fs::write(
        install_dir.join("journal.json"),
        br#"{"schema_version":1,"install_id":"legacy-1","software_id":"demo-app","software_version":"1.0.0","created_at_unix":1}"#,
    )
    .expect("write legacy journal");

    let store = JsonReceiptStore::new(receipts.path());
    let journals = store.orphan_journals().await.expect("journals");
    assert_eq!(journals.len(), 1);
    assert_eq!(journals[0].install_id, "legacy-1");
    assert_eq!(journals[0].phase, JournalPhase::Started);
    assert_eq!(journals[0].base_root, None);
    assert_eq!(journals[0].install_root, None);
    assert!(journals[0].completed.is_empty());
}
