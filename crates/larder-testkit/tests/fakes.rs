use std::sync::Arc;

use larder::{ApprovalDecision, Manifest, Phase, RiskKind, Session};
use larder_testkit::{FakeFetcher, RecordingInstaller, RecordingSink, ScriptedApproval};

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
source = { url = "https://example.com/app.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }
"#;

#[tokio::test]
async fn fakes_drive_a_session_through_approval() {
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");

    let fetcher = Arc::new(FakeFetcher::new(b"hello".to_vec()));
    let installer = Arc::new(RecordingInstaller::new("windows.msi"));
    let sink = Arc::new(RecordingSink::default());
    let approval = Arc::new(ScriptedApproval::new([ApprovalDecision::Approve]));

    let session = Session::builder()
        .fetcher(fetcher.clone())
        .installer(installer.clone())
        .event_sink(sink.clone())
        .approval_broker(approval.clone())
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let outcome = session.install(plan).await.expect("install succeeds");

    assert_eq!(outcome.installed, ["app"]);
    assert_eq!(fetcher.calls(), 1);
    assert_eq!(installer.installed(), ["app"]);
    assert!(sink.phases().contains(&Phase::AwaitingApproval));

    let requests = approval.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].risks[0].kind, RiskKind::SystemPackageManager);
}
