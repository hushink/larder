# larder

Cross-platform, UI-free installer and uninstaller library for GUI software and
runtimes. `larder` is the only public facade: it re-exports `larder-core`,
`larder-installers`, and `larder-platform` under one crate.

- Async-first (tokio); `larder-blocking` offers a synchronous facade.
- Never creates windows, dialogs, or GUI dependencies. The host decides
  approvals, elevation, and how events are presented.
- Never elevates silently, never changes the system environment silently, and
  never deletes files it cannot prove it created.
- Downloads and installs into user- or machine-scoped roots, with receipts that
  record ownership and hashes.
- Diagnostics are replaceable: inject a `Logger` and/or `Observer` (no-op by
  default) to forward structured logs and spans to `tracing`, metrics, or
  OpenTelemetry. The library never binds a global logger.

## Quick start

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

A runnable terminal bridge (events + approval + manifest builder) lives in
[`examples/cli_bridge.rs`](examples/cli_bridge.rs):

```console
cargo run -p larder --example cli_bridge
```

## Features

| Feature | Default | Effect |
| --- | --- | --- |
| `hmac` | yes | HMAC-protected receipts and elevation envelopes. Builds without it reject MAC-protected data instead of trusting it. |
| `shims` | yes | `expose` creates `<install_root>/bin` shims and adds that directory to PATH. Non-empty `expose` is rejected without the feature. |

## Documentation

- [Repository README](../../README.md)
- [Usage guide](../../docs/usage.md)
- API docs: `cargo doc -p larder --open`
