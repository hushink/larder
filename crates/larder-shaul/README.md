# larder-shaul

Optional download `Fetcher` for larder, backed by
[shaul](https://crates.io/crates/shaul)'s segmented download engine.

This crate is intentionally separate from the `larder` facade: the core crates
do not depend on a download implementation, and hosts that bring their own
fetcher never compile shaul.

## Usage

```rust
use std::sync::Arc;
use larder::Session;
use larder_shaul::ShaulFetcher;

let fetcher = ShaulFetcher::new(shaul::Config::default())?;
// Or allow segmented downloads: ShaulFetcher::with_connections(config, 4)?
let session = Session::builder()
    .fetcher(Arc::new(fetcher))
    .build()?;
```

`ShaulFetcher` reports progress through the `ProgressSink` carried by
`FetchRequest`, honors `source.mirrors`, and disables shaul's own extraction so
the engine controls verification and staging.

## Migrating to shaul 5.x

`larder-shaul` re-exports `shaul`, so the jump to shaul 5.x is a breaking change for hosts that use
`larder_shaul::shaul` directly. `ShaulFetcher`'s own methods are unchanged.

- shaul 5.0 renamed `SidecarStore` to `FileTaskStore`; `default_engine` still returns an
  `Arc<dyn TaskStore>` and `ShaulFetcher` needs no changes.

New in 4.x, available through the re-export:

- task handles with live controls (`DownloadEngine::handle`, pause/cancel/resume, and per-task
  event subscriptions)
- an optional SQLite task store (`sqlite` feature) selected through `Config::store`
- backend-verified output caching, hierarchical rate limiting, HTTP digest authentication, and new
  HLS/DASH options

Carried over from 3.x:

- `Config` is `#[non_exhaustive]` and groups shared settings under `core` (field access still
  dereferences); build it with `Config::builder()` instead of a struct literal.
- The default sidecar directory is `~/.shaul/tasks`; set `state_dir` explicitly when embedding.
- `Task`, `FileItem`, `TaskState`, `EventKind`, and related types are `#[non_exhaustive]`; add a
  wildcard arm to exhaustive matches.
- Default transfer concurrency increased; `TaskOptions::connections` still overrides it per task.

## Notes

- Built against shaul 5.x. Set a sidecar directory explicitly with
  `Config::builder().state_dir(path)` when embedding; otherwise shaul uses its
  `~/.shaul/tasks` default. Task sidecars persist across jobs and may be
  resumed by a later fetch of the same link and destination.
- Redirects, HTTPS enforcement, and archive limits remain the engine's
  responsibility.
- The crate re-exports `shaul` so hosts can build a `Config` without a second
  dependency.
- Add it explicitly: `larder` does not pull it in by default.

## Documentation

- [Usage guide](../../docs/usage.md)
- [Repository README](../../README.md)
