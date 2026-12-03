#![cfg(feature = "sources")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallPlan, InstalledArtifact,
    Installer, Manifest, Session, Source, SourceCtx, SourceSpec,
};

const SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn manifest() -> Manifest {
    let text = format!(
        r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/original.zip" }}
verify = {{ sha256 = "{SHA256}" }}
installer = {{ kind = "archive.zip" }}
"#
    );
    Manifest::from_toml(&text).expect("manifest")
}

#[derive(Default)]
struct RecordingFetcher {
    urls: Mutex<Vec<String>>,
    calls: AtomicUsize,
}

impl RecordingFetcher {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn urls(&self) -> Vec<String> {
        self.urls.lock().expect("urls").clone()
    }
}

#[async_trait]
impl Fetcher for RecordingFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let url = request
            .artifact
            .source
            .url
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        self.urls.lock().expect("urls").push(url);

        std::fs::create_dir_all(request.destination_dir)?;
        let path = request.destination_dir.join("hello.bin");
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

struct FixedSource {
    spec: Option<SourceSpec>,
    calls: AtomicUsize,
}

impl FixedSource {
    fn new(spec: Option<SourceSpec>) -> Self {
        Self {
            spec,
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Source for FixedSource {
    async fn resolve(&self, ctx: &SourceCtx<'_>) -> Result<Option<SourceSpec>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(ctx.software.id, "demo-app");
        assert_eq!(ctx.artifact.id, "app");
        Ok(self.spec.clone())
    }
}

struct FailingSource {
    calls: AtomicUsize,
}

impl FailingSource {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Source for FailingSource {
    async fn resolve(&self, _ctx: &SourceCtx<'_>) -> Result<Option<SourceSpec>, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(Error::Source("source unavailable".to_owned()))
    }
}

fn spec(url: &str) -> SourceSpec {
    SourceSpec {
        url: Some(url.parse().expect("url")),
        mirrors: Vec::new(),
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    _work_dir: tempfile::TempDir,
    base_root: PathBuf,
    session: Session,
    fetcher: Arc<RecordingFetcher>,
}

fn fixture(sources: Vec<Arc<dyn Source>>, allow_insecure: bool) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let fetcher = Arc::new(RecordingFetcher::default());

    let mut builder = Session::builder()
        .fetcher(fetcher.clone())
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path());
    if allow_insecure {
        builder = builder.allow_insecure_transport(true);
    }
    for source in sources {
        builder = builder.source(source);
    }

    Fixture {
        base_root: root.path().to_path_buf(),
        _root: root,
        _work_dir: work_dir,
        session: builder.build().expect("session"),
        fetcher,
    }
}

impl Fixture {
    fn plan(&self) -> InstallPlan {
        manifest()
            .plan("demo-app")
            .expect("software")
            .private_root(&self.base_root)
    }

    async fn install(&self) -> Result<larder_core::Outcome, Error> {
        self.session.install(self.plan()).await
    }
}

#[tokio::test]
async fn a_source_can_rewrite_the_download_url() {
    let source = Arc::new(FixedSource::new(Some(spec(
        "https://mirror.example.com/resolved.zip",
    ))));
    let fixture = fixture(vec![source.clone()], false);

    let outcome = fixture.install().await.expect("install succeeds");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert_eq!(
        fixture.fetcher.urls(),
        vec!["https://mirror.example.com/resolved.zip".to_owned()]
    );
    assert_eq!(source.calls(), 1);
}

#[tokio::test]
async fn sources_are_tried_in_order_and_the_first_hit_wins() {
    let first = Arc::new(FixedSource::new(None));
    let second = Arc::new(FixedSource::new(Some(spec(
        "https://mirror.example.com/second.zip",
    ))));
    let third = Arc::new(FailingSource::new());
    let fixture = fixture(vec![first.clone(), second.clone(), third.clone()], false);

    fixture.install().await.expect("install succeeds");

    assert_eq!(first.calls(), 1);
    assert_eq!(second.calls(), 1);
    assert_eq!(third.calls(), 0, "sources after the first hit must not run");
    assert_eq!(
        fixture.fetcher.urls(),
        vec!["https://mirror.example.com/second.zip".to_owned()]
    );
}

#[tokio::test]
async fn the_manifest_source_is_used_when_every_source_returns_none() {
    let source = Arc::new(FixedSource::new(None));
    let fixture = fixture(vec![source.clone()], false);

    fixture.install().await.expect("install succeeds");

    assert_eq!(source.calls(), 1);
    assert_eq!(
        fixture.fetcher.urls(),
        vec!["https://example.com/original.zip".to_owned()]
    );
}

#[tokio::test]
async fn a_failing_source_prevents_the_fetch() {
    let source = Arc::new(FailingSource::new());
    let fixture = fixture(vec![source.clone()], false);

    let error = fixture
        .install()
        .await
        .expect_err("a source error must fail the job");

    assert!(
        matches!(error, Error::Source(_)),
        "expected Error::Source, got {error:?}"
    );
    assert_eq!(source.calls(), 1);
    assert_eq!(fixture.fetcher.calls(), 0);
}

#[tokio::test]
async fn resolved_http_sources_require_the_insecure_opt_in() {
    let source = Arc::new(FixedSource::new(Some(spec(
        "http://mirror.example.com/app.zip",
    ))));
    let rejected = fixture(vec![source], false);

    let error = rejected
        .install()
        .await
        .expect_err("an insecure resolved URL must be rejected");

    assert!(
        matches!(error, Error::Source(_)),
        "expected Error::Source, got {error:?}"
    );
    assert_eq!(rejected.fetcher.calls(), 0);

    let source = Arc::new(FixedSource::new(Some(spec(
        "http://mirror.example.com/app.zip",
    ))));
    let allowed = fixture(vec![source], true);
    allowed
        .install()
        .await
        .expect("insecure transport is explicitly allowed");
    assert_eq!(
        allowed.fetcher.urls(),
        vec!["http://mirror.example.com/app.zip".to_owned()]
    );
}

#[tokio::test]
async fn a_source_must_resolve_at_least_one_location() {
    let source = Arc::new(FixedSource::new(Some(SourceSpec {
        url: None,
        mirrors: Vec::new(),
    })));
    let fixture = fixture(vec![source], false);

    let error = fixture
        .install()
        .await
        .expect_err("an empty resolved source must be rejected");

    assert!(
        matches!(error, Error::Source(_)),
        "expected Error::Source, got {error:?}"
    );
    assert_eq!(fixture.fetcher.calls(), 0);
}
