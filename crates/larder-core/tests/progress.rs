use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use larder_core::{
    Clock, Error, Event, EventSink, FetchRequest, FetchedArtifact, Fetcher, InstallCtx,
    InstalledArtifact, Installer, Manifest, Progress, Session,
};

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip", install_to = "app" }
"#;

struct ManualClock {
    now: Mutex<SystemTime>,
}

impl ManualClock {
    fn new() -> Self {
        Self {
            now: Mutex::new(SystemTime::UNIX_EPOCH),
        }
    }

    fn advance(&self, by: Duration) {
        let mut now = self.now.lock().expect("clock lock");
        *now += by;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> SystemTime {
        *self.now.lock().expect("clock lock")
    }
}

struct ProgressFetcher {
    bytes: Vec<u8>,
    clock: Arc<ManualClock>,
    reports: Vec<(Duration, u64, Option<u64>)>,
}

#[async_trait]
impl Fetcher for ProgressFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        for (delta, downloaded, total) in &self.reports {
            self.clock.advance(*delta);
            request.progress.report(*downloaded, *total);
            tokio::task::yield_now().await;
        }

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

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<Event>>,
}

impl EventSink for RecordingSink {
    fn emit(&self, event: Event) {
        self.events.lock().expect("events lock").push(event);
    }
}

async fn install_with_reports(reports: Vec<(Duration, u64, Option<u64>)>) -> Vec<Progress> {
    let clock = Arc::new(ManualClock::new());
    let fetcher = Arc::new(ProgressFetcher {
        bytes: b"hello".to_vec(),
        clock: clock.clone(),
        reports,
    });
    let sink = Arc::new(RecordingSink::default());
    let work_dir = tempfile::tempdir().expect("work dir");
    let install_root = tempfile::tempdir().expect("install root");

    let session = Session::builder()
        .fetcher(fetcher)
        .installer(Arc::new(NoopInstaller))
        .event_sink(sink.clone())
        .clock(clock)
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    session.install(plan).await.expect("install succeeds");

    sink.events
        .lock()
        .expect("events lock")
        .iter()
        .filter_map(|event| event.progress.clone())
        .collect()
}

#[tokio::test]
async fn progress_is_coalesced_by_time() {
    let progress = install_with_reports(vec![
        (Duration::ZERO, 1, None),
        (Duration::from_millis(50), 2, None),
        (Duration::from_millis(100), 3, None),
    ])
    .await;

    assert_eq!(progress.len(), 2, "progress: {progress:?}");
    assert_eq!(progress[0].downloaded_bytes, 1);
    assert_eq!(progress[1].downloaded_bytes, 3);
}

#[tokio::test]
async fn progress_is_coalesced_by_percent() {
    let progress = install_with_reports(vec![
        (Duration::ZERO, 0, Some(100)),
        (Duration::ZERO, 1, Some(100)),
        (Duration::ZERO, 1, Some(100)),
    ])
    .await;

    assert_eq!(progress.len(), 2);
    assert_eq!(progress[0].downloaded_bytes, 0);
    assert_eq!(progress[1].downloaded_bytes, 1);
}
