use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use larder::{Error, Result, Source, SourceCtx, SourceSpec};
use serde::Deserialize;
use url::Url;

/// One downloadable asset attached to a GitHub release.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct GitHubAsset {
    /// The asset file name.
    pub name: String,
    /// The public download URL.
    pub browser_download_url: Url,
    /// The asset size in bytes, when GitHub reports it.
    pub size: u64,
}

impl GitHubAsset {
    /// Creates an asset description.
    pub fn new(name: impl Into<String>, browser_download_url: Url, size: u64) -> Self {
        Self {
            name: name.into(),
            browser_download_url,
            size,
        }
    }
}

/// A GitHub release and its assets.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct GitHubRelease {
    /// The tag the release belongs to.
    pub tag_name: String,
    /// Assets attached to the release.
    pub assets: Vec<GitHubAsset>,
}

impl GitHubRelease {
    /// Creates a release description.
    pub fn new(tag_name: impl Into<String>, assets: Vec<GitHubAsset>) -> Self {
        Self {
            tag_name: tag_name.into(),
            assets,
        }
    }
}

/// Fetches GitHub release metadata.
///
/// The default implementation is [`HttpGitHubApi`]; hosts can supply another
/// implementation for proxies, GitHub Enterprise, or tests.
#[async_trait]
pub trait GitHubReleaseApi: Send + Sync {
    /// Returns the release for `tag`, or `None` when the release does not exist.
    async fn release(&self, owner: &str, repo: &str, tag: &str) -> Result<Option<GitHubRelease>>;
}

/// [`GitHubReleaseApi`] backed by the public GitHub REST API.
pub struct HttpGitHubApi {
    client: reqwest::Client,
    token: Option<String>,
}

impl HttpGitHubApi {
    /// Creates an unauthenticated client.
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self {
            client,
            token: None,
        }
    }

    /// Adds a token for API requests.
    ///
    /// The token authenticates release metadata lookups; downloaded assets
    /// still use their public `browser_download_url`.
    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }
}

impl Default for HttpGitHubApi {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl GitHubReleaseApi for HttpGitHubApi {
    async fn release(&self, owner: &str, repo: &str, tag: &str) -> Result<Option<GitHubRelease>> {
        let url = release_url(owner, repo, tag)?;
        let mut request = self
            .client
            .get(url)
            .header(
                reqwest::header::USER_AGENT,
                concat!("larder-sources/", env!("CARGO_PKG_VERSION")),
            )
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }

        let response = request
            .send()
            .await
            .map_err(|error| Error::Source(format!("GitHub API request failed: {error}")))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(Error::Source(format!(
                "GitHub API returned HTTP {}",
                response.status()
            )));
        }

        let body: ReleaseResponse = response
            .json()
            .await
            .map_err(|error| Error::Source(format!("GitHub API response was invalid: {error}")))?;
        Ok(Some(body.into_release()?))
    }
}

#[derive(Deserialize)]
struct ReleaseResponse {
    tag_name: String,
    #[serde(default)]
    assets: Vec<AssetResponse>,
}

#[derive(Deserialize)]
struct AssetResponse {
    name: String,
    browser_download_url: Url,
    #[serde(default)]
    size: u64,
}

impl ReleaseResponse {
    fn into_release(self) -> Result<GitHubRelease> {
        let mut assets = Vec::with_capacity(self.assets.len());
        for asset in self.assets {
            if asset.browser_download_url.scheme() != "https" {
                return Err(Error::Source(format!(
                    "GitHub asset `{}` has a non-HTTPS download URL",
                    asset.name
                )));
            }
            assets.push(GitHubAsset::new(
                asset.name,
                asset.browser_download_url,
                asset.size,
            ));
        }
        Ok(GitHubRelease::new(self.tag_name, assets))
    }
}

/// Resolves artifacts to GitHub release assets.
///
/// The tag defaults to `v{version}` and can be changed with
/// [`GitHubReleaseSource::tag_template`]. The asset template and tag template
/// support `{version}`, `{software}`, and `{artifact}` placeholders.
///
/// A missing release returns `None` so the next source can decide. A release
/// that exists but has no matching asset is an error.
pub struct GitHubReleaseSource {
    owner: String,
    repo: String,
    asset_template: String,
    tag_template: String,
    api: Arc<dyn GitHubReleaseApi>,
}

impl std::fmt::Debug for GitHubReleaseSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GitHubReleaseSource")
            .field("owner", &self.owner)
            .field("repo", &self.repo)
            .field("asset_template", &self.asset_template)
            .field("tag_template", &self.tag_template)
            .finish_non_exhaustive()
    }
}

impl GitHubReleaseSource {
    /// Creates a source backed by the public GitHub API.
    pub fn new(
        owner: impl Into<String>,
        repo: impl Into<String>,
        asset_template: impl Into<String>,
    ) -> Result<Self> {
        Self::with_api(Arc::new(HttpGitHubApi::new()), owner, repo, asset_template)
    }

    /// Creates a source with a custom release API.
    pub fn with_api(
        api: Arc<dyn GitHubReleaseApi>,
        owner: impl Into<String>,
        repo: impl Into<String>,
        asset_template: impl Into<String>,
    ) -> Result<Self> {
        let owner = owner.into();
        let repo = repo.into();
        let asset_template = asset_template.into();
        validate_component(&owner, "owner")?;
        validate_component(&repo, "repo")?;
        if asset_template.is_empty() {
            return Err(Error::Source(
                "GitHub asset template must not be empty".to_owned(),
            ));
        }
        Ok(Self {
            owner,
            repo,
            asset_template,
            tag_template: "v{version}".to_owned(),
            api,
        })
    }

    /// Overrides the release tag template (default `v{version}`).
    pub fn tag_template(mut self, template: impl Into<String>) -> Self {
        self.tag_template = template.into();
        self
    }
}

#[async_trait]
impl Source for GitHubReleaseSource {
    async fn resolve(&self, ctx: &SourceCtx<'_>) -> Result<Option<SourceSpec>> {
        let tag = render(&self.tag_template, ctx);
        let asset_name = render(&self.asset_template, ctx);

        let Some(release) = self.api.release(&self.owner, &self.repo, &tag).await? else {
            return Ok(None);
        };
        let Some(asset) = release
            .assets
            .into_iter()
            .find(|asset| asset.name == asset_name)
        else {
            return Err(Error::Source(format!(
                "GitHub release `{tag}` of {}/{} has no asset `{asset_name}`",
                self.owner, self.repo
            )));
        };

        Ok(Some(SourceSpec {
            url: Some(asset.browser_download_url),
            mirrors: Vec::new(),
        }))
    }
}

fn render(template: &str, ctx: &SourceCtx<'_>) -> String {
    template
        .replace("{version}", &ctx.software.version.to_string())
        .replace("{software}", &ctx.software.id)
        .replace("{artifact}", &ctx.artifact.id)
}

fn validate_component(value: &str, label: &str) -> Result<()> {
    if value.is_empty() || value.contains('/') || value.contains('\\') {
        return Err(Error::Source(format!(
            "GitHub {label} `{value}` is not a single path component"
        )));
    }
    Ok(())
}

fn release_url(owner: &str, repo: &str, tag: &str) -> Result<Url> {
    validate_component(owner, "owner")?;
    validate_component(repo, "repo")?;
    let mut url =
        Url::parse("https://api.github.com/").map_err(|error| Error::Source(error.to_string()))?;
    url.path_segments_mut()
        .map_err(|_| Error::Source("cannot build the GitHub API URL".to_owned()))?
        .extend(["repos", owner, repo, "releases", "tags", tag]);
    Ok(url)
}
