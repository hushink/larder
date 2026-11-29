use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, CallbackSink, ChannelSink, CodesignPolicy,
    Error, Event, EventSeverity, FetchRequest, FetchedArtifact, Fetcher, InstallCtx,
    InstalledArtifact, InstalledFile, Installer, Manifest, Phase, RiskPolicy, Session,
    SignatureReport, VerifyCtx,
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

const RISKY_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }
"#;

const SYSTEM_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }
requires_system = ["vcredist-2015", "hypervisor"]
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
    kind: &'static str,
    report: SignatureReport,
}

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        self.kind
    }

    async fn verify(&self, _ctx: &VerifyCtx<'_>) -> Result<SignatureReport, Error> {
        Ok(self.report.clone())
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        std::fs::create_dir_all(ctx.install_root)?;
        let marker = ctx.install_root.join("marker.txt");
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

struct RecordingApproval {
    requests: Mutex<Vec<ApprovalRequest>>,
}

#[async_trait]
impl ApprovalBroker for RecordingApproval {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        self.requests.lock().expect("requests lock").push(request);
        ApprovalDecision::Approve
    }
}

fn session_with(
    installer: Arc<MarkerInstaller>,
    sink: Arc<dyn larder_core::EventSink>,
    broker: Option<Arc<RecordingApproval>>,
    policy: RiskPolicy,
    codesign: CodesignPolicy,
) -> Session {
    let work_dir = std::env::temp_dir().join(format!(
        "larder-event-work-{}-{}",
        std::process::id(),
        std::thread::current().name().unwrap_or("thread")
    ));
    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher))
        .installer(installer)
        .event_sink(sink)
        .risk_policy(policy)
        .codesign_policy(codesign)
        .work_dir(work_dir);
    if let Some(broker) = broker {
        builder = builder.approval_broker(broker);
    }
    builder.build().expect("session")
}

fn plan_for(manifest: &str) -> larder_core::InstallPlan {
    let root = std::env::temp_dir().join(format!(
        "larder-event-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    Manifest::from_toml(manifest)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(root)
}

#[tokio::test]
async fn channel_sink_receives_ordered_events() {
    let (sink, mut rx) = ChannelSink::new();
    let session = session_with(
        Arc::new(MarkerInstaller {
            kind: "archive.zip",
            report: SignatureReport::not_applicable(),
        }),
        Arc::new(sink),
        None,
        RiskPolicy::default(),
        CodesignPolicy::Warn,
    );

    session
        .install(plan_for(MANIFEST))
        .await
        .expect("install succeeds");

    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    let phases: Vec<Phase> = events.iter().map(|event| event.phase).collect();
    assert!(phases.contains(&Phase::Preflight));
    assert!(phases.contains(&Phase::Done));
    assert!(
        events.windows(2).all(|pair| pair[0].seq < pair[1].seq),
        "seq must be monotonic"
    );
    assert!(events.iter().all(|event| event.message.is_none()));
}

#[tokio::test]
async fn callback_sink_receives_done() {
    let events = Arc::new(Mutex::new(Vec::<Event>::new()));
    let captured = events.clone();
    let sink = Arc::new(CallbackSink::new(move |event: Event| {
        captured.lock().expect("events lock").push(event);
    }));
    let session = session_with(
        Arc::new(MarkerInstaller {
            kind: "archive.zip",
            report: SignatureReport::not_applicable(),
        }),
        sink,
        None,
        RiskPolicy::default(),
        CodesignPolicy::Warn,
    );

    session
        .install(plan_for(MANIFEST))
        .await
        .expect("install succeeds");

    let events = events.lock().expect("events lock");
    assert!(events.iter().any(|event| event.phase == Phase::Done));
}

#[tokio::test]
async fn signature_warnings_are_emitted_with_a_message() {
    let (sink, mut rx) = ChannelSink::new();
    let session = session_with(
        Arc::new(MarkerInstaller {
            kind: "archive.zip",
            report: SignatureReport::invalid("unsigned artifact"),
        }),
        Arc::new(sink),
        None,
        RiskPolicy::default(),
        CodesignPolicy::Warn,
    );

    session
        .install(plan_for(MANIFEST))
        .await
        .expect("install succeeds");

    let mut warning = None;
    while let Ok(event) = rx.try_recv() {
        if event.phase == Phase::Warning {
            warning = Some(event);
        }
    }
    let warning = warning.expect("a warning event must be emitted");
    assert_eq!(warning.severity, EventSeverity::Warning);
    assert_eq!(warning.message.as_deref(), Some("unsigned artifact"));
}

#[tokio::test]
async fn requires_system_is_reported_as_a_warning_event() {
    let broker = Arc::new(RecordingApproval {
        requests: Mutex::new(Vec::new()),
    });
    let (sink, mut rx) = ChannelSink::new();
    let session = session_with(
        Arc::new(MarkerInstaller {
            kind: "windows.msi",
            report: SignatureReport::not_applicable(),
        }),
        Arc::new(sink),
        Some(broker),
        RiskPolicy::default(),
        CodesignPolicy::Warn,
    );

    let outcome = session
        .install(plan_for(SYSTEM_MANIFEST))
        .await
        .expect("install succeeds");

    let mut warning = None;
    while let Ok(event) = rx.try_recv() {
        if event.phase == Phase::Warning {
            warning = Some(event);
            break;
        }
    }
    let warning = warning.expect("a system requirement warning must be emitted");
    assert_eq!(warning.severity, EventSeverity::Warning);
    assert_eq!(warning.artifact_id.as_deref(), Some("app"));
    let message = warning.message.expect("warning message");
    assert!(message.contains("vcredist-2015"), "message: {message}");
    assert!(message.contains("hypervisor"), "message: {message}");
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("vcredist-2015")),
        "outcome warnings: {:?}",
        outcome.warnings
    );
}

#[tokio::test]
async fn requires_system_appears_in_the_approval_summary() {
    let broker = Arc::new(RecordingApproval {
        requests: Mutex::new(Vec::new()),
    });
    let (sink, _rx) = ChannelSink::new();
    let session = session_with(
        Arc::new(MarkerInstaller {
            kind: "windows.msi",
            report: SignatureReport::not_applicable(),
        }),
        Arc::new(sink),
        Some(broker.clone()),
        RiskPolicy::default(),
        CodesignPolicy::Warn,
    );

    session
        .install(plan_for(SYSTEM_MANIFEST))
        .await
        .expect("install succeeds");

    let requests = broker.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].summary.contains("vcredist-2015"),
        "summary: {}",
        requests[0].summary
    );
}

#[tokio::test]
async fn approval_requests_carry_an_id_and_install_id() {
    let broker = Arc::new(RecordingApproval {
        requests: Mutex::new(Vec::new()),
    });
    let (sink, _rx) = ChannelSink::new();
    let session = session_with(
        Arc::new(MarkerInstaller {
            kind: "windows.msi",
            report: SignatureReport::not_applicable(),
        }),
        Arc::new(sink),
        Some(broker.clone()),
        RiskPolicy::default(),
        CodesignPolicy::Warn,
    );

    session
        .install(plan_for(RISKY_MANIFEST))
        .await
        .expect("install succeeds");

    let requests = broker.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    assert_ne!(requests[0].id, 0);
    assert!(
        requests[0].install_id.is_some(),
        "approval requests must carry the install id"
    );
}
