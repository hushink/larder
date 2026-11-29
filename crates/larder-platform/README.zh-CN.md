# larder-platform

larder 的操作系统适配层。这里的所有类型都实现 `larder-core` 中的 trait，宿主可以
用自己的实现替换任意适配器。

## 适配器

| 类型 | Trait | 用途 |
| --- | --- | --- |
| `StdRootPolicy` | `RootPolicy` | 各平台默认的用户/机器安装根。 |
| `StdRootLock` | `RootLock` | 每 root 的跨进程 advisory 锁（`std::fs` 文件锁）。 |
| `StdProcessRunner` | `ProcessRunner` | 子进程、超时与进程树终止。 |
| `StdElevationActionExecutor` | `ElevationActionExecutor` | 只执行已批准 envelope 内的动作。 |
| `StdKnownFolders` | `KnownFolders` | 解析 `{appdata}`、`{local_appdata}`、`{home}`。 |
| `WindowsEnvironmentStore` | `EnvironmentStore` | 注册表环境持久化（Windows）。 |
| `EnvironmentDStore` | `EnvironmentStore` | `environment.d` 持久化（Linux）。 |
| `LaunchAgentStore` | `EnvironmentStore` | `launchd` 用户环境（macOS）。 |
| `RestartManagerInspector` | `ProcessInspector` | 查询占用文件的进程（Windows Restart Manager）。 |
| `default_environment_store()` | 工厂 | 选择平台默认实现。 |

## 平台说明

- **Windows**：MSI 退出码映射在 `larder-installers`；本 crate 提供注册表环境存储与
  Restart Manager 查询，绝不自行调用 `TerminateProcess`。
- **Linux**：环境持久化使用 `environment.d`，不做桌面集成。
- **macOS**：`launchd` 用户环境；不使用 `osascript`，不静默提权。

## unsafe 策略

这是唯一允许使用 `unsafe` 的 crate（用于平台 API），并启用
`#![deny(unsafe_op_in_unsafe_fn)]`；其余 crate 一律 `forbid(unsafe_code)`。

## 文档

- [使用指南](../../docs/usage.zh-CN.md)
- [仓库 README](../../README.zh-CN.md)
