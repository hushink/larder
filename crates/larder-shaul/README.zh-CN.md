# larder-shaul

基于 [shaul](https://crates.io/crates/shaul) 分段下载引擎的可选 `Fetcher`。

本 crate 刻意与 `larder` 门面分离：核心 crate 不依赖下载实现，自带 Fetcher 的宿主
永远不会编译 shaul。

## 用法

```rust
use std::sync::Arc;
use larder::Session;
use larder_shaul::ShaulFetcher;

let fetcher = ShaulFetcher::new(shaul::Config::default())?;
// 或启用分段下载：ShaulFetcher::with_connections(config, 4)?
let session = Session::builder()
    .fetcher(Arc::new(fetcher))
    .build()?;
```

`ShaulFetcher` 通过 `FetchRequest` 携带的 `ProgressSink` 上报进度，支持
`source.mirrors`，并关闭 shaul 自身的解包，让引擎掌控校验与 staging。

## 迁移到 shaul 5.x

`larder-shaul` re-export 了 `shaul`，因此升级到 shaul 5.x 对直接使用
`larder_shaul::shaul` 的宿主是破坏性变更。`ShaulFetcher` 自身的方法未变。

- shaul 5.0 将 `SidecarStore` 重命名为 `FileTaskStore`；`default_engine` 仍返回
  `Arc<dyn TaskStore>`，`ShaulFetcher` 无需改动。

4.x 通过 re-export 提供的新能力：

- 带实时控制的 task handle（`DownloadEngine::handle`、pause/cancel/resume、per-task 事件订阅）
- 可选的 SQLite task store（`sqlite` feature），通过 `Config::store` 选择
- 后端校验产物的缓存、分层限速、HTTP digest 认证，以及新的 HLS/DASH 选项

从 3.x 沿用的注意事项：

- `Config` 是 `#[non_exhaustive]`，共享设置放在 `core` 下（字段访问仍通过 deref）；
  请用 `Config::builder()` 构建，不要使用结构体字面量。
- sidecar 默认目录为 `~/.shaul/tasks`；嵌入时请显式设置 `state_dir`。
- `Task`、`FileItem`、`TaskState`、`EventKind` 等类型为 `#[non_exhaustive]`；
  穷举 match 需要增加通配分支。
- 默认传输并发提高；`TaskOptions::connections` 仍可按任务覆盖。

## 说明

- 基于 shaul 5.x。嵌入时建议用 `Config::builder().state_dir(path)` 显式设置 sidecar 目录；
  否则 shaul 使用 `~/.shaul/tasks` 默认值。任务 sidecar 会跨作业保留，相同链接与目标目录的
  后续 fetch 可以续传。
- 重定向、HTTPS 强制与归档限制仍由引擎负责。
- 本 crate re-export `shaul`，宿主无需二次依赖即可构建 `Config`。
- 需要显式添加：`larder` 默认不依赖它。

## 文档

- [使用指南](../../docs/usage.zh-CN.md)
- [仓库 README](../../README.zh-CN.md)
