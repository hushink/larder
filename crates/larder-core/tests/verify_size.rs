use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, InstalledFile,
    Installer, Manifest, Session,
};

const MANIFEST_TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
optional = __OPTIONAL__
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824", size = __SIZE__ }
installer = { kind = "archive.zip" }
"#;

const OPTIONAL_MANIFEST_TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824", size = 5 }
installer = { kind = "archive.zip" }

[[software.artifacts]]
id = "extra"
optional = true
source = { url = "https://example.com/extra.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824", size = 999 }
installer = { kind = "archive.zip" }
"#;

struct FixedFetcher {
    reported_size: u64,
}

#[async_trait]
impl Fetcher for FixedFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, b"hello")?;
        Ok(FetchedArtifact {
            path,
            size: self.reported_size,
        })
    }
}

struct CountingInstaller {
    calls: AtomicUsize,
}

impl CountingInstaller {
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
impl Installer for CountingInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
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
    _root: tempfile::TempDir,
    _work: tempfile::TempDir,
    session: Session,
    installer: Arc<CountingInstaller>,
}

fn fixture(reported_size: u64) -> Fixture {
    let root = tempfile::tempdir().expect("root");
    let work = tempfile::tempdir().expect("work");
    let installer = Arc::new(CountingInstaller::new());
    let session = Session::builder()
        .fetcher(Arc::new(FixedFetcher { reported_size }))
        .installer(installer.clone())
        .work_dir(work.path())
        .build()
        .expect("session");
    Fixture {
        _root: root,
        _work: work,
        session,
        installer,
    }
}

fn plan(fixture: &Fixture, manifest: &str) -> larder_core::InstallPlan {
    Manifest::from_toml(manifest)
        .expect("manifest")
        .plan("demo-app")
        .expect("software")
        .private_root(fixture._root.path())
}

#[tokio::test]
async fn declared_size_mismatch_is_rejected_before_install() {
    let fixture = fixture(5);
    let manifest = MANIFEST_TEMPLATE
        .replace("__OPTIONAL__", "false")
        .replace("__SIZE__", "999");

    let error = fixture
        .session
        .install(plan(&fixture, &manifest))
        .await
        .expect_err("declared size mismatches must be rejected");

    assert!(
        matches!(
            error,
            Error::SizeMismatch {
                expected: 999,
                actual: 5,
                ..
            }
        ),
        "unexpected error: {error}"
    );
    assert_eq!(
        fixture.installer.calls(),
        0,
        "the installer must never run on a size mismatch"
    );
}

#[tokio::test]
async fn declared_size_matches_and_installs() {
    let fixture = fixture(5);
    let manifest = MANIFEST_TEMPLATE
        .replace("__OPTIONAL__", "false")
        .replace("__SIZE__", "5");

    let outcome = fixture
        .session
        .install(plan(&fixture, &manifest))
        .await
        .expect("matching sizes install");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
}

#[tokio::test]
async fn fetcher_reported_size_is_not_trusted() {
    let fixture = fixture(999);
    let manifest = MANIFEST_TEMPLATE
        .replace("__OPTIONAL__", "false")
        .replace("__SIZE__", "5");

    let outcome = fixture
        .session
        .install(plan(&fixture, &manifest))
        .await
        .expect("the actual file size decides, not the fetcher report");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
}

#[tokio::test]
async fn optional_artifact_size_mismatch_is_a_warning() {
    let fixture = fixture(5);

    let outcome = fixture
        .session
        .install(plan(&fixture, OPTIONAL_MANIFEST_TEMPLATE))
        .await
        .expect("install succeeds despite a failed optional artifact");

    assert_eq!(outcome.installed, vec!["app".to_owned()]);
    assert!(
        outcome.warnings.iter().any(|warning| {
            warning.contains("optional artifact `extra`") && warning.contains("size")
        }),
        "warnings: {:?}",
        outcome.warnings
    );
}
