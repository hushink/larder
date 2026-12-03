# larder

[![CI](https://github.com/hushink/larder/actions/workflows/ci.yml/badge.svg)](https://github.com/hushink/larder/actions/workflows/ci.yml)
[![MSRV](https://img.shields.io/badge/MSRV-1.95-blue.svg)](#requirements)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://www.apache.org/licenses/LICENSE-2.0)

**Cross-platform, UI-free installer library for GUI software and runtimes.**

Larder is a pure Rust `rlib` that installs and uninstalls Windows, Linux, and macOS software on
behalf of a host application. The host owns the UI, the approval experience, and the elevated
helper process. Larder owns the engine: manifest parsing, download orchestration, verification,
installer execution, receipts, environment persistence, upgrades, and a strict elevation protocol.

Read this in [简体中文](README.zh-CN.md).

## Why larder

- **Nothing happens silently.** Risky actions require an `ApprovalBroker`; privileged actions
  suspend until the host executes a closed elevation envelope.
- **Ownership is provable.** Every install writes a receipt with sizes and hashes; uninstall
  deletes only what the receipt still owns.
- **The host keeps control.** No windows, dialogs, GUI dependencies, global loggers, or hidden
  environment changes.
- **Everything is replaceable.** Fetchers, installers, stores, clocks, event sinks, and diagnostic
  hooks are traits, so tests and unusual hosts never need to fork the library.

## Features

- **Scopes with hard boundaries** — `Private`, `User`, and `Machine` installs under a unified
  layout: `<root>/<software_id>/<version>/`.
- **Manifest-driven** — a TOML `Manifest` (or the typed builder) becomes a validated `InstallPlan`;
  unknown fields and unsupported schema versions are rejected.
- **Built-in installer matrix** — zip / tar.gz / tar.xz / 7z (optional `sevenz` feature) / AppImage,
  Windows MSI / EXE / portable, macOS PKG / DMG, Linux deb / rpm, plus host-defined `custom`
  installers.
- **Verification before execution** — SHA-256 is mandatory, optional size and minisign checks run
  first, and macOS packages can be checked with `pkgutil` / `codesign`.
- **Safe upgrades** — one active version per root, downgrade rejection, `SideBySide`,
  `VendorManaged`, and `InPlace` strategies, plus elevated upgrades that suspend and resume
  around the host's elevation flow.
- **Crash recovery** — journal v2 records finished artifacts; resume, roll back, or abandon a
  crashed job without guessing.
- **Durable state** — receipts with a per-root index and optional HMAC, plus cross-process
  advisory root locks.
- **Optional download cache** — `CachingFetcher` reuses downloads by SHA-256 and re-verifies every
  hit (feature `cache`).
- **Pluggable artifact sources** — `Source` implementations rewrite download locations before the
  fetch, in registration order (feature `sources`); `larder-sources` adds a built-in GitHub
  Releases resolver.
- **Job handles** — `Session::start` returns a `JobHandle` with per-job cancellation and the
  install id.
- **Staged archives** — zip, tar, and 7z installs unpack into `<install_root>/.larder-staging`,
  record it in the journal, and move into place only after every entry passed its checks.
- **Opt-in rollback** — `auto_rollback` removes files a failed install still proves; vendor
  installs are never rolled back automatically.
- **Localizable diagnostics** — warnings and approvals carry stable codes (`Event.code`,
  `ApprovalRequest.summary_code`) beside English fallbacks.
- **Replaceable diagnostics** — structured `Logger` and `Observer` seams (no-op by default) with
  no global subscriber; an optional `tracing` feature forwards them to `tracing`.

## Crates

| Crate | Role |
|---|---|
| [`larder`](crates/larder/README.md) | The only public facade; re-exports core, installers, and platform adapters. |
| [`larder-core`](crates/larder-core/README.md) | Models, engine, state machine, traits, events, errors; no OS dependencies. |
| [`larder-installers`](crates/larder-installers/README.md) | Built-in installers. |
| [`larder-platform`](crates/larder-platform/README.md) | OS adapters: default roots, environment stores, process runner, elevation executor, known folders, Restart Manager. |
| [`larder-shaul`](crates/larder-shaul/README.md) | Optional download `Fetcher` backed by [shaul](https://crates.io/crates/shaul). |
| [`larder-sources`](crates/larder-sources/README.md) | Optional built-in `Source` implementations (GitHub Releases). |
| [`larder-testkit`](crates/larder-testkit/README.md) | Test fakes: `FakeFetcher`, `RecordingSink`, `ScriptedApproval`, `RecordingInstaller`, `FixedConflictResolver`. |
| [`larder-blocking`](crates/larder-blocking/README.md) | Blocking facade over a dedicated tokio runtime. |

Every crate ships an English and a Chinese README (`crates/<name>/README.md`,
`crates/<name>/README.zh-CN.md`).

## Requirements

- Rust **1.95**, edition 2024
- A tokio runtime for the async API; `larder-blocking` for synchronous hosts
- Windows 10+, Linux, or macOS

> [!NOTE]
> The crates are not published to crates.io yet. Use a Git or path dependency:

```toml
[dependencies]
larder = { git = "https://github.com/hushink/larder" }
larder-shaul = { git = "https://github.com/hushink/larder" } # optional downloader
async-trait = "0.1" # when implementing ApprovalBroker / Installer
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

## Quick start

### 1. Manifest

```toml
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "runtime"
source = { url = "https://example.com/demo-runtime.zip" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" } # replace with the real digest
installer = { kind = "archive.zip", strip_components = 1, install_to = "runtime" }
environment = { path = ["runtime/bin"], vars = { DEMO_HOME = "{install_root}/runtime" } }
```

### 2. Build a session and install

```rust
use std::sync::Arc;

use larder::{ArchiveZipInstaller, JsonReceiptStore, Manifest, Session};
use larder_shaul::ShaulFetcher;

#[tokio::main]
async fn main() -> larder::Result<()> {
    let receipts = std::env::temp_dir().join("larder-receipts");
    let work = std::env::temp_dir().join("larder-work");

    let session = Session::builder()
        .fetcher(Arc::new(ShaulFetcher::new(
            larder_shaul::shaul::Config::default(),
        )?))
        .installer(Arc::new(ArchiveZipInstaller::new()))
        .receipt_store(Arc::new(JsonReceiptStore::new(receipts)))
        .work_dir(work)
        .build()?;

    let plan = Manifest::from_toml(MANIFEST)?
        .plan("demo-app")?
        .private_root(std::env::temp_dir().join("larder-demo"));

    let outcome = session.install(plan).await?;
    println!("installed: {:?}", outcome.installed);
    println!("receipt: {:?}", outcome.receipt_id);
    Ok(())
}

// The manifest from step 1 (replace the digest with the real one).
const MANIFEST: &str = r#"
schema_version = 1
[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"
[[software.artifacts]]
id = "runtime"
source = { url = "https://example.com/demo-runtime.zip" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = { kind = "archive.zip", strip_components = 1, install_to = "runtime" }
"#;
```

For `User` / `Machine` installs add `StdRootPolicy`, `StdRootLock`, and the platform
`EnvironmentStore`; vendor installers take a `StdProcessRunner`
(`StdProcessRunner::new(Duration::from_secs(30 * 60))`). A missing installer kind fails preflight
with `Error::UnsupportedInstaller`.

### 3. Uninstall

```rust
let receipt_id = outcome.receipt_id.expect("a receipt store is configured");
let uninstall = session.uninstall(&receipt_id).await?;

println!("deleted: {:?}", uninstall.deleted);
println!("kept (modified/shared): {:?}", uninstall.kept);
println!("still running processes: {:?}", uninstall.processes_using);
```

Uninstall deletes only files whose hash still matches, keeps files shared with another active
receipt, and reports modified files to the `ConflictResolver` (default: keep).

## What larder never does

> [!IMPORTANT]
> These are guarantees, not defaults:
>
> - Create windows, dialogs, or any UI (no Tauri, wry, or GUI dependencies).
> - Elevate silently or call `ShellExecuteEx(runas)`, `osascript`, or `pkexec` — the host owns
>   elevation.
> - Update the host application's own installer.
> - Use a system package manager for `Private` installs.
> - Use `setx` or modify persistent environment silently.
> - Delete directories it cannot prove it created.
> - Terminate processes or reboot the machine — it reports, the host decides.

## Approvals and elevation

Risky operations never happen silently. The default `RiskPolicy` denies destructive deletes and
script execution, and requires approval for elevation, package managers, registry writes, and
environment persistence.

```rust
use async_trait::async_trait;
use larder::{ApprovalBroker, ApprovalDecision, ApprovalRequest};

struct ApproveAll;

#[async_trait]
impl ApprovalBroker for ApproveAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalDecision {
        ApprovalDecision::Approve
    }
}

let session = Session::builder()
    // ...
    .approval_broker(Arc::new(ApproveAll))
    .build()?;
```

Larder never elevates. It detects privileged actions, builds a closed `ElevationPlan` with a
SHA-256 digest (and optional HMAC), asks the broker, and suspends:

```rust
use larder::{execute_elevation, InstallOutcome, StdElevationActionExecutor};

match session.install_with_elevation(plan).await? {
    InstallOutcome::Done(outcome) => println!("installed: {:?}", outcome.installed),
    InstallOutcome::AwaitingElevation(handoff) => {
        // Pass `handoff.envelope()` to an elevated helper process.
        let executor = StdElevationActionExecutor;
        let result = execute_elevation(handoff.envelope(), None, &executor).await?;

        // Back in the original process:
        let outcome = session.resume_after_elevation(*handoff, result).await?;
        println!("installed: {:?}", outcome.installed);
    }
}
```

Envelopes expire after 10 minutes by default and can be protected with
`SessionBuilder::elevation_mac_key`. Machine-scope vendor uninstalls follow the same
`uninstall_with_elevation` / `resume_uninstall_after_elevation` protocol.

## Upgrades and crash recovery

```rust
use larder::UpgradeStrategy;

let outcome = session.upgrade(plan).await?; // SideBySide
let outcome = session
    .upgrade_with(plan, UpgradeStrategy::VendorManaged)
    .await?;
```

- One active version per root; `install` refuses a second one.
- Downgrades are rejected unless `SessionBuilder::allow_downgrade(true)`.
- If retiring the old version fails, the new version stays installed and the error is reported in
  `UpgradeOutcome::previous`.
- When the install needs privileges, `upgrade_with_elevation` suspends with an
  `UpgradeInstallHandoff`; execute the envelope and call `resume_upgrade_after_elevation`. The
  resume reloads the receipt store and retires the previous version only if it is still active.
- `upgrade_many` runs a batch of `UpgradeRequest` values concurrently and preserves input order;
  `upgrade_many_with_elevation` suspends only the entries that need privileges.

A crashed or cancelled job leaves a journal, and the next install fails with
`Error::RecoveryRequired`. The caller chooses:

| API | Behavior |
| --- | --- |
| `Session::resume_recovery(plan, install_id)` | Re-fetches and installs only unfinished artifacts, then writes the receipt. Installers must be re-entrant. |
| `Session::rollback_recovery(install_id)` | Deletes only journal-recorded files whose hash still matches; refuses roots owned by an active receipt and system-level vendor installs. |
| `Session::abandon_recovery(install_id)` | Clears the journal without touching files. |

## Diagnostics

Diagnostics are replaceable and silent by default:

```rust
use larder::{LogRecord, Logger, Observation, Observer};

struct MyLogger;
impl Logger for MyLogger {
    fn log(&self, record: LogRecord<'_>) {
        // Forward to tracing, log, or your own collector.
    }
}

struct MyObserver;
impl Observer for MyObserver {
    fn observe(&self, observation: Observation<'_>) {
        // Spans: started / finished / failed, with ids, elapsed time, error.
    }
}

let session = Session::builder()
    // ...
    .logger(Arc::new(MyLogger))
    .observer(Arc::new(MyObserver))
    .build()?;
```

Log records and observations carry software/install/artifact ids but never file contents or
secrets. The library never installs a global logger or tracing subscriber.

## Extending

- **Custom installers** — register an `Installer` whose `kind()` matches, or use
  `installer = { kind = "custom", name = "my-installer", args = ["--silent"] }`. Custom installs
  are treated as `RiskKind::RunScript` and denied by the default policy.
- **Installer factory** — `SessionBuilder::installer_factory` builds installers from specs when no
  registered installer matches.
- **Blocking hosts** — `larder_blocking::BlockingSession` wraps a session in a dedicated tokio
  runtime. Do not call it from inside another tokio runtime on the same thread.
- **Events and approvals to a UI** — `crates/larder/examples/cli_bridge.rs` is a runnable terminal
  bridge: `cargo run -p larder --example cli_bridge`. GUI hosts replace the sink and broker with
  their own event loop and dialog.

## Documentation

- [Usage guide and API notes](docs/usage.md)
- [使用指南与 API 说明](docs/usage.zh-CN.md)
- [AGENTS.md](AGENTS.md) — the frozen design contract

## Development

```console
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo deny check
bash scripts/rust-license-files.sh check
```

The workspace follows strict test-driven development; tests are the specification.

Releases run only in CI: [docs/releasing.md](docs/releasing.md) explains the
first-publish token, trusted publishing, and the required merge strategy.
