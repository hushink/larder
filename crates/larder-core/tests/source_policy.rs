use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer,
    JsonReceiptStore, Manifest, ReceiptStore, Session,
};

fn manifest_with_source(source: &str) -> String {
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
source = {source}
verify = {{ sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }}
installer = {{ kind = "archive.zip" }}
"#
    )
}

struct CountingFetcher {
    calls: AtomicUsize,
}

impl CountingFetcher {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Fetcher for CountingFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact { path, size: 5 })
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

struct Fixture {
    _work: tempfile::TempDir,
    _install_root: tempfile::TempDir,
    _receipts: tempfile::TempDir,
    store: Arc<JsonReceiptStore>,
    session: Session,
    fetcher: Arc<CountingFetcher>,
}

fn fixture(insecure_allowed: bool) -> Fixture {
    let work = tempfile::tempdir().expect("work dir");
    let install_root = tempfile::tempdir().expect("install root");
    let receipts = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipts.path()));
    let fetcher = Arc::new(CountingFetcher {
        calls: AtomicUsize::new(0),
    });

    let mut builder = Session::builder()
        .fetcher(fetcher.clone())
        .installer(Arc::new(NoopInstaller))
        .receipt_store(store.clone())
        .work_dir(work.path());
    if insecure_allowed {
        builder = builder.allow_insecure_transport(true);
    }

    Fixture {
        _work: work,
        _install_root: install_root,
        _receipts: receipts,
        store,
        session: builder.build().expect("session"),
        fetcher,
    }
}

#[tokio::test]
async fn http_sources_are_rejected_before_any_fetch_by_default() {
    let fixture = fixture(false);
    let plan = Manifest::from_toml(&manifest_with_source(
        r#"{ url = "http://example.com/app.zip" }"#,
    ))
    .expect("manifest")
    .plan("demo-app")
    .expect("software")
    .private_root(fixture._install_root.path());

    let error = fixture
        .session
        .install(plan)
        .await
        .expect_err("http sources must be rejected");

    assert!(
        matches!(error, Error::Source(_)),
        "expected Error::Source, got {error:?}"
    );
    assert_eq!(
        fixture.fetcher.calls(),
        0,
        "the fetcher must not run for a rejected source"
    );

    let journals = fixture.store.orphan_journals().await.expect("journals");
    assert_eq!(
        journals.len(),
        0,
        "rejecting the source must have no side effects, not even a journal"
    );
}

#[tokio::test]
async fn http_sources_are_allowed_when_the_host_opts_in() {
    let fixture = fixture(true);
    let plan = Manifest::from_toml(&manifest_with_source(
        r#"{ url = "http://example.com/app.zip" }"#,
    ))
    .expect("manifest")
    .plan("demo-app")
    .expect("software")
    .private_root(fixture._install_root.path());

    fixture
        .session
        .install(plan)
        .await
        .expect("insecure transport was explicitly allowed");

    assert_eq!(fixture.fetcher.calls(), 1);
}

#[tokio::test]
async fn an_insecure_mirror_is_rejected_even_when_the_primary_url_is_https() {
    let fixture = fixture(false);
    let plan = Manifest::from_toml(&manifest_with_source(
        r#"{ url = "https://example.com/app.zip", mirrors = ["http://mirror.example.com/app.zip"] }"#,
    ))
    .expect("manifest")
    .plan("demo-app")
    .expect("software")
    .private_root(fixture._install_root.path());

    let error = fixture
        .session
        .install(plan)
        .await
        .expect_err("insecure mirrors must be rejected");

    assert!(
        matches!(error, Error::Source(_)),
        "expected Error::Source, got {error:?}"
    );
    assert_eq!(fixture.fetcher.calls(), 0);
}

#[tokio::test]
async fn artifacts_without_any_source_are_rejected_by_plan_validation() {
    let fixture = fixture(false);
    let manifest = Manifest::from_toml(&manifest_with_source("{}")).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(fixture._install_root.path());

    let error = plan
        .validate()
        .expect_err("an artifact with no url and no mirrors must be rejected");

    assert!(
        matches!(error, Error::Plan(_)),
        "expected Error::Plan, got {error:?}"
    );
}
