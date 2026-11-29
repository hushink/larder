# larder-testkit

用于测试基于 larder 的代码的 fakes 与 fixture。请作为 dev-dependency 使用，
它没有生产用途。

## Fakes

| 类型 | Trait | 行为 |
| --- | --- | --- |
| `FakeFetcher` | `Fetcher` | 写入固定字节并记录调用次数。 |
| `RecordingSink` | `EventSink` | 记录每个事件供断言。 |
| `ScriptedApproval` | `ApprovalBroker` | 按顺序返回排队的决策并记录请求。 |
| `RecordingInstaller` | `Installer` | 为每个 artifact 写 marker 并记录调用。 |
| `FixedConflictResolver` | `ConflictResolver` | 始终保留或始终删除冲突文件。 |

## 示例

```rust
use std::sync::Arc;
use larder::{Manifest, Session};
use larder_testkit::{FakeFetcher, RecordingInstaller, RecordingSink};

let sink = Arc::new(RecordingSink::new());
let session = Session::builder()
    .fetcher(Arc::new(FakeFetcher::new(b"hello")))
    .installer(Arc::new(RecordingInstaller::new("archive.zip")))
    .event_sink(sink.clone())
    .build()?;
```

这些 fake 刻意保持简单：它们只验证公开 seam，不依赖引擎内部细节。

## 文档

- [使用指南](../../docs/usage.zh-CN.md)
- [仓库 README](../../README.zh-CN.md)
