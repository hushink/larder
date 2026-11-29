# larder

跨平台、无 UI 的 GUI 软件与运行时安装/卸载库。`larder` 是唯一对外 facade：
把 `larder-core`、`larder-installers`、`larder-platform` 统一 re-export。

- 异步优先（tokio）；`larder-blocking` 提供同步门面。
- 从不创建窗口、对话框或 GUI 依赖；审批、提权与事件展示由宿主决定。
- 从不静默提权、从不静默修改系统环境、从不删除无法证明属于本次安装的文件。
- 按用户或机器作用域安装，回执记录归属与哈希。
- 诊断可替换：注入 `Logger` 与/或 `Observer`（默认 no-op），把结构化日志与 span
  转发到 `tracing`、metrics 或 OpenTelemetry；库从不绑定全局 logger。

## 快速开始

```rust
use std::sync::Arc;
use larder::{Manifest, Session};

let plan = Manifest::from_toml(MANIFEST)?
    .plan("demo-app")?
    .private_root(root);

let session = Session::builder()
    .fetcher(Arc::new(my_fetcher))
    .installer(Arc::new(my_installer))
    .work_dir(work_dir)
    .build()?;

let outcome = session.install(plan).await?;
```

可运行的终端桥（事件 + 审批 + manifest builder）见
[`examples/cli_bridge.rs`](examples/cli_bridge.rs)：

```console
cargo run -p larder --example cli_bridge
```

## Feature

| Feature | 默认 | 作用 |
| --- | --- | --- |
| `hmac` | 开启 | 回执与提权 envelope 的 HMAC。关闭时带 MAC 的数据一律拒绝，绝不降级信任。 |
| `shims` | 开启 | `expose` 生成 `<install_root>/bin` shim 并加入 PATH；关闭时非空 `expose` 被拒绝。 |

## 文档

- [仓库 README](../../README.zh-CN.md)
- [使用指南](../../docs/usage.zh-CN.md)
- API 文档：`cargo doc -p larder --open`
