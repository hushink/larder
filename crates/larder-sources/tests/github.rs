use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use larder::{Error, Manifest, Result, Source, SourceCtx};
use larder_sources::{GitHubAsset, GitHubRelease, GitHubReleaseApi, GitHubReleaseSource};

const MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.2.3"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/placeholder.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

fn manifest() -> Manifest {
    Manifest::from_toml(MANIFEST).expect("manifest")
}

fn asset(name: &str, url: &str, size: u64) -> GitHubAsset {
    GitHubAsset::new(name, url.parse().expect("url"), size)
}

struct FakeApi {
    release: Option<GitHubRelease>,
    tags: Mutex<Vec<String>>,
}

impl FakeApi {
    fn new(release: Option<GitHubRelease>) -> Self {
        Self {
            release,
            tags: Mutex::new(Vec::new()),
        }
    }

    fn tags(&self) -> Vec<String> {
        self.tags.lock().expect("tags").clone()
    }
}

#[async_trait]
impl GitHubReleaseApi for FakeApi {
    async fn release(&self, owner: &str, repo: &str, tag: &str) -> Result<Option<GitHubRelease>> {
        assert_eq!(owner, "owner");
        assert_eq!(repo, "repo");
        self.tags.lock().expect("tags").push(tag.to_owned());
        Ok(self.release.clone())
    }
}

#[tokio::test]
async fn resolves_a_matching_asset() {
    let api = Arc::new(FakeApi::new(Some(GitHubRelease::new(
        "v1.2.3",
        vec![asset(
            "demo-1.2.3.zip",
            "https://github.com/owner/repo/releases/download/v1.2.3/demo-1.2.3.zip",
            5,
        )],
    ))));
    let source = GitHubReleaseSource::with_api(api.clone(), "owner", "repo", "demo-{version}.zip")
        .expect("source");
    let manifest = manifest();
    let software = &manifest.software[0];
    let artifact = &software.artifacts[0];

    let spec = source
        .resolve(&SourceCtx::new(software, artifact))
        .await
        .expect("resolve")
        .expect("resolved source");

    assert_eq!(
        spec.url.expect("url").as_str(),
        "https://github.com/owner/repo/releases/download/v1.2.3/demo-1.2.3.zip"
    );
    assert!(spec.mirrors.is_empty());
    assert_eq!(api.tags(), ["v1.2.3"]);
}

#[tokio::test]
async fn a_missing_release_defers_to_the_next_source() {
    let api = Arc::new(FakeApi::new(None));
    let source = GitHubReleaseSource::with_api(api.clone(), "owner", "repo", "{artifact}.zip")
        .expect("source");
    let manifest = manifest();
    let software = &manifest.software[0];
    let artifact = &software.artifacts[0];

    let resolved = source
        .resolve(&SourceCtx::new(software, artifact))
        .await
        .expect("resolve");

    assert!(resolved.is_none());
    assert_eq!(api.tags(), ["v1.2.3"]);
}

#[tokio::test]
async fn a_release_without_the_expected_asset_is_an_error() {
    let api = Arc::new(FakeApi::new(Some(GitHubRelease::new(
        "v1.2.3",
        vec![asset(
            "other.zip",
            "https://github.com/owner/repo/releases/download/v1.2.3/other.zip",
            5,
        )],
    ))));
    let source =
        GitHubReleaseSource::with_api(api, "owner", "repo", "demo-{version}.zip").expect("source");
    let manifest = manifest();
    let software = &manifest.software[0];
    let artifact = &software.artifacts[0];

    let error = source
        .resolve(&SourceCtx::new(software, artifact))
        .await
        .expect_err("a missing asset must fail the source");

    assert!(
        matches!(error, Error::Source(_)),
        "expected Error::Source, got {error:?}"
    );
}

#[tokio::test]
async fn templates_can_use_software_artifact_and_version() {
    let api = Arc::new(FakeApi::new(Some(GitHubRelease::new(
        "release-1.2.3",
        vec![asset(
            "demo-app-app-1.2.3.zip",
            "https://github.com/owner/repo/releases/download/release-1.2.3/demo-app-app-1.2.3.zip",
            5,
        )],
    ))));
    let source = GitHubReleaseSource::with_api(
        api.clone(),
        "owner",
        "repo",
        "{software}-{artifact}-{version}.zip",
    )
    .expect("source")
    .tag_template("release-{version}");
    let manifest = manifest();
    let software = &manifest.software[0];
    let artifact = &software.artifacts[0];

    let spec = source
        .resolve(&SourceCtx::new(software, artifact))
        .await
        .expect("resolve")
        .expect("resolved source");

    assert_eq!(
        spec.url.expect("url").as_str(),
        "https://github.com/owner/repo/releases/download/release-1.2.3/demo-app-app-1.2.3.zip"
    );
    assert_eq!(api.tags(), ["release-1.2.3"]);
}

#[test]
fn invalid_configuration_is_rejected() {
    let api = Arc::new(FakeApi::new(None));

    for owner in ["", "owner/repo", "owner\\repo"] {
        let error = GitHubReleaseSource::with_api(api.clone(), owner, "repo", "app.zip")
            .expect_err("invalid owner must be rejected");
        assert!(matches!(error, Error::Source(_)));
    }

    let error = GitHubReleaseSource::with_api(api, "owner", "repo", "")
        .expect_err("empty asset template must be rejected");
    assert!(matches!(error, Error::Source(_)));
}

#[test]
fn the_default_constructor_uses_the_http_api() {
    let source = GitHubReleaseSource::new("owner", "repo", "{artifact}.zip");
    assert!(source.is_ok());
}
