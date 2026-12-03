# AGENTS.md

本文件是本仓库对 AI agent 与人类贡献者的**权威设计契约**。实现必须与本文一致；若实现与本文冲突，先停下来说明冲突，不要擅自改设计、改测试或放宽断言。

## 1. 项目定位

Larder 是一个跨平台（Windows / Linux / macOS）、无 UI 的 Rust 安装/卸载库，用于在 CLI 或 GUI 宿主应用中安装与卸载 GUI 软件和运行时。

- 库只提供能力：下载或使用本地包、校验、环境检测、执行多种安装器、写环境变量、回报进度、在提权与危险操作前暂停等待调用方决定。
- 宿主（Tauri / egui / Slint / CLI）传入 manifest/plan、回调与策略，并把库事件转成自己的 UI 事件。
- 库是纯 rlib 集合，不产生可执行文件。
- 库是异步优先（tokio）；`larder-blocking` 提供同步门面。

### 明确不做

- 不更新宿主应用自身安装包。
- 不创建窗口、不弹对话框、不依赖 Tauri、wry 或任何 GUI。
- 不在 Private 安装时调用系统包管理器。
- 不静默提权、不静默改系统环境。
- 不用 `setx` 改 PATH。
- 不删除无法证明属于本次安装的目录。
- v1 不做：快捷方式/服务内建动作、共享组件模型、跨 Software 依赖解析、GitLab/S3 源、脚本安装器（默认禁用）。GitHub Releases 由可选 `larder-sources` crate 提供。
- 不做 `koanf` 配置分层：manifest 签名覆盖原始字节，合并分层配置会改变字节并破坏验签；宿主应在调用库之前完成配置合成。

## 2. 仓库与命令

- workspace，edition 2024，MSRV 1.95，Apache-2.0，起始版本 0.1.0。
- crate 布局：

| Crate | 职责 | unsafe |
|---|---|---|
| `larder` | 唯一对外 facade，re-export + 默认 feature | forbid |
| `larder-core` | 模型、引擎、状态机、trait、事件、错误；无 OS 依赖 | forbid |
| `larder-installers` | 内置安装器（archive/msi/exe/pkg/dmg/deb/rpm/appimage） | forbid |
| `larder-platform` | OS 适配：注册表、launchd/environment.d、进程树、Restart Manager、锁、提权执行器 | 仅此 crate 允许，`deny(unsafe_op_in_unsafe_fn)` |
| `larder-shaul` | 基于 shaul 的下载 `Fetcher`；独立可选 crate，不被门面默认依赖 | forbid |
| `larder-sources` | 内置 `Source` 实现（GitHub Releases）；独立可选 crate，不被门面默认依赖 | forbid |
| `larder-testkit` | FakeFetcher/FakeInstaller/RecordingSink/ScriptedApproval/fixture | forbid |
| `larder-blocking` | 同步门面 | forbid |

常用命令：

```console
cargo test --workspace
cargo test -p larder-core
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo deny check
bash scripts/rust-license-files.sh check
```

## 3. 当前状态

设计已于 2026-11-28 冻结。实现遵循严格 TDD；`cargo test --workspace` 当前全绿
（2026-12-02，Windows 本机；Linux 目标对 `larder-core` / `larder-platform` 做交叉 check）。

