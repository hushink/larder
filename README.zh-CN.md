# larder

[![CI](https://github.com/hushink/larder/actions/workflows/ci.yml/badge.svg)](https://github.com/hushink/larder/actions/workflows/ci.yml)
[![MSRV](https://img.shields.io/badge/MSRV-1.95-blue.svg)](#环境要求)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://www.apache.org/licenses/LICENSE-2.0)

**跨平台、无 UI 的 GUI 软件与运行时安装库。**

Larder 是一个纯 Rust `rlib`，代表宿主应用在 Windows、Linux、macOS 上安装与卸载软件。宿主负责
UI、审批体验和提权辅助进程；larder 负责引擎：manifest 解析、下载编排、校验、安装器执行、回执、
环境持久化、升级以及严格的提权协议。

Read this in [English](README.md).

## 为什么选择 larder

- **没有静默操作。** 危险动作需要 `ApprovalBroker`；特权动作挂起等待宿主执行封闭的提权
  envelope。
- **归属可证明。** 每次安装都写回执并记录大小与哈希；卸载只删除回执仍然拥有的内容。
- **控制权在宿主。** 不创建窗口、对话框、GUI 依赖、全局 logger，也不隐藏地修改系统环境。
- **一切可替换。** Fetcher、安装器、存储、时钟、事件 sink 与诊断钩子都是 trait，测试与特殊
  宿主无需 fork 库。

## 特性

- **明确的 scope 边界** —— `Private` / `User` / `Machine`，统一布局：
  `<root>/<software_id>/<version>/`。
- **Manifest 驱动** —— TOML `Manifest`（或类型化 builder）解析为经过校验的 `InstallPlan`；
  未知字段与不支持的 schema 版本会被拒绝。
- **内置安装器矩阵** —— zip / tar.gz / tar.xz / 7z（可选 `sevenz` feature）/ AppImage、
  Windows MSI / EXE / portable、macOS PKG / DMG、Linux deb / rpm，以及宿主自定义的 `custom`
  安装器。
- **先校验、后执行** —— SHA-256 必填，可选的 size 与 minisign 校验先行；macOS pkg 可用
  `pkgutil` / `codesign` 校验。
- **安全升级** —— 每 root 单一活动版本、拒绝降级，支持 `SideBySide`、`VendorManaged` 与
  `InPlace`，以及围绕宿主提权流程挂起/恢复的提权升级。
- **崩溃恢复** —— journal v2 记录已完成的 artifact；可 resume、rollback 或 abandon 崩溃的
  Job，无需猜测。
- **持久状态** —— 回执、每 root 索引与可选 HMAC，以及跨进程 advisory root 锁。
- **可选下载缓存** —— `CachingFetcher` 按 SHA-256 复用下载，每次命中都重新校验（`cache` feature）。
- **可插拔来源解析** —— `Source` 在 fetch 前按注册顺序改写下载位置（`sources` feature）；
  `larder-sources` 提供内置 GitHub Releases 解析器。
- **Job 句柄** —— `Session::start` 返回 `JobHandle`，支持 per-job 取消并携带 install id。
- **归档 staging** —— zip、tar 与 7z 先解压到 `<install_root>/.larder-staging`，journal 记录该根，
  所有条目通过检查后才移入目标。
- **可选回滚** —— `auto_rollback` 删除失败安装仍能证明的文件；vendor 安装绝不自动回滚。
- **可本地化诊断** —— 警告与审批带稳定码（`Event.code`、`ApprovalRequest.summary_code`），
  英文文案作为 fallback。
- **可替换诊断** —— 结构化 `Logger` 与 `Observer`（默认 no-op），不绑定全局 subscriber；
  可选 `tracing` feature 会把它们转发到 `tracing`。

## Crate 结构

| Crate | 职责 |
|---|---|
| [`larder`](crates/larder/README.zh-CN.md) | 唯一对外 facade；re-export core、installers、platform。 |
| [`larder-core`](crates/larder-core/README.zh-CN.md) | 模型、引擎、状态机、trait、事件、错误；无 OS 依赖。 |
| [`larder-installers`](crates/larder-installers/README.zh-CN.md) | 内置安装器。 |
| [`larder-platform`](crates/larder-platform/README.zh-CN.md) | OS 适配：默认根、环境存储、进程运行器、提权执行器、已知文件夹、Restart Manager。 |
| [`larder-shaul`](crates/larder-shaul/README.zh-CN.md) | 基于 [shaul](https://crates.io/crates/shaul) 的可选下载 `Fetcher`。 |
| [`larder-sources`](crates/larder-sources/README.zh-CN.md) | 可选的内置 `Source` 实现（GitHub Releases）。 |
| [`larder-testkit`](crates/larder-testkit/README.zh-CN.md) | 测试 fakes：`FakeFetcher`、`RecordingSink`、`ScriptedApproval`、`RecordingInstaller`、`FixedConflictResolver`。 |
| [`larder-blocking`](crates/larder-blocking/README.zh-CN.md) | 基于独立 tokio runtime 的同步 facade。 |

每个 crate 都有中英两份 README（`crates/<name>/README.md`、
`crates/<name>/README.zh-CN.md`）。

## 环境要求

- Rust **1.95**，edition 2024
- 异步 API 需要 tokio runtime；同步宿主使用 `larder-blocking`
- Windows 10+、Linux 或 macOS

> [!NOTE]
> crate 尚未发布到 crates.io。使用 Git 或 path 依赖：

```toml
[dependencies]
larder = { git = "https://github.com/hushink/larder" }
larder-shaul = { git = "https://github.com/hushink/larder" } # 可选下载器
async-trait = "0.1" # 实现 ApprovalBroker / Installer 时需要
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

## 快速开始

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
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" } # 替换为真实摘要
installer = { kind = "archive.zip", strip_components = 1, install_to = "runtime" }
environment = { path = ["runtime/bin"], vars = { DEMO_HOME = "{install_root}/runtime" } }
```

### 2. 构建 Session 并安装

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
    println!("已安装: {:?}", outcome.installed);
    println!("回执: {:?}", outcome.receipt_id);
    Ok(())
}

// 第 1 步的 manifest（替换为真实摘要）。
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

`User` / `Machine` 安装需额外配置 `StdRootPolicy`、`StdRootLock` 与平台 `EnvironmentStore`；
vendor 安装器需要 `StdProcessRunner`（`StdProcessRunner::new(Duration::from_secs(30 * 60))`）。
缺少 installer kind 时 preflight 返回 `Error::UnsupportedInstaller`。

### 3. 卸载

```rust
let receipt_id = outcome.receipt_id.expect("已配置回执存储");
let uninstall = session.uninstall(&receipt_id).await?;

println!("已删除: {:?}", uninstall.deleted);
println!("已保留（被修改/共属）: {:?}", uninstall.kept);
println!("仍占用文件的进程: {:?}", uninstall.processes_using);
```

卸载只删除哈希仍匹配的文件；与其他活动回执共属的文件保留；被修改的文件交给
`ConflictResolver`（默认保留）。

## Larder 明确不做

> [!IMPORTANT]
> 这些是保证，不是默认值：
>
> - 不创建窗口、对话框或任何 UI（不依赖 Tauri、wry 或 GUI）。
> - 不静默提权，也不调用 `ShellExecuteEx(runas)`、`osascript` 或 `pkexec`——提权由宿主负责。
> - 不更新宿主应用自身的安装包。
> - `Private` 安装不调用系统包管理器。
> - 不用 `setx`，不静默修改持久环境。
> - 不删除无法证明由本次安装创建的目录。
> - 不终止进程、不重启系统——只报告，由宿主决定。

## 审批与提权

危险操作绝不会静默发生。默认 `RiskPolicy` 拒绝破坏性删除与脚本执行，并要求对提权、包管理器、
注册表写入和环境持久化进行审批。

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

Larder 绝不自行提权。它会检测特权动作、构造带 SHA-256 digest（可选 HMAC）的封闭
`ElevationPlan`、请求 broker，然后挂起：

```rust
use larder::{execute_elevation, InstallOutcome, StdElevationActionExecutor};

match session.install_with_elevation(plan).await? {
    InstallOutcome::Done(outcome) => println!("已安装: {:?}", outcome.installed),
    InstallOutcome::AwaitingElevation(handoff) => {
        // 将 `handoff.envelope()` 交给提权辅助进程。
        let executor = StdElevationActionExecutor;
        let result = execute_elevation(handoff.envelope(), None, &executor).await?;

        // 回到原进程：
        let outcome = session.resume_after_elevation(*handoff, result).await?;
        println!("已安装: {:?}", outcome.installed);
    }
}
```

Envelope 默认 10 分钟后过期，可用 `SessionBuilder::elevation_mac_key` 加 HMAC。Machine scope
的 vendor 卸载遵循相同的 `uninstall_with_elevation` / `resume_uninstall_after_elevation` 协议。

## 升级与崩溃恢复

```rust
use larder::UpgradeStrategy;

let outcome = session.upgrade(plan).await?; // SideBySide
let outcome = session
    .upgrade_with(plan, UpgradeStrategy::VendorManaged)
    .await?;
```

- 每个 root 仅一个活动版本；`install` 拒绝创建第二个活动版本。
- 默认拒绝降级，除非 `SessionBuilder::allow_downgrade(true)`。
- 旧版本退役失败时，新版本保持已安装，错误通过 `UpgradeOutcome::previous` 报告。
- 安装需要特权时，`upgrade_with_elevation` 挂起并返回 `UpgradeInstallHandoff`；执行 envelope 后
  调用 `resume_upgrade_after_elevation`。恢复时重新读取回执库，仅当旧版本仍然活动才退役。
- `upgrade_many` 接受一组 `UpgradeRequest` 并发升级并保持输入顺序；
  `upgrade_many_with_elevation` 只挂起需要特权的项。

崩溃或被取消的 Job 会留下 journal，下一次安装以 `Error::RecoveryRequired` 失败。调用方选择：

| API | 行为 |
| --- | --- |
| `Session::resume_recovery(plan, install_id)` | 只重新下载并安装未完成的 artifact，然后写回执。安装器必须可重入。 |
| `Session::rollback_recovery(install_id)` | 只删除 journal 记录且哈希仍匹配的文件；拒绝仍被活动回执拥有的根与系统级 vendor 安装。 |
| `Session::abandon_recovery(install_id)` | 只清 journal，不触碰文件。 |

## 诊断

诊断可替换，默认完全静默：

```rust
use larder::{LogRecord, Logger, Observation, Observer};

struct MyLogger;
impl Logger for MyLogger {
    fn log(&self, record: LogRecord<'_>) {
        // 转发到 tracing、log 或自己的收集器。
    }
}

struct MyObserver;
impl Observer for MyObserver {
    fn observe(&self, observation: Observation<'_>) {
        // Span：started / finished / failed，带 id、耗时与错误摘要。
    }
}

let session = Session::builder()
    // ...
    .logger(Arc::new(MyLogger))
    .observer(Arc::new(MyObserver))
    .build()?;
```

日志与观测带 software/install/artifact id，但绝不包含文件内容或密钥。库不会安装全局 logger 或
tracing subscriber。

## 扩展

- **自定义安装器** —— 注册 `kind()` 匹配的 `Installer`，或使用
  `installer = { kind = "custom", name = "my-installer", args = ["--silent"] }`。自定义安装
  按 `RiskKind::RunScript` 处理，被默认策略拒绝。
- **安装器工厂** —— 没有匹配的已注册安装器时，`SessionBuilder::installer_factory` 根据 spec
  构建安装器。
- **同步宿主** —— `larder_blocking::BlockingSession` 在独立 tokio runtime 上包装 session。
  不要在同一个线程的另一个 tokio runtime 内调用它。
- **事件与审批桥接到 UI** —— `crates/larder/examples/cli_bridge.rs` 是可运行的终端桥：
  `cargo run -p larder --example cli_bridge`。GUI 宿主只需把 sink 与 broker 换成自己的事件循环
  与对话框。

## 文档

- [使用指南与 API 说明](docs/usage.zh-CN.md)
- [Usage guide and API notes](docs/usage.md)
- [AGENTS.md](AGENTS.md) —— 冻结的设计契约

## 开发

```console
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo deny check
bash scripts/rust-license-files.sh check
```

仓库遵循严格 TDD；测试即规格。

发布只在 CI 中进行：[docs/releasing.md](docs/releasing.md) 说明了首次发布的 token、
信任发布与必需的合并策略。
