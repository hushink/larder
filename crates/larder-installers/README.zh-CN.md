# larder-installers

larder 的内置 [`Installer`](../larder-core/src/engine.rs) 实现。所有安装器无状态；
Session 传入 `InstallCtx`，安装器返回本次创建的文件与目录，回执据此证明归属。

## 安装器矩阵

| Kind | 平台 | 说明 |
| --- | --- | --- |
| `archive.zip` | 全平台 | 路径安全解包，限制条目/大小/压缩比；支持 Zip64。 |
| `archive.tar.gz` | 全平台 | 同样的限制；仅允许解析后不逃逸安装根的相对符号链接。 |
| `archive.tar.xz` | 全平台 | 同样的限制。 |
| `archive.7z` | 全平台 | 同样的限制；需启用可选 `sevenz` feature；符号链接条目一律拒绝。 |
| `appimage` | Linux | AppImage 在安装根内原子替换。 |
| `windows.msi` | Windows | 必须提供 `product_code`；映射 0/3010/1641/1618/1602/1603 退出码；1618 有界重试。 |
| `windows.exe` | Windows | NSIS（`/S`）或 Inno Setup（`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART`）模板，参数可覆盖。 |
| `windows.portable` | Windows | 复制一个可执行文件到安装根。 |
| `macos.pkg` | macOS | 只能进入 `ElevationPlan`；按 codesign 策略执行 `pkgutil --check-signature`。 |
| `macos.dmg` | macOS | `hdiutil attach -readonly -nobrowse`，无论成败都 detach；`.app` 备份替换。 |
| `linux.deb` | Linux | Machine scope 用 `dpkg -i`；Private scope 用 `dpkg-deb -x` 解包。 |
| `linux.rpm` | Linux | 仅 Machine scope。 |
| `custom` | 全平台 | 委托给宿主注册的自定义安装器。 |

## 注册

```rust
use std::sync::Arc;
use larder_installers::ArchiveZipInstaller;
use larder_core::Session;

let session = Session::builder()
    .installer(Arc::new(ArchiveZipInstaller::default()))
    .build()?;
```

`InstallerFactory` 可一次解析多种 kind；两种注册方式可以组合使用。

## 安全

- 归档绝不写出安装根（拒绝绝对路径、`..`、盘符、UNC、ADS、保留名）。
- 拒绝硬链接、设备、FIFO、setuid 位与加密归档。
- macOS pkg 只能通过已批准的提权计划安装。
- Private scope 安装绝不调用系统包管理器。

## 文档

- [使用指南](../../docs/usage.zh-CN.md)
- [仓库 README](../../README.zh-CN.md)
