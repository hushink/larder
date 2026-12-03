# Larder usage guide

This guide documents the public API and the behaviours implemented in **0.1.0**. The frozen
design contract lives in [AGENTS.md](../AGENTS.md); where this guide and the code disagree, the
tests are the specification.

- [1. Lifecycle](#1-lifecycle)
- [2. Manifest reference](#2-manifest-reference)
- [3. Scopes and layout](#3-scopes-and-layout)
- [4. Building a session](#4-building-a-session)
- [5. Installing](#5-installing)
- [6. Approvals and risk policy](#6-approvals-and-risk-policy)
- [7. Elevation](#7-elevation)
- [8. Upgrading](#8-upgrading)
- [9. Uninstalling](#9-uninstalling)
- [10. Environment persistence](#10-environment-persistence)
- [11. Receipts, index, HMAC, recovery](#11-receipts-index-hmac-recovery)
- [12. Custom installers](#12-custom-installers)
- [13. Events, progress, cancellation, scheduling](#13-events-progress-cancellation-scheduling)
- [14. Platform adapters](#14-platform-adapters)
- [15. Blocking facade](#15-blocking-facade)
- [16. Errors](#16-errors)
- [17. Testing with larder-testkit](#17-testing-with-larder-testkit)
- [18. Status and limitations in 0.1.0](#18-status-and-limitations-in-010)

---

## 1. Lifecycle

```text
Preflight -> Fetch -> Verify -> Stage -> AwaitApproval
  -> AwaitElevation (host executes) -> Install -> VerifyInstall
  -> Commit -> Receipt -> Cleanup
failure -> compensating rollback / journal          cancellation -> journal + staging kept
```

Every side effect is behind a trait so the host can replace it. The engine emits `Event`s with a
per-job monotonic `seq`, runs an `ApprovalBroker` before risky work, and suspends for elevation
instead of elevating.

## 2. Manifest reference

```rust
let manifest = Manifest::from_toml(toml_str)?;              // schema_version = 1
let manifest = Manifest::from_signed_toml(bytes, sig, keys)?; // verify raw bytes, then parse
```

Manifests can also be built without TOML, and any `Manifest` can be serialized back to TOML:

```rust
use larder::{
    ArchiveZipSpec, ArtifactBuilder, InstallerSpec, Manifest, SoftwareBuilder,
};

let manifest = Manifest::builder()
    .software(
        SoftwareBuilder::new()
            .id("demo-app")
            .name("Demo App")
            .version("1.0.0")
            .artifact(
                ArtifactBuilder::new("app")
                    .source_url("https://example.com/app.zip")
                    .sha256("…")
                    .installer(InstallerSpec::ArchiveZip(ArchiveZipSpec {
                        strip_components: 0,
                        install_to: None,
                    })),
            ),
    )
    .build()?;
```

Builders validate structure and formats only (schema version, semver, URLs, SHA-256 shape,
required fields); plan-level rules still run in `InstallPlan::validate()`.

`deny_unknown_fields` is enabled on every manifest struct. `schema_version` other than `1` is
rejected.

### 2.1 Software

| Field | Type | Notes |
|---|---|---|
| `id` | string | Safe path segment; rejects `""`, `.`, `..`, separators, NUL. |
| `name` | string | Display name. |
| `version` | semver | Parsed as `semver::Version`. |
| `publisher` | string? | Informational. |
| `default_scope` | `private` / `user` / `machine` | Used by `InstallPlan::scope()`. |
| `channel` | string? | Parsed; reserved. |
| `artifacts` | array | See below. |
| `user_data` | array | Uninstall rules, see §9.5. |

### 2.2 Artifact

| Field | Type | Notes |
|---|---|---|
| `id` | string | Unique within the software. |
| `targets` | `["os-arch[-abi]"]` | Canonicalized (`darwin-*` → `macos-*`). Select with `Manifest::plan_for(id, &[Target])`; empty lists are platform-independent. |
| `optional` | bool | Fetch/verification failure becomes a warning and the artifact is skipped; install-phase failures stay fatal. Never valid on a dependency. |
| `source` | `{ url, mirrors }` | At least one URL is required at fetch time. |
| `verify` | `{ sha256, size?, minisign? }` | `sha256` is mandatory (64 hex chars). A declared `size` is checked against the actual file before the hash. |
| `installer` | tagged table | See §2.3. |
| `depends_on` | `["artifact-id"]` | Determines install order; cycles are rejected. |
| `scope` | scope? | Vendor installers only (`windows.msi`, `windows.exe`, `macos.pkg`, `macos.dmg`, `linux.deb`, `linux.rpm`). Overrides the plan scope for risk assessment, install contexts, and vendor uninstall descriptors; the install root still follows the plan scope. Archive/portable/appimage/custom artifacts reject overrides. |
| `environment` | `{ path, vars }` | Process-scoped additions; `{install_root}` expands. |
| `expose` | `[{ command, path }]` | Creates `<install_root>/bin` shims and adds it to PATH (§5.3). |
| `requires_system` | `["name"]` | Informational: emits a `Phase::Warning` event and appears in the approval summary. Never blocks; the library installs no system components. |

### 2.3 Installer kinds

| `kind` | Options | Platforms | Uninstall model |
|---|---|---|---|
| `archive.zip` | `strip_components`, `install_to` | all | receipt file hashes |
| `archive.tar.gz` | `strip_components`, `install_to` | all | receipt file hashes |
| `archive.tar.xz` | `strip_components`, `install_to` | all | receipt file hashes |
| `archive.7z` | `strip_components`, `install_to` | all (`sevenz` feature) | receipt file hashes |
| `appimage` | `install_to` | Linux | receipt file hashes |
| `windows.msi` | `product_code` (required), `args` | Windows | `msiexec /x` vendor descriptor |
| `windows.exe` | `template` (`nsis`/`inno`), `args` | Windows | receipt file hashes |
| `windows.portable` | `file_name` (required), `install_to` | Windows | receipt file hashes |
| `macos.pkg` | `target`, `args` | macOS | elevation-only install |
| `macos.dmg` | `install_to` | macOS | receipt file hashes |
| `linux.deb` | `install_to`, `package` | Linux | Machine: `dpkg -r`; Private/User: file hashes |
| `linux.rpm` | `package` (required for Machine) | Linux | Machine only: `rpm -e` |
| `custom` | `name`, `args` | all | receipt file hashes |

`linux.deb` Machine scope and `linux.rpm` require a `package` name; `plan.validate()` rejects
missing values. `linux.rpm` is Machine-only.

`archive.7z` is available when the `sevenz` feature is enabled on `larder` or `larder-installers`;
register `Archive7zInstaller` with the session. Without it, the job fails with
`Error::UnsupportedInstaller`. Symlink entries are rejected, and path/size/ratio limits match the
other archive installers.

### 2.4 Signatures

```toml
verify = { sha256 = "…", minisign = "<detached signature text>" }
```

Trusted keys are passed by the caller (`SessionBuilder::trusted_artifact_key`); a manifest or
artifact can never contribute trust material. Verification happens before any installer runs.

## 3. Scopes and layout

| Scope | Root | Default |
|---|---|---|
| `Private` | caller-provided `private_root` | none (required) |
| `User` | `RootPolicy::root_for(User)` | platform data dir + `larder` |
| `Machine` | `RootPolicy::root_for(Machine)` | platform system data dir |

Layout for every scope:

```text
<base_root>/<software_id>/<version>/
  state.json            # layout marker: install id, version, scope, base root
```

`StdRootPolicy` defaults:

- Windows: `%LOCALAPPDATA%\Larder` / `%ProgramData%\Larder`
- Linux: `$XDG_DATA_HOME/larder` (or `~/.local/share/larder`) / `/opt/larder`
- macOS: `~/Library/Application Support/Larder` / `/Library/Application Support/Larder`

`InstallPlan::with_scope` lets the host choose the scope at runtime (for example an
"install for all users" checkbox). The plan is re-validated on install, so `Private` still
requires a private root.

## 4. Building a session

| Builder method | Required for | Purpose |
|---|---|---|
| `fetcher(Arc<dyn Fetcher>)` | install | Downloads artifacts (`larder-shaul`, `LocalFetcher` for `file://` sources with `allow_insecure_transport`, a custom fetcher, or `CachingFetcher` with the `cache` feature). |
| `work_dir(path)` | install | Staging directory. |
| `installer(Arc<dyn Installer>)` | install | Register a kind. Register every kind used by manifests. |
| `installer_factory(Arc<dyn InstallerFactory>)` | optional | Fallback when no registered installer matches a spec. |
| `auto_rollback(bool)` | optional | Roll back files when an install-phase failure occurs (default off). |
| `receipt_store(Arc<dyn ReceiptStore>)` | receipts, uninstall, upgrade guard | `JsonReceiptStore` is the default store. |
| `root_policy(Arc<dyn RootPolicy>)` | User/Machine | `StdRootPolicy`. |
| `root_lock(Arc<dyn RootLock>)` | optional | `StdRootLock` adds cross-process advisory locks. |
| `event_sink(Arc<dyn EventSink>)` | optional | Receive phase/progress events. |
| `approval_broker(Arc<dyn ApprovalBroker>)` | risky operations | All-or-nothing approval UI bridge. |
| `conflict_resolver(Arc<dyn ConflictResolver>)` | optional | Per-file Keep/Delete on uninstall. |
| `risk_policy(RiskPolicy)` | optional | Default policy shown in §6. |
| `cancel_token(CancellationToken)` | optional | Cooperative cancellation. |
| `clock(Arc<dyn Clock>)` | optional | Testable time. |
| `max_concurrency(usize)` | optional | Global job cap; default `min(4, cores)`. |
| `elevation_ttl(Duration)` | optional | Envelope lifetime; default 10 minutes. |
| `elevation_mac_key(key)` | optional | HMAC-protect envelopes (requires the `hmac` feature). |
| `trusted_artifact_key(minisign key)` | optional | Trusted keys for artifact signatures. |
| `environment_store(Arc<dyn EnvironmentStore>)` | persist/revert | `default_environment_store()`. |
| `known_folders(Arc<dyn KnownFolders>)` | user_data | `StdKnownFolders` resolves `{appdata}`, `{local_appdata}`, `{home}`. |
| `user_data_broker(Arc<dyn UserDataBroker>)` | user_data `ask` | Per-path Keep/Delete. |
| `process_inspector(Arc<dyn ProcessInspector>)` | optional | Reports processes holding files (`RestartManagerInspector` on Windows). |
| `allow_downgrade(bool)` | optional | Permit older versions in `upgrade`. |
| `codesign_policy(CodesignPolicy)` | optional | `Enforce` / `Warn` (default) / `Skip` for installer signature verification. |
| `strip_quarantine(bool)` | optional | Remove `com.apple.quarantine` from `macos.dmg` installs (default: keep). |

`install` requires `fetcher` and `work_dir`; missing components produce `Error::Configuration`.

### 4.1 Download cache (feature `cache`)

`CachingFetcher` wraps any fetcher with a content-addressed cache:

```rust
let cached = Arc::new(CachingFetcher::new(inner_fetcher, cache_dir));
let session = Session::builder()
    .fetcher(cached)
    .work_dir(work_dir)
    .build()?;
```

- The key is `verify.sha256`; entries are re-verified (hash and declared size) on every hit.
- Only fetched data that matches the declared hash and size is stored; cache write failures fall
  back to the wrapped fetcher and never fail the job.
- Invalid hashes bypass the cache entirely; no unvalidated input becomes a cache path.
- Cache hits report the final size through the `ProgressSink`.
- The directory is host-provided and is not pruned automatically.

### 4.2 Source resolution (feature `sources`)

`Source` implementations can replace an artifact's download locations before the fetch runs:

```rust
let session = Session::builder()
    .fetcher(fetcher)
    .source(Arc::new(MySource))
    .work_dir(work_dir)
    .build()?;
```

- Sources are tried in registration order; the first `Some(SourceSpec)` wins.
- When every source returns `None`, the manifest `source` is used unchanged.
- A resolved spec must contain at least one URL, and its URLs go through the same transport policy
  as the manifest (HTTPS unless `allow_insecure_transport(true)`).
- A source error is a fetch failure: required artifacts fail the job, `optional` artifacts degrade
  to a warning.
- `SourceCtx` exposes the owning software and the artifact being resolved.

#### GitHub releases

`larder-sources` provides a built-in implementation:

```rust
use larder_sources::GitHubReleaseSource;

let github = GitHubReleaseSource::new("owner", "repo", "demo-{version}.zip")?;
let session = Session::builder()
    .fetcher(fetcher)
    .source(Arc::new(github))
    .work_dir(work_dir)
    .build()?;
```

- The tag defaults to `v{version}`; change it with `tag_template`.
- Tag and asset templates support `{version}`, `{software}`, and `{artifact}`.
- A missing release returns `None` so the next source or manifest source decides; a release that
  exists without the expected asset returns `Error::Source`.
- Public repositories need no token. `HttpGitHubApi::new().token(...)` authenticates metadata
  requests; assets are downloaded from their public `browser_download_url`.
- `GitHubReleaseSource::with_api` accepts a custom `GitHubReleaseApi` for proxies, GitHub
  Enterprise, or tests.

## 5. Installing

```rust
let plan = manifest.plan("demo-app")?.private_root(root);
let outcome = session.install(plan).await?;
```

Artifacts can be excluded explicitly before installing:

```rust
let plan = manifest
    .plan("demo-app")?
    .private_root(root)
    .skip_artifacts(&["docs"])?;
```

`skip_artifacts` is independent of `optional`: the caller decides what to install, while
`optional` only decides whether a fetch/verification failure is fatal. Unknown ids and
dependents of skipped artifacts are rejected. A skipped `optional` artifact is not installed,
is absent from the receipt, and leaves no vendor uninstall descriptor.

`Outcome` contains:

- `installed: Vec<String>` — artifact ids in install order.
- `receipt_id: Option<String>` — `None` when no receipt store is configured.
- `environment: EnvironmentPlan` — merged `environment` declarations.
- `warnings: Vec<String>` — non-fatal warnings, including codesign warnings.
- `paths: InstalledPaths` — `install_root` and the absolute files reported by installers.

Rules enforced before/while installing:

1. `plan.validate()` — ids, scopes, artifact dependency cycles, safe `install_to`/`file_name`,
   sha256 shape, machine package names, environment conflicts.
2. Orphan journals block installs with `Error::RecoveryRequired`.
3. One active version per `(software_id, base_root)`; `install` refuses a second one
   (`Error::AlreadyInstalled`) — use `upgrade`.
4. Fetch → declared size (optional) → SHA-256 (mandatory) → optional minisign → approvals →
   elevation detection → install. `Error::SizeMismatch` rejects a truncated or padded artifact;
   `optional` artifacts downgrade it to a warning.
5. Receipt and `state.json` are written atomically; the journal is cleared last.

`install_many(plans)` runs jobs concurrently with the global cap, per-root exclusion, and
same-software serialization; results preserve input order. Panics are reported as
`Error::Internal` without poisoning other jobs.

### 5.1 Signature verification (macOS)

`Installer::verify` runs **before** installation for every staged artifact when
`codesign_policy != Skip`:

- `macos.pkg` runs `pkgutil --check-signature <staged pkg>`.
- `macos.dmg` mounts the image read-only, runs `codesign --verify --deep --strict <mounted .app>`,
  and always detaches before returning.
- Other installers return `SignatureStatus::NotApplicable`.

`CodesignPolicy` decides what happens to `Invalid` / `Unavailable` reports:

| Policy | Invalid / Unavailable |
|---|---|
| `Enforce` | `Error::Signature` before any install side effect. |
| `Warn` (default) | Continue; the message is appended to `Outcome.warnings`. |
| `Skip` | Do not verify at all. |

Warnings survive elevation handoffs and are returned on the resumed outcome.

### 5.2 Quarantine (macOS)

Quarantine attributes are kept by default. `SessionBuilder::strip_quarantine(true)` removes
`com.apple.quarantine` from installed `macos.dmg` payloads with
`xattr -dr com.apple.quarantine <destination>` after copying. The attribute change requires
`RiskKind::SecurityAttributeChange` approval (default `RequireApproval`), requested **before**
installation: a rejected approval leaves no side effects. `macos.pkg` installs have no file receipt
and are not stripped.

### 5.3 Exposed commands (shims)

Each artifact may declare `expose = [{ command, path }]`. After a successful install, larder writes
`<install_root>/bin/<command>` (`<command>.cmd` on Windows) that executes
`<install_root>/<path>`, marks it executable on Unix, records it in the receipt, and adds
`<install_root>/bin` to `Outcome.environment.path` (persist it with `persist_environment` if the
host wants it across restarts). Commands must be simple ASCII names (`A-Z`, `a-z`, `0-9`, `-`, `_`,
`.`), duplicate commands are rejected, and paths must stay inside the install root. Uninstall
removes shims only while their hash still matches.

## 6. Approvals and risk policy

```rust
let policy = RiskPolicy::default()
    .with(RiskKind::DestructiveDelete, RiskLevel::RequireApproval)
    .with(RiskKind::RunScript, RiskLevel::Allow);
```

Default levels:

| Level | Kinds |
|---|---|
| `Deny` | `RunScript`, `TerminateProcess`, `OverwriteExternal`, `DestructiveDelete` |
| `RequireApproval` | `Elevation`, `PersistEnvironment`, `ServiceOrAutostart`, `SystemPackageManager`, `Downgrade`, `SystemRegistryWrite` |

`RequireApproval` needs an `ApprovalBroker`, otherwise the job fails with
`Error::MissingApprovalBroker`. `Reject` produces `Error::ApprovalDenied` with **zero side effects**
before the approved work starts.

## 7. Elevation

### 7.1 Install

```rust
match session.install_with_elevation(plan).await? {
    InstallOutcome::Done(outcome) => { /* no privileged actions */ }
    InstallOutcome::AwaitingElevation(handoff) => {
        // handoff.envelope() is Serialize/Deserialize: pass it to the elevated process.
        // There: execute_elevation(handoff.envelope(), mac_key, &executor).await?
        // Back here:
        let outcome = session.resume_after_elevation(*handoff, result).await?;
    }
}
```

- `Installer::elevation_actions` declares privileged actions; `macos.pkg` uses it for the system
  `installer` program. `install` refuses such plans (`Error::Elevation`); use
  `install_with_elevation`.
- The envelope contains the closed action list, its digest, a nonce, and an expiry. `execute_elevation`
  re-verifies the digest, expiry, optional HMAC, absolute paths, and program SHA-256 before running
  anything; the elevated process executes only the declared actions.
- `resume_after_elevation` checks that the reported action count matches and then continues the job
  with the same scheduler/root locks. Installers whose actions ran elevated are not executed again.

### 7.2 Uninstall

Machine-scope vendor installs (MSI/deb/rpm) require elevation:

```rust
match session.uninstall_with_elevation(&receipt_id).await? {
    ElevationUninstallOutcome::Done(outcome) => { /* finished */ }
    ElevationUninstallOutcome::AwaitingElevation(handoff) => {
        let result = execute_elevation(handoff.envelope(), None, &executor).await?;
        let outcome = session.resume_uninstall_after_elevation(*handoff, result).await?;
    }
}
```

The envelope runs `msiexec /x`, `dpkg -r`, or `rpm -e`; file cleanup, environment revert, user-data
rules, and receipt retirement happen after `resume`. `Session::uninstall` (non-elevated) refuses
Machine vendor uninstalls with `Error::Elevation`. The elevation approval (`RiskKind::Elevation`)
happens before the handoff is returned.

## 8. Upgrading

```rust
let outcome = session.upgrade(plan).await?;                          // SideBySide
let outcome = session.upgrade_with(plan, UpgradeStrategy::VendorManaged).await?;
```

- `SideBySide` installs the new version into its own directory, then uninstalls the previous
  version with the normal safety rules.
- `VendorManaged` installs the new version, retires the old receipt, and leaves old files to the
  vendor (for MSI major upgrades, for example).
- `InPlace` installs into the previously active version's directory (stable path), records the new
  version in the new receipt, retires the old receipt without deleting its files, then removes old
  files that still match their old hash and are absent from the new receipt. No automatic backup:
  a failed install keeps the old receipt but files may be partially overwritten. Requires an active
  version; without one it behaves like a fresh install.
- Downgrade: `new < old` fails with `Error::DowngradeDenied` unless
  `SessionBuilder::allow_downgrade(true)`.
- No active version → behaves like a normal install (`previous = None`).
- More than one active version in the same root → `Error::Unsupported`; resolve manually first.
- A failed retirement is reported in `PreviousVersion { removed: false, error: Some(..) }`; the new
  version stays installed. `PreviousVersion::processes_using` reports processes that held old files.
- Elevated upgrades: `upgrade_with_elevation(plan, strategy)` returns
  `UpgradeElevationOutcome::AwaitingElevation(UpgradeInstallHandoff)` when the install needs
  privileges. Execute the envelope with `Engine::execute_elevation`, then call
  `resume_upgrade_after_elevation(handoff, result)`. The handoff stores only the previous receipt
  id and version, never the full receipt; the resume re-reads the receipt store and retires the
  previous version only if it is still active. If it is not, the upgrade still completes and
  `PreviousVersion { removed: false, error: Some(..) }` tells the caller why. A cancelled job
  resumes with `Error::Cancelled`.

```rust
match session.upgrade_with_elevation(plan, UpgradeStrategy::SideBySide).await? {
    UpgradeElevationOutcome::Done(done) => { /* previous version retired */ }
    UpgradeElevationOutcome::AwaitingElevation(handoff) => {
        let envelope = handoff.envelope().clone();
        // Host re-launches itself elevated and runs execute_elevation(&envelope, executor).
        let result = /* ElevationResult from the elevated process */;
        let done = session.resume_upgrade_after_elevation(*handoff, result).await?;
    }
}
```

- Batch upgrades: `upgrade_many` takes `UpgradeRequest` values (a plan plus a strategy) and runs
  them concurrently, preserving input order. A failure in one entry does not cancel the others.
  `upgrade_many_with_elevation` suspends each entry that needs privileges; resume each handoff
  with `resume_upgrade_after_elevation`. Journals of jobs still owned by the session (running or
  suspended in a handoff) are not treated as orphans by sibling jobs.

```rust
let results = session
    .upgrade_many(vec![
        UpgradeRequest::new(alpha, UpgradeStrategy::SideBySide),
        UpgradeRequest::new(beta, UpgradeStrategy::VendorManaged),
    ])
    .await;
for result in results {
    result?;
}
```

## 9. Uninstalling

```rust
let outcome = session.uninstall(&receipt_id).await?;
```

1. Receipt paths are validated; escaping paths abort before any deletion.
2. Machine-scope vendor uninstallers need `uninstall_with_elevation` (see §7.2).
3. `on_uninstall = delete` user data is approved before anything is touched.
4. Vendor uninstallers run (reverse install order) unless an elevated envelope already ran them.
5. Files are deleted only when the SHA-256 still matches.
6. Files shared with another **active** receipt (same path + same hash) are kept.
7. Modified files go to the `ConflictResolver`; default is keep.
8. Directories are removed only when empty and recorded by this receipt.
9. `state.json` and the layout directory are removed only when this install owns them.
10. Persisted environment values revert only when they still equal what this install wrote.
11. User-data rules run (§9.5); then the receipt is retired (`removed.json`), which removes it from
    the root index but keeps it readable via `load`.

`UninstallOutcome` reports `deleted`, `kept`, `missing`, `removed_directories`,
`install_root_removed`, environment revert/conflicts, user-data results, and
`processes_using` (from the injected `ProcessInspector`; empty without one, and `Unsupported`
inspectors are ignored).

### 9.5 User data

```toml
[[software.user_data]]
path = "{appdata}/DemoApp"
on_uninstall = "keep"   # keep | ask | delete
```

- `keep` — always kept.
- `ask` — `UserDataBroker::decide_with(&UserDataCtx { software_id, install_id, path })`
  (defaults to keep without a broker). The default `decide_with` forwards to `decide(path)`, so
  simple brokers only need to implement `decide`.
- `delete` — requires `RiskKind::DestructiveDelete` approval (default `Deny`).
- Paths must be absolute, contain no `..`, and must not contain the install root.
- Deletion uses `symlink_metadata`: a symlink is removed itself, never its target.

## 10. Environment persistence

Process-level environment is returned in `Outcome.environment`; larder never applies it silently.
Persistent environment is opt-in:

```rust
let persisted = session.persist_environment(&receipt_id).await?;
```

- Only `User` scope is supported in 0.1.0.
- Requires `RiskKind::PersistEnvironment` approval (default `RequireApproval`).
- Writes each variable plus a sidecar `<receipt>/environment.json` with original values.
- `PATH` entries are appended without duplication; if no persistent `PATH` exists, the current
  process `PATH` is used as the baseline.
- Uninstall reverts only values that still equal the written value; otherwise reports a conflict.
- Platform stores: Windows `HKCU\Environment` (preserves `REG_EXPAND_SZ`, broadcasts
  `WM_SETTINGCHANGE`), Linux `environment.d/larder.conf`, macOS
  `~/Library/LaunchAgents/com.larder.environment.plist`.

## 11. Receipts, index, HMAC, recovery

```text
<receipt_dir>/<install_id>/receipt.json
<receipt_dir>/<install_id>/receipt.mac      # optional HMAC
<receipt_dir>/<install_id>/removed.json     # retirement marker
<receipt_dir>/<install_id>/environment.json # persisted environment originals
<receipt_dir>/index/<sha256(base_root)>/index.json
```

- All writes are atomic (temp + fsync + rename).
- `ReceiptStore::list()` returns active receipts; `active_for_root(base_root)` uses the index.
- Missing/corrupt index → quarantine + rebuild by scanning; retired receipts leave the index but
  stay readable.
- `JsonReceiptStore::with_hmac_key(key)` writes HMAC-SHA256 over the exact receipt bytes. A missing
  or mismatched MAC quarantines the receipt and returns `Error::ReceiptCorrupt`. Readers without a
  key ignore the MAC. Builds without the `hmac` feature reject a receipt that carries a
  `receipt.mac` (`Error::Receipt`) instead of trusting it.
- Corrupt receipts are quarantined (`.json.corrupt*`), never deleted.
- Installs write a journal; a crash leaves an orphan journal. The next install fails with
  `Error::RecoveryRequired { install_ids }`, emits `Phase::RecoveryRequired`, and the caller chooses
  `resume_recovery`, `rollback_recovery`, or `abandon_recovery` — larder never deletes
  automatically.
- Cross-process root locks (`StdRootLock`, `std::fs` file locks) default to a 30 s wait and fail with
  `Error::Locked`.

## 12. Custom installers

Register implementations with `SessionBuilder::installer`:

```rust
#[async_trait]
impl Installer for MyInstaller {
    fn kind(&self) -> &'static str { "custom" } // or any built-in kind you replace
    async fn install(&self, ctx: &InstallCtx<'_>) -> larder::Result<InstalledArtifact> { /* ... */ }
    async fn uninstall(&self, ctx: &UninstallCtx<'_>) -> larder::Result<()> { Ok(()) }
    fn uninstall_elevation_actions(&self, ctx: &UninstallCtx<'_>) -> larder::Result<Option<ElevationPlan>> { Ok(None) }
}
```

- `InstallCtx` exposes the software, artifact (including `InstallerSpec::Custom`), fetched path,
  install root, staging root, and scope. Only write below `ctx.install_root`; stage under
  `ctx.staging_root`. `InstallCtx` is `#[non_exhaustive]`; build one with `InstallCtx::new`
  outside the engine.
- `InstalledArtifact.files` paths become receipt entries (hashed for later safe deletion).
- `InstalledArtifact.directories` are recorded for empty-directory cleanup.
- `kind = "custom"` artifacts are `RunScript` risks (default deny). Dispatch on
  `spec.name`/`spec.args`.
- `InstallerFactory::from_spec` is used when no registered installer matches the spec's kind.
- Custom installs have no vendor uninstall descriptor; uninstall uses the file receipt.

## 13. Events, progress, cancellation, scheduling

- `EventSink::emit` is synchronous and must not block. Events carry `seq` (monotonic per job),
  timestamp, `phase`, `severity` (`Info` / `Warning` / `Error`), `install_id`, software id,
  artifact id, optional `message`, and optional progress.
- A failed job emits `Phase::Failed` before the error is returned. Cancellation emits
  `Phase::Cancelled` and never `Phase::Failed`.
- Phases follow the documented flow: `Preflight`, `Fetching`, `Verifying`, `Staging`,
  `AwaitingApproval`, `AwaitingElevation`, `Installing`, `VerifyInstall`, `Committing`,
  `Cleanup`, and `Done`; uninstall emits `Uninstalling`, `Cleanup`, and `Done`. `Warning`,
  `Failed`, `Cancelled`, and `RecoveryRequired` are out-of-band phases.
- `Session::start(plan)` returns a `JobHandle` whose `id()` is the install id. Call
  `JobHandle::cancel()` to stop only that job; a session-wide cancel still stops every job.
  Dropping the handle does not cancel the job. `start` must run inside a tokio runtime.
- Codesign and other non-fatal problems are emitted as `Phase::Warning` events with a message and
  `EventSeverity::Warning`. Warning events carry a stable `code` (`requires_system`,
  `signature_warning`, `optional_skipped`); `message` is the English fallback.
- `ApprovalRequest.summary_code` identifies the approval (`install`, `uninstall`,
  `persist_environment`, `rollback_recovery`, `user_data_delete`); `summary` is the English
  fallback. Risk items are already structured by `RiskKind`.
- Ready-made adapters: `ChannelSink` (tokio mpsc), `BlockingChannelSink` (std mpsc), and
  `CallbackSink`. The UI thread drains the receiver; the engine never waits for it.
- With the `tracing` feature enabled, the session installs `TracingLogger` and `TracingObserver`
  when the host did not supply its own, forwarding records to `tracing` without installing a
  global subscriber.
- `Logger` and `Observer` are replaceable diagnostic seams
  (`SessionBuilder::logger` / `observer`), both no-op by default. Log records carry level,
  target, message, and software/install/artifact ids; observations are spans
  (`started`/`finished`/`failed`) with elapsed time and an error summary. Neither contains
  file contents or secrets. Forward them to `tracing`, `log`, metrics, or OpenTelemetry
  without the library binding a global subscriber.
- `ApprovalRequest` carries a process-unique `id` and the `install_id`, so a UI can correlate
  concurrent jobs. `ApprovalBroker` is the interception point; `UserDataBroker` handles per-path
  user-data decisions and `ConflictResolver` per-file uninstall conflicts.
- Fetch progress is coalesced (100 ms or 1%).
- Cancellation via `CancellationToken`: checked before each step, during downloads, and while
  waiting for approval/elevation. Subprocesses are terminated gently, then the tree is killed by
  the platform runner.
- `max_concurrency` defaults to `min(4, cores)`; same-software jobs serialize, same-root jobs
  serialize, and cross-process roots use advisory locks.
- A complete terminal bridge lives in `crates/larder/examples/cli_bridge.rs` (events + approval +
  builder); a GUI host replaces the console sink/broker with its own event loop and dialog.

## 14. Platform adapters

| Item | Purpose |
|---|---|
| `StdRootPolicy` | Platform default User/Machine roots. |
| `StdRootLock::new()` | 30 s advisory lock at `<root>/.larder.lock`. |
| `StdProcessRunner::new(timeout)` | Child process execution with timeout + bounded output capture (`with_output_limit`, default 64 KiB per stream). |
| `StdElevationActionExecutor` | Executes envelope actions (run inside the elevated process). |
| `StdKnownFolders` | `{appdata}`, `{local_appdata}`, `{home}` for user_data. |
| `default_environment_store()` | Platform environment persistence store. |
| `RestartManagerInspector` | Windows Restart Manager query (implements `ProcessInspector`). |
| `WindowsEnvironmentStore::with_key_path` | Test-friendly registry store. |
| `EnvironmentDStore::with_config_dir` | Test-friendly Linux store. |
| `LaunchAgentStore` | macOS LaunchAgent environment store. |

## 15. Blocking facade

`BlockingSession` owns a current-thread tokio runtime and mirrors the async API: `install`,
`install_many`, `install_many_with_elevation`, `install_with_elevation`, `resume_after_elevation`,
`upgrade`, `upgrade_with`, `upgrade_with_elevation`, `resume_upgrade_after_elevation`,
`upgrade_many`, `upgrade_many_with_elevation`,
`persist_environment`, `uninstall`, `uninstall_with_elevation`,
`resume_uninstall_after_elevation`, `resume_recovery`, `rollback_recovery`, and
`abandon_recovery`. Do not call it from inside another tokio runtime on the same thread.

## 16. Errors

`Error` is `#[non_exhaustive]` and includes plan/manifest, source, fetch, verify, approval,
elevation, installer, receipt, conflict, unsupported, IO, cancelled, lock, recovery, and
environment variants. `Display` is English and `source()` chains are preserved. Public APIs do
not panic.

Every variant has a stable `code()` (for example `"cancelled"`, `"verify_mismatch"`,
`"approval_denied"`) for localization and metrics; codes never change for a released variant.

Manifest parse failures surface as `Error::Manifest(ManifestError)`. The TOML error stays behind
`source()`, so upgrading the TOML crate is not a public API change.

Sources must use HTTPS by default. Plain HTTP and other schemes are rejected with
`Error::Source` before any fetch unless the host opts in with
`SessionBuilder::allow_insecure_transport(true)`. Artifacts with neither a URL nor a mirror fail
`plan.validate()`.

## 17. Testing with larder-testkit

`larder-testkit` provides `FakeFetcher`, `RecordingSink`, `ScriptedApproval`,
`RecordingInstaller`, and `FixedConflictResolver`. Tests in this repository use real temporary
directories for the filesystem and fakes only at the documented seams.

## 18. Status and limitations in 0.1.0

Cargo features: `hmac` (receipt + elevation-envelope MAC) and `shims` (`expose` →
`<install_root>/bin`) are enabled by default. `tracing` is optional and off by default; when
enabled, the session forwards diagnostic records to `tracing` unless the host supplies its own
`Logger` / `Observer`. With `--no-default-features`,
`with_hmac_key` / `with_mac` disappear from the API; receipts carrying `receipt.mac` and envelopes
carrying a MAC are rejected rather than trusted; and any non-empty `expose` fails
`plan.validate()` with `Error::Unsupported`.

### Crash recovery

A crashed or cancelled install leaves its journal behind; the next install fails
with `Error::RecoveryRequired`. The caller chooses one of:

| API | Behavior |
| --- | --- |
| `Session::resume_recovery(plan, install_id)` | Re-fetches and installs only the artifacts the journal has not recorded, then writes the receipt. The plan must match the journal's software, version, and base root. Returns `AwaitingElevation` when a remaining artifact needs privileges; installers must be re-entrant. |
| `Session::rollback_recovery(install_id)` | Deletes files recorded by the journal whose SHA-256 still matches and removes empty directories, dropping the install root when empty. Refuses roots still owned by an active receipt and system-level vendor installs (MSI, PKG, Machine deb/rpm), which must be uninstalled manually. Applies the `DestructiveDelete` risk policy. |
| `Session::abandon_recovery(install_id)` | Clears the journal without touching installed files. |

Journal schema v2 records the install/base roots, the phase (`started`,
`installing`, `committing`), and every finished artifact's files/directories
with their recorded hashes. Version 1 journals load with those fields unset and
only support abandon.

Implemented: manifests/signatures, plans, scopes/layout, installers listed in §2.3, approvals,
elevation install/uninstall (including suspended upgrades), receipts/index/HMAC, environment
persistence/revert, user_data rules, upgrades (SideBySide/VendorManaged/InPlace),
scheduling/locks/cancellation, journal v2 crash recovery (resume/rollback/abandon), process
inspection, optional artifacts + `skip_artifacts`, informational `requires_system`, vendor
artifact-level `scope`, `hmac`/`shims`/`cache`/`sources`/`sevenz`/`tracing` feature gating,
staging (`<install_root>/.larder-staging`, recorded in the journal), and opt-in automatic rollback.

Not yet implemented (reserved or rejected):

- Quarantine stripping for `macos.pkg` (no file receipt to target).
- By design: `scripts` (v1 exclusion) and `koanf` (configuration layering would change the
  signed manifest bytes; compose configuration before calling the library).
- Persistent environment is User-scope only.
- Vendor uninstall descriptors exist for MSI and Machine deb/rpm only.
- Automatic rollback is opt-in (`SessionBuilder::auto_rollback`). It is off by default; when on,
  an install-phase failure removes files the journal still proves and clears the journal. Vendor
  installs that may own system state are never rolled back automatically, and a file that cannot
  be removed keeps the journal for manual recovery.
