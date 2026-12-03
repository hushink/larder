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

## 说明

- 基于 shaul 3.x。嵌入时建议用 `Config::builder().state_dir(path)` 显式设置 sidecar 目录；
  否则 shaul 使用 `~/.shaul/tasks` 默认值。任务 sidecar 会跨作业保留，相同链接与目标目录的
  后续 fetch 可以续传。
- 重定向、HTTPS 强制与归档限制仍由引擎负责。
- 本 crate re-export `shaul`，宿主无需二次依赖即可构建 `Config`。
- 需要显式添加：`larder` 默认不依赖它。

## 文档

- [使用指南](../../docs/usage.zh-CN.md)
- [仓库 README](../../README.zh-CN.md)
