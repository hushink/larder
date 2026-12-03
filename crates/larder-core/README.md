# larder-core

Domain model, engine, state machine, traits, events, and errors for larder.
This crate has no operating-system dependencies and no `cfg(target_os)`
branches, so it builds everywhere and can be tested without a GUI, WebView, or
network.

## What lives here

- `Manifest` (TOML parsing, raw-byte signature verification, typed builders),
  `InstallPlan`, `Scope`, `Target`, `Artifact`.
- `Session` and its builder: install, upgrade, uninstall, `install_many`,
  elevation handoffs, and journal recovery (`resume_recovery`,
  `rollback_recovery`, `abandon_recovery`).
- `Receipt`, `ReceiptStore`, `JsonReceiptStore`, per-root index, optional HMAC,
  journal schema v2.
- Risk and approval types: `RiskPolicy`, `RiskKind`, `ApprovalBroker`,
  `ApprovalRequest`, `UserDataBroker`, `ConflictResolver`.
- Replaceable seams: `Fetcher`, `Installer`, `InstallerFactory`,
  `ProcessRunner`, `Clock`, `ElevationExecutor`, `EventSink`, `Logger`,
  `Observer`, `RootPolicy`, `RootLock`, `EnvironmentStore`, `KnownFolders`.
  The optional `cache` feature adds `CachingFetcher`, a verified SHA-256
  download cache that wraps any fetcher. The optional `sources` feature adds
  the `Source` / `SourceCtx` resolution seam consulted before each fetch.
- `Logger` / `Observer` are diagnostic seams: structured logs and spans
  (`started`/`finished`/`failed`) with software/install/artifact ids, elapsed
  time, and error summaries. Both are no-op by default; the engine never binds
  a global logger or tracing subscriber.
- Event sinks: `ChannelSink` (tokio mpsc), `BlockingChannelSink` (std mpsc),
  `CallbackSink`.
- Built-in installers are *not* here; they live in `larder-installers`.

## Example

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

## Features

| Feature | Default | Effect |
| --- | --- | --- |
| `cache` | no | `CachingFetcher`: verified SHA-256 download cache. |
| `hmac` | yes | Receipt and elevation-envelope MAC. Without it the MAC APIs do not compile and MAC-protected data is rejected. |
| `shims` | yes | Shim creation for `expose`. Without it non-empty `expose` fails `plan.validate()`. |
| `sources` | no | `Source` / `SourceCtx` artifact source resolution before each fetch. |
| `tracing` | no | Default `TracingLogger` / `TracingObserver` when the host does not configure diagnostics. |

## Documentation

- [Usage guide](../../docs/usage.md)
- [Repository README](../../README.md)