已实现：manifest 与签名、plan、Private/User/Machine 布局、内置安装器（archive.zip / tar.gz /
tar.xz / 7z / appimage / windows.msi / windows.exe / windows.portable / macos.pkg / macos.dmg /
linux.deb / linux.rpm / custom）、审批与风险策略、提权安装与提权卸载挂起协议、回执 + 每 root
索引 + 可选 HMAC、环境持久化与回退、user_data 卸载规则、升级（SideBySide / VendorManaged /
InPlace）与升级提权挂起/恢复（`upgrade_with_elevation` / `resume_upgrade_after_elevation`，
handoff 只存旧回执 id，恢复时重新校验活动版本）、批量升级（`upgrade_many` /
`upgrade_many_with_elevation`，顺序保持、单项失败隔离）、调度/协作锁/取消/journal 恢复、Restart Manager 占用进程查询、macOS codesign 校验策略
（Enforce/Warn/Skip）、macOS quarantine 剥除（默认保留、`SecurityAttributeChange` 审批、
仅 DMG 产物）、shims/expose（`<install_root>/bin` + PATH）、`optional` 失败降级与
`skip_artifacts`、`requires_system` 信息性警告、artifact 级 scope 覆盖（vendor 安装器）、
`hmac`/`shims` 可选 feature（默认开启，关闭时安全拒绝）、`verify.size` 与实际文件比对
（`Error::SizeMismatch`，optional 降级为警告）、Resume/Rollback/Abandon 崩溃恢复（journal v2）、
可替换的 `Logger` / `Observer` 诊断 seam（默认 no-op，不绑定全局 logger/subscriber）、
下载中可取消（fetch 阶段监听 CancellationToken）、事件带 `install_id` 与 `Phase::Failed`、
`Error::code()` 稳定错误码、默认 HTTPS 来源策略（`allow_insecure_transport` 显式放宽）、
顶层 manifest 未知字段拒绝、归档压缩比限制、子进程输出有界捕获、`Manifest` 可序列化回 TOML、
`InstallPlan::with_scope`、同步门面的 `install_many` 与三种恢复 API、Scheduler 锁表清理、
`install_many` 基于 `JoinSet`（调用方 drop 即中止）、归档解压 `spawn_blocking`、
`LocalFetcher`（`file://`，需 `allow_insecure_transport`）、`ShaulFetcher`（shaul 3.x，
可配置并行连接数，sidecar 目录由宿主 `Config` 指定）、
`cache` 可选 feature 的 `CachingFetcher`（按 `verify.sha256` 复用下载，命中时重新校验 hash/size，
只缓存校验通过的数据，缓存失败回退到内层 fetcher）、`sources` 可选 feature 的 `Source` /
`SourceCtx`（按注册顺序解析 artifact 下载位置，首个 `Some` 生效，全部 `None` 时回退 manifest
`source`；解析结果同样受 HTTPS 策略约束）、`larder-sources` 的 GitHub Releases `Source`
（tag/asset 模板、可选 token 认证元数据请求、缺失 release 回退、缺失 asset 报错）、
`Session::start` 的 `JobId` / `JobHandle` 与 per-job 取消（会话级取消仍传播到所有作业）、
`install_many_with_elevation`（批量安装中逐项挂起提权）、完整阶段事件
（`Staging` / `VerifyInstall` / `Committing` / `Cleanup` / `Uninstalling`）、
宿主本地化用的稳定消息码（`Event.code`、`ApprovalRequest.summary_code`）、
`auto_rollback` 可选策略（默认关闭；开启时安装阶段失败按 journal 哈希回滚，vendor 安装跳过）、
staging 协议（归档安装器先解压到 `<install_root>/.larder-staging` 再移入目标，journal 记录
staging 根；成功清理，失败保留，rollback/abandon 清理）、`tracing` 可选 feature
（开启时默认注入 `TracingLogger` / `TracingObserver`，不绑定全局 subscriber）。

目标过滤：`Manifest::plan_for(id, &[Target])` 按 `artifact.targets` 过滤并校验依赖闭包
（空 targets 保留；依赖被过滤则拒绝）。Manifest 可用 `Manifest::builder()` /
`SoftwareBuilder` / `ArtifactBuilder` 以类型化方式构建，等价于 TOML 解析。

`sevenz` 为可选 feature（默认关闭）：启用后编译 `Archive7zInstaller`，关闭时不编译该类，
使用 `archive.7z` 的作业由宿主自行注册安装器，否则返回 `Error::UnsupportedInstaller`。
明确不做：`koanf`（与原始字节验签冲突）与 `scripts`（v1 排除）；不声明空 feature。

