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

## Notes

- Built against shaul 3.x. Set a sidecar directory explicitly with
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
