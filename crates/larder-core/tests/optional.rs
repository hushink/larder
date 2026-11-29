use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    CallbackSink, Error, Event, FetchRequest, FetchedArtifact, Fetcher, InstallCtx,
    InstalledArtifact, InstalledFile, Installer, JsonReceiptStore, Manifest, Phase, ReceiptStore,
    Session,
};

const OPTIONAL_MANIFEST: &str = r#"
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

[[software.artifacts]]
id = "extra"
optional = true
source = { url = "https://example.com/extra.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const PLAIN_MANIFEST: &str = r#"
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

[[software.artifacts]]
id = "extra"
source = { url = "https://example.com/extra.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const DEPENDS_ON_OPTIONAL_MANIFEST: &str = r#"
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
depends_on = ["extra"]

[[software.artifacts]]
id = "extra"
optional = true
source = { url = "https://example.com/extra.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const DEPENDS_ON_PLAIN_MANIFEST: &str = r#"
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
depends_on = ["extra"]

[[software.artifacts]]
id = "extra"
source = { url = "https://example.com/extra.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const VENDOR_OPTIONAL_MANIFEST: &str = r#"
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

[[software.artifacts]]
id = "extra"
optional = true
source = { url = "https://example.com/extra.msi" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.msi", product_code = "{GUID}" }
"#;

struct SelectiveFetcher {
    fail: Option<String>,
    corrupt: Option<String>,
}

#[async_trait]
impl Fetcher for SelectiveFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        if self.fail.as_deref() == Some(request.artifact.id.as_str()) {
            return Err(Error::Fetch("simulated fetch failure".to_owned()));
        }
        let bytes: &[u8] = if self.corrupt.as_deref() == Some(request.artifact.id.as_str()) {
            b"corrupted"
        } else {
            b"hello"
        };
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, bytes)?;
        Ok(FetchedArtifact {
            path,
            size: bytes.len() as u64,
        })
    }
}

struct MarkerInstaller {
    fail_for: Option<String>,
}

#[async_trait]
impl Installer for MarkerInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        if self.fail_for.as_deref() == Some(ctx.artifact.id.as_str()) {
            return Err(Error::Installer("simulated install failure".to_owned()));
        }
        let marker = ctx
            .install_root
            .join(format!("{}-marker.txt", ctx.artifact.id));
        std::fs::write(&marker, b"hello")?;
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: vec![InstalledFile { path: marker }],
            directories: Vec::new(),
        })
    }
}

struct Fixture {
    _work: tempfile::TempDir,
    _root: tempfile::TempDir,
    receipts: tempfile::TempDir,
    session: Session,
    events: Arc<Mutex<Vec<Event>>>,
}

impl Fixture {
    fn new(fetcher: SelectiveFetcher, installer: MarkerInstaller) -> Self {
        let work = tempfile::tempdir().expect("work");
        let root = tempfile::tempdir().expect("root");
        let receipts = tempfile::tempdir().expect("receipts");
        let events = Arc::new(Mutex::new(Vec::<Event>::new()));
        let captured = events.clone();
        let session = Session::builder()
            .fetcher(Arc::new(fetcher))
            .installer(Arc::new(installer))
            .receipt_store(Arc::new(JsonReceiptStore::new(receipts.path())))
            .event_sink(Arc::new(CallbackSink::new(move |event: Event| {
                captured.lock().expect("events lock").push(event);
            })))
            .work_dir(work.path())
            .build()
            .expect("session");
        Self {
            _work: work,
            _root: root,
            receipts,
            session,
            events,
        }
    }

    fn plan(&self, manifest: &str) -> larder_core::InstallPlan {
        Manifest::from_toml(manifest)
            .expect("manifest")
            .plan("demo-app")
            .expect("software")
            .private_root(self._root.path())
    }
}

#[tokio::test]
async fn optional_artifact_fetch_failure_is_a_warning() {
    let fixture = Fixture::new(
        SelectiveFetcher {
            fail: Some("extra".to_owned()),
            corrupt: None,
        },
        MarkerInstaller { fail_for: None },
    );

    let outcome = fixture
        .session
        .install(fixture.plan(OPTIONAL_MANIFEST))
        .await
        .expect("install succeeds despite a failed optional artifact");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert!(
        outcome.warnings.iter().any(|warning| {
            warning.contains("optional artifact `extra`")
                && warning.contains("simulated fetch failure")
        }),
        "warnings: {:?}",
        outcome.warnings
    );

    let events = fixture.events.lock().expect("events lock");
    assert!(
        events.iter().any(|event| event.phase == Phase::Warning
            && event.artifact_id.as_deref() == Some("extra")
            && event
                .message
                .as_deref()
                .is_some_and(|message| message.contains("simulated fetch failure"))),
        "events: {events:?}"
    );
}