## 4. 领域模型（正交）

| 概念 | 含义 |
|---|---|
| `Software` | 顶层安装单位；含多个 Artifact、依赖图、可选组件、user_data 声明 |
| `Artifact` | 可独立下载/校验/安装的单元；带 target、source、verify、installer spec |
| `Scope` | `Private` / `User` / `Machine`——权限与污染边界 |
| `Profile` | 发布配置档（stable/beta/dev），只影响源与版本策略，不携带权限语义 |
| `Target` | 由 `Os` / `Arch` / `Abi` 三个正交维度组成；manifest 写规范字符串 `os-arch[-abi]`（如 `linux-x86_64-gnu`），`darwin-*` 是 `macos-*` 别名 |
| `Manifest` | 带 `schema_version` 的序列化 IR，签名覆盖**原始字节** |
| `InstallPlan` | 调用方解析/构造后的强类型计划 |
| `Job` / `Session` | 一次安装/卸载/升级；多 Job 调度器 |
| `Receipt` | 每次安装的归属证明 |
| `EnvironmentPlan` / `Risk` / `ElevationPlan` | 环境注入、风险项、特权动作集合 |

## 5. Crate 依赖方向

- `larder-core` 不依赖任何 OS crate，也不依赖 `larder-platform` / `larder-installers`。
- `larder-platform` 只依赖 `larder-core` 的公共类型。
- `larder-installers` 依赖 `larder-core` 与 `larder-platform`。
- `larder` 依赖 core/installers/platform 并按 feature 组合；`larder-blocking`、`larder-shaul` 与 `larder-sources` 只依赖 `larder`；`larder` 不反向依赖它们。
- 禁止循环依赖；禁止在 `larder-core` 中 `cfg(target_os)` 分支。

## 6. 核心 trait（全部 public，可替换）

```rust
#[async_trait]
pub trait Installer: Send + Sync {
    fn kind(&self) -> &'static str;
    async fn preflight(&self, ctx: &PreflightCtx<'_>) -> Result<PreflightReport, Error>;
    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error>;
    async fn uninstall(&self, ctx: &UninstallCtx<'_>) -> Result<(), Error>;
}

pub trait InstallerFactory: Send + Sync {
    fn from_spec(&self, spec: &InstallerSpec) -> Result<Arc<dyn Installer>, Error>;
}

#[async_trait] pub trait Fetcher: Send + Sync { /* LocalFetcher / ShaulFetcher / CachingFetcher */ }
pub trait EventSink: Send + Sync { fn emit(&self, event: Event); }
#[async_trait] pub trait ApprovalBroker: Send + Sync { /* 全有或全无 */ }
#[async_trait] pub trait ConflictResolver: Send + Sync { /* 逐项 Keep/Delete/Backup */ }
#[async_trait] pub trait ReceiptStore: Send + Sync { /* 默认 JsonReceiptStore */ }
#[async_trait] pub trait EnvironmentStore: Send + Sync { /* 原值/写入/回退 */ }
#[async_trait] pub trait ProcessRunner: Send + Sync { /* 等待、超时、杀进程树 */ }
pub trait Clock: Send + Sync { fn now(&self) -> SystemTime; }
pub trait Logger: Send + Sync { fn log(&self, record: LogRecord<'_>); }
pub trait Observer: Send + Sync { fn observe(&self, observation: Observation<'_>); }
#[async_trait] pub trait ElevationExecutor: Send + Sync { /* 已提权实例内执行 */ }
#[async_trait] pub trait Source: Send + Sync { /* sources feature */ }
```

`Installer` 必须无状态；状态放在 context 与已安装产物里，便于替换。

## 7. 执行状态机与调度

```text
Preflight → Fetch → Verify → Stage → AwaitApproval
  → AwaitElevation（外部提权）→ Install → VerifyInstall
  → Commit → Receipt → Cleanup
失败 → 逆序补偿（`auto_rollback`，默认关闭）→ RollbackReport / NeedsAttention
取消 → journal + staging 保留，可恢复
```

