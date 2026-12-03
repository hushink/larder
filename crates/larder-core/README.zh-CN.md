# larder-core

larder 的领域模型、引擎、状态机、trait、事件与错误。本 crate 不依赖任何操作系统
crate，也没有 `cfg(target_os)` 分支，因此可以在任何平台构建，并在没有 GUI、WebView
或网络的环境中测试。

## 内容

- `Manifest`（TOML 解析、原始字节验签、类型化 builder）、`InstallPlan`、`Scope`、
  `Target`、`Artifact`。
- `Session` 与 builder：install、upgrade、uninstall、`install_many`、提权 handoff，
  以及 journal 恢复（`resume_recovery`、`rollback_recovery`、`abandon_recovery`）。
- `Receipt`、`ReceiptStore`、`JsonReceiptStore`、每 root 索引、可选 HMAC、journal v2。
- 风险与审批：`RiskPolicy`、`RiskKind`、`ApprovalBroker`、`ApprovalRequest`、
  `UserDataBroker`、`ConflictResolver`。
- 可替换 seam：`Fetcher`、`Installer`、`InstallerFactory`、`ProcessRunner`、
  `Clock`、`ElevationExecutor`、`EventSink`、`Logger`、`Observer`、`RootPolicy`、
  `RootLock`、`EnvironmentStore`、`KnownFolders`。可选 `cache` feature 增加
  `CachingFetcher`：按 SHA-256 校验的下载缓存，可包裹任意 fetcher。可选 `sources`
  feature 增加 `Source` / `SourceCtx` 解析 seam，在每次 fetch 前调用。
- `Logger` / `Observer` 是诊断 seam：结构化日志与 span（`started`/`finished`/`failed`），
  带 software/install/artifact id、耗时与错误摘要。默认均为 no-op；引擎从不绑定全局
  logger 或 tracing subscriber。
- 事件适配器：`ChannelSink`（tokio mpsc）、`BlockingChannelSink`（std mpsc）、
  `CallbackSink`。
- 内置安装器不在此 crate，而在 `larder-installers`。

## 示例

```rust
use larder_core::{Manifest, Session};

let plan = Manifest::from_toml(MANIFEST)?.plan("demo-app")?.private_root(root);
let session = Session::builder()
    .fetcher(fetcher)
    .installer(installer)
    .receipt_store(store)
    .work_dir(work_dir)
    .build()?;
```

## Feature

| Feature | 默认 | 作用 |
| --- | --- | --- |
| `cache` | 关闭 | `CachingFetcher`：按 SHA-256 校验的下载缓存。 |
| `hmac` | 开启 | 回执与提权 envelope MAC。关闭时 MAC API 不编译，带 MAC 的数据被拒绝。 |
| `shims` | 开启 | `expose` 的 shim 生成。关闭时非空 `expose` 使 `plan.validate()` 失败。 |
| `sources` | 关闭 | 每次 fetch 前的 `Source` / `SourceCtx` 来源解析。 |
| `tracing` | 关闭 | 宿主未配置诊断时注入 `TracingLogger` / `TracingObserver`。 |

## 文档

- [使用指南](../../docs/usage.zh-CN.md)
- [仓库 README](../../README.zh-CN.md)
