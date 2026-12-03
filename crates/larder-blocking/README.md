# larder-blocking

Synchronous facade for larder. `BlockingSession` owns a dedicated
current-thread tokio runtime and exposes the async `Session` API as blocking
calls, for hosts whose installer flow is synchronous.

## Usage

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

`larder_blocking` re-exports everything from `larder`, so a CLI only needs this
crate.

## Notes

- Do **not** call `BlockingSession` methods from inside another tokio runtime on
  the same thread; create the blocking session on a dedicated thread instead.
- The runtime is current-thread, so all async work of a call runs on the
  calling thread and needs no `Send` futures.
- Elevation, upgrade, and uninstall handoffs use the same blocking wrappers
  (`install_with_elevation`, `resume_after_elevation`, `upgrade_with_elevation`,
  `resume_upgrade_after_elevation`, `uninstall_with_elevation`,
  `resume_uninstall_after_elevation`).
- Batch installs and upgrades (`install_many`, `install_many_with_elevation`,
  `upgrade_many`, `upgrade_many_with_elevation`) preserve input order.

## Documentation

- [Usage guide](../../docs/usage.md)
- [Repository README](../../README.md)