- `Session` 内置调度：全局并发 `min(4, cores)`；每 root 互斥；同 Software 串行；artifact 按依赖拓扑序，无依赖可并行。
- 取消点：每步前、下载中、等待审批/提权中；子进程先温和终止，宽限期后杀进程树。
- 崩溃恢复：发现孤儿 `journal.json` → `RecoveryRequired` 事件，调用方选 Resume/Rollback/Abandon，绝不自动删除。
  同会话内仍在运行或已挂起等待提权的作业，其 journal 不算孤儿；作业结束或 handoff 丢弃后重新参与孤儿检测。
  journal v2 记录 install/base root、阶段与已完成 artifact 的文件哈希；`resume_recovery` 只重装未完成
  artifact（要求安装器可重入），`rollback_recovery` 只删哈希匹配的文件与空目录，并拒绝仍被活动 receipt
  拥有的根与系统级 vendor 安装（MSI/PKG/Machine deb/rpm），`abandon_recovery` 只清 journal。
- 跨进程：每个 root 一把 OS advisory lock；默认 `Wait(30s)`，超时 `Error::Locked`。

## 8. 提权协议（纯 rlib）

1. 检测特权动作 → 构造封闭 `ElevationPlan`（类型化动作 + 路径 + 哈希 + 参数）+ digest。
2. `ApprovalBroker` 批准（对象 = digest + 可读摘要）；拒绝即失败，零副作用。
3. 批准后返回 `ElevationEnvelope`（plan + nonce + 过期 + 可选 MAC）+ `ElevationHandoff`，Job 挂起。
4. 调用方自行以管理员身份重启自己/helper，把 envelope 传入；`Engine::execute_elevation` 重新校验后只执行 plan 内动作，不联网，产出结果与 receipt 片段。
5. 调用方 `resume_after_elevation(result)`，Job 继续。

库内**没有**任何 `ShellExecuteEx(runas)` / `osascript` / `pkexec` 调用。

## 9. 安全不变量（写入文档并逐条测试）

1. 校验先于执行：hash（+可选签名）通过前不调用安装器。
2. 无审批不执行危险操作；无批准不执行特权动作。
3. 特权执行器不联网、只执行 envelope 内动作、只访问声明路径。
4. 只删 receipt 可证明且未被修改的文件；目录仅在本次创建且为空时删除。
5. 环境变量/PATH 只回退自己写入且未被改动的值。
6. 取消总是留下可恢复状态。
7. 不弹窗、不创建 UI、不拼接 shell 命令（一律 args 数组）。
8. 不自动重启系统或应用，`RebootRequired` 只报告。

补充规则：

- **信任**：默认 HTTPS；HTTP 需 `dangerous_allow_insecure_transport`；重定向 ≤10 且禁止降级；信任密钥由调用方提供（多把、可轮换），**绝不从 manifest 取公钥**；manifest 签名可选，提供则必须验。
- **归档**：拒绝绝对路径/`..`/盘符/UNC/ADS/保留名/结尾点空格；符号链接仅相对且解析后不逃逸根；硬链接/设备/FIFO/setuid 拒绝；加密归档拒绝；Zip64 支持；条目/大小/压缩比限制；全程 staging。
- **共属**：目标路径已被其他活动 receipt 以相同哈希拥有则复用；删除前检查所有活动 receipt。

## 10. Manifest schema

