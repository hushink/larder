# larder-sources

Built-in [`Source`](../larder-core/src/source.rs) implementations for larder.

## GitHub releases

`GitHubReleaseSource` resolves an artifact to an asset on a GitHub release:

```rust
use std::sync::Arc;
use larder::Session;
use larder_sources::GitHubReleaseSource;

let github = GitHubReleaseSource::new("owner", "repo", "demo-{version}.zip")?;
let session = Session::builder()
    .fetcher(fetcher)
    .source(Arc::new(github))
    .work_dir(work_dir)
    .build()?;
```

- The tag defaults to `v{version}`; use `.tag_template("release-{version}")` to change it.
- Tag and asset templates support `{version}`, `{software}`, and `{artifact}`.
- A missing release returns `None` so the next source (or the manifest source) can decide.
  A release that exists but has no matching asset returns `Error::Source`.
- Public repositories work without a token. `HttpGitHubApi::new().token(...)` authenticates
  metadata requests; downloaded assets use their public `browser_download_url`.
- Provide a custom `GitHubReleaseApi` with `GitHubReleaseSource::with_api` for proxies, GitHub
  Enterprise, or tests.

The crate is optional and is not depended on by the `larder` facade. The `github` feature is
enabled by default.

## Documentation

- [Usage guide](../../docs/usage.md)
- [Repository README](../../README.md)
