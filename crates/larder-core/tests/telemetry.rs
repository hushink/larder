use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer,
    JsonReceiptStore, LogLevel, LogRecord, Logger, Manifest, Observation, ObservationPhase,
    Observer, Session,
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
            files: vec![larder_core::InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

#[derive(Debug, Clone)]
struct RecordedLog {
    level: LogLevel,
    message: String,
    software_id: Option<String>,
    install_id: Option<String>,
    artifact_id: Option<String>,
}

#[derive(Default)]
struct RecordingLogger {
    records: Mutex<Vec<RecordedLog>>,
}

impl RecordingLogger {
    fn records(&self) -> Vec<RecordedLog> {
        self.records.lock().expect("records lock").clone()
    }
}

impl Logger for RecordingLogger {
    fn log(&self, record: LogRecord<'_>) {
        self.records
            .lock()
            .expect("records lock")
            .push(RecordedLog {
                level: record.level,
                message: record.message.to_owned(),
                software_id: record.software_id.map(str::to_owned),
                install_id: record.install_id.map(str::to_owned),
                artifact_id: record.artifact_id.map(str::to_owned),
            });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedObservation {
    name: String,
    phase: ObservationPhase,
    artifact_id: Option<String>,
}

#[derive(Default)]
struct RecordingObserver {
    observations: Mutex<Vec<RecordedObservation>>,
}

impl RecordingObserver {
    fn observations(&self) -> Vec<RecordedObservation> {
        self.observations.lock().expect("observations lock").clone()
    }
}

impl Observer for RecordingObserver {
    fn observe(&self, observation: Observation<'_>) {
        self.observations
            .lock()
            .expect("observations lock")
            .push(RecordedObservation {
                name: observation.name.to_owned(),
                phase: observation.phase,
                artifact_id: observation.artifact_id.map(str::to_owned),
            });
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    _work: tempfile::TempDir,
    root: std::path::PathBuf,
    store: Arc<JsonReceiptStore>,
    logger: Arc<RecordingLogger>,
    observer: Arc<RecordingObserver>,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let receipts = tempfile::tempdir().expect("receipts");
    let work = tempfile::tempdir().expect("work");
    Fixture {
        root: root.path().to_path_buf(),
        store: Arc::new(JsonReceiptStore::new(receipts.path())),
        logger: Arc::new(RecordingLogger::default()),
        observer: Arc::new(RecordingObserver::default()),
        _root: root,
        _receipts: receipts,
        _work: work,
    }
}

fn session(fixture: &Fixture, bytes: Vec<u8>) -> Session {
    let work = tempfile::tempdir().expect("work dir");
    let work_path = work.path().to_path_buf();
    std::mem::forget(work);
    Session::builder()
        .fetcher(Arc::new(BytesFetcher { bytes }))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(fixture.store.clone())
        .logger(fixture.logger.clone())
        .observer(fixture.observer.clone())
        .work_dir(work_path)
        .build()
        .expect("session")
}

fn plan(fixture: &Fixture) -> larder_core::InstallPlan {
    Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(&fixture.root)
}

#[tokio::test]
async fn logger_and_observer_follow_a_successful_install() {
    let fixture = fixture();
    let outcome = session(&fixture, b"hello".to_vec())
        .install(plan(&fixture))
        .await
        .expect("install succeeds");
    let install_id = outcome.receipt_id.expect("receipt id");

    let records = fixture.logger.records();
    assert!(
        records
            .iter()
            .any(|record| record.message.contains("install started")),
        "missing start log: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.message.contains("receipt written")),
        "missing receipt log: {records:?}"
    );
    assert!(
        records.iter().any(|record| {
            record.message.contains("verified") && record.artifact_id.as_deref() == Some("app")
        }),
        "missing verification log: {records:?}"
    );
    assert!(
        records.iter().any(|record| {
            record.install_id.as_deref() == Some(install_id.as_str())
                && record.software_id.as_deref() == Some("demo-app")
        }),
        "logs must carry the software and install ids: {records:?}"
    );

    let observations = fixture.observer.observations();
    assert!(
        observations
            .iter()
            .any(|observation| observation.name == "install"
                && observation.phase == ObservationPhase::Started),
        "missing install start observation: {observations:?}"
    );
    assert!(
        observations
            .iter()
            .any(|observation| observation.name == "install"
                && observation.phase == ObservationPhase::Finished),
        "missing install finish observation: {observations:?}"
    );
    assert!(
        observations
            .iter()
            .any(|observation| observation.name == "fetch"
                && observation.phase == ObservationPhase::Started
                && observation.artifact_id.as_deref() == Some("app")),
        "missing fetch observation: {observations:?}"
    );
    assert!(
        observations
            .iter()
            .any(|observation| observation.name == "verify"
                && observation.phase == ObservationPhase::Finished),
        "missing verify observation: {observations:?}"
    );
}

#[tokio::test]
async fn verification_failure_is_logged_and_observed() {
    let fixture = fixture();
    session(&fixture, b"wrong bytes".to_vec())
        .install(plan(&fixture))
        .await
        .expect_err("hash mismatch must fail");

    let records = fixture.logger.records();
    assert!(
        records.iter().any(|record| record.level == LogLevel::Warn
            && record.message.contains("verification failed")),
        "missing verification failure log: {records:?}"
    );

    let observations = fixture.observer.observations();
    assert!(
        observations
            .iter()
            .any(|observation| observation.name == "verify"
                && observation.phase == ObservationPhase::Failed),
        "missing failed verify observation: {observations:?}"
    );
    assert!(
        observations
            .iter()
            .any(|observation| observation.name == "install"
                && observation.phase == ObservationPhase::Failed),
        "the install span must report failure: {observations:?}"
    );
}

#[tokio::test]
async fn uninstall_is_logged() {
    let fixture = fixture();
    let session = session(&fixture, b"hello".to_vec());
    let outcome = session.install(plan(&fixture)).await.expect("install");
    let install_id = outcome.receipt_id.expect("receipt id");

    session.uninstall(&install_id).await.expect("uninstall");

    let records = fixture.logger.records();
    assert!(
        records
            .iter()
            .any(|record| record.message.contains("uninstall started")),
        "missing uninstall start log: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.message.contains("uninstall finished")),
        "missing uninstall finish log: {records:?}"
    );
}