```toml
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.2.3"                  # semver
publisher = "Acme"
default_scope = "private"
channel = "stable"                 # 可选

[[software.artifacts]]
id = "runtime"
targets = ["windows-x86_64", "macos-aarch64", "linux-x86_64-gnu"]
optional = false
source = { url = "https://example.com/runtime.zip", mirrors = ["https://mirror.example.com/runtime.zip"] }
verify = { sha256 = "…", size = 12345, minisign = "…" }
installer = { kind = "archive.zip", strip_components = 1, install_to = "runtime" }
environment = { path = ["runtime/bin"], vars = { DEMO_HOME = "{install_root}/runtime" } }
expose = [{ command = "demo-runtime", path = "runtime/bin/demo" }]
requires_system = ["vcredist-2015"]
depends_on = ["…"]

[[software.artifacts]]
id = "app"
targets = ["windows-x86_64"]
source = { url = "https://example.com/DemoApp-1.2.3.msi" }
verify = { sha256 = "…" }
installer = { kind = "windows.msi", product_code = "{GUID}", args = ["/qn", "/norestart"] }
scope = "machine"                  # 覆盖 default_scope

[[software.user_data]]
path = "{appdata}/DemoApp"
on_uninstall = "keep"              # keep | ask | delete（delete 需审批）
```

- `schema_version` 严格门禁 + 迁移链；`deny_unknown_fields`；1.0 前 API 未稳定，允许在不改变已发布语义的前提下增量扩展现有字段与 `InstallerSpec` 变体（保持 `schema_version = 1`，如 `archive.7z`）；`InstallerSpec` 为 `#[non_exhaustive]`，新增变体不再构成破坏性变更；破坏性变更或 1.0 后任何字段变更递增版本；验签在解析前。
- Target 拆分为 `Os` / `Arch` / `Abi`；Linux 必须带 `gnu`/`musl` ABI，非 Linux 不得带 ABI；扩展新 OS/架构/ABI 只加枚举变体，不改字符串结构。
- `environment` 仅进程级；持久化用独立 `persist_environment`（审批 + receipt）。
- 根目录：Private 由调用方必须提供；User/Machine 有平台默认值；布局 `<root>/<software_id>/<version>/` + `state.json`；`Outcome` 返回 `InstalledPaths`。
- 跨 Software 不解析依赖；`Session::install_many` 接受调用方显式排序。
- `optional`：fetch/校验失败降级为 warning 并跳过，install 阶段失败仍致命；可选 artifact
  不可被 `depends_on` 引用；调用方可用 `InstallPlan::skip_artifacts` 显式排除（未知 id 与
  依赖被跳过均拒绝）。`requires_system` 仅信息性（warning 事件 + 审批摘要），不阻断、不安装
  系统组件。artifact 级 `scope` 仅 vendor 安装器（msi/exe/pkg/dmg/deb/rpm）可覆盖，影响风险
  判定、`InstallCtx`/`VerifyCtx`/`UninstallCtx` 的 scope 与卸载描述符，不改变安装根。

## 11. 内置安装器矩阵

| 平台 | 内置 kind |
|---|---|
| 通用 | `archive.zip` / `archive.tar.gz` / `archive.tar.xz` / `archive.7z`（`sevenz` feature） / `appimage` / `custom` |
| Windows | `windows.msi`（product_code 必需；3010/1641→RebootRequired；1618 有界重试；1602 取消；1603 致命）、`windows.exe`（NSIS `/S`、Inno `/VERYSILENT /SUPPRESSMSGBOXES /NORESTART` 可覆盖）、portable |
| macOS | `macos.pkg`（只能进 ElevationPlan）、`macos.dmg`（attach/必 detach）、`.app` 备份替换 |
| Linux | `linux.deb`（Machine 用 `dpkg -i`；Private 用 `dpkg-deb -x`）、`appimage`、`archive.*`；`linux.rpm` 仅 Machine |

- scripts 默认 `Deny`；快捷方式/服务 v1 不做；Restart Manager 仅查询占用进程，`TerminateProcess` 需审批。
- 升级：`SideBySide`（默认）/ `InPlace` / `VendorManaged`；默认单活动版本；降级默认拒绝。
- macOS：codesign 默认 `Warn`；quarantine 默认保留，剥除需 `SecurityAttributeChange` 审批。

