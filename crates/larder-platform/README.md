# larder-platform

Operating-system adapters for larder. Everything here implements a trait from
`larder-core`, so hosts can replace any adapter with their own.

## Adapters

| Type | Trait | Purpose |
| --- | --- | --- |
| `StdRootPolicy` | `RootPolicy` | Default user/machine roots per platform. |
| `StdRootLock` | `RootLock` | Advisory cross-process lock per root (`std::fs` file locks). |
| `StdProcessRunner` | `ProcessRunner` | Child processes with timeouts and process-tree termination. |
| `StdElevationActionExecutor` | `ElevationActionExecutor` | Executes only the actions inside an approved envelope. |
| `StdKnownFolders` | `KnownFolders` | Resolves `{appdata}`, `{local_appdata}`, `{home}`. |
| `WindowsEnvironmentStore` | `EnvironmentStore` | Registry-backed environment persistence (Windows). |
| `EnvironmentDStore` | `EnvironmentStore` | `environment.d` persistence (Linux). |
| `LaunchAgentStore` | `EnvironmentStore` | `launchd` user environment (macOS). |
| `RestartManagerInspector` | `ProcessInspector` | Queries processes using files (Windows Restart Manager). |
| `default_environment_store()` | factory | Picks the platform store. |

## Platform notes

- **Windows**: MSI exit-code mapping lives in `larder-installers`; this crate
  provides the registry environment store and Restart Manager queries. It never
  calls `TerminateProcess` on its own.
- **Linux**: environment persistence uses `environment.d`; no desktop
  integration is performed.
- **macOS**: `launchd` user environment; no `osascript` or silent elevation.

## Unsafe policy

This is the only crate allowed to use `unsafe` (for platform APIs), with
`#![deny(unsafe_op_in_unsafe_fn)]`. Every other crate forbids unsafe code.

## Documentation

- [Usage guide](../../docs/usage.md)
- [Repository README](../../README.md)
