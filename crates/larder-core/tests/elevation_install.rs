use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(feature = "hmac")]
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
#[cfg(feature = "hmac")]
use larder_core::Clock;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, ElevationAction, ElevationActionExecutor,
    ElevationPlan, ElevationResult, Error, Event, EventSink, FetchRequest, FetchedArtifact,
    InstallCtx, InstallOutcome, InstalledArtifact, Installer, JsonReceiptStore, Manifest, Phase,
    ReceiptStore, Session, execute_elevation,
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
source = { url = "https://example.com/app.pkg" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "macos.pkg" }
depends_on = ["runtime"]

[[software.artifacts]]
id = "runtime"
source = { url = "https://example.com/runtime.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const ARCHIVE_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "plain"
name = "Plain"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "plain-main"
source = { url = "https://example.com/plain.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

struct HelloFetcher;

#[async_trait]
impl larder_core::Fetcher for HelloFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact { path, size: 5 })
    }
}

struct CountingInstaller {
    kind: &'static str,
    calls: AtomicUsize,
}

#[async_trait]
impl Installer for CountingInstaller {
    fn kind(&self) -> &'static str {
        self.kind
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

struct ElevatingInstaller {
    calls: AtomicUsize,
}

#[async_trait]
impl Installer for ElevatingInstaller {
    fn kind(&self) -> &'static str {
        "macos.pkg"
    }

    fn elevation_actions(&self, _ctx: &InstallCtx<'_>) -> Result<Option<ElevationPlan>, Error> {
        Ok(Some(ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: std::env::temp_dir().join("larder-elevation-test"),
        }])))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

struct AllowAll;

#[async_trait]
impl ApprovalBroker for AllowAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approve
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

#[derive(Default)]
struct RecordingExecutor {
    actions: Mutex<Vec<ElevationAction>>,
}

#[async_trait]
impl ElevationActionExecutor for RecordingExecutor {
    async fn execute(&self, action: &ElevationAction) -> Result<(), Error> {
        self.actions
            .lock()
            .expect("actions lock")
            .push(action.clone());
        Ok(())
    }
}

#[cfg(feature = "hmac")]
struct FixedClock(SystemTime);

#[cfg(feature = "hmac")]
impl Clock for FixedClock {
    fn now(&self) -> SystemTime {
        self.0
    }
}

struct EmptyElevatingInstaller;

#[async_trait]
impl Installer for EmptyElevatingInstaller {
    fn kind(&self) -> &'static str {
        "macos.pkg"
    }

    fn elevation_actions(&self, _ctx: &InstallCtx<'_>) -> Result<Option<ElevationPlan>, Error> {
        Ok(Some(ElevationPlan::new(Vec::new())))
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

#[tokio::test]
async fn elevation_plan_blocks_install_before_any_installer_runs() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let zip = Arc::new(CountingInstaller {
        kind: "archive.zip",
        calls: AtomicUsize::new(0),
    });
    let pkg = Arc::new(ElevatingInstaller {
        calls: AtomicUsize::new(0),
    });
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(HelloFetcher))
        .installer(zip.clone())
        .installer(pkg.clone())
        .approval_broker(Arc::new(AllowAll))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let error = session
        .install(plan)
        .await
        .expect_err("elevation must block a direct install");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert_eq!(zip.calls.load(Ordering::SeqCst), 0);
    assert_eq!(pkg.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn install_with_elevation_suspends_then_resume_completes() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let zip = Arc::new(CountingInstaller {
        kind: "archive.zip",
        calls: AtomicUsize::new(0),
    });
    let pkg = Arc::new(ElevatingInstaller {
        calls: AtomicUsize::new(0),
    });
    let sink = Arc::new(RecordingSink::default());
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(HelloFetcher))
        .installer(zip.clone())
        .installer(pkg.clone())
        .approval_broker(Arc::new(AllowAll))
        .event_sink(sink.clone())
        .receipt_store(store.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let pending = session
        .install_with_elevation(plan)
        .await
        .expect("job suspends");
    let InstallOutcome::AwaitingElevation(handoff) = pending else {
        panic!("expected an elevation handoff");
    };

    assert_eq!(zip.calls.load(Ordering::SeqCst), 0);
    assert_eq!(pkg.calls.load(Ordering::SeqCst), 0);
    assert_eq!(handoff.envelope().plan.actions.len(), 1);
    assert_eq!(store.orphan_journals().await.expect("journals").len(), 1);

    let elevated = RecordingExecutor::default();
    let result = execute_elevation(handoff.envelope(), None, &elevated)
        .await
        .expect("elevated actions execute");
    assert_eq!(result.executed_actions, 1);

    let outcome = session
        .resume_after_elevation(*handoff, result)
        .await
        .expect("job resumes");

    assert_eq!(
        outcome.installed,
        vec!["runtime".to_owned(), "app".to_owned()]
    );
    assert_eq!(zip.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        pkg.calls.load(Ordering::SeqCst),
        0,
        "an elevated installer must not run again on resume"
    );

    let receipt_id = outcome.receipt_id.clone().expect("receipt written");
    let receipt = store.load(&receipt_id).await.expect("receipt loads");
    assert_eq!(receipt.software_id, "demo-app");
    assert!(store.orphan_journals().await.expect("journals").is_empty());

    let events = sink.events.lock().expect("events lock").clone();
    let phases: Vec<Phase> = events.iter().map(|event| event.phase).collect();
    assert!(phases.contains(&Phase::AwaitingElevation));
    assert_eq!(phases.last(), Some(&Phase::Done));
    assert!(
        events.windows(2).all(|pair| pair[0].seq < pair[1].seq),
        "event sequence must stay monotonic across resume"
    );
}