## 12. Receipt 与所有权

- `<receipt_dir>/<install_id>/receipt.json` + 每 root `index.json`；原子写（temp + fsync + rename）；`schema_version` + 迁移。
- 记录：文件路径/大小/SHA256、本次创建目录、注册表/plist/systemd 变更及原值、环境变量原值、shim、user_data 规则。
- 删除规则：哈希匹配才删；不匹配 → `ConflictResolver`；目录仅新建且为空才删；注册表/环境仅值等于写入值才回退。
- 可选 HMAC；损坏 receipt 隔离保存不删除；superseded 保留策略显式配置。

## 13. 事件与进度

- `EventSink` 同步非阻塞；附 `mpsc` 与 blocking 适配；`ApprovalBroker` 独立 async。
- 事件带 `seq`（每 Job 单调）、时间、job/software/artifact id、phase。
- 阶段：`Preflight / Fetching / Verifying / Staging / AwaitingApproval / AwaitingElevation / Installing / VerifyingInstall / Committing / Uninstalling / Cleanup / Done / Failed / Cancelled`。
- 进度合并节流（100ms 或 1%）；子进程日志逐行捕获，环形缓冲上限。

## 14. 错误模型

`Error` 为 `#[non_exhaustive]` 枚举：`Plan / Manifest / Source / Fetch / Verify / ApprovalDenied / Elevation / Installer / Receipt / Conflict / Cancelled / Unsupported / Io / Internal`；每项带稳定 `code()`，`Display` 仅英文，保留 `source()` 链；公开 API 不 panic；`tracing` 可选、无遥测。

## 15. 平台细节

- **macOS**：codesign 默认 `Warn`（`codesign --verify --deep --strict`，pkg 用 `pkgutil --check-signature`）；quarantine 默认保留，剥夺需 `SecurityAttributeChange` 审批；DMG `hdiutil attach -readonly -nobrowse`，无论成败都 detach；PKG 只能进 `ElevationPlan`；重启只报事件。
- **Windows**：MSI 用 `product_code` 卸载；退出码 0/3010/1641/1618/1602/1603 按上表映射；从不自动重启；EXE 用内置模板且等待退出；Restart Manager 只查询占用进程；UAC 取消 1223 → `UserCancelledElevation`。
- **Linux**：deb 在 Machine 用 `dpkg -i`、Private 用 `dpkg-deb -x`；AppImage 原子替换；rpm 仅 Machine；环境持久化用 `environment.d`；不做桌面集成。

## 16. 测试与 TDD 规则

- 严格 TDD：Red → Green → Refactor；先写失败测试，再写最小实现。
- 测试是规格：**禁止**修改、删除、跳过或弱化已有测试来迁就实现；需要改测试必须先获得用户明确同意。
- 不写没有测试覆盖的生产代码；不为未覆盖的功能添加实现。
- seam：`Fetcher / ProcessRunner / Clock / EnvStore / ElevationExecutor / ApprovalBroker / EventSink`；文件系统用真实临时目录，不抽象 FS。
- `larder-testkit` 提供 fakes；CI 矩阵 ubuntu/windows/macos；真实安装器 e2e 默认 `#[ignore]`。

首批 TDD 清单（按实现顺序）：

1. manifest 最小解析 / 未知字段拒绝 / schema_version 门禁
2. target 别名匹配 / 依赖环拒绝
3. Private 缺 root 拒绝 / `install_to` 逃逸拒绝
4. sha256 必填 / hash 不符不调用安装器
5. manifest 原始字节 + 多密钥验签
6. 环境变量冲突 preflight / PATH 拓扑序去重
7. 全局并发上限 / 同 root 串行
8. 取消留下 journal / 事件 seq 单调 / 进度节流（假时钟）
9. Deny 策略阻断 / 拒绝审批零副作用
10. 提权 envelope 篡改拒绝 / 只执行声明动作 / resume 继续
11. receipt 哈希匹配删除 / 修改文件冲突 / 共属保留
12. 孤儿 journal → RecoveryRequired / 损坏 receipt 隔离
13. zip-slip 拒绝 / 符号链接逃逸拒绝
14. MSI 退出码映射 / deb Private 解包不调用包管理器

