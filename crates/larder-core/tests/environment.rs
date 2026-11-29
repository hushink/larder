use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder_core::{
    EnvironmentPlan, Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact,
    Installer, Manifest, Session,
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
environment = { path = ["app/bin"], vars = { APP_MARKER = "1" } }
depends_on = ["runtime"]

[[software.artifacts]]
id = "runtime"
source = { url = "https://example.com/runtime.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip", install_to = "runtime" }
environment = { path = ["runtime/bin"], vars = { DEMO_HOME = "{install_root}/runtime" } }
"#;

struct CountingFetcher {
    bytes: Vec<u8>,
    calls: AtomicUsize,
}

#[async_trait]
impl Fetcher for CountingFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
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

async fn install_template(
    template: &str,
) -> (Result<larder_core::Outcome, Error>, Arc<CountingFetcher>) {
    let manifest = Manifest::from_toml(template).expect("manifest");
    let install_root = tempfile::tempdir().expect("install root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let fetcher = Arc::new(CountingFetcher {
        bytes: b"hello".to_vec(),
        calls: AtomicUsize::new(0),
    });

    let session = Session::builder()
        .fetcher(fetcher.clone())
        .installer(Arc::new(NoopInstaller))
        .work_dir(work_dir.path())
        .build()
        .expect("session");

    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root.path());

    let outcome = session.install(plan).await;
    (outcome, fetcher)
}

#[tokio::test]
async fn merges_environment_in_dependency_order() {
    let (result, _) = install_template(TEMPLATE).await;
    let outcome = result.expect("install succeeds");

    assert_eq!(
        outcome
            .environment
            .vars
            .get("APP_MARKER")
            .map(String::as_str),
        Some("1")
    );
    let home = outcome
        .environment
        .vars
        .get("DEMO_HOME")
        .expect("DEMO_HOME present");
    assert!(home.ends_with("runtime"), "unexpected home: {home}");

    assert_eq!(outcome.environment.path.len(), 2);
    assert!(outcome.environment.path[0].ends_with("runtime/bin"));
    assert!(outcome.environment.path[1].ends_with("app/bin"));
}

#[tokio::test]
async fn conflicting_environment_values_fail_preflight() {
    let conflicting = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "one"
source = { url = "https://example.com/one.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip", install_to = "one" }
environment = { vars = { DEMO = "one" } }

[[software.artifacts]]
id = "two"
source = { url = "https://example.com/two.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip", install_to = "two" }
environment = { vars = { DEMO = "two" } }
"#;

    let (result, fetcher) = install_template(conflicting).await;

    let error = result.expect_err("conflict must fail");
    assert!(
        matches!(error, Error::EnvironmentConflict { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(fetcher.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn apply_to_sets_vars_and_prepends_path() {
    let declared = PathBuf::from("declared-bin");
    let plan = EnvironmentPlan {
        path: vec![declared.clone()],
        vars: BTreeMap::from([("DEMO".to_owned(), "1".to_owned())]),
    };

    let mut command = std::process::Command::new("echo");
    plan.apply_to(&mut command);

    let envs: std::collections::HashMap<std::ffi::OsString, Option<std::ffi::OsString>> = command
        .get_envs()
        .map(|(name, value)| (name.to_os_string(), value.map(|value| value.to_os_string())))
        .collect();

    assert_eq!(
        envs.get(&std::ffi::OsString::from("DEMO")),
        Some(&Some(std::ffi::OsString::from("1")))
    );

    let path_value = envs
        .get(&std::ffi::OsString::from("PATH"))
        .expect("PATH set")
        .as_ref()
        .expect("PATH value");
    let entries: Vec<PathBuf> = std::env::split_paths(path_value).collect();
    assert_eq!(entries.first(), Some(&declared));
}
