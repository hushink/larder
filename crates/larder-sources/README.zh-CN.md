# larder-sources

larder 的内置 [`Source`](../larder-core/src/source.rs) 实现。

## GitHub Releases

`GitHubReleaseSource` 把 artifact 解析到 GitHub release 上的资源：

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

- tag 默认 `v{version}`；可用 `.tag_template("release-{version}")` 修改。
- tag 与 asset 模板支持 `{version}`、`{software}`、`{artifact}` 占位符。
- release 不存在时返回 `None`，交给下一个 source 或 manifest `source`；release 存在但没有匹配
  asset 时返回 `Error::Source`。
- 公开仓库无需 token；`HttpGitHubApi::new().token(...)` 用于认证元数据请求，下载仍使用公开的
  `browser_download_url`。
- 代理、GitHub Enterprise 或测试可通过 `GitHubReleaseSource::with_api` 提供自定义
  `GitHubReleaseApi`。

该 crate 可选，`larder` 门面不依赖它；`github` feature 默认开启。

## 文档

- [使用指南](../../docs/usage.zh-CN.md)
- [仓库 README](../../README.zh-CN.md)
