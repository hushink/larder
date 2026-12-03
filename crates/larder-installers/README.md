# larder-installers

Built-in [`Installer`](../larder-core/src/engine.rs) implementations for larder.
Every installer is stateless; the session passes an `InstallCtx`, and the
installer returns the files and directories it created so the receipt can prove
ownership.

## Installer matrix

| Kind | Platforms | Notes |
| --- | --- | --- |
| `archive.zip` | all | Path-safe extraction with entry/size/ratio limits; supports Zip64. |
| `archive.tar.gz` | all | Same limits; relative symlinks that stay inside the root only. |
| `archive.tar.xz` | all | Same limits. |
| `archive.7z` | all | Same limits; requires the optional `sevenz` feature; symlink entries are rejected. |
| `appimage` | Linux | Atomic replace of the AppImage under the install root. |
| `windows.msi` | Windows | Required `product_code`; exit codes 0/3010/1641/1618/1602/1603 mapped; 1618 retried with backoff. |
| `windows.exe` | Windows | NSIS (`/S`) or Inno Setup (`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`) templates, overridable args. |
| `windows.portable` | Windows | Copies one executable into the install root. |
| `macos.pkg` | macOS | Only runs inside an `ElevationPlan`; `pkgutil --check-signature` under the codesign policy. |
| `macos.dmg` | macOS | `hdiutil attach -readonly -nobrowse`; always detaches; `.app` backup-and-replace. |
| `linux.deb` | Linux | Machine scope uses `dpkg -i`; Private scope extracts with `dpkg-deb -x`. |
| `linux.rpm` | Linux | Machine scope only. |
| `custom` | all | Delegates to a host-registered `custom` installer. |

## Registration

```rust
use std::sync::Arc;
use larder_installers::ArchiveZipInstaller;
use larder_core::Session;

let session = Session::builder()
    .installer(Arc::new(ArchiveZipInstaller::default()))
    .build()?;
```

An `InstallerFactory` can resolve several kinds at once; both registrations can
be combined.

## Safety

- Archives never write outside the install root (no absolute paths, `..`,
  drive prefixes, UNC paths, ADS, or reserved names).
- Hard links, devices, FIFOs, setuid bits, and encrypted archives are rejected.
- macOS packages can only be installed through an approved elevation plan.
- The crate never calls a system package manager for Private-scope installs.

## Documentation

- [Usage guide](../../docs/usage.md)
- [Repository README](../../README.md)
