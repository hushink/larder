# larder-blocking

larder 的同步门面。`BlockingSession` 持有独立的 current-thread tokio runtime，
把异步 `Session` API 暴露为阻塞调用，适合安装流程本身是同步的宿主。

## 用法

```rust
use larder::Session;
use larder_blocking::BlockingSession;

let session = Session::builder()
    .fetcher(fetcher)
    .installer(installer)
    .build()?;
let blocking = BlockingSession::new(session)?;

let outcome = blocking.install(plan)?;
```

`larder_blocking` re-export `larder` 的全部内容，CLI 只需依赖本 crate。

## 说明

- **不要**在同一个线程的另一个 tokio runtime 内调用 `BlockingSession` 方法；
  请在独立线程创建 blocking session。
- runtime 是 current-thread，调用内的所有异步工作都跑在调用线程上，不要求
  future 是 `Send`。
- 提权、升级与卸载 handoff 使用相同的阻塞封装（`install_with_elevation`、
  `resume_after_elevation`、`upgrade_with_elevation`、
  `resume_upgrade_after_elevation`、`uninstall_with_elevation`、
  `resume_uninstall_after_elevation`）。
- 批量安装与批量升级（`install_many`、`install_many_with_elevation`、`upgrade_many`、
  `upgrade_many_with_elevation`）保持输入顺序。

## 文档

- [使用指南](../../docs/usage.zh-CN.md)
- [仓库 README](../../README.zh-CN.md)
