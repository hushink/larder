use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, Event, EventSink, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact,
    Installer, Manifest, Phase, Session,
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

struct MarkerInstaller {
    fail: bool,
}

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        if self.fail {
            return Err(Error::Installer("installer exploded".to_owned()));
        }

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
    fn events(&self) -> Vec<Event> {
        self.events.lock().expect("events lock").clone()
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: Event) {
        self.events.lock().expect("events lock").push(event);
    }
}

async fn run(fail: bool) -> (Arc<RecordingSink>, Result<(), Error>) {
    let work = tempfile::tempdir().expect("work dir");
    let install_root = tempfile::tempdir().expect("install root");
    let sink = Arc::new(RecordingSink::default());

    let session = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(Arc::new(MarkerInstaller { fail }))
        .event_sink(sink.clone())
        .work_dir(work.path())
        .build()
        .expect("session");

    let plan = Manifest::from_toml(MANIFEST)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let result = session.install(plan).await.map(|_| ());
    (sink, result)
}

#[tokio::test]
async fn every_event_carries_the_job_install_id() {
    let (sink, result) = run(false).await;
    result.expect("install succeeds");

    let events = sink.events();
    assert!(!events.is_empty(), "the sink must receive events");

    let first = events
        .iter()
        .find_map(|event| event.install_id.clone())
        .expect("events must carry an install id");
    assert!(!first.is_empty(), "the install id must not be empty");

    for event in &events {
        assert_eq!(
            event.install_id.as_deref(),
            Some(first.as_str()),
            "phase {:?} lost its install id",
            event.phase
        );
    }

    let done = events
        .iter()
        .find(|event| event.phase == Phase::Done)
        .expect("a Done event must be emitted");
    assert_eq!(done.install_id.as_deref(), Some(first.as_str()));
}

#[tokio::test]
async fn a_failed_install_emits_a_failed_phase_event() {
    let (sink, result) = run(true).await;
    assert!(result.is_err(), "the install must fail");

    let events = sink.events();
    assert!(
        events.iter().any(|event| event.phase == Phase::Failed),
        "expected a Phase::Failed event, got: {:?}",
        events.iter().map(|event| event.phase).collect::<Vec<_>>()
    );
}
