# larder-testkit

Fakes and fixtures for testing code built on larder. Use it as a
dev-dependency; it has no production role.

## Fakes

| Type | Trait | Behavior |
| --- | --- | --- |
| `FakeFetcher` | `Fetcher` | Writes fixed bytes and records call count. |
| `RecordingSink` | `EventSink` | Records every event for assertions. |
| `ScriptedApproval` | `ApprovalBroker` | Returns queued decisions in order and records requests. |
| `RecordingInstaller` | `Installer` | Writes a marker per artifact and records calls. |
| `FixedConflictResolver` | `ConflictResolver` | Always keeps or always deletes conflicting files. |

## Example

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

The fakes are deliberately simple: they exercise the public seams, not internal
engine details.

## Documentation

- [Usage guide](../../docs/usage.md)
- [Repository README](../../README.md)