#[tokio::test]
async fn install_with_elevation_completes_when_no_elevation_is_needed() {
    let manifest = Manifest::from_toml(ARCHIVE_MANIFEST).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let plan = manifest
        .plan("plain")
        .expect("software")
        .private_root(root.path());

    let installer = Arc::new(CountingInstaller {
        kind: "archive.zip",
        calls: AtomicUsize::new(0),
    });
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(HelloFetcher))
        .installer(installer.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let outcome = session
        .install_with_elevation(plan)
        .await
        .expect("job completes");
    let InstallOutcome::Done(outcome) = outcome else {
        panic!("unexpected elevation handoff");
    };

    assert_eq!(outcome.installed, vec!["plain-main".to_owned()]);
    assert_eq!(installer.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn resume_rejects_a_mismatched_result() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let zip = Arc::new(CountingInstaller {
        kind: "archive.zip",
        calls: AtomicUsize::new(0),
    });
    let pkg = Arc::new(ElevatingInstaller {
        calls: AtomicUsize::new(0),
    });
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(HelloFetcher))
        .installer(zip.clone())
        .installer(pkg.clone())
        .approval_broker(Arc::new(AllowAll))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let pending = session
        .install_with_elevation(plan)
        .await
        .expect("job suspends");
    let InstallOutcome::AwaitingElevation(handoff) = pending else {
        panic!("expected an elevation handoff");
    };

    let error = session
        .resume_after_elevation(
            *handoff,
            ElevationResult {
                executed_actions: 0,
            },
        )
        .await
        .expect_err("a mismatched result must be rejected");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert_eq!(zip.calls.load(Ordering::SeqCst), 0);
    assert_eq!(pkg.calls.load(Ordering::SeqCst), 0);
}

#[cfg(feature = "hmac")]
#[tokio::test]
async fn elevation_handoff_applies_ttl_and_mac() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let fixed = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
    let work_dir = tempfile::tempdir().expect("work dir");

    let session = Session::builder()
        .fetcher(Arc::new(HelloFetcher))
        .installer(Arc::new(CountingInstaller {
            kind: "archive.zip",
            calls: AtomicUsize::new(0),
        }))
        .installer(Arc::new(ElevatingInstaller {
            calls: AtomicUsize::new(0),
        }))
        .approval_broker(Arc::new(AllowAll))
        .clock(Arc::new(FixedClock(fixed)))
        .elevation_ttl(Duration::from_secs(600))
        .elevation_mac_key(b"secret".to_vec())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let pending = session
        .install_with_elevation(plan)
        .await
        .expect("job suspends");
    let InstallOutcome::AwaitingElevation(handoff) = pending else {
        panic!("expected an elevation handoff");
    };

    assert_eq!(handoff.envelope().expires_at_unix, 1_000_600);
    assert!(handoff.envelope().mac.is_some());
}

#[tokio::test]
async fn install_with_elevation_rejects_an_empty_elevation_plan() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let work_dir = tempfile::tempdir().expect("work dir");
    let session = Session::builder()
        .fetcher(Arc::new(HelloFetcher))
        .installer(Arc::new(CountingInstaller {
            kind: "archive.zip",
            calls: AtomicUsize::new(0),
        }))
        .installer(Arc::new(EmptyElevatingInstaller))
        .approval_broker(Arc::new(AllowAll))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let error = session
        .install_with_elevation(plan)
        .await
        .expect_err("an empty elevation plan must be rejected");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
}
