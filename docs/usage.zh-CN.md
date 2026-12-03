# Larder 使用指南

本文档说明 **0.1.0** 已实现的公开 API 与行为。冻结的设计契约见 [AGENTS.md](../AGENTS.md)；
若本文与代码不一致，以测试为准。

- [1. 生命周期](#1-生命周期)
- [2. Manifest 参考](#2-manifest-参考)
- [3. Scope 与布局](#3-scope-与布局)
- [4. 构建 Session](#4-构建-session)
- [5. 安装](#5-安装)
- [6. 审批与风险策略](#6-审批与风险策略)
- [7. 提权](#7-提权)
- [8. 升级](#8-升级)
- [9. 卸载](#9-卸载)
- [10. 环境持久化](#10-环境持久化)
- [11. 回执、索引、HMAC、恢复](#11-回执索引hmac恢复)
- [12. 自定义安装器](#12-自定义安装器)
- [13. 事件、进度、取消、调度](#13-事件进度取消调度)
- [14. 平台适配器](#14-平台适配器)
- [15. 同步 facade](#15-同步-facade)
- [16. 错误](#16-错误)
- [17. 使用 larder-testkit 测试](#17-使用-larder-testkit-测试)
- [18. 0.1.0 状态与限制](#18-010-状态与限制)

---

## 1. 生命周期

```text
Preflight -> Fetch -> Verify -> Stage -> AwaitApproval
  -> AwaitElevation（宿主执行）-> Install -> VerifyInstall
  -> Commit -> Receipt -> Cleanup
失败 -> 逆序补偿 / journal        取消 -> journal 与 staging 保留
```

所有副作用都在 trait 之后，宿主可替换。引擎发出带每 Job 单调 `seq` 的 `Event`，在危险工作前调用
`ApprovalBroker`，需要提权时挂起而不是自行提权。

## 2. Manifest 参考

```rust
let manifest = Manifest::from_toml(toml_str)?;                // schema_version = 1
let manifest = Manifest::from_signed_toml(bytes, sig, keys)?; // 先对原始字节验签，再解析
```

也可以不用 TOML，直接用类型化 builder：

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

Builder 只做结构与格式校验（schema 版本、semver、URL、SHA-256 形状、必填字段）；依赖/路径/
环境等计划级规则仍在 `InstallPlan::validate()` 中执行。

所有 manifest 结构均启用 `deny_unknown_fields`；`schema_version` 非 `1` 会被拒绝。

### 2.1 Software

| 字段 | 类型 | 说明 |
|---|---|---|
| `id` | string | 安全路径段；拒绝 `""`、`.`、`..`、分隔符、NUL。 |
| `name` | string | 展示名。 |
| `version` | semver | 解析为 `semver::Version`。 |
| `publisher` | string? | 信息字段。 |
| `default_scope` | `private` / `user` / `machine` | 决定 `InstallPlan::scope()`。 |
| `channel` | string? | 已解析，保留。 |
| `artifacts` | array | 见下。 |
| `user_data` | array | 卸载规则，见 §9.5。 |

### 2.2 Artifact

| 字段 | 类型 | 说明 |
|---|---|---|
| `id` | string | software 内唯一。 |
| `targets` | `["os-arch[-abi]"]` | 会规范化（`darwin-*` → `macos-*`）。用 `Manifest::plan_for(id, &[Target])` 选择；空列表表示平台无关。 |
| `optional` | bool | fetch/校验失败降级为警告并跳过该 artifact；安装阶段失败仍然致命。不可被依赖。 |
| `source` | `{ url, mirrors }` | fetch 时至少需要一个 URL。 |
| `verify` | `{ sha256, size?, minisign? }` | `sha256` 必填（64 位十六进制）。声明的 `size` 会在哈希校验前与实际文件比对。 |
| `installer` | tagged table | 见 §2.3。 |
| `depends_on` | `["artifact-id"]` | 决定安装顺序；拒绝环。 |
| `scope` | scope? | 仅 vendor 安装器可用（`windows.msi`、`windows.exe`、`macos.pkg`、`macos.dmg`、`linux.deb`、`linux.rpm`）。覆盖风险判定、安装上下文与 vendor 卸载描述符的 scope；安装根仍随 plan scope。归档/portable/appimage/custom 声明覆盖会被拒绝。 |
| `environment` | `{ path, vars }` | 进程级注入；`{install_root}` 会展开。 |
| `expose` | `[{ command, path }]` | 生成 `<install_root>/bin` shim 并加入 PATH（§5.3）。 |
| `requires_system` | `["name"]` | 信息性：发出 `Phase::Warning` 事件并进入审批摘要。不阻断；本库不安装系统组件。 |

### 2.3 安装器 kind

| `kind` | 选项 | 平台 | 卸载模型 |
|---|---|---|---|
| `archive.zip` | `strip_components`、`install_to` | 全部 | 回执哈希 |
| `archive.tar.gz` | `strip_components`、`install_to` | 全部 | 回执哈希 |
| `archive.tar.xz` | `strip_components`、`install_to` | 全部 | 回执哈希 |
| `archive.7z` | `strip_components`、`install_to` | 全部（`sevenz` feature） | 回执哈希 |
| `appimage` | `install_to` | Linux | 回执哈希 |
| `windows.msi` | `product_code`（必填）、`args` | Windows | `msiexec /x` vendor 描述符 |
| `windows.exe` | `template`（`nsis`/`inno`）、`args` | Windows | 回执哈希 |
| `windows.portable` | `file_name`（必填）、`install_to` | Windows | 回执哈希 |
| `macos.pkg` | `target`、`args` | macOS | 仅提权安装 |
| `macos.dmg` | `install_to` | macOS | 回执哈希 |
| `linux.deb` | `install_to`、`package` | Linux | Machine：`dpkg -r`；Private/User：回执哈希 |
| `linux.rpm` | `package`（Machine 必填） | Linux | 仅 Machine：`rpm -e` |
| `custom` | `name`、`args` | 全部 | 回执哈希 |

`linux.deb` 的 Machine scope 与 `linux.rpm` 必须声明 `package`；`linux.rpm` 仅支持 Machine。

`archive.7z` 需要启用 `larder` 或 `larder-installers` 的 `sevenz` feature，并向 session 注册
`Archive7zInstaller`；未注册时作业以 `Error::UnsupportedInstaller` 失败。符号链接条目一律拒绝，
路径/大小/压缩比限制与其他归档安装器一致。

### 2.4 签名

```toml
verify = { sha256 = "…", minisign = "<detached signature text>" }
```

信任密钥由调用方提供（`SessionBuilder::trusted_artifact_key`）；manifest 或 artifact 永远不能提供
信任材料。校验发生在任何安装器运行之前。

## 3. Scope 与布局

| Scope | 根目录 | 默认值 |
|---|---|---|
| `Private` | 调用方提供的 `private_root` | 无（必填） |
| `User` | `RootPolicy::root_for(User)` | 平台数据目录 + `larder` |
| `Machine` | `RootPolicy::root_for(Machine)` | 平台系统数据目录 |

所有 scope 的统一布局：

```text
<base_root>/<software_id>/<version>/
  state.json            # 布局标记：install id、版本、scope、base root
```

`StdRootPolicy` 默认值：

- Windows：`%LOCALAPPDATA%\Larder` / `%ProgramData%\Larder`
- Linux：`$XDG_DATA_HOME/larder`（或 `~/.local/share/larder`）/ `/opt/larder`
- macOS：`~/Library/Application Support/Larder` / `/Library/Application Support/Larder`

`InstallPlan::with_scope` 允许宿主在运行时选择 scope（例如"为所有用户安装"复选框）。计划会在
安装时重新校验，因此 `Private` 仍要求 private root。

## 4. 构建 Session

| Builder 方法 | 何时需要 | 用途 |
|---|---|---|
| `fetcher(Arc<dyn Fetcher>)` | 安装 | 下载 artifact（`larder-shaul`、用于 `file://` 的 `LocalFetcher`（需 `allow_insecure_transport`）、自定义，或启用 `cache` feature 后的 `CachingFetcher`）。 |
| `work_dir(path)` | 安装 | staging 目录。 |
| `installer(Arc<dyn Installer>)` | 安装 | 注册 kind；manifest 用到的 kind 都要注册。 |
| `installer_factory(Arc<dyn InstallerFactory>)` | 可选 | 无匹配已注册安装器时兜底。 |
| `auto_rollback(bool)` | 可选 | 安装阶段失败时回滚本次已装文件（默认关闭）。 |
| `receipt_store(Arc<dyn ReceiptStore>)` | 回执、卸载、升级守卫 | 默认 `JsonReceiptStore`。 |
| `root_policy(Arc<dyn RootPolicy>)` | User/Machine | `StdRootPolicy`。 |
| `root_lock(Arc<dyn RootLock>)` | 可选 | `StdRootLock` 提供跨进程 advisory 锁。 |
| `event_sink(Arc<dyn EventSink>)` | 可选 | 接收阶段/进度事件。 |
| `approval_broker(Arc<dyn ApprovalBroker>)` | 风险操作 | 全有或全无的审批桥。 |
| `conflict_resolver(Arc<dyn ConflictResolver>)` | 可选 | 卸载时逐文件 Keep/Delete。 |
| `risk_policy(RiskPolicy)` | 可选 | 默认策略见 §6。 |
| `cancel_token(CancellationToken)` | 可选 | 协作式取消。 |
| `clock(Arc<dyn Clock>)` | 可选 | 可测试时间。 |
| `max_concurrency(usize)` | 可选 | 全局并发上限，默认 `min(4, cores)`。 |
| `elevation_ttl(Duration)` | 可选 | envelope 有效期，默认 10 分钟。 |
| `elevation_mac_key(key)` | 可选 | 为 envelope 加 HMAC（需 `hmac` feature）。 |
| `trusted_artifact_key(minisign key)` | 可选 | artifact 签名信任密钥。 |
| `environment_store(Arc<dyn EnvironmentStore>)` | 持久化/回退 | `default_environment_store()`。 |
| `known_folders(Arc<dyn KnownFolders>)` | user_data | `StdKnownFolders` 解析 `{appdata}`、`{local_appdata}`、`{home}`。 |
| `user_data_broker(Arc<dyn UserDataBroker>)` | user_data `ask` | 逐路径 Keep/Delete。 |
| `process_inspector(Arc<dyn ProcessInspector>)` | 可选 | 查询占用文件的进程（Windows 用 `RestartManagerInspector`）。 |
| `allow_downgrade(bool)` | 可选 | 允许 `upgrade` 安装旧版本。 |
| `codesign_policy(CodesignPolicy)` | 可选 | 安装器签名校验：`Enforce` / `Warn`（默认）/ `Skip`。 |
| `strip_quarantine(bool)` | 可选 | 剥除 `macos.dmg` 安装产物的 `com.apple.quarantine`（默认保留）。 |

`install` 需要 `fetcher` 与 `work_dir`；缺少组件返回 `Error::Configuration`。

### 4.1 下载缓存（`cache` feature）

`CachingFetcher` 为任意 fetcher 增加内容寻址缓存：

```rust
let cached = Arc::new(CachingFetcher::new(inner_fetcher, cache_dir));
let session = Session::builder()
    .fetcher(cached)
    .work_dir(work_dir)
    .build()?;
```

- 键为 `verify.sha256`；每次命中都重新校验 hash 与声明的 size。
- 只有 hash 与 size 都匹配的数据才会写入缓存；缓存写入失败回退到内层 fetcher，绝不让作业失败。
- 非法 hash 完全绕过缓存；未经验证的输入不会变成缓存路径。
- 命中时通过 `ProgressSink` 报告最终大小。
- 缓存目录由宿主提供，库不自动清理。

### 4.2 来源解析（`sources` feature）

`Source` 实现可以在 fetch 之前替换 artifact 的下载位置：

```rust
let session = Session::builder()
    .fetcher(fetcher)
    .source(Arc::new(MySource))
    .work_dir(work_dir)
    .build()?;
```

- 按注册顺序尝试；首个 `Some(SourceSpec)` 生效。
- 所有 source 都返回 `None` 时，原样使用 manifest 的 `source`。
- 解析结果必须至少包含一个 URL，并重新经过与 manifest 相同的传输策略
  （默认 HTTPS，除非 `allow_insecure_transport(true)`）。
- source 错误按 fetch 失败处理：必需 artifact 使作业失败，`optional` artifact 降级为警告。
- `SourceCtx` 提供所属 software 与正在解析的 artifact。

#### GitHub Releases

`larder-sources` 提供内置实现：

```rust
use larder_sources::GitHubReleaseSource;

let github = GitHubReleaseSource::new("owner", "repo", "demo-{version}.zip")?;
let session = Session::builder()
    .fetcher(fetcher)
    .source(Arc::new(github))
    .work_dir(work_dir)
    .build()?;
```

- tag 默认 `v{version}`；可用 `tag_template` 修改。
- tag 与 asset 模板支持 `{version}`、`{software}`、`{artifact}`。
- release 不存在时返回 `None`，由下一个 source 或 manifest source 决定；release 存在但缺少
  预期 asset 时返回 `Error::Source`。
- 公开仓库无需 token；`HttpGitHubApi::new().token(...)` 用于认证元数据请求，资源仍从公开的
  `browser_download_url` 下载。
- `GitHubReleaseSource::with_api` 可注入自定义 `GitHubReleaseApi`，用于代理、GitHub Enterprise
  或测试。

## 5. 安装

```rust
let plan = manifest.plan("demo-app")?.private_root(root);
let outcome = session.install(plan).await?;
```

安装前可显式排除 artifact：

```rust
let plan = manifest
    .plan("demo-app")?
    .private_root(root)
    .skip_artifacts(&["docs"])?;
```

`skip_artifacts` 与 `optional` 正交：调用方决定装什么，`optional` 只决定 fetch/校验失败是否致命。
未知 id 与「依赖被跳过」都会被拒绝。被跳过的 `optional` artifact 不安装、不进回执、不留 vendor
卸载描述符。

`Outcome` 包含：

- `installed: Vec<String>` — 按安装顺序的 artifact id。
- `receipt_id: Option<String>` — 未配置回执存储时为 `None`。
- `environment: EnvironmentPlan` — 合并后的 `environment` 声明。
- `warnings: Vec<String>` — 非致命警告，包括 codesign 警告。
- `paths: InstalledPaths` — `install_root` 与安装器报告的绝对文件路径。

安装前/中的强制规则：

1. `plan.validate()` — id、scope、artifact 依赖环、安全的 `install_to`/`file_name`、sha256 形状、
   Machine 包名、环境冲突。
2. 孤儿 journal 会以 `Error::RecoveryRequired` 阻断安装。
3. 每个 `(software_id, base_root)` 仅一个活动版本；`install` 拒绝第二个
   （`Error::AlreadyInstalled`）——应使用 `upgrade`。
4. Fetch → 声明的 size（可选）→ SHA-256（必填）→ 可选 minisign → 审批 → 提权检测 → 安装。
   `Error::SizeMismatch` 拒绝被截断或填充的 artifact；`optional` artifact 会降级为警告。
5. 回执与 `state.json` 原子写入；journal 最后清除。

`install_many(plans)` 并发执行，受全局并发上限、每 root 互斥、同软件串行约束；结果保持输入顺序。
panic 会以 `Error::Internal` 报告，不影响其他任务。

### 5.1 签名校验（macOS）

当 `codesign_policy != Skip` 时，`Installer::verify` 会在**安装前**对每个已暂存 artifact 运行：

- `macos.pkg` 执行 `pkgutil --check-signature <staged pkg>`。
- `macos.dmg` 以只读方式挂载镜像，执行
  `codesign --verify --deep --strict <mounted .app>`，返回前必定 detach。
- 其他安装器返回 `SignatureStatus::NotApplicable`。

`CodesignPolicy` 决定 `Invalid` / `Unavailable` 的处理：

| 策略 | Invalid / Unavailable |
|---|---|
| `Enforce` | 在任何安装副作用前返回 `Error::Signature`。 |
| `Warn`（默认） | 继续安装，消息追加到 `Outcome.warnings`。 |
| `Skip` | 完全不校验。 |

警告会跨提权挂起保留，并在恢复后的 outcome 中返回。

### 5.2 Quarantine（macOS）

默认保留 quarantine 属性。`SessionBuilder::strip_quarantine(true)` 会在复制完成后，用
`xattr -dr com.apple.quarantine <destination>` 剥除 `macos.dmg` 安装产物的
`com.apple.quarantine`。该属性变更需要 `RiskKind::SecurityAttributeChange` 审批（默认
`RequireApproval`），审批在**安装前**请求：拒绝时零副作用。`macos.pkg` 没有文件回执，不做剥除。

### 5.3 暴露命令（shims）

每个 artifact 可声明 `expose = [{ command, path }]`。安装成功后，larder 写入
`<install_root>/bin/<command>`（Windows 为 `<command>.cmd`），内容执行
`<install_root>/<path>`；Unix 上设置可执行位，记入回执，并把 `<install_root>/bin` 加入
`Outcome.environment.path`（如需跨重启保留，调用 `persist_environment`）。命令名仅允许
`A-Z`、`a-z`、`0-9`、`-`、`_`、`.`；重复命令会被拒绝；路径不得逃逸安装根。卸载仅在哈希仍
匹配时删除 shim。

## 6. 审批与风险策略

```rust
let policy = RiskPolicy::default()
    .with(RiskKind::DestructiveDelete, RiskLevel::RequireApproval)
    .with(RiskKind::RunScript, RiskLevel::Allow);
```

默认级别：

| 级别 | 类别 |
|---|---|
| `Deny` | `RunScript`、`TerminateProcess`、`OverwriteExternal`、`DestructiveDelete` |
| `RequireApproval` | `Elevation`、`PersistEnvironment`、`ServiceOrAutostart`、`SystemPackageManager`、`Downgrade`、`SystemRegistryWrite` |

`RequireApproval` 需要 `ApprovalBroker`，否则任务以 `Error::MissingApprovalBroker` 失败。`Reject`
会产生 `Error::ApprovalDenied`，且在获批工作开始前**零副作用**。

## 7. 提权

### 7.1 安装

```rust
match session.install_with_elevation(plan).await? {
    InstallOutcome::Done(outcome) => { /* 无需特权动作 */ }
    InstallOutcome::AwaitingElevation(handoff) => {
        // handoff.envelope() 可序列化：交给提权进程。
        // 在那里执行 execute_elevation(handoff.envelope(), mac_key, &executor).await?
        // 回到原进程：
        let outcome = session.resume_after_elevation(*handoff, result).await?;
    }
}
```

- `Installer::elevation_actions` 声明特权动作；`macos.pkg` 用它执行系统 `installer` 程序。
  `install` 会拒绝这类计划（`Error::Elevation`），应使用 `install_with_elevation`。
- envelope 包含封闭动作列表、digest、nonce 和过期时间。`execute_elevation` 在执行前重新校验
  digest、过期时间、可选 HMAC、绝对路径和程序 SHA-256；提权进程只执行声明的动作。
- `resume_after_elevation` 校验执行动作数一致后，在相同 scheduler/root 锁下继续 Job。已由提权
  进程执行的安装器不会再次运行。

### 7.2 卸载

Machine scope 的 vendor 安装（MSI/deb/rpm）需要提权：

```rust
match session.uninstall_with_elevation(&receipt_id).await? {
    ElevationUninstallOutcome::Done(outcome) => { /* 已完成 */ }
    ElevationUninstallOutcome::AwaitingElevation(handoff) => {
        let result = execute_elevation(handoff.envelope(), None, &executor).await?;
        let outcome = session.resume_uninstall_after_elevation(*handoff, result).await?;
    }
}
```

envelope 执行 `msiexec /x`、`dpkg -r` 或 `rpm -e`；文件清理、环境回退、user_data 规则与回执退役
在 `resume` 之后完成。`Session::uninstall`（非提权）会以 `Error::Elevation` 拒绝 Machine vendor
卸载。提权审批（`RiskKind::Elevation`）发生在返回 handoff 之前。

## 8. 升级

```rust
let outcome = session.upgrade(plan).await?;                          // SideBySide
let outcome = session.upgrade_with(plan, UpgradeStrategy::VendorManaged).await?;
```

- `SideBySide`：新版本装进自己的目录，然后按常规安全规则卸载旧版本。
- `VendorManaged`：安装新版本、退役旧回执、把旧文件留给 vendor（例如 MSI major upgrade）。
- `InPlace`：装入旧版本当前的活动目录（路径稳定），新回执记录新版本号；旧回执退役但不整体
  删除文件，随后仅删除“仍等于旧哈希且未被新回执记录”的旧文件。不自动备份：安装失败时旧回执
  保留，但文件可能被部分覆盖。必须存在活动版本；没有时等同普通安装。
- 降级：`new < old` 返回 `Error::DowngradeDenied`，除非 `SessionBuilder::allow_downgrade(true)`。
- 没有活动版本 → 等同普通安装（`previous = None`）。
- 同一 root 有多个活动版本 → `Error::Unsupported`，需调用方先清理。
- 旧版本退役失败会记录在 `PreviousVersion { removed: false, error: Some(..) }`，新版本保持已安装。
  `PreviousVersion::processes_using` 报告占用旧文件的进程。
- 提权升级：安装需要特权时，`upgrade_with_elevation(plan, strategy)` 返回
  `UpgradeElevationOutcome::AwaitingElevation(UpgradeInstallHandoff)`。调用方用
  `Engine::execute_elevation` 执行 envelope 后调用
  `resume_upgrade_after_elevation(handoff, result)`。handoff 只保存旧回执 id 与版本号，不保存
  完整回执；恢复时重新读取回执库，仅当旧版本仍然活动才退役。若已不活动，升级仍然完成，并通过
  `PreviousVersion { removed: false, error: Some(..) }` 告知原因。作业被取消时恢复返回
  `Error::Cancelled`。

```rust
match session.upgrade_with_elevation(plan, UpgradeStrategy::SideBySide).await? {
    UpgradeElevationOutcome::Done(done) => { /* 旧版本已退役 */ }
    UpgradeElevationOutcome::AwaitingElevation(handoff) => {
        let envelope = handoff.envelope().clone();
        // 宿主以管理员身份重启自身，并用 execute_elevation(&envelope, executor) 执行。
        let result = /* 提权进程返回的 ElevationResult */;
        let done = session.resume_upgrade_after_elevation(*handoff, result).await?;
    }
}
```

- 批量升级：`upgrade_many` 接受 `UpgradeRequest`（plan + 策略），并发执行并保持输入顺序；
  单个失败不会取消其他项。`upgrade_many_with_elevation` 只挂起需要特权的项，随后逐项调用
  `resume_upgrade_after_elevation`。仍由本会话拥有（运行中或挂在 handoff 中）的作业，其
  journal 不会被同批其他作业误判为孤儿。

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

## 9. 卸载

```rust
let outcome = session.uninstall(&receipt_id).await?;
```

1. 校验回执路径；逃逸路径在任何删除前中止。
2. Machine scope 的 vendor 卸载需 `uninstall_with_elevation`（见 §7.2）。
3. `on_uninstall = delete` 的 user data 在任何操作前审批。
4. 执行 vendor 卸载器（安装逆序），除非提权 envelope 已执行。
5. 仅当 SHA-256 仍匹配时删除文件。
6. 与其他**活动**回执共属（同路径 + 同哈希）的文件保留。
7. 被修改的文件交给 `ConflictResolver`；默认保留。
8. 仅当目录为空且由本回执记录时才删除。
9. 仅当本安装拥有 `state.json` 与布局目录时才删除它们。
10. 持久环境值仅当仍等于本安装写入值时回退。
11. 执行 user_data 规则（§9.5）；随后回执退役（`removed.json`），从 root 索引移除但保留可读。

`UninstallOutcome` 报告 `deleted`、`kept`、`missing`、`removed_directories`、
`install_root_removed`、环境回退/冲突、user_data 结果，以及 `processes_using`（来自注入的
`ProcessInspector`；未注入时为空，`Unsupported` 的 inspector 被忽略）。

### 9.5 User data

```toml
[[software.user_data]]
path = "{appdata}/DemoApp"
on_uninstall = "keep"   # keep | ask | delete
```

- `keep` — 始终保留。
- `ask` — `UserDataBroker::decide_with(&UserDataCtx { software_id, install_id, path })`
  （无 broker 时默认保留）。默认 `decide_with` 转发到 `decide(path)`，简单 broker 只需实现
  `decide`。
- `delete` — 需要 `RiskKind::DestructiveDelete` 审批（默认 `Deny`）。
- 路径必须绝对、不含 `..`、不包含安装根。
- 删除使用 `symlink_metadata`：符号链接只删除链接本身，绝不触碰目标。

## 10. 环境持久化

进程级环境通过 `Outcome.environment` 返回；larder 不会静默应用。持久化是显式操作：

```rust
let persisted = session.persist_environment(&receipt_id).await?;
```

- 0.1.0 仅支持 `User` scope。
- 需要 `RiskKind::PersistEnvironment` 审批（默认 `RequireApproval`）。
- 写入每个变量以及 sidecar `<receipt>/environment.json`（记录原值）。
- `PATH` 条目追加且去重；若不存在持久 `PATH`，以当前进程 `PATH` 为基线。
- 卸载仅回退仍等于写入值的变量；否则报告冲突。
- 平台存储：Windows `HKCU\Environment`（保留 `REG_EXPAND_SZ`，广播 `WM_SETTINGCHANGE`）；
  Linux `environment.d/larder.conf`；macOS `~/Library/LaunchAgents/com.larder.environment.plist`。

## 11. 回执、索引、HMAC、恢复

```text
<receipt_dir>/<install_id>/receipt.json
<receipt_dir>/<install_id>/receipt.mac      # 可选 HMAC
<receipt_dir>/<install_id>/removed.json     # 退役标记
<receipt_dir>/<install_id>/environment.json # 持久环境原值
<receipt_dir>/index/<sha256(base_root)>/index.json
```

- 所有写入均为原子操作（temp + fsync + rename）。
- `ReceiptStore::list()` 返回活动回执；`active_for_root(base_root)` 使用索引。
- 索引缺失/损坏 → 隔离并扫描重建；退役回执从索引移除但仍可读取。
- `JsonReceiptStore::with_hmac_key(key)` 对回执原始字节写 HMAC-SHA256。MAC 缺失或不匹配会隔离
  回执并返回 `Error::ReceiptCorrupt`；未配置密钥的读取方忽略 MAC。未启用 `hmac` feature 的
  构建遇到带 `receipt.mac` 的回执会以 `Error::Receipt` 拒绝，而不是信任它。
- 损坏回执被隔离（`.json.corrupt*`），绝不删除。
- 安装会写 journal；崩溃留下孤儿 journal。下一次安装以
  `Error::RecoveryRequired { install_ids }` 失败、发出 `Phase::RecoveryRequired`，由调用方选择
  `resume_recovery`、`rollback_recovery` 或 `abandon_recovery`——larder 绝不自动删除。
- 跨进程 root 锁（`StdRootLock`、`std::fs` 文件锁）默认等待 30 秒，超时返回 `Error::Locked`。

## 12. 自定义安装器

使用 `SessionBuilder::installer` 注册实现：

```rust
#[async_trait]
impl Installer for MyInstaller {
    fn kind(&self) -> &'static str { "custom" } // 或替换任意内置 kind
    async fn install(&self, ctx: &InstallCtx<'_>) -> larder::Result<InstalledArtifact> { /* ... */ }
    async fn uninstall(&self, ctx: &UninstallCtx<'_>) -> larder::Result<()> { Ok(()) }
    fn uninstall_elevation_actions(&self, ctx: &UninstallCtx<'_>) -> larder::Result<Option<ElevationPlan>> { Ok(None) }
}
```

- `InstallCtx` 提供 software、artifact（含 `InstallerSpec::Custom`）、fetched 路径、安装根、
  staging 根与 scope。只能写入 `ctx.install_root` 之下；staging 写入 `ctx.staging_root`。
  `InstallCtx` 为 `#[non_exhaustive]`，引擎之外用 `InstallCtx::new` 构造。
- `InstalledArtifact.files` 会成为回执条目（带哈希，用于后续安全删除）。
- `InstalledArtifact.directories` 用于空目录清理。
- `kind = "custom"` 的 artifact 按 `RunScript` 风险处理（默认拒绝）。按 `spec.name`/`spec.args`
  分派。
- 没有已注册安装器匹配 spec 的 kind 时，使用 `InstallerFactory::from_spec`。
- 自定义安装没有 vendor 卸载描述符；卸载走文件回执。

## 13. 事件、进度、取消、调度

- `EventSink::emit` 同步且不得阻塞。事件携带 `seq`（每 Job 单调）、时间、`phase`、
  `severity`（`Info` / `Warning` / `Error`）、`install_id`、software id、artifact id、
  可选 `message` 与可选进度。
- 失败的 Job 在返回错误前发出 `Phase::Failed`；取消发出 `Phase::Cancelled`，不会发
  `Phase::Failed`。
- 阶段遵循文档化流程：`Preflight`、`Fetching`、`Verifying`、`Staging`、`AwaitingApproval`、
  `AwaitingElevation`、`Installing`、`VerifyInstall`、`Committing`、`Cleanup`、`Done`；
  卸载发出 `Uninstalling`、`Cleanup`、`Done`。`Warning`、`Failed`、`Cancelled`、
  `RecoveryRequired` 为带外阶段。
- `Session::start(plan)` 返回 `JobHandle`，其 `id()` 即 install id。调用
  `JobHandle::cancel()` 只停止该作业；会话级取消仍会停止所有作业。丢弃句柄不会取消作业。
  `start` 必须在 tokio runtime 内调用。
- codesign 等非致命问题以 `Phase::Warning` + `EventSeverity::Warning` + message 形式发出。
  警告事件带稳定 `code`（`requires_system`、`signature_warning`、`optional_skipped`）；
  `message` 为英文 fallback。
- `ApprovalRequest.summary_code` 标识审批类别（`install`、`uninstall`、
  `persist_environment`、`rollback_recovery`、`user_data_delete`）；`summary` 为英文
  fallback。风险项已由 `RiskKind` 结构化。
- 现成适配器：`ChannelSink`（tokio mpsc）、`BlockingChannelSink`（std mpsc）、`CallbackSink`。
  UI 线程消费接收端；引擎从不等待 UI。
- 启用 `tracing` feature 时，若宿主未显式配置，Session 会默认注入 `TracingLogger` 与
  `TracingObserver`，把记录转发到 `tracing`，但仍不安装全局 subscriber。
- `Logger` 与 `Observer` 是可替换的诊断 seam（`SessionBuilder::logger` / `observer`），
  默认 no-op。日志记录带 level、target、message 与 software/install/artifact id；
  观测是 span（`started`/`finished`/`failed`），带耗时与错误摘要。两者都不包含文件内容
  或密钥。宿主可转发到 `tracing`、`log`、metrics 或 OpenTelemetry，库不绑定全局
  subscriber。
- `ApprovalRequest` 带进程内唯一 `id` 与 `install_id`，便于并发 Job 与 UI 状态关联。
  `ApprovalBroker` 是拦截点；`UserDataBroker` 处理逐路径用户数据决策，`ConflictResolver`
  处理卸载时的逐文件冲突。
- Fetch 进度会合并节流（100 ms 或 1%）。
- 通过 `CancellationToken` 取消：每步前、下载中、等待审批/提权时检查。子进程先温和终止，宽限期
  后由平台运行器杀进程树。
- `max_concurrency` 默认 `min(4, cores)`；同软件串行、同 root 串行、跨进程 root 使用 advisory 锁。
- 完整终端桥示例见 `crates/larder/examples/cli_bridge.rs`（事件 + 审批 + builder）；GUI 宿主
  只需把控制台 sink/broker 换成自己的事件循环与对话框。

## 14. 平台适配器

| 项目 | 用途 |
|---|---|
| `StdRootPolicy` | 平台默认 User/Machine 根。 |
| `StdRootLock::new()` | `<root>/.larder.lock` 处的 30 秒 advisory 锁。 |
| `StdProcessRunner::new(timeout)` | 子进程执行、超时与有界输出捕获（`with_output_limit`，每流默认 64 KiB）。 |
| `StdElevationActionExecutor` | 执行 envelope 动作（在提权进程中运行）。 |
| `StdKnownFolders` | user_data 的 `{appdata}`、`{local_appdata}`、`{home}`。 |
| `default_environment_store()` | 平台环境持久化存储。 |
| `RestartManagerInspector` | Windows Restart Manager 查询（实现 `ProcessInspector`）。 |
| `WindowsEnvironmentStore::with_key_path` | 便于测试的注册表存储。 |
| `EnvironmentDStore::with_config_dir` | 便于测试的 Linux 存储。 |
| `LaunchAgentStore` | macOS LaunchAgent 环境存储。 |

## 15. 同步 facade

`BlockingSession` 持有 current-thread tokio runtime，与异步 API 保持对称：`install`、
`install_many`、`install_many_with_elevation`、`install_with_elevation`、`resume_after_elevation`、
`upgrade`、`upgrade_with`、`upgrade_with_elevation`、`resume_upgrade_after_elevation`、
`upgrade_many`、`upgrade_many_with_elevation`、
`persist_environment`、`uninstall`、`uninstall_with_elevation`、
`resume_uninstall_after_elevation`、`resume_recovery`、`rollback_recovery`、`abandon_recovery`。
不要在同一个线程的另一个 tokio runtime 内调用它。

## 16. 错误

`Error` 为 `#[non_exhaustive]`，包含 plan/manifest、source、fetch、verify、approval、elevation、
installer、receipt、conflict、unsupported、IO、cancelled、lock、recovery、environment 等变体。
`Display` 为英文；保留 `source()` 链。公开 API 不 panic。

每个变体都有稳定 `code()`（如 `"cancelled"`、`"verify_mismatch"`、`"approval_denied"`），
用于本地化与指标；已发布变体的 code 不会改变。

manifest 解析失败以 `Error::Manifest(ManifestError)` 呈现。TOML 错误保留在 `source()` 链中，
因此升级 TOML crate 不构成公共 API 变更。

来源默认必须使用 HTTPS。HTTP 与其他 scheme 会在任何 fetch 之前以 `Error::Source` 拒绝，
除非宿主用 `SessionBuilder::allow_insecure_transport(true)` 显式开启。既无 url 也无 mirror 的
artifact 会在 `plan.validate()` 中失败。

## 17. 使用 larder-testkit 测试

`larder-testkit` 提供 `FakeFetcher`、`RecordingSink`、`ScriptedApproval`、`RecordingInstaller`、
`FixedConflictResolver`。本仓库测试对文件系统使用真实临时目录，只在文档化的 seam 上使用 fake。

## 18. 0.1.0 状态与限制

Cargo feature：`hmac`（回执 + 提权 envelope MAC）与 `shims`（`expose` → `<install_root>/bin`）
默认开启。`tracing` 为可选 feature，默认关闭；开启时若宿主未提供自己的 `Logger` / `Observer`，
Session 会把诊断记录转发到 `tracing`。`--no-default-features` 时：`with_hmac_key` / `with_mac` 从 API 消失；带
`receipt.mac` 的回执与带 MAC 的 envelope 一律拒绝而非信任；任何非空 `expose` 使
`plan.validate()` 返回 `Error::Unsupported`。

### 崩溃恢复

崩溃或被取消的安装会留下 journal；下一次安装以 `Error::RecoveryRequired` 失败。调用方选择：

| API | 行为 |
| --- | --- |
| `Session::resume_recovery(plan, install_id)` | 只重新下载并安装 journal 尚未记录的 artifact，然后写回执。plan 的软件、版本与 base root 必须与 journal 一致。剩余 artifact 需要提权时返回 `AwaitingElevation`；安装器必须可重入。 |
| `Session::rollback_recovery(install_id)` | 只删除 journal 记录且 SHA-256 仍匹配的文件，删除空目录，install root 为空时一并删除。拒绝仍被活动 receipt 拥有的根，以及系统级 vendor 安装（MSI、PKG、Machine deb/rpm，需手动卸载）。走 `DestructiveDelete` 风险策略。 |
| `Session::abandon_recovery(install_id)` | 只清 journal，不触碰已安装文件。 |

Journal schema v2 记录 install/base root、阶段（`started`、`installing`、`committing`）以及每个已完成
artifact 的文件/目录与当时的哈希。v1 journal 加载后这些字段为空，只支持 abandon。

已实现：manifest/签名、plan、scope/布局、§2.3 的安装器、审批、提权安装/卸载、回执/索引/HMAC、
环境持久化/回退、user_data 规则、升级（SideBySide/VendorManaged/InPlace，含挂起/恢复的提权升级）、
调度/锁/取消、journal v2 崩溃恢复（resume/rollback/abandon）、占用进程查询、optional artifact +
`skip_artifacts`、信息性 `requires_system`、vendor artifact 级 `scope`、
`hmac`/`shims`/`cache`/`sources`/`sevenz`/`tracing` feature 门控、
staging（`<install_root>/.larder-staging`，记录在 journal 中）与可选的自动回滚。

尚未实现（保留或拒绝）：

- `macos.pkg` 的 quarantine 剥除（没有文件回执可供定位）。
- 按设计不做：`scripts`（v1 排除）与 `koanf`（配置分层会改变签名的 manifest 原始字节；
  请在调用库之前完成配置合成）。
- 持久环境仅支持 User scope。
- vendor 卸载描述符仅覆盖 MSI 与 Machine deb/rpm。
- 自动回滚是显式选项（`SessionBuilder::auto_rollback`），默认关闭；开启后安装阶段失败会删除
  journal 仍能证明的文件并清除 journal。可能拥有系统状态的 vendor 安装绝不自动回滚；任何
  无法删除的文件都会保留 journal 以便手动恢复。
