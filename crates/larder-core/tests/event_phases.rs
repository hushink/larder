use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, Event, EventSink, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact,
    Installer, JsonReceiptStore, Manifest, Phase, Session,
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
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<Event>>,
}

impl RecordingSink {
    fn phases(&self) -> Vec<Phase> {
        self.events
            .lock()
            .expect("events lock")
            .iter()
            .map(|event| event.phase)
            .collect()
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: Event) {
        self.events.lock().expect("events lock").push(event);
    }
}

fn assert_contains_in_order(phases: &[Phase], expected: &[Phase]) {
    let mut cursor = 0;
    for phase in expected {
        match phases[cursor..]
            .iter()
            .position(|candidate| candidate == phase)
        {
            Some(offset) => cursor += offset + 1,
            None => panic!("missing phase {phase:?} after index {cursor} in {phases:?}"),
        }
    }
}

#[tokio::test]
async fn install_emits_the_documented_phases() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let sink = Arc::new(RecordingSink::default());

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(Arc::new(JsonReceiptStore::new(receipts.path())))
        .event_sink(sink.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    session.install(plan).await.expect("install succeeds");

    assert_contains_in_order(
        &sink.phases(),
        &[
            Phase::Preflight,
            Phase::Fetching,
            Phase::Verifying,
            Phase::Staging,
            Phase::Installing,
            Phase::VerifyInstall,
            Phase::Committing,
            Phase::Cleanup,
            Phase::Done,
        ],
    );
}

#[tokio::test]
async fn uninstall_emits_uninstalling_cleanup_and_done() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let sink = Arc::new(RecordingSink::default());

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(MarkerInstaller))
        .receipt_store(Arc::new(JsonReceiptStore::new(receipts.path())))
        .event_sink(sink.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let outcome = session.install(plan).await.expect("install succeeds");
    let install_id = outcome.receipt_id.expect("receipt id");

    sink.events.lock().expect("events lock").clear();
    session
        .uninstall(&install_id)
        .await
        .expect("uninstall succeeds");

    assert_contains_in_order(
        &sink.phases(),
        &[Phase::Uninstalling, Phase::Cleanup, Phase::Done],
    );
}