## 17. 发布与工程约束

- 版本 `0.1.0`，全部 crate 同步发布；`#[non_exhaustive]` 公共类型。
- 除 `larder-platform` 外 `#![forbid(unsafe_code)]`；MSRV 1.95；Apache-2.0。
- `larder` 门面不默认依赖下载实现；`larder-shaul` 是独立可选 crate。
- `hmac`（回执 + 提权 envelope MAC）与 `shims`（`expose` → `<install_root>/bin`）为可选 feature，
  默认开启；关闭时对应 API 不编译，带 `receipt.mac` 的回执与非空 `expose` 一律拒绝，绝不静默降级。
- `tracing` 为可选 feature（默认关闭）：开启时 `SessionBuilder` 在宿主未显式配置时默认注入
  `TracingLogger` / `TracingObserver`，把 `Logger` / `Observer` 记录转发到 tracing；库仍不绑定
  全局 subscriber。
- `sevenz` 为可选 feature（默认关闭）：`larder-installers` 启用后编译 `Archive7zInstaller`，
  `larder` / `larder-blocking` 透传该 feature；关闭时不声明空实现，`archive.7z` 由宿主自行注册，
  否则安全拒绝为 `Error::UnsupportedInstaller`。
- `cache` 为可选 feature（默认关闭）：启用后导出 `CachingFetcher`，由宿主包裹任意 `Fetcher`；
  缓存键为 `verify.sha256`，命中与写入前都校验 hash/size，缓存目录由宿主提供且不自动清理。
- `sources` 为可选 feature（默认关闭）：启用后导出 `Source` / `SourceCtx` 与
  `SessionBuilder::source`；解析按注册顺序进行，首个 `Some` 生效，全部 `None` 时使用 manifest
  `source`。解析结果必须至少包含一个 URL，并重新经过 HTTPS 策略校验；解析失败按 fetch 失败处理
  （`optional` 可降级为警告）。
- `larder-sources` 为独立可选 crate（不被 `larder` 默认依赖），默认启用 `github` feature：
  提供 `GitHubReleaseSource`，tag 默认 `v{version}`，tag/asset 模板支持 `{version}` /
  `{software}` / `{artifact}`；缺失 release 返回 `None`，缺失 asset 返回 `Error::Source`；
  仅支持公开资源下载，token 只用于 GitHub API 元数据请求。
- `koanf` 与 `scripts` 明确不做，不声明空 feature；`scripts` 属于 v1 排除，`koanf` 与
  “manifest 签名覆盖原始字节”的验签模型冲突，宿主应在调用库之前完成配置合成。
- `larder` 是唯一对外入口；`larder-blocking` 提供同步门面。

## 18. 实现期默认值（非设计决策，若有异议可改）

并发 `min(4, cores)`；root 锁等待 30s；进度节流 100ms/1%；安装器进程超时 30min（可配）；MSI 1618 重试 5 次（5s→80s）；重定向上限 10；归档限制 100k 条目 / 单文件 8GiB / 总解压 16GiB / 压缩比 100:1（仅对 >64MiB 生效）；符号链接深度 40；`auto_rollback` 默认关闭；进程输出每流保留尾部 64KiB。

## 19. 给 agent 的工作方式

- 开始任何任务前先读本文件与 `CLAUDE.md`。
- 每个行为先写测试并运行到失败，再写最小实现。
- 小步提交；提交前跑 `cargo test --workspace` 与 `cargo clippy --workspace --all-targets -- -D warnings`。
- 不修改 `AGENTS.md` 的设计条款来迁就实现；发现设计冲突先停下并说明。
- 不执行 `git commit` / `git push`，除非用户明确要求。