#[tokio::test]
async fn optional_artifact_hash_mismatch_is_a_warning() {
    let fixture = Fixture::new(
        SelectiveFetcher {
            fail: None,
            corrupt: Some("extra".to_owned()),
        },
        MarkerInstaller { fail_for: None },
    );

    let outcome = fixture
        .session
        .install(fixture.plan(OPTIONAL_MANIFEST))
        .await
        .expect("install succeeds despite a corrupt optional artifact");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert!(
        outcome.warnings.iter().any(|warning| {
            warning.contains("optional artifact `extra`") && warning.contains("failed verification")
        }),
        "warnings: {:?}",
        outcome.warnings
    );
}

#[tokio::test]
async fn required_artifact_fetch_failure_is_fatal() {
    let fixture = Fixture::new(
        SelectiveFetcher {
            fail: Some("app".to_owned()),
            corrupt: None,
        },
        MarkerInstaller { fail_for: None },
    );

    let error = fixture
        .session
        .install(fixture.plan(OPTIONAL_MANIFEST))
        .await
        .expect_err("required fetch failures must fail the job");

    assert!(
        matches!(error, Error::Fetch(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn optional_artifact_install_failure_is_fatal() {
    // The install phase may leave files behind that no receipt can prove; the
    // engine must not continue with a receipt it cannot complete.
    let fixture = Fixture::new(
        SelectiveFetcher {
            fail: None,
            corrupt: None,
        },
        MarkerInstaller {
            fail_for: Some("extra".to_owned()),
        },
    );

    let error = fixture
        .session
        .install(fixture.plan(OPTIONAL_MANIFEST))
        .await
        .expect_err("install-phase failures always fail the job");

    assert!(
        matches!(error, Error::Installer(_)),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn an_optional_artifact_may_not_be_a_dependency() {
    let root = tempfile::tempdir().expect("root");
    let manifest = Manifest::from_toml(DEPENDS_ON_OPTIONAL_MANIFEST).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let error = plan
        .validate()
        .expect_err("optional artifacts cannot be dependencies");

    assert!(
        matches!(error, Error::Plan(ref message) if message.contains("optional")),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn skip_artifacts_excludes_them_from_the_install() {
    let fixture = Fixture::new(
        SelectiveFetcher {
            fail: None,
            corrupt: None,
        },
        MarkerInstaller { fail_for: None },
    );

    let plan = fixture
        .plan(PLAIN_MANIFEST)
        .skip_artifacts(&["extra"])
        .expect("skip is valid");

    let outcome = fixture
        .session
        .install(plan)
        .await
        .expect("install succeeds");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
}

#[tokio::test]
async fn skipping_a_dependency_is_rejected() {
    let root = tempfile::tempdir().expect("root");
    let manifest = Manifest::from_toml(DEPENDS_ON_PLAIN_MANIFEST).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let error = plan
        .skip_artifacts(&["extra"])
        .expect_err("a skipped dependency must be rejected");

    assert!(
        matches!(error, Error::Plan(ref message) if message.contains("depends on")),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn skipping_an_unknown_artifact_is_rejected() {
    let root = tempfile::tempdir().expect("root");
    let manifest = Manifest::from_toml(PLAIN_MANIFEST).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let error = plan
        .skip_artifacts(&["missing"])
        .expect_err("unknown artifact ids must be rejected");

    assert!(
        matches!(error, Error::Plan(ref message) if message.contains("missing")),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn a_skipped_optional_vendor_artifact_leaves_no_uninstall_descriptor() {
    let fixture = Fixture::new(
        SelectiveFetcher {
            fail: Some("extra".to_owned()),
            corrupt: None,
        },
        MarkerInstaller { fail_for: None },
    );

    let outcome = fixture
        .session
        .install(fixture.plan(VENDOR_OPTIONAL_MANIFEST))
        .await
        .expect("install succeeds");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    let receipt_id = outcome.receipt_id.expect("receipt id");
    let store = JsonReceiptStore::new(fixture.receipts.path());
    let receipt = store.load(&receipt_id).await.expect("receipt");
    assert!(
        receipt.uninstall.is_empty(),
        "a skipped MSI must not record an uninstall descriptor: {:?}",
        receipt.uninstall
    );
}
