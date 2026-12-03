#[cfg(feature = "sources")]
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use semver::Version;
use tokio::sync::{Mutex, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::clock::{Clock, SystemClock};
use crate::elevation::{ElevationAction, ElevationEnvelope, ElevationPlan, ElevationResult};
use crate::environment::{EnvironmentPlan, EnvironmentStore};
use crate::folders::KnownFolders;
use crate::hash::sha256_file;
use crate::manifest::{Artifact, InstallerSpec, OnUninstall, Software, SourceSpec};
use crate::model::Scope;
use crate::plan::{InstallPlan, is_unsafe_relative_path};
use crate::receipt::{
    ENVIRONMENT_SCHEMA_VERSION, EnvironmentChange, EnvironmentRecord, JOURNAL_SCHEMA_VERSION,
    Journal, JournalArtifact, JournalPhase, RECEIPT_SCHEMA_VERSION, Receipt, ReceiptFile,
    ReceiptStore, STATE_SCHEMA_VERSION, StateFile, UninstallDescriptor, is_only_state_file,
    new_install_id, read_state, unix_now, write_state,
};
use crate::risk::{RiskItem, RiskKind, RiskLevel, RiskPolicy};
use crate::root::{RootLock, RootLockGuard, RootPolicy};
#[cfg(feature = "sources")]
use crate::source::{Source, SourceCtx};
use crate::telemetry::{LogLevel, LogRecord, Logger, Observation, ObservationPhase, Observer};
use crate::user_data::{UserDataBroker, UserDataDecision};
use crate::{Error, Result};

mod events;
mod scheduler;
mod support;

use events::{ChannelProgressSink, EventEmitter, ProgressCoalescer};
use scheduler::{JobGuard, Scheduler, default_max_concurrency};
use support::*;

/// The phase of an install job.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Preflight,
    Fetching,
    Verifying,
    Staging,
    AwaitingApproval,
    AwaitingElevation,
    Warning,
    Installing,
    VerifyInstall,
    Committing,
    Cleanup,
    Uninstalling,
    Done,
    Failed,
    Cancelled,
    RecoveryRequired,
}

/// A download progress update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// Receives progress updates from a fetcher.
pub trait ProgressSink: Send + Sync {
    fn report(&self, downloaded_bytes: u64, total_bytes: Option<u64>);
}

/// The severity of an event.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventSeverity {
    Info,
    Warning,
    Error,
}

/// A progress event emitted by the engine.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub seq: u64,
    pub timestamp: SystemTime,
    pub phase: Phase,
    pub severity: EventSeverity,
    pub software_id: String,
    /// The install job this event belongs to, once one has been allocated.
    pub install_id: Option<String>,
    pub artifact_id: Option<String>,
    /// A stable, locale-independent message code for warnings and status
    /// updates. Hosts should localize from this code and use `message` only as
    /// an English fallback.
    pub code: Option<&'static str>,
    /// A human-readable message for warnings and status updates.
    pub message: Option<String>,
    pub progress: Option<Progress>,
}

/// Receives progress events without blocking the engine.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);
}

/// Requests approval for a job's risks.
#[async_trait]
pub trait ApprovalBroker: Send + Sync {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision;
}

/// An all-or-nothing approval request.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    /// A process-unique id that correlates the request with UI state.
    pub id: u64,
    /// The install this request belongs to, when known.
    pub install_id: Option<String>,
    pub software_id: String,
    /// A stable, locale-independent code for this approval
    /// (`install`, `uninstall`, `persist_environment`, `rollback_recovery`,
    /// `user_data_delete`). Hosts localize from this code; `summary` is the
    /// English fallback.
    pub summary_code: &'static str,
    /// A human-readable English summary.
    pub summary: String,
    pub risks: Vec<RiskItem>,
}

fn new_request_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The caller's decision for an [`ApprovalRequest`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    Approve,
    Reject,
}

/// A per-file conflict discovered during uninstall.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub install_id: String,
    pub path: PathBuf,
    pub expected_sha256: String,
    pub actual_sha256: String,
}

/// The caller's decision for a conflicting file.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictDecision {
    Keep,
    Delete,
}

/// Resolves conflicts one file at a time.
#[async_trait]
pub trait ConflictResolver: Send + Sync {
    async fn resolve(&self, conflict: Conflict) -> ConflictDecision;
}

/// A source of artifact bytes.
#[async_trait]
pub trait Fetcher: Send + Sync {
    /// Fetches one artifact into `request.destination_dir`.
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact>;
}

/// A request to fetch one artifact into a staging directory.
pub struct FetchRequest<'a> {
    pub artifact: &'a Artifact,
    pub destination_dir: &'a Path,
    pub progress: &'a dyn ProgressSink,
}

/// A fetched artifact on disk.
#[derive(Debug, Clone)]
pub struct FetchedArtifact {
    pub path: PathBuf,
    pub size: u64,
}

/// An installer implementation selected by `kind`.
#[async_trait]
pub trait Installer: Send + Sync {
    /// The registry key this installer handles.
    fn kind(&self) -> &'static str;

    /// Privileged actions this artifact needs, if any.
    ///
    /// Returning `Some` means the artifact can only be installed through the
    /// elevation protocol; [`Session::install`] refuses it outright.
    fn elevation_actions(&self, _ctx: &InstallCtx<'_>) -> Result<Option<ElevationPlan>> {
        Ok(None)
    }

    /// Installs one artifact.
    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact>;

    /// Verifies the artifact's signature before installation.
    ///
    /// The default reports [`SignatureStatus::NotApplicable`]; the engine applies
    /// [`CodesignPolicy`] to the returned report.
    async fn verify(&self, _ctx: &VerifyCtx<'_>) -> Result<SignatureReport> {
        Ok(SignatureReport::not_applicable())
    }

    /// Removes the macOS quarantine attribute from installed files.
    ///
    /// The engine only calls this for `macos.dmg` artifacts when the host opted
    /// in with [`SessionBuilder::strip_quarantine`] and approval was granted.
    async fn strip_quarantine(&self, _ctx: &QuarantineCtx<'_>) -> Result<()> {
        Ok(())
    }

    /// Removes state a vendor installer owns outside the file receipt.
    ///
    /// The default rejects the request so a recorded descriptor is never
    /// silently ignored.
    async fn uninstall(&self, _ctx: &UninstallCtx<'_>) -> Result<()> {
        Err(Error::Unsupported(format!(
            "installer `{}` does not support vendor uninstall",
            self.kind()
        )))
    }

    /// Privileged actions needed to remove this vendor install.
    ///
    /// Returning `Some` means the uninstall can only run through the elevation
    /// protocol; [`Session::uninstall`] refuses it outright.
    fn uninstall_elevation_actions(
        &self,
        _ctx: &UninstallCtx<'_>,
    ) -> Result<Option<ElevationPlan>> {
        Ok(None)
    }
}

/// Builds an installer for a spec that has no registered installer.
pub trait InstallerFactory: Send + Sync {
    // The name is part of the AGENTS.md contract; the receiver is the factory itself.
    #[allow(clippy::wrong_self_convention)]
    fn from_spec(&self, spec: &InstallerSpec) -> Result<Arc<dyn Installer>>;
}

/// A process that currently uses a file owned by an install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessUsage {
    pub pid: u32,
    pub name: Option<String>,
}

/// Reports processes that currently hold files open.
#[async_trait]
pub trait ProcessInspector: Send + Sync {
    async fn processes_using(&self, paths: &[PathBuf]) -> Result<Vec<ProcessUsage>>;
}

/// Context passed to an installer.
#[non_exhaustive]
#[derive(Debug)]
pub struct InstallCtx<'a> {
    pub software: &'a Software,
    pub artifact: &'a Artifact,
    pub fetched: &'a FetchedArtifact,
    pub install_root: &'a Path,
    /// The job's staging root inside the install root. Installers that stage
    /// write under `staging_root/<artifact_id>` and move the result into place.
    pub staging_root: &'a Path,
    pub scope: Scope,
}

impl<'a> InstallCtx<'a> {
    /// Builds an install context for a host-provided installer.
    pub fn new(
        software: &'a Software,
        artifact: &'a Artifact,
        fetched: &'a FetchedArtifact,
        install_root: &'a Path,
        staging_root: &'a Path,
        scope: Scope,
    ) -> Self {
        Self {
            software,
            artifact,
            fetched,
            install_root,
            staging_root,
            scope,
        }
    }
}

/// Context passed to a vendor uninstaller.
#[derive(Debug)]
pub struct UninstallCtx<'a> {
    pub software_id: &'a str,
    pub version: &'a str,
    pub scope: Scope,
    pub install_root: &'a Path,
    pub descriptor: &'a UninstallDescriptor,
}

/// Context passed to an installer's signature verification step.
#[derive(Debug)]
pub struct VerifyCtx<'a> {
    pub software: &'a Software,
    pub artifact: &'a Artifact,
    pub fetched: &'a FetchedArtifact,
    pub install_root: &'a Path,
    pub scope: Scope,
}

/// Context passed to an installer's quarantine stripping step.
#[derive(Debug)]
pub struct QuarantineCtx<'a> {
    pub artifact: &'a Artifact,
    pub install_root: &'a Path,
    pub installed: &'a InstalledArtifact,
}

/// How signature verification failures are handled.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CodesignPolicy {
    /// Fail the job before installing anything.
    Enforce,
    /// Continue and report a warning on the outcome.
    #[default]
    Warn,
    /// Do not verify signatures.
    Skip,
}

/// The outcome of verifying one artifact's signature.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureStatus {
    Verified,
    Invalid,
    Unavailable,
    NotApplicable,
}

/// A signature verification report from an installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureReport {
    pub status: SignatureStatus,
    pub message: Option<String>,
}

impl SignatureReport {
    pub fn verified() -> Self {
        Self {
            status: SignatureStatus::Verified,
            message: None,
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            status: SignatureStatus::Invalid,
            message: Some(message.into()),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: SignatureStatus::Unavailable,
            message: Some(message.into()),
        }
    }

    pub fn not_applicable() -> Self {
        Self {
            status: SignatureStatus::NotApplicable,
            message: None,
        }
    }
}

/// One file created by an installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledFile {
    pub path: PathBuf,
}

/// The result of installing one artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledArtifact {
    pub artifact_id: String,
    pub files: Vec<InstalledFile>,
    pub directories: Vec<PathBuf>,
}

/// Absolute paths created by one install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPaths {
    /// The versioned install root: `<base_root>/<software_id>/<version>/`.
    pub install_root: PathBuf,
    /// Absolute paths of the files reported by the installers.
    pub files: Vec<PathBuf>,
}

/// The result of a successful install job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub installed: Vec<String>,
    pub receipt_id: Option<String>,
    pub environment: EnvironmentPlan,
    /// Non-fatal warnings collected during the job (for example, signature warnings).
    pub warnings: Vec<String>,
    /// Absolute paths created by the job.
    pub paths: InstalledPaths,
}

/// The result of a job that may suspend for elevation.
#[derive(Debug)]
#[non_exhaustive]
pub enum InstallOutcome {
    Done(Outcome),
    AwaitingElevation(Box<ElevationHandoff>),
}

/// The outcome of rolling back a crashed install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackReport {
    /// Files deleted, relative to the install root.
    pub deleted: Vec<PathBuf>,
    /// Files left in place because their hash changed.
    pub kept: Vec<PathBuf>,
    /// Recorded files that no longer existed.
    pub missing: Vec<PathBuf>,
    /// Directories removed, relative to the install root.
    pub removed_directories: Vec<PathBuf>,
    /// Whether the install root itself was removed.
    pub install_root_removed: bool,
}

/// The result of an uninstall that may suspend for elevation.
// Boxed handoffs already keep the suspended variant small; boxing `Done` too
// would force every caller to dereference the common case.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
#[non_exhaustive]
pub enum ElevationUninstallOutcome {
    Done(UninstallOutcome),
    AwaitingElevation(Box<UninstallHandoff>),
}

/// A suspended uninstall waiting for its envelope to be executed by an elevated process.
#[derive(Debug)]
pub struct UninstallHandoff {
    envelope: ElevationEnvelope,
    receipt: Receipt,
    user_data_actions: Vec<(PathBuf, UserDataDecision)>,
}

impl UninstallHandoff {
    /// The envelope the caller must execute inside an elevated process.
    pub fn envelope(&self) -> &ElevationEnvelope {
        &self.envelope
    }

    /// The install id being uninstalled.
    pub fn install_id(&self) -> &str {
        &self.receipt.install_id
    }
}

/// A suspended install job waiting for its envelope to be executed by an elevated process.
#[derive(Debug)]
pub struct ElevationHandoff {
    envelope: ElevationEnvelope,
    plan: InstallPlan,
    base_root: PathBuf,
    install_root: PathBuf,
    install_id: String,
    staged: Vec<(Artifact, FetchedArtifact)>,
    elevated_artifacts: HashSet<String>,
    event_seq: u64,
    warnings: Vec<String>,
    /// Keeps this job's journal out of orphan detection until the handoff is
    /// resumed or dropped.
    _active_job: ActiveJobGuard,
}

impl ElevationHandoff {
    /// The envelope the caller must execute inside an elevated process.
    pub fn envelope(&self) -> &ElevationEnvelope {
        &self.envelope
    }

    /// The install id recorded in the journal.
    pub fn install_id(&self) -> &str {
        &self.install_id
    }
}

/// The result of persisting environment values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersistOutcome {
    pub written: Vec<String>,
}

/// The result of an uninstall job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallOutcome {
    pub deleted: Vec<PathBuf>,
    pub kept: Vec<PathBuf>,
    pub missing: Vec<PathBuf>,
    pub removed_directories: Vec<PathBuf>,
    pub install_root_removed: bool,
    pub environment_reverted: Vec<String>,
    pub environment_conflicts: Vec<String>,
    pub user_data_deleted: Vec<PathBuf>,
    pub user_data_kept: Vec<PathBuf>,
    /// Processes that held receipt files open when the uninstall started.
    pub processes_using: Vec<ProcessUsage>,
}

/// One version that an upgrade replaced.
#[derive(Debug)]
pub struct PreviousVersion {
    /// Receipt id of the version that was active before the upgrade.
    pub receipt_id: String,
    /// Version that was active before the upgrade.
    pub version: String,
    /// Whether the previous receipt was retired.
    pub removed: bool,
    /// Why retiring the previous version failed, if it did.
    pub error: Option<Error>,
    /// Processes that held the previous version's files open.
    pub processes_using: Vec<ProcessUsage>,
}

/// The result of an upgrade.
#[derive(Debug)]
pub struct UpgradeOutcome {
    /// The outcome of installing the new version.
    pub outcome: Outcome,
    /// The version that was replaced, if one was active before the upgrade.
    pub previous: Option<PreviousVersion>,
}

/// One entry in a batch upgrade.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct UpgradeRequest {
    plan: InstallPlan,
    strategy: UpgradeStrategy,
}

impl UpgradeRequest {
    /// Creates a batch entry that upgrades `plan` with `strategy`.
    pub fn new(plan: InstallPlan, strategy: UpgradeStrategy) -> Self {
        Self { plan, strategy }
    }

    /// The plan to upgrade.
    pub fn plan(&self) -> &InstallPlan {
        &self.plan
    }

    /// The strategy used to retire the previous version.
    pub fn strategy(&self) -> UpgradeStrategy {
        self.strategy
    }
}

/// The result of an upgrade that may suspend for elevation.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
#[non_exhaustive]
pub enum UpgradeElevationOutcome {
    Done(UpgradeOutcome),
    AwaitingElevation(Box<UpgradeInstallHandoff>),
}

/// A suspended upgrade waiting for its envelope to be executed by an elevated process.
///
/// Only the previous receipt id and version are carried, not the whole receipt:
/// the caller may have changed the previous version while elevation was pending,
/// so [Session::resume_upgrade_after_elevation] reloads it and re-checks that it
/// is still the active version before retiring it.
#[non_exhaustive]
#[derive(Debug)]
pub struct UpgradeInstallHandoff {
    install: ElevationHandoff,
    previous_receipt_id: Option<String>,
    previous_version: Option<String>,
    strategy: UpgradeStrategy,
    processes_using: Vec<ProcessUsage>,
}

impl UpgradeInstallHandoff {
    /// The envelope the caller must execute inside an elevated process.
    pub fn envelope(&self) -> &ElevationEnvelope {
        self.install.envelope()
    }

    /// The install id of the new version.
    pub fn install_id(&self) -> &str {
        self.install.install_id()
    }

    /// The receipt id of the version that was active before the upgrade.
    pub fn previous_receipt_id(&self) -> Option<&str> {
        self.previous_receipt_id.as_deref()
    }

    /// The version that was active before the upgrade.
    pub fn previous_version(&self) -> Option<&str> {
        self.previous_version.as_deref()
    }

    /// The strategy the resumed upgrade will use to retire the previous version.
    pub fn strategy(&self) -> UpgradeStrategy {
        self.strategy
    }
}

/// Everything one upgrade needs while it holds the job locks.
struct PreparedUpgrade {
    _guard: JobGuard,
    previous: Option<Receipt>,
    install_root_override: Option<PathBuf>,
    processes_using: Vec<ProcessUsage>,
}

/// How an upgrade replaces the previously active version.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradeStrategy {
    /// Install into a versioned directory and retire the old version's files.
    SideBySide,
    /// Install the new version and let the vendor installer replace the old one.
    ///
    /// The old receipt is retired, but its files are left untouched.
    VendorManaged,
    /// Replace the old version in place.
    ///
    /// The new version is installed into the previous install root first; files
    /// the new receipt does not own are then removed from that root.
    InPlace,
}

/// Builder for [`Session`].
#[derive(Default)]
pub struct SessionBuilder {
    fetcher: Option<Arc<dyn Fetcher>>,
    #[cfg(feature = "sources")]
    sources: Vec<Arc<dyn Source>>,
    installers: Vec<Arc<dyn Installer>>,
    installer_factory: Option<Arc<dyn InstallerFactory>>,
    event_sink: Option<Arc<dyn EventSink>>,
    logger: Option<Arc<dyn Logger>>,
    observer: Option<Arc<dyn Observer>>,
    approval_broker: Option<Arc<dyn ApprovalBroker>>,
    conflict_resolver: Option<Arc<dyn ConflictResolver>>,
    receipt_store: Option<Arc<dyn ReceiptStore>>,
    risk_policy: RiskPolicy,
    cancel_token: Option<CancellationToken>,
    clock: Option<Arc<dyn Clock>>,
    work_dir: Option<PathBuf>,
    max_concurrency: Option<usize>,
    elevation_ttl: Option<Duration>,
    #[cfg(feature = "hmac")]
    elevation_mac_key: Option<Vec<u8>>,
    artifact_trusted_keys: Vec<String>,
    root_policy: Option<Arc<dyn RootPolicy>>,
    root_lock: Option<Arc<dyn RootLock>>,
    environment_store: Option<Arc<dyn EnvironmentStore>>,
    known_folders: Option<Arc<dyn KnownFolders>>,
    user_data_broker: Option<Arc<dyn UserDataBroker>>,
    process_inspector: Option<Arc<dyn ProcessInspector>>,
    codesign_policy: CodesignPolicy,
    strip_quarantine: bool,
    allow_downgrade: bool,
    allow_insecure_transport: bool,
    auto_rollback: bool,
}

impl SessionBuilder {
    pub fn fetcher(mut self, fetcher: Arc<dyn Fetcher>) -> Self {
        self.fetcher = Some(fetcher);
        self
    }

    pub fn installer(mut self, installer: Arc<dyn Installer>) -> Self {
        self.installers.push(installer);
        self
    }

    /// Registers a source resolver; sources are tried in registration order.
    #[cfg(feature = "sources")]
    pub fn source(mut self, source: Arc<dyn Source>) -> Self {
        self.sources.push(source);
        self
    }

    /// Supplies a factory used when no registered installer matches an artifact's spec.
    pub fn installer_factory(mut self, factory: Arc<dyn InstallerFactory>) -> Self {
        self.installer_factory = Some(factory);
        self
    }

    pub fn event_sink(mut self, sink: Arc<dyn EventSink>) -> Self {
        self.event_sink = Some(sink);
        self
    }

    /// Receives diagnostic logs. Without a logger the engine stays silent.
    pub fn logger(mut self, logger: Arc<dyn Logger>) -> Self {
        self.logger = Some(logger);
        self
    }

    /// Receives structured operation observations (spans) for tracing or metrics.
    pub fn observer(mut self, observer: Arc<dyn Observer>) -> Self {
        self.observer = Some(observer);
        self
    }

    pub fn approval_broker(mut self, broker: Arc<dyn ApprovalBroker>) -> Self {
        self.approval_broker = Some(broker);
        self
    }

    pub fn receipt_store(mut self, store: Arc<dyn ReceiptStore>) -> Self {
        self.receipt_store = Some(store);
        self
    }

    pub fn conflict_resolver(mut self, resolver: Arc<dyn ConflictResolver>) -> Self {
        self.conflict_resolver = Some(resolver);
        self
    }

    pub fn risk_policy(mut self, policy: RiskPolicy) -> Self {
        self.risk_policy = policy;
        self
    }

    pub fn cancel_token(mut self, token: CancellationToken) -> Self {
        self.cancel_token = Some(token);
        self
    }

    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    pub fn work_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.work_dir = Some(dir.into());
        self
    }

    /// Overrides the global concurrency limit. Defaults to `min(4, cores)`.
    pub fn max_concurrency(mut self, max: usize) -> Self {
        self.max_concurrency = Some(max);
        self
    }

    /// Overrides how long an elevation envelope stays valid. Defaults to ten minutes.
    pub fn elevation_ttl(mut self, ttl: Duration) -> Self {
        self.elevation_ttl = Some(ttl);
        self
    }

    /// Enables HMAC protection for elevation envelopes.
    #[cfg(feature = "hmac")]
    pub fn elevation_mac_key(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.elevation_mac_key = Some(key.into());
        self
    }

    /// Adds a trusted minisign key used to verify signed artifacts.
    pub fn trusted_artifact_key(mut self, key: impl Into<String>) -> Self {
        self.artifact_trusted_keys.push(key.into());
        self
    }

    /// Supplies platform default roots for `User` and `Machine` scopes.
    pub fn root_policy(mut self, policy: Arc<dyn RootPolicy>) -> Self {
        self.root_policy = Some(policy);
        self
    }

    /// Supplies the cross-process advisory lock used for every install root.
    pub fn root_lock(mut self, lock: Arc<dyn RootLock>) -> Self {
        self.root_lock = Some(lock);
        self
    }

    /// Supplies the user environment store used to persist variables.
    pub fn environment_store(mut self, store: Arc<dyn EnvironmentStore>) -> Self {
        self.environment_store = Some(store);
        self
    }

    /// Supplies platform folder resolution for `user_data` declarations.
    pub fn known_folders(mut self, folders: Arc<dyn KnownFolders>) -> Self {
        self.known_folders = Some(folders);
        self
    }

    /// Supplies the per-path decision broker for `on_uninstall = "ask"`.
    pub fn user_data_broker(mut self, broker: Arc<dyn UserDataBroker>) -> Self {
        self.user_data_broker = Some(broker);
        self
    }

    /// Allows [`Session::upgrade`] to install an older version.
    ///
    /// Downgrades are rejected by default.
    pub fn allow_downgrade(mut self, allow: bool) -> Self {
        self.allow_downgrade = allow;
        self
    }

    /// Allows artifact sources that are not HTTPS.
    ///
    /// Sources must use HTTPS by default; enabling this accepts plain HTTP and
    /// other schemes. The host is responsible for the resulting risk.
    pub fn allow_insecure_transport(mut self, allow: bool) -> Self {
        self.allow_insecure_transport = allow;
        self
    }

    /// Rolls back files installed by a failed job automatically.
    ///
    /// Disabled by default: a failed job leaves its journal and the caller
    /// chooses resume, rollback, or abandon. When enabled, an install-phase
    /// failure deletes the files the journal still proves (hash match) and
    /// clears the journal. Vendor installs that may own system state are never
    /// rolled back automatically; the journal is kept for manual recovery.
    pub fn auto_rollback(mut self, rollback: bool) -> Self {
        self.auto_rollback = rollback;
        self
    }

    /// Supplies the inspector that reports processes holding receipt files open.
    pub fn process_inspector(mut self, inspector: Arc<dyn ProcessInspector>) -> Self {
        self.process_inspector = Some(inspector);
        self
    }

    /// Sets how installer signature verification failures are handled.
    pub fn codesign_policy(mut self, policy: CodesignPolicy) -> Self {
        self.codesign_policy = policy;
        self
    }

    /// Removes macOS quarantine attributes from `macos.dmg` installs.
    ///
    /// Defaults to keeping quarantine. Enabling this requires
    /// [`RiskKind::SecurityAttributeChange`] approval.
    pub fn strip_quarantine(mut self, strip: bool) -> Self {
        self.strip_quarantine = strip;
        self
    }

    pub fn build(self) -> Result<Session> {
        let max_concurrency = self
            .max_concurrency
            .unwrap_or_else(default_max_concurrency)
            .max(1);
        Ok(Session {
            fetcher: self.fetcher,
            #[cfg(feature = "sources")]
            sources: self.sources,
            installers: self.installers,
            installer_factory: self.installer_factory,
            event_sink: self.event_sink,
            logger: self.logger.or_else(crate::telemetry::default_logger),
            observer: self.observer.or_else(crate::telemetry::default_observer),
            approval_broker: self.approval_broker,
            conflict_resolver: self.conflict_resolver,
            receipt_store: self.receipt_store,
            risk_policy: self.risk_policy,
            cancel: self.cancel_token.unwrap_or_default(),
            clock: self.clock.unwrap_or_else(|| Arc::new(SystemClock)),
            work_dir: self.work_dir,
            scheduler: Arc::new(Scheduler::new(max_concurrency)),
            active_jobs: Arc::new(std::sync::Mutex::new(HashSet::new())),
            elevation_ttl: self.elevation_ttl.unwrap_or(DEFAULT_ELEVATION_TTL),
            #[cfg(feature = "hmac")]
            elevation_mac_key: self.elevation_mac_key,
            artifact_trusted_keys: self.artifact_trusted_keys,
            root_policy: self.root_policy,
            root_lock: self.root_lock,
            environment_store: self.environment_store,
            known_folders: self.known_folders,
            user_data_broker: self.user_data_broker,
            process_inspector: self.process_inspector,
            codesign_policy: self.codesign_policy,
            strip_quarantine: self.strip_quarantine,
            allow_downgrade: self.allow_downgrade,
            allow_insecure_transport: self.allow_insecure_transport,
            auto_rollback: self.auto_rollback,
        })
    }
}

/// Executes install plans with pluggable fetchers and installers.
#[derive(Clone)]
pub struct Session {
    fetcher: Option<Arc<dyn Fetcher>>,
    #[cfg(feature = "sources")]
    sources: Vec<Arc<dyn Source>>,
    installers: Vec<Arc<dyn Installer>>,
    installer_factory: Option<Arc<dyn InstallerFactory>>,
    event_sink: Option<Arc<dyn EventSink>>,
    logger: Option<Arc<dyn Logger>>,
    observer: Option<Arc<dyn Observer>>,
    approval_broker: Option<Arc<dyn ApprovalBroker>>,
    conflict_resolver: Option<Arc<dyn ConflictResolver>>,
    receipt_store: Option<Arc<dyn ReceiptStore>>,
    risk_policy: RiskPolicy,
    cancel: CancellationToken,
    clock: Arc<dyn Clock>,
    work_dir: Option<PathBuf>,
    scheduler: Arc<Scheduler>,
    /// Install ids with a job still owned by this session (running or suspended
    /// in a handoff). Their journals are not orphans.
    active_jobs: Arc<std::sync::Mutex<HashSet<String>>>,
    elevation_ttl: Duration,
    #[cfg(feature = "hmac")]
    elevation_mac_key: Option<Vec<u8>>,
    artifact_trusted_keys: Vec<String>,
    root_policy: Option<Arc<dyn RootPolicy>>,
    root_lock: Option<Arc<dyn RootLock>>,
    environment_store: Option<Arc<dyn EnvironmentStore>>,
    known_folders: Option<Arc<dyn KnownFolders>>,
    user_data_broker: Option<Arc<dyn UserDataBroker>>,
    process_inspector: Option<Arc<dyn ProcessInspector>>,
    codesign_policy: CodesignPolicy,
    strip_quarantine: bool,
    allow_downgrade: bool,
    allow_insecure_transport: bool,
    auto_rollback: bool,
}

/// Identifies one job started by [`Session::start`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(String);

impl JobId {
    /// The underlying install id.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A running install job started by [`Session::start`].
///
/// Dropping the handle does not cancel the job; call [`JobHandle::cancel`] and
/// wait to observe the cancellation.
pub struct JobHandle {
    id: JobId,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<Result<Outcome>>,
}

impl JobHandle {
    /// The job's install id.
    pub fn id(&self) -> &JobId {
        &self.id
    }

    /// Requests cancellation of this job only.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// Waits for the job and returns its outcome.
    pub async fn wait(self) -> Result<Outcome> {
        match self.task.await {
            Ok(result) => result,
            Err(error) => Err(Error::Internal(format!("install job failed: {error}"))),
        }
    }
}

const DEFAULT_ELEVATION_TTL: Duration = Duration::from_secs(600);

/// Whether a job may install next to an already active version.
#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Fresh,
    Upgrade,
}

/// Removes an install id from the session's in-flight set when the job or its
/// handoff is dropped.
#[derive(Debug)]
struct ActiveJobGuard {
    active: Arc<std::sync::Mutex<HashSet<String>>>,
    install_id: String,
}

impl ActiveJobGuard {
    fn register(active: Arc<std::sync::Mutex<HashSet<String>>>, install_id: String) -> Self {
        active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(install_id.clone());
        Self { active, install_id }
    }
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.install_id);
    }
}

/// Collects the results of a batch of spawned jobs, preserving input order.
///
/// Dropping the future aborts every job still in flight.
async fn collect_batch<T: Send + 'static>(
    mut set: tokio::task::JoinSet<Result<T>>,
    mut index_by_id: HashMap<tokio::task::Id, usize>,
    count: usize,
    job: &str,
) -> Vec<Result<T>> {
    let mut results: Vec<Option<Result<T>>> = (0..count).map(|_| None).collect();
    while let Some(joined) = set.join_next_with_id().await {
        match joined {
            Ok((id, result)) => {
                if let Some(index) = index_by_id.remove(&id) {
                    results[index] = Some(result);
                }
            }
            Err(error) => {
                if let Some(index) = index_by_id.remove(&error.id()) {
                    results[index] = Some(Err(Error::Internal(format!("{job} failed: {error}"))));
                }
            }
        }
    }

    results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| Err(Error::Internal(format!("{job} did not report a result"))))
        })
        .collect()
}

impl Session {
    pub fn builder() -> SessionBuilder {
        SessionBuilder::default()
    }

    /// Emits one diagnostic log record when a logger is configured.
    #[allow(clippy::too_many_arguments)]
    fn log(
        &self,
        level: LogLevel,
        target: &'static str,
        message: &str,
        software_id: Option<&str>,
        install_id: Option<&str>,
        artifact_id: Option<&str>,
    ) {
        if let Some(logger) = &self.logger {
            logger.log(LogRecord {
                level,
                target,
                message,
                software_id,
                install_id,
                artifact_id,
            });
        }
    }

    fn observe(&self, observation: Observation<'_>) {
        if let Some(observer) = &self.observer {
            observer.observe(observation);
        }
    }

    fn elapsed_since(&self, started: SystemTime) -> Duration {
        self.clock.now().duration_since(started).unwrap_or_default()
    }

    fn log_artifact_success(
        &self,
        software_id: &str,
        install_id: &str,
        artifact_id: &str,
        name: &'static str,
        label: &str,
        started: SystemTime,
    ) {
        self.log(
            LogLevel::Debug,
            "larder::engine",
            &format!("artifact `{artifact_id}` {label}"),
            Some(software_id),
            Some(install_id),
            Some(artifact_id),
        );
        self.observe(Observation {
            name,
            phase: ObservationPhase::Finished,
            software_id,
            install_id: Some(install_id),
            artifact_id: Some(artifact_id),
            elapsed: Some(self.elapsed_since(started)),
            error: None,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn log_artifact_failure(
        &self,
        software_id: &str,
        install_id: &str,
        artifact_id: &str,
        name: &'static str,
        label: &str,
        started: SystemTime,
        error: &Error,
    ) {
        let message = error.to_string();
        self.log(
            LogLevel::Warn,
            "larder::engine",
            &format!("artifact `{artifact_id}` {label} failed: {message}"),
            Some(software_id),
            Some(install_id),
            Some(artifact_id),
        );
        self.observe(Observation {
            name,
            phase: ObservationPhase::Failed,
            software_id,
            install_id: Some(install_id),
            artifact_id: Some(artifact_id),
            elapsed: Some(self.elapsed_since(started)),
            error: Some(&message),
        });
    }

    /// Runs one install plan under the session scheduler.
    ///
    /// Plans that require elevation are refused; use [`Session::install_with_elevation`]
    /// for those.
    pub async fn install(&self, plan: InstallPlan) -> Result<Outcome> {
        self.install_with_token(plan, None, self.cancel.clone())
            .await
    }

    /// Starts an install job and returns a handle without waiting for it.
    ///
    /// Must be called inside a tokio runtime. The job uses a child of the
    /// session's cancellation token, so [`JobHandle::cancel`] stops only this
    /// job while a session-wide cancel still stops every job.
    pub fn start(&self, plan: InstallPlan) -> JobHandle {
        let id = JobId(new_install_id());
        let cancel = self.cancel.child_token();
        let session = self.clone();
        let job_id = id.clone();
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            session
                .install_with_token(plan, Some(job_id.0.clone()), task_cancel)
                .await
        });
        JobHandle { id, cancel, task }
    }

    async fn install_job(
        &self,
        plan: InstallPlan,
        install_id: Option<String>,
        cancel: CancellationToken,
        refuse_elevation: bool,
    ) -> Result<InstallOutcome> {
        let root_key = self.root_lock_key(&plan);
        let _guard = self
            .begin_job(Some(plan.software().id.as_str()), root_key.as_deref(), true)
            .await?;

        self.run_job(
            plan,
            refuse_elevation,
            JobKind::Fresh,
            None,
            None,
            install_id,
            cancel,
        )
        .await
    }

    async fn install_with_token(
        &self,
        plan: InstallPlan,
        install_id: Option<String>,
        cancel: CancellationToken,
    ) -> Result<Outcome> {
        match self.install_job(plan, install_id, cancel, true).await? {
            InstallOutcome::Done(outcome) => Ok(outcome),
            InstallOutcome::AwaitingElevation(_) => Err(Error::Internal(
                "install refused elevation but received a handoff".to_owned(),
            )),
        }
    }

    /// Upgrades one software using [`UpgradeStrategy::SideBySide`].
    ///
    /// See [`Session::upgrade_with`] for strategy-specific behaviour.
    pub async fn upgrade(&self, plan: InstallPlan) -> Result<UpgradeOutcome> {
        self.upgrade_with(plan, UpgradeStrategy::SideBySide).await
    }

    /// Upgrades one software by installing `plan` and retiring the active version
    /// in the same root.
    ///
    /// The new version is installed first. What happens to the previously active
    /// version depends on `strategy`; a failure there is reported through
    /// [`UpgradeOutcome::previous`] instead of failing the upgrade.
    /// Downgrades are rejected unless [`SessionBuilder::allow_downgrade`] is set.
    ///
    /// Plans that require elevation are refused; use
    /// [`Session::upgrade_with_elevation`] for those.
    pub async fn upgrade_with(
        &self,
        plan: InstallPlan,
        strategy: UpgradeStrategy,
    ) -> Result<UpgradeOutcome> {
        let prepared = self.prepare_upgrade(&plan, strategy).await?;
        let PreparedUpgrade {
            _guard,
            previous,
            install_root_override,
            processes_using,
        } = prepared;

        let outcome = match self
            .run_job(
                plan,
                true,
                JobKind::Upgrade,
                install_root_override.as_deref(),
                None,
                None,
                self.cancel.clone(),
            )
            .await?
        {
            InstallOutcome::Done(outcome) => outcome,
            InstallOutcome::AwaitingElevation(_) => {
                return Err(Error::Internal(
                    "upgrade refused elevation but received a handoff".to_owned(),
                ));
            }
        };

        let previous = match previous {
            None => None,
            Some(receipt) => Some(
                self.retire_previous(
                    receipt,
                    strategy,
                    processes_using,
                    outcome.receipt_id.as_deref(),
                )
                .await,
            ),
        };

        Ok(UpgradeOutcome { outcome, previous })
    }

    /// Upgrades one software, suspending instead of failing when elevation is required.
    ///
    /// Execute the returned envelope in an elevated process, then call
    /// [`Session::resume_upgrade_after_elevation`].
    pub async fn upgrade_with_elevation(
        &self,
        plan: InstallPlan,
        strategy: UpgradeStrategy,
    ) -> Result<UpgradeElevationOutcome> {
        let prepared = self.prepare_upgrade(&plan, strategy).await?;
        let PreparedUpgrade {
            _guard,
            previous,
            install_root_override,
            processes_using,
        } = prepared;
        let previous_receipt_id = previous.as_ref().map(|receipt| receipt.install_id.clone());
        let previous_version = previous
            .as_ref()
            .map(|receipt| receipt.software_version.clone());

        let result = self
            .run_job(
                plan,
                false,
                JobKind::Upgrade,
                install_root_override.as_deref(),
                None,
                None,
                self.cancel.clone(),
            )
            .await?;

        match result {
            InstallOutcome::Done(outcome) => {
                let previous = match previous {
                    None => None,
                    Some(receipt) => Some(
                        self.retire_previous(
                            receipt,
                            strategy,
                            processes_using,
                            outcome.receipt_id.as_deref(),
                        )
                        .await,
                    ),
                };
                Ok(UpgradeElevationOutcome::Done(UpgradeOutcome {
                    outcome,
                    previous,
                }))
            }
            InstallOutcome::AwaitingElevation(handoff) => Ok(
                UpgradeElevationOutcome::AwaitingElevation(Box::new(UpgradeInstallHandoff {
                    install: *handoff,
                    previous_receipt_id,
                    previous_version,
                    strategy,
                    processes_using,
                })),
            ),
        }
    }

    /// Continues a suspended upgrade after the caller executed its envelope.
    ///
    /// The previous receipt is reloaded and must still be active. If another job
    /// retired or replaced it while elevation was pending, it is left alone and
    /// reported through [`PreviousVersion::error`].
    pub async fn resume_upgrade_after_elevation(
        &self,
        handoff: UpgradeInstallHandoff,
        result: ElevationResult,
    ) -> Result<UpgradeElevationOutcome> {
        let UpgradeInstallHandoff {
            install,
            previous_receipt_id,
            previous_version,
            strategy,
            processes_using,
        } = handoff;

        let software_id = install.plan.software().id.clone();
        let base_root = install.base_root.clone();
        let _guard = self
            .begin_job(Some(&software_id), Some(&base_root), true)
            .await?;

        let outcome = self.finish_elevated_install(install, result).await?;

        let previous = match previous_receipt_id {
            None => None,
            Some(receipt_id) => {
                let store = self
                    .receipt_store
                    .as_ref()
                    .ok_or(Error::MissingReceiptStore)?;
                let active = store.active_for_root(&base_root).await?;
                if active
                    .iter()
                    .any(|receipt| receipt.install_id == receipt_id)
                {
                    let receipt = store.load(&receipt_id).await?;
                    Some(
                        self.retire_previous(
                            receipt,
                            strategy,
                            processes_using,
                            outcome.receipt_id.as_deref(),
                        )
                        .await,
                    )
                } else {
                    Some(PreviousVersion {
                        receipt_id,
                        version: previous_version.unwrap_or_default(),
                        removed: false,
                        error: Some(Error::Receipt(
                            "previous version is no longer active".to_owned(),
                        )),
                        processes_using,
                    })
                }
            }
        };

        Ok(UpgradeElevationOutcome::Done(UpgradeOutcome {
            outcome,
            previous,
        }))
    }

    /// Runs several upgrades concurrently, preserving input order in the results.
    ///
    /// Every job passes through the same scheduler as [`Session::upgrade_with`].
    /// A failure in one plan does not cancel the others.
    pub async fn upgrade_many(&self, upgrades: Vec<UpgradeRequest>) -> Vec<Result<UpgradeOutcome>> {
        let count = upgrades.len();
        let mut set = tokio::task::JoinSet::new();
        let mut index_by_id = HashMap::with_capacity(count);

        for (index, request) in upgrades.into_iter().enumerate() {
            let session = self.clone();
            let id = set
                .spawn(async move { session.upgrade_with(request.plan, request.strategy).await })
                .id();
            index_by_id.insert(id, index);
        }

        collect_batch(set, index_by_id, count, "upgrade job").await
    }

    /// Runs several upgrades concurrently, suspending each plan that needs
    /// elevation instead of failing it.
    ///
    /// The caller executes each handoff and resumes it through
    /// [`Session::resume_upgrade_after_elevation`].
    pub async fn upgrade_many_with_elevation(
        &self,
        upgrades: Vec<UpgradeRequest>,
    ) -> Vec<Result<UpgradeElevationOutcome>> {
        let count = upgrades.len();
        let mut set = tokio::task::JoinSet::new();
        let mut index_by_id = HashMap::with_capacity(count);

        for (index, request) in upgrades.into_iter().enumerate() {
            let session = self.clone();
            let id = set
                .spawn(async move {
                    session
                        .upgrade_with_elevation(request.plan, request.strategy)
                        .await
                })
                .id();
            index_by_id.insert(id, index);
        }

        collect_batch(set, index_by_id, count, "upgrade job").await
    }

    /// Acquires the upgrade locks and validates the previous version.
    async fn prepare_upgrade(
        &self,
        plan: &InstallPlan,
        strategy: UpgradeStrategy,
    ) -> Result<PreparedUpgrade> {
        plan.validate()?;
        let software_id = plan.software().id.clone();
        let requested = plan.software().version.clone();

        let root_key = self.root_lock_key(plan);
        let guard = self
            .begin_job(Some(software_id.as_str()), root_key.as_deref(), true)
            .await?;

        let base_root = self.resolve_base_root(plan)?;
        let previous = self.active_receipt(&software_id, &base_root).await?;

        if let Some(previous) = &previous {
            let current = Version::parse(&previous.software_version).map_err(|error| {
                Error::Receipt(format!(
                    "active receipt has an invalid software version: {error}"
                ))
            })?;

            if requested < current && !self.allow_downgrade {
                return Err(Error::DowngradeDenied {
                    software_id: software_id.clone(),
                    current: current.to_string(),
                    requested: requested.to_string(),
                });
            }
        }

        let mut processes_using = Vec::new();
        let mut install_root_override = None;
        if strategy == UpgradeStrategy::InPlace
            && let Some(previous) = &previous
        {
            install_root_override = Some(previous.install_root.clone());
            if let Some(inspector) = &self.process_inspector {
                let paths: Vec<PathBuf> = previous
                    .files
                    .iter()
                    .map(|file| previous.install_root.join(&file.path))
                    .collect();
                match inspector.processes_using(&paths).await {
                    Ok(usages) => processes_using = usages,
                    Err(Error::Unsupported(_)) => {}
                    Err(error) => return Err(error),
                }
            }
        }

        Ok(PreparedUpgrade {
            _guard: guard,
            previous,
            install_root_override,
            processes_using,
        })
    }

    /// Retires the previously active version according to `strategy`.
    async fn retire_previous(
        &self,
        receipt: Receipt,
        strategy: UpgradeStrategy,
        processes_using: Vec<ProcessUsage>,
        new_receipt_id: Option<&str>,
    ) -> PreviousVersion {
        let receipt_id = receipt.install_id.clone();
        let version = receipt.software_version.clone();
        let (removed, error, processes_using) = match strategy {
            UpgradeStrategy::SideBySide => match self.uninstall_receipt(receipt).await {
                Ok(outcome) => (true, None, outcome.processes_using),
                Err(error) => (false, Some(error), Vec::new()),
            },
            UpgradeStrategy::VendorManaged => {
                let result = match self.receipt_store.as_ref() {
                    Some(store) => store.mark_removed(&receipt.install_id).await,
                    None => Err(Error::MissingReceiptStore),
                };
                match result {
                    Ok(()) => (true, None, Vec::new()),
                    Err(error) => (false, Some(error), Vec::new()),
                }
            }
            UpgradeStrategy::InPlace => {
                let result = match self.receipt_store.as_ref() {
                    Some(store) => store.mark_removed(&receipt.install_id).await,
                    None => Err(Error::MissingReceiptStore),
                };
                if let Err(error) = result {
                    (false, Some(error), processes_using)
                } else {
                    match self.cleanup_in_place(&receipt, new_receipt_id).await {
                        Ok(()) => (true, None, processes_using),
                        Err(error) => (true, Some(error), processes_using),
                    }
                }
            }
        };

        PreviousVersion {
            receipt_id,
            version,
            removed,
            error,
            processes_using,
        }
    }

    /// Runs one install plan, suspending instead of failing when elevation is required.
    pub async fn install_with_elevation(&self, plan: InstallPlan) -> Result<InstallOutcome> {
        self.install_job(plan, None, self.cancel.clone(), false)
            .await
    }

    /// Runs several install plans concurrently, preserving input order in the results.
    ///
    /// Every job passes through the same scheduler as [`Session::install`], so the
    /// global concurrency limit, per-root exclusion, and same-software serialization
    /// all apply.
    pub async fn install_many(&self, plans: Vec<InstallPlan>) -> Vec<Result<Outcome>> {
        let count = plans.len();
        let mut set = tokio::task::JoinSet::new();
        let mut index_by_id = HashMap::with_capacity(count);

        for (index, plan) in plans.into_iter().enumerate() {
            let session = self.clone();
            let id = set.spawn(async move { session.install(plan).await }).id();
            index_by_id.insert(id, index);
        }

        collect_batch(set, index_by_id, count, "install job").await
    }

    /// Runs several install plans concurrently, suspending each plan that needs
    /// elevation instead of failing it.
    ///
    /// Every result is either `Done` or `AwaitingElevation`; the caller executes
    /// each handoff and resumes it through [`Session::resume_after_elevation`].
    pub async fn install_many_with_elevation(
        &self,
        plans: Vec<InstallPlan>,
    ) -> Vec<Result<InstallOutcome>> {
        let count = plans.len();
        let mut set = tokio::task::JoinSet::new();
        let mut index_by_id = HashMap::with_capacity(count);

        for (index, plan) in plans.into_iter().enumerate() {
            let session = self.clone();
            let cancel = self.cancel.clone();
            let id = set
                .spawn(async move { session.install_job(plan, None, cancel, false).await })
                .id();
            index_by_id.insert(id, index);
        }

        collect_batch(set, index_by_id, count, "install job").await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_job(
        &self,
        plan: InstallPlan,
        refuse_elevation: bool,
        kind: JobKind,
        install_root_override: Option<&Path>,
        resume: Option<Journal>,
        install_id_override: Option<String>,
        cancel: CancellationToken,
    ) -> Result<InstallOutcome> {
        let software_id = plan.software().id.clone();
        let software_version = plan.software().version.to_string();
        let started = self.clock.now();
        let seq = Arc::new(AtomicU64::new(0));
        let result = self
            .run_job_inner(
                plan,
                refuse_elevation,
                kind,
                install_root_override,
                resume,
                install_id_override,
                seq.clone(),
                &cancel,
            )
            .await;

        match &result {
            Ok(InstallOutcome::Done(_)) => {
                self.log(
                    LogLevel::Info,
                    "larder::engine",
                    &format!("install finished for {software_id} {software_version}"),
                    Some(&software_id),
                    None,
                    None,
                );
                self.observe(Observation {
                    name: "install",
                    phase: ObservationPhase::Finished,
                    software_id: &software_id,
                    install_id: None,
                    artifact_id: None,
                    elapsed: Some(self.elapsed_since(started)),
                    error: None,
                });
            }
            Ok(InstallOutcome::AwaitingElevation(_)) => {
                self.observe(Observation {
                    name: "install",
                    phase: ObservationPhase::Finished,
                    software_id: &software_id,
                    install_id: None,
                    artifact_id: None,
                    elapsed: Some(self.elapsed_since(started)),
                    error: None,
                });
            }
            Err(error) => {
                let error_text = error.to_string();
                self.log(
                    LogLevel::Error,
                    "larder::engine",
                    &format!("install failed for {software_id} {software_version}: {error_text}"),
                    Some(&software_id),
                    None,
                    None,
                );
                self.observe(Observation {
                    name: "install",
                    phase: ObservationPhase::Failed,
                    software_id: &software_id,
                    install_id: None,
                    artifact_id: None,
                    elapsed: Some(self.elapsed_since(started)),
                    error: Some(&error_text),
                });
            }
        }

        if let Err(error) = &result
            && !matches!(error, Error::Cancelled)
        {
            EventEmitter {
                sink: self.event_sink.as_deref(),
                clock: self.clock.as_ref(),
                software_id: software_id.clone(),
                install_id: None,
                seq,
            }
            .emit(Phase::Failed, None);
        }

        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_job_inner(
        &self,
        plan: InstallPlan,
        refuse_elevation: bool,
        kind: JobKind,
        install_root_override: Option<&Path>,
        resume: Option<Journal>,
        install_id_override: Option<String>,
        seq: Arc<AtomicU64>,
        cancel: &CancellationToken,
    ) -> Result<InstallOutcome> {
        let software = plan.software();
        let resuming = resume.is_some();
        // Allocate the job id before the first event so every event can name
        // the job it belongs to.
        let install_id = match &resume {
            Some(journal) => journal.install_id.clone(),
            None => install_id_override.unwrap_or_else(new_install_id),
        };
        // Register before the orphan check: journals of sibling jobs in this
        // session (including suspended handoffs) must not be treated as orphans.
        let active_job = ActiveJobGuard::register(self.active_jobs.clone(), install_id.clone());
        let mut events = EventEmitter {
            sink: self.event_sink.as_deref(),
            clock: self.clock.as_ref(),
            software_id: software.id.clone(),
            install_id: Some(install_id.clone()),
            seq,
        };

        let fetcher = self
            .fetcher
            .as_ref()
            .ok_or_else(|| Error::Configuration("fetcher is required".to_owned()))?;
        let work_dir = self
            .work_dir
            .as_ref()
            .ok_or_else(|| Error::Configuration("work_dir is required".to_owned()))?;

        if cancel.is_cancelled() {
            events.emit(Phase::Cancelled, None);
            return Err(Error::Cancelled);
        }

        events.emit(Phase::Preflight, None);
        plan.validate()?;
        self.validate_source_transport(&plan)?;

        let base_root = self.resolve_base_root(&plan)?;

        if !resuming {
            if let Some(store) = &self.receipt_store {
                let orphans = store.orphan_journals().await?;
                let active = self
                    .active_jobs
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let orphans: Vec<_> = orphans
                    .into_iter()
                    .filter(|journal| !active.contains(&journal.install_id))
                    .collect();
                drop(active);
                if !orphans.is_empty() {
                    events.emit(Phase::RecoveryRequired, None);
                    return Err(Error::RecoveryRequired {
                        install_ids: orphans
                            .into_iter()
                            .map(|journal| journal.install_id)
                            .collect(),
                    });
                }
            }

            if kind == JobKind::Fresh
                && let Some(active) = self.active_receipt(&software.id, &base_root).await?
            {
                return Err(Error::AlreadyInstalled {
                    software_id: software.id.clone(),
                    version: active.software_version,
                });
            }
        }

        let (install_root, journal) = if let Some(resume) = resume {
            if resume.software_id != software.id
                || resume.software_version != software.version.to_string()
            {
                return Err(Error::Plan(format!(
                    "journal `{}` does not belong to {} {}",
                    resume.install_id, software.id, software.version
                )));
            }
            let Some(journal_base) = &resume.base_root else {
                return Err(Error::Unsupported(format!(
                    "journal `{}` has no recorded base root; only abandon is available",
                    resume.install_id
                )));
            };
            if journal_base != &base_root {
                return Err(Error::Plan(format!(
                    "journal base root `{}` does not match the plan root `{}`",
                    journal_base.display(),
                    base_root.display()
                )));
            }
            let Some(journal_root) = &resume.install_root else {
                return Err(Error::Unsupported(format!(
                    "journal `{}` has no recorded install root; only abandon is available",
                    resume.install_id
                )));
            };
            if !journal_root.starts_with(&base_root) || journal_root == &base_root {
                return Err(Error::Plan(format!(
                    "journal install root `{}` is not inside the plan root `{}`",
                    journal_root.display(),
                    base_root.display()
                )));
            }

            (journal_root.clone(), Some(resume))
        } else {
            let install_root = match install_root_override {
                Some(root) => root.to_path_buf(),
                None => base_root
                    .join(&software.id)
                    .join(software.version.to_string()),
            };

            // The journal records the intent (including where the job will
            // write) before the install root is created or anything else
            // mutates the system.
            let mut journal = None;
            if let Some(store) = &self.receipt_store {
                let record = Journal::new(
                    install_id.clone(),
                    software.id.clone(),
                    software.version.to_string(),
                    unix_now(),
                )
                .with_roots(base_root.clone(), install_root.clone())
                .with_staging_root(Some(install_root.join(".larder-staging")));
                store.save_journal(&record).await?;
                journal = Some(record);
            }

            (install_root, journal)
        };

        let already_completed: HashSet<String> = journal
            .as_ref()
            .map(|journal| {
                journal
                    .completed
                    .iter()
                    .map(|entry| entry.artifact_id.clone())
                    .collect()
            })
            .unwrap_or_default();

        self.log(
            LogLevel::Info,
            "larder::engine",
            &format!("install started for {} {}", software.id, software.version),
            Some(software.id.as_str()),
            Some(&install_id),
            None,
        );
        self.observe(Observation {
            name: "install",
            phase: ObservationPhase::Started,
            software_id: software.id.as_str(),
            install_id: Some(&install_id),
            artifact_id: None,
            elapsed: None,
            error: None,
        });

        // System requirements are informational in 0.1.0: the library neither
        // probes nor installs cross-software dependencies. Surface them through
        // events, the outcome, and the approval summary, but never block.
        let mut summary = format!("Install {} {}", software.name, software.version);
        if resuming {
            summary.push_str("\nresuming a crashed install");
        }
        let mut warnings = Vec::new();
        for artifact in plan.artifacts_in_install_order() {
            if already_completed.contains(&artifact.id) || artifact.requires_system.is_empty() {
                continue;
            }
            let message = format!(
                "artifact `{}` requires system components: {}",
                artifact.id,
                artifact.requires_system.join(", ")
            );
            events.emit_warning(Some(&artifact.id), &message, Some("requires_system"));
            summary.push('\n');
            summary.push_str(&message);
            warnings.push(message);
        }

        self.enforce_risk_policy(&plan, &already_completed)?;

        std::fs::create_dir_all(&install_root)?;
        let install_root = install_root.as_path();
        let mut staged = Vec::new();

        for artifact in plan.artifacts_in_install_order() {
            if already_completed.contains(&artifact.id) {
                continue;
            }
            if cancel.is_cancelled() {
                events.emit(Phase::Cancelled, Some(&artifact.id));
                return Err(Error::Cancelled);
            }

            #[cfg(feature = "sources")]
            let resolved_artifact = match self.resolve_source(artifact, software).await {
                Ok(resolved) => resolved,
                Err(error) => {
                    skip_optional(artifact, error, &mut events, &mut warnings)?;
                    continue;
                }
            };
            #[cfg(feature = "sources")]
            let artifact = resolved_artifact.as_ref();

            events.emit(Phase::Fetching, Some(&artifact.id));
            let fetch_started = self.clock.now();
            self.observe(Observation {
                name: "fetch",
                phase: ObservationPhase::Started,
                software_id: software.id.as_str(),
                install_id: Some(&install_id),
                artifact_id: Some(&artifact.id),
                elapsed: None,
                error: None,
            });

            let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
            let progress_sink = ChannelProgressSink {
                tx: progress_tx,
                clock: self.clock.clone(),
            };
            let request = FetchRequest {
                artifact,
                destination_dir: work_dir,
                progress: &progress_sink,
            };
            let mut fetch = Box::pin(fetcher.fetch(request));
            let mut coalescer = ProgressCoalescer::new();

            let fetch_result = loop {
                tokio::select! {
                    result = &mut fetch => break result,
                    Some(update) = progress_rx.recv() => {
                        if coalescer.accept(&update) {
                            events.emit_progress(Some(&artifact.id), update.progress, update.at);
                        }
                    }
                    _ = cancel.cancelled() => {
                        events.emit(Phase::Cancelled, Some(&artifact.id));
                        return Err(Error::Cancelled);
                    }
                }
            };

            let fetched = match fetch_result {
                Ok(fetched) => {
                    self.log_artifact_success(
                        &software.id,
                        &install_id,
                        &artifact.id,
                        "fetch",
                        "fetched",
                        fetch_started,
                    );
                    fetched
                }
                Err(error) => {
                    self.log_artifact_failure(
                        &software.id,
                        &install_id,
                        &artifact.id,
                        "fetch",
                        "fetch",
                        fetch_started,
                        &error,
                    );
                    skip_optional(artifact, error, &mut events, &mut warnings)?;
                    continue;
                }
            };

            while let Ok(update) = progress_rx.try_recv() {
                if coalescer.accept(&update) {
                    events.emit_progress(Some(&artifact.id), update.progress, update.at);
                }
            }

            if cancel.is_cancelled() {
                events.emit(Phase::Cancelled, Some(&artifact.id));
                return Err(Error::Cancelled);
            }

            events.emit(Phase::Verifying, Some(&artifact.id));
            let verify_started = self.clock.now();
            self.observe(Observation {
                name: "verify",
                phase: ObservationPhase::Started,
                software_id: software.id.as_str(),
                install_id: Some(&install_id),
                artifact_id: Some(&artifact.id),
                elapsed: None,
                error: None,
            });

            if let Some(expected) = artifact.verify.size {
                // The actual file decides; a fetcher's self-reported size is
                // not trusted.
                let actual = std::fs::metadata(&fetched.path)?.len();
                if actual != expected {
                    let error = Error::SizeMismatch {
                        artifact: artifact.id.clone(),
                        expected,
                        actual,
                    };
                    self.log_artifact_failure(
                        &software.id,
                        &install_id,
                        &artifact.id,
                        "verify",
                        "verification",
                        verify_started,
                        &error,
                    );
                    skip_optional(artifact, error, &mut events, &mut warnings)?;
                    continue;
                }
            }

            let actual = sha256_file(&fetched.path)?;
            if !actual.eq_ignore_ascii_case(&artifact.verify.sha256) {
                let error = Error::VerifyMismatch {
                    artifact: artifact.id.clone(),
                    expected: artifact.verify.sha256.clone(),
                    actual,
                };
                self.log_artifact_failure(
                    &software.id,
                    &install_id,
                    &artifact.id,
                    "verify",
                    "verification",
                    verify_started,
                    &error,
                );
                skip_optional(artifact, error, &mut events, &mut warnings)?;
                continue;
            }

            if let Some(signature) = &artifact.verify.minisign {
                let trusted: Vec<&str> = self
                    .artifact_trusted_keys
                    .iter()
                    .map(String::as_str)
                    .collect();
                if let Err(error) =
                    crate::signature::verify_minisign_file(&fetched.path, signature, &trusted)
                {
                    self.log_artifact_failure(
                        &software.id,
                        &install_id,
                        &artifact.id,
                        "verify",
                        "verification",
                        verify_started,
                        &error,
                    );
                    skip_optional(artifact, error, &mut events, &mut warnings)?;
                    continue;
                }
            }

            self.log_artifact_success(
                &software.id,
                &install_id,
                &artifact.id,
                "verify",
                "verified",
                verify_started,
            );
            staged.push((artifact.clone(), fetched));
        }

        events.emit(Phase::Staging, None);
        let installers = self.resolve_installers(&staged)?;
        let verify_warnings = self
            .verify_staged(software, &staged, &installers, install_root, plan.scope())
            .await?;
        for message in &verify_warnings {
            events.emit_warning(None, message, Some("signature_warning"));
        }
        warnings.extend(verify_warnings);

        // Approval covers only artifacts that survived fetch/verification: a
        // skipped optional artifact must not ask the user to approve an action
        // that will not happen.
        let mut approval_risks = self.collect_risks(&staged, plan.scope());

        if self.strip_quarantine
            && staged
                .iter()
                .any(|(artifact, _)| matches!(artifact.installer, InstallerSpec::MacosDmg(_)))
        {
            match self.risk_policy.level(RiskKind::SecurityAttributeChange) {
                RiskLevel::Deny => {
                    return Err(Error::RiskDenied {
                        kind: RiskKind::SecurityAttributeChange,
                    });
                }
                RiskLevel::RequireApproval => approval_risks.push(RiskItem {
                    kind: RiskKind::SecurityAttributeChange,
                    detail: "removes the macOS quarantine attribute".to_owned(),
                }),
                RiskLevel::Allow => {}
            }
        }

        if !approval_risks.is_empty() {
            if cancel.is_cancelled() {
                events.emit(Phase::Cancelled, None);
                return Err(Error::Cancelled);
            }

            events.emit(Phase::AwaitingApproval, None);
            let broker = self
                .approval_broker
                .as_ref()
                .ok_or(Error::MissingApprovalBroker)?;
            let request = ApprovalRequest {
                id: new_request_id(),
                install_id: Some(install_id.clone()),
                software_id: software.id.clone(),
                summary_code: "install",
                summary: summary.clone(),
                risks: approval_risks,
            };

            let decision = tokio::select! {
                decision = broker.request(request) => decision,
                _ = cancel.cancelled() => {
                    events.emit(Phase::Cancelled, None);
                    return Err(Error::Cancelled);
                }
            };

            match decision {
                ApprovalDecision::Approve => self.log(
                    LogLevel::Info,
                    "larder::engine",
                    &format!("approval approved for {} {}", software.id, software.version),
                    Some(software.id.as_str()),
                    Some(&install_id),
                    None,
                ),
                ApprovalDecision::Reject => self.log(
                    LogLevel::Warn,
                    "larder::engine",
                    &format!("approval rejected for {} {}", software.id, software.version),
                    Some(software.id.as_str()),
                    Some(&install_id),
                    None,
                ),
            }

            if decision == ApprovalDecision::Reject {
                return Err(Error::ApprovalDenied {
                    software_id: software.id.clone(),
                });
            }
        }

        let mut elevation_actions = Vec::new();
        let mut elevation_artifacts = Vec::new();
        for ((artifact, fetched), installer) in staged.iter().zip(&installers) {
            let elevation = installer.elevation_actions(&InstallCtx::new(
                software,
                artifact,
                fetched,
                install_root,
                &install_root.join(".larder-staging"),
                artifact.effective_scope(plan.scope()),
            ))?;
            if let Some(elevation) = elevation {
                elevation_artifacts.push(artifact.id.clone());
                elevation_actions.extend(elevation.actions);
            }
        }

        if !elevation_artifacts.is_empty() {
            if elevation_actions.is_empty() {
                return Err(Error::Elevation(format!(
                    "software `{}` requires elevation but declares no privileged actions",
                    software.id
                )));
            }

            if refuse_elevation {
                return Err(Error::Elevation(format!(
                    "software `{}` requires elevation for artifacts: {}",
                    software.id,
                    elevation_artifacts.join(", ")
                )));
            }

            events.emit(Phase::AwaitingElevation, None);
            self.log(
                LogLevel::Info,
                "larder::engine",
                &format!("install suspended for elevation: {install_id}"),
                Some(software.id.as_str()),
                Some(&install_id),
                None,
            );
            let event_seq = events.current_seq();
            let envelope = self.build_elevation_envelope(elevation_actions, &install_id)?;
            let install_root = install_root.to_path_buf();

            return Ok(InstallOutcome::AwaitingElevation(Box::new(
                ElevationHandoff {
                    envelope,
                    plan,
                    base_root: base_root.clone(),
                    install_root,
                    install_id,
                    staged,
                    elevated_artifacts: elevation_artifacts.into_iter().collect(),
                    event_seq,
                    warnings,
                    _active_job: active_job,
                },
            )));
        }

        let elevated = HashSet::new();
        let outcome = self
            .finish_job(FinishJob {
                plan: &plan,
                base_root: &base_root,
                install_root,
                install_id: &install_id,
                staged,
                installers: &installers,
                elevated_artifacts: &elevated,
                seq: events.seq.clone(),
                cancel,
                warnings,
                journal,
            })
            .await?;
        Ok(InstallOutcome::Done(outcome))
    }

    async fn finish_job(&self, job: FinishJob<'_>) -> Result<Outcome> {
        let staging_root = job.install_root.join(".larder-staging");
        let FinishJob {
            plan,
            base_root,
            install_root,
            install_id,
            staged,
            installers,
            elevated_artifacts,
            seq,
            cancel,
            warnings,
            mut journal,
        } = job;
        let software = plan.software();
        let mut events = EventEmitter {
            sink: self.event_sink.as_deref(),
            clock: self.clock.as_ref(),
            software_id: software.id.clone(),
            install_id: Some(install_id.to_owned()),
            seq,
        };

        if cancel.is_cancelled() {
            events.emit(Phase::Cancelled, None);
            return Err(Error::Cancelled);
        }

        // Resume runs start with the artifacts the journal already proves;
        // they are never installed again but must reach the receipt.
        let mut receipt_entries: Vec<JournalArtifact> = journal
            .as_ref()
            .map(|journal| journal.completed.clone())
            .unwrap_or_default();
        if let (Some(journal), Some(store)) = (journal.as_mut(), &self.receipt_store) {
            journal.phase = JournalPhase::Installing;
            store.save_journal(journal).await?;
        }

        for ((artifact, fetched), installer) in staged.into_iter().zip(installers) {
            if cancel.is_cancelled() {
                events.emit(Phase::Cancelled, Some(&artifact.id));
                return Err(Error::Cancelled);
            }

            if elevated_artifacts.contains(&artifact.id) {
                // The elevated process executed this artifact; record it as
                // finished so the receipt covers it.
                let entry = JournalArtifact {
                    artifact_id: artifact.id,
                    kind: artifact.installer.kind().to_owned(),
                    files: Vec::new(),
                    directories: Vec::new(),
                };
                if let (Some(journal), Some(store)) = (journal.as_mut(), &self.receipt_store) {
                    journal.completed.push(entry.clone());
                    store.save_journal(journal).await?;
                }
                receipt_entries.push(entry);
                continue;
            }

            events.emit(Phase::Installing, Some(&artifact.id));
            let install_started = self.clock.now();
            self.observe(Observation {
                name: "install.artifact",
                phase: ObservationPhase::Started,
                software_id: software.id.as_str(),
                install_id: Some(install_id),
                artifact_id: Some(&artifact.id),
                elapsed: None,
                error: None,
            });
            #[cfg_attr(not(feature = "shims"), allow(unused_mut))]
            let mut installed_artifact = match installer
                .install(&InstallCtx::new(
                    software,
                    &artifact,
                    &fetched,
                    install_root,
                    &staging_root,
                    artifact.effective_scope(plan.scope()),
                ))
                .await
            {
                Ok(installed) => installed,
                Err(error) => {
                    let message = error.to_string();
                    self.log(
                        LogLevel::Error,
                        "larder::engine",
                        &format!("artifact `{}` install failed: {message}", artifact.id),
                        Some(software.id.as_str()),
                        Some(install_id),
                        Some(&artifact.id),
                    );
                    self.observe(Observation {
                        name: "install.artifact",
                        phase: ObservationPhase::Failed,
                        software_id: software.id.as_str(),
                        install_id: Some(install_id),
                        artifact_id: Some(&artifact.id),
                        elapsed: Some(self.elapsed_since(install_started)),
                        error: Some(&message),
                    });
                    if self.auto_rollback {
                        self.rollback_failed_job(journal.as_ref(), install_root)
                            .await;
                    }
                    return Err(error);
                }
            };

            if self.strip_quarantine && matches!(artifact.installer, InstallerSpec::MacosDmg(_)) {
                installer
                    .strip_quarantine(&QuarantineCtx {
                        artifact: &artifact,
                        install_root,
                        installed: &installed_artifact,
                    })
                    .await?;
            }

            #[cfg(feature = "shims")]
            {
                let (shim_files, shim_directories) = create_shims(&artifact, install_root)?;
                installed_artifact.files.extend(shim_files);
                installed_artifact.directories.extend(shim_directories);
            }

            self.log_artifact_success(
                software.id.as_str(),
                install_id,
                &artifact.id,
                "install.artifact",
                "installed",
                install_started,
            );
            events.emit(Phase::VerifyInstall, Some(&artifact.id));
            let entry = journal_artifact(&artifact, &installed_artifact, install_root)?;
            if let (Some(journal), Some(store)) = (journal.as_mut(), &self.receipt_store) {
                journal.completed.push(entry.clone());
                store.save_journal(journal).await?;
            }
            receipt_entries.push(entry);
        }

        if let (Some(journal), Some(store)) = (journal.as_mut(), &self.receipt_store) {
            journal.phase = JournalPhase::Committing;
            store.save_journal(journal).await?;
        }

        let paths = InstalledPaths {
            install_root: install_root.to_path_buf(),
            files: receipt_entries
                .iter()
                .flat_map(|entry| entry.files.iter().map(|file| install_root.join(&file.path)))
                .collect(),
        };

        events.emit(Phase::Committing, None);
        let receipt_id = if let Some(store) = &self.receipt_store {
            let commit_started = self.clock.now();
            self.observe(Observation {
                name: "commit",
                phase: ObservationPhase::Started,
                software_id: software.id.as_str(),
                install_id: Some(install_id),
                artifact_id: None,
                elapsed: None,
                error: None,
            });
            let receipt = build_receipt(
                install_id.to_owned(),
                plan,
                software,
                install_root,
                &receipt_entries,
            )?;
            store.save(&receipt).await?;
            self.log(
                LogLevel::Info,
                "larder::engine",
                &format!("receipt written for install {install_id}"),
                Some(software.id.as_str()),
                Some(install_id),
                None,
            );
            self.observe(Observation {
                name: "commit",
                phase: ObservationPhase::Finished,
                software_id: software.id.as_str(),
                install_id: Some(install_id),
                artifact_id: None,
                elapsed: Some(self.elapsed_since(commit_started)),
                error: None,
            });
            Some(install_id.to_owned())
        } else {
            None
        };

        let environment = build_environment(plan, install_root, &receipt_entries);

        write_state(
            install_root,
            &StateFile {
                schema_version: STATE_SCHEMA_VERSION,
                install_id: install_id.to_owned(),
                software_id: software.id.clone(),
                software_version: software.version.to_string(),
                scope: plan.scope(),
                base_root: Some(base_root.to_path_buf()),
                environment: Some(environment.clone()),
                user_data: plan.software().user_data.clone(),
                installed_at_unix: unix_now(),
            },
        )?;

        if let Some(store) = &self.receipt_store {
            store.clear_journal(install_id).await?;
        }
        // The job succeeded; nothing in the staging root is needed anymore.
        let _ = std::fs::remove_dir_all(install_root.join(".larder-staging"));
        events.emit(Phase::Cleanup, None);

        let installed = receipt_entries
            .into_iter()
            .map(|entry| entry.artifact_id)
            .collect();

        events.emit(Phase::Done, None);
        Ok(Outcome {
            installed,
            receipt_id,
            environment,
            warnings,
            paths,
        })
    }

    /// Best-effort rollback of a failed install when `auto_rollback` is on.
    ///
    /// Only files whose hash still matches the journal are deleted, and the
    /// journal is cleared only when every recorded file was handled. A vendor
    /// install that may own system state is never rolled back automatically.
    async fn rollback_failed_job(&self, journal: Option<&Journal>, install_root: &Path) {
        let Some(journal) = journal else {
            return;
        };

        if journal
            .completed
            .iter()
            .any(|entry| is_system_install_kind(&entry.kind))
        {
            self.log(
                LogLevel::Warn,
                "larder::engine",
                "auto rollback skipped: a vendor install may own system state",
                Some(&journal.software_id),
                Some(&journal.install_id),
                None,
            );
            return;
        }

        let mut complete = true;
        for entry in journal.completed.iter().rev() {
            for file in &entry.files {
                let path = install_root.join(&file.path);
                if !path.exists() {
                    continue;
                }
                match sha256_file(&path) {
                    Ok(actual) if actual.eq_ignore_ascii_case(&file.sha256) => {
                        if std::fs::remove_file(&path).is_err() {
                            complete = false;
                        }
                    }
                    _ => complete = false,
                }
            }

            let mut directories: Vec<&PathBuf> = entry.directories.iter().collect();
            directories.sort_by_key(|directory| std::cmp::Reverse(directory.components().count()));
            for directory in directories {
                let _ = std::fs::remove_dir(install_root.join(directory));
            }
        }

        if !complete {
            self.log(
                LogLevel::Warn,
                "larder::engine",
                "auto rollback left the journal because a file could not be removed",
                Some(&journal.software_id),
                Some(&journal.install_id),
                None,
            );
            return;
        }

        let _ = std::fs::remove_dir_all(install_root.join(".larder-staging"));

        if let Some(store) = &self.receipt_store
            && let Err(error) = store.clear_journal(&journal.install_id).await
        {
            self.log(
                LogLevel::Warn,
                "larder::engine",
                &format!("auto rollback could not clear the journal: {error}"),
                Some(&journal.software_id),
                Some(&journal.install_id),
                None,
            );
            return;
        }

        let _ = std::fs::remove_dir(install_root);
        self.log(
            LogLevel::Info,
            "larder::engine",
            "auto rollback removed the failed job's files",
            Some(&journal.software_id),
            Some(&journal.install_id),
            None,
        );
    }

    /// Continues a suspended job after the caller executed its envelope in an elevated process.
    pub async fn resume_after_elevation(
        &self,
        handoff: ElevationHandoff,
        result: ElevationResult,
    ) -> Result<Outcome> {
        let base_root = handoff.base_root.clone();
        let _guard = self
            .begin_job(
                Some(handoff.plan.software().id.as_str()),
                Some(&base_root),
                true,
            )
            .await?;
        self.finish_elevated_install(handoff, result).await
    }

    /// Finishes a suspended install without acquiring job locks; the caller holds them.
    async fn finish_elevated_install(
        &self,
        handoff: ElevationHandoff,
        result: ElevationResult,
    ) -> Result<Outcome> {
        let expected = handoff.envelope.plan.actions.len();
        if result.executed_actions != expected {
            return Err(Error::Elevation(format!(
                "elevation result executed {} actions but {expected} were approved",
                result.executed_actions
            )));
        }

        let base_root = handoff.base_root.clone();
        let installers = self.resolve_installers(&handoff.staged)?;
        let journal = match &self.receipt_store {
            Some(store) => store.load_journal(&handoff.install_id).await?,
            None => None,
        };
        self.finish_job(FinishJob {
            plan: &handoff.plan,
            base_root: &base_root,
            install_root: &handoff.install_root,
            install_id: &handoff.install_id,
            staged: handoff.staged,
            installers: &installers,
            elevated_artifacts: &handoff.elevated_artifacts,
            seq: Arc::new(AtomicU64::new(handoff.event_seq)),
            cancel: &self.cancel,
            warnings: handoff.warnings,
            journal,
        })
        .await
    }

    fn build_elevation_envelope(
        &self,
        actions: Vec<ElevationAction>,
        install_id: &str,
    ) -> Result<ElevationEnvelope> {
        let expires_at_unix = self.now_unix() + self.elevation_ttl.as_secs();
        let envelope = ElevationEnvelope::new(
            ElevationPlan::new(actions),
            format!("{install_id}-{expires_at_unix}"),
            expires_at_unix,
        )?;

        #[cfg(feature = "hmac")]
        match &self.elevation_mac_key {
            Some(key) => envelope.with_mac(key),
            None => Ok(envelope),
        }
        #[cfg(not(feature = "hmac"))]
        Ok(envelope)
    }

    fn now_unix(&self) -> u64 {
        self.clock
            .now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or_default()
    }

    /// Persists the resolved environment of an installed software for the user scope.
    pub async fn persist_environment(&self, install_id: &str) -> Result<PersistOutcome> {
        let store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;
        let receipt = store.load(install_id).await?;
        let environment_store = self
            .environment_store
            .as_ref()
            .ok_or_else(|| Error::Configuration("environment store is required".to_owned()))?;

        let state = read_state(&receipt.install_root)?
            .filter(|state| state.install_id == receipt.install_id)
            .ok_or_else(|| {
                Error::Configuration(
                    "install state is missing; reinstall to persist its environment".to_owned(),
                )
            })?;

        if state.scope != Scope::User {
            return Err(Error::Unsupported(format!(
                "environment persistence is only supported for user scope (got {:?})",
                state.scope
            )));
        }

        let environment = state.environment.clone().ok_or_else(|| {
            Error::Configuration("install state has no resolved environment".to_owned())
        })?;

        if store.load_environment(install_id).await?.is_some() {
            return Err(Error::Configuration(
                "environment is already persisted for this install".to_owned(),
            ));
        }

        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }

        match self.risk_policy.level(RiskKind::PersistEnvironment) {
            RiskLevel::Deny => {
                return Err(Error::RiskDenied {
                    kind: RiskKind::PersistEnvironment,
                });
            }
            RiskLevel::RequireApproval => {
                let broker = self
                    .approval_broker
                    .as_ref()
                    .ok_or(Error::MissingApprovalBroker)?;
                let request = ApprovalRequest {
                    id: new_request_id(),
                    install_id: Some(receipt.install_id.clone()),
                    software_id: receipt.software_id.clone(),
                    summary_code: "persist_environment",
                    summary: format!(
                        "Persist environment for {} {}",
                        receipt.software_id, receipt.software_version
                    ),
                    risks: vec![RiskItem {
                        kind: RiskKind::PersistEnvironment,
                        detail: "writes user environment variables".to_owned(),
                    }],
                };

                let decision = tokio::select! {
                    decision = broker.request(request) => decision,
                    _ = self.cancel.cancelled() => return Err(Error::Cancelled),
                };

                if decision == ApprovalDecision::Reject {
                    return Err(Error::ApprovalDenied {
                        software_id: receipt.software_id.clone(),
                    });
                }
            }
            RiskLevel::Allow => {}
        }

        let mut changes = Vec::new();
        for (name, value) in &environment.vars {
            let previous = environment_store.get(name).await?;
            changes.push(EnvironmentChange {
                name: name.clone(),
                previous,
                written: value.clone(),
            });
        }

        if !environment.path.is_empty() {
            let previous = environment_store.get("PATH").await?;
            let baseline = match &previous {
                Some(value) => value.clone(),
                None => match std::env::var_os("PATH") {
                    Some(value) => value.into_string().map_err(|_| {
                        Error::Configuration("PATH contains non-Unicode entries".to_owned())
                    })?,
                    None => String::new(),
                },
            };
            let mut entries: Vec<PathBuf> = std::env::split_paths(&baseline).collect();
            for path in &environment.path {
                if !entries.contains(path) {
                    entries.push(path.clone());
                }
            }

            let joined = std::env::join_paths(&entries)
                .map_err(|error| Error::Configuration(format!("invalid PATH entry: {error}")))?;
            let written = joined.into_string().map_err(|_| {
                Error::Configuration("PATH contains non-Unicode entries".to_owned())
            })?;
            changes.push(EnvironmentChange {
                name: "PATH".to_owned(),
                previous,
                written,
            });
        }

        store
            .save_environment(&EnvironmentRecord {
                schema_version: ENVIRONMENT_SCHEMA_VERSION,
                install_id: receipt.install_id.clone(),
                changes: changes.clone(),
            })
            .await?;

        for change in &changes {
            environment_store.set(&change.name, &change.written).await?;
        }

        Ok(PersistOutcome {
            written: changes.into_iter().map(|change| change.name).collect(),
        })
    }

    /// Uninstalls one recorded install, deleting only files that still match.
    pub async fn uninstall(&self, install_id: &str) -> Result<UninstallOutcome> {
        let store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;
        let receipt = store.load(install_id).await?;
        validate_receipt_paths(&receipt)?;

        let state = owned_state(&receipt)?;
        let _guard = match state.as_ref().and_then(|state| state.base_root.as_deref()) {
            Some(base_root) => Some(self.begin_job(None, Some(base_root), false).await?),
            None => None,
        };

        self.uninstall_receipt(receipt).await
    }

    /// Uninstalls one recorded install, suspending when a Machine-scope vendor
    /// uninstaller requires elevation.
    pub async fn uninstall_with_elevation(
        &self,
        install_id: &str,
    ) -> Result<ElevationUninstallOutcome> {
        let store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;
        let receipt = store.load(install_id).await?;
        validate_receipt_paths(&receipt)?;

        let state = owned_state(&receipt)?;
        let _guard = match state.as_ref().and_then(|state| state.base_root.as_deref()) {
            Some(base_root) => Some(self.begin_job(None, Some(base_root), false).await?),
            None => None,
        };

        let needs_elevation = receipt
            .uninstall
            .iter()
            .any(|descriptor| descriptor.scope() == Scope::Machine);
        if !needs_elevation {
            return Ok(ElevationUninstallOutcome::Done(
                self.uninstall_receipt(receipt).await?,
            ));
        }

        let mut actions = Vec::new();
        for descriptor in receipt.uninstall.iter().rev() {
            let installer = self.installer_for(descriptor.kind())?;
            let plan = installer.uninstall_elevation_actions(&UninstallCtx {
                software_id: &receipt.software_id,
                version: &receipt.software_version,
                scope: descriptor.scope(),
                install_root: &receipt.install_root,
                descriptor,
            })?;
            let Some(plan) = plan else {
                return Err(Error::Elevation(format!(
                    "installer `{}` cannot elevate a vendor uninstall",
                    descriptor.kind()
                )));
            };
            actions.extend(plan.actions);
        }

        if actions.is_empty() {
            return Err(Error::Elevation(format!(
                "software `{}` requires elevation but declares no privileged uninstall actions",
                receipt.software_id
            )));
        }

        self.approve_elevated_uninstall(&receipt).await?;

        let envelope = self.build_elevation_envelope(actions, &receipt.install_id)?;
        let user_data_actions = self
            .plan_user_data(
                state.as_ref(),
                &receipt.software_id,
                &receipt.install_id,
                &receipt.install_root,
            )
            .await?;

        Ok(ElevationUninstallOutcome::AwaitingElevation(Box::new(
            UninstallHandoff {
                envelope,
                receipt,
                user_data_actions,
            },
        )))
    }

    /// Continues a suspended uninstall after its envelope was executed.
    pub async fn resume_uninstall_after_elevation(
        &self,
        handoff: UninstallHandoff,
        result: ElevationResult,
    ) -> Result<UninstallOutcome> {
        let expected = handoff.envelope.plan.actions.len();
        if result.executed_actions != expected {
            return Err(Error::Elevation(format!(
                "elevation result executed {} actions but {expected} were approved",
                result.executed_actions
            )));
        }

        let receipt = handoff.receipt;
        let state = owned_state(&receipt)?;
        let _guard = match state.as_ref().and_then(|state| state.base_root.as_deref()) {
            Some(base_root) => Some(self.begin_job(None, Some(base_root), false).await?),
            None => None,
        };

        self.finish_uninstall(&receipt, handoff.user_data_actions)
            .await
    }

    async fn uninstall_receipt(&self, receipt: Receipt) -> Result<UninstallOutcome> {
        let _store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;
        validate_receipt_paths(&receipt)?;

        if receipt
            .uninstall
            .iter()
            .any(|descriptor| descriptor.scope() == Scope::Machine)
        {
            return Err(Error::Elevation(
                "machine-scope vendor uninstall requires an elevated process".to_owned(),
            ));
        }

        let owned_state = owned_state(&receipt)?;
        let user_data_actions = self
            .plan_user_data(
                owned_state.as_ref(),
                &receipt.software_id,
                &receipt.install_id,
                &receipt.install_root,
            )
            .await?;

        for descriptor in receipt.uninstall.iter().rev() {
            let installer = self.installer_for(descriptor.kind())?;
            installer
                .uninstall(&UninstallCtx {
                    software_id: &receipt.software_id,
                    version: &receipt.software_version,
                    scope: descriptor.scope(),
                    install_root: &receipt.install_root,
                    descriptor,
                })
                .await?;
        }

        self.finish_uninstall(&receipt, user_data_actions).await
    }

    async fn finish_uninstall(
        &self,
        receipt: &Receipt,
        user_data_actions: Vec<(PathBuf, UserDataDecision)>,
    ) -> Result<UninstallOutcome> {
        let store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;
        let owned_state = owned_state(receipt)?;

        let mut events = EventEmitter {
            sink: self.event_sink.as_deref(),
            clock: self.clock.as_ref(),
            software_id: receipt.software_id.clone(),
            install_id: Some(receipt.install_id.clone()),
            seq: Arc::new(AtomicU64::new(0)),
        };
        events.emit(Phase::Uninstalling, None);

        let started = self.clock.now();
        self.log(
            LogLevel::Info,
            "larder::engine",
            &format!(
                "uninstall started for {} {}",
                receipt.software_id, receipt.software_version
            ),
            Some(receipt.software_id.as_str()),
            Some(receipt.install_id.as_str()),
            None,
        );
        self.observe(Observation {
            name: "uninstall",
            phase: ObservationPhase::Started,
            software_id: receipt.software_id.as_str(),
            install_id: Some(receipt.install_id.as_str()),
            artifact_id: None,
            elapsed: None,
            error: None,
        });

        let mut paths = Vec::with_capacity(receipt.files.len());
        for file in &receipt.files {
            paths.push(receipt.install_root.join(&file.path));
        }
        let processes_using = match &self.process_inspector {
            Some(inspector) => match inspector.processes_using(&paths).await {
                Ok(usages) => usages,
                Err(Error::Unsupported(_)) => Vec::new(),
                Err(error) => return Err(error),
            },
            None => Vec::new(),
        };

        let shared = shared_files(receipt, store.as_ref()).await?;

        let mut deleted = Vec::new();
        let mut kept = Vec::new();
        let mut missing = Vec::new();

        for file in &receipt.files {
            let path = receipt.install_root.join(&file.path);

            if !path.exists() {
                missing.push(file.path.clone());
                continue;
            }

            if shared.contains(&file.path) {
                kept.push(file.path.clone());
                continue;
            }

            let actual = sha256_file(&path)?;
            if actual.eq_ignore_ascii_case(&file.sha256) {
                std::fs::remove_file(&path)?;
                deleted.push(file.path.clone());
                continue;
            }

            let decision = match &self.conflict_resolver {
                Some(resolver) => {
                    resolver
                        .resolve(Conflict {
                            install_id: receipt.install_id.clone(),
                            path: path.clone(),
                            expected_sha256: file.sha256.clone(),
                            actual_sha256: actual,
                        })
                        .await
                }
                None => ConflictDecision::Keep,
            };

            match decision {
                ConflictDecision::Keep => kept.push(file.path.clone()),
                ConflictDecision::Delete => {
                    std::fs::remove_file(&path)?;
                    deleted.push(file.path.clone());
                }
            }
        }

        let mut directories = receipt.directories.clone();
        directories.sort_by_key(|directory| std::cmp::Reverse(directory.components().count()));

        let mut removed_directories = Vec::new();
        for relative in directories {
            let path = receipt.install_root.join(&relative);
            match std::fs::remove_dir(&path) {
                Ok(()) => removed_directories.push(relative),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {}
            }
        }

        let mut install_root_removed = false;
        if owned_state.is_some() && is_only_state_file(&receipt.install_root)? {
            match std::fs::remove_file(receipt.install_root.join("state.json")) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }

            match std::fs::remove_dir(&receipt.install_root) {
                Ok(()) => install_root_removed = true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {}
            }
        }

        let mut environment_reverted = Vec::new();
        let mut environment_conflicts = Vec::new();
        if let Some(record) = store.load_environment(&receipt.install_id).await? {
            for change in record.changes {
                let Some(environment_store) = &self.environment_store else {
                    environment_conflicts.push(change.name);
                    continue;
                };

                let current = environment_store.get(&change.name).await?;
                if current.as_deref() != Some(change.written.as_str()) {
                    environment_conflicts.push(change.name);
                    continue;
                }

                match &change.previous {
                    Some(previous) => environment_store.set(&change.name, previous).await?,
                    None => environment_store.remove(&change.name).await?,
                }
                environment_reverted.push(change.name);
            }
        }

        let mut user_data_deleted = Vec::new();
        let mut user_data_kept = Vec::new();
        for (path, decision) in user_data_actions {
            match decision {
                UserDataDecision::Keep => user_data_kept.push(path),
                UserDataDecision::Delete => {
                    let metadata = match std::fs::symlink_metadata(&path) {
                        Ok(metadata) => metadata,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(error) => return Err(error.into()),
                    };

                    if metadata.is_dir() && !metadata.file_type().is_symlink() {
                        std::fs::remove_dir_all(&path)?;
                    } else {
                        std::fs::remove_file(&path)?;
                    }
                    user_data_deleted.push(path);
                }
            }
        }

        store.mark_removed(&receipt.install_id).await?;
        events.emit(Phase::Cleanup, None);
        events.emit(Phase::Done, None);

        self.log(
            LogLevel::Info,
            "larder::engine",
            &format!(
                "uninstall finished for {} {}",
                receipt.software_id, receipt.software_version
            ),
            Some(receipt.software_id.as_str()),
            Some(receipt.install_id.as_str()),
            None,
        );
        self.observe(Observation {
            name: "uninstall",
            phase: ObservationPhase::Finished,
            software_id: receipt.software_id.as_str(),
            install_id: Some(receipt.install_id.as_str()),
            artifact_id: None,
            elapsed: Some(self.elapsed_since(started)),
            error: None,
        });

        Ok(UninstallOutcome {
            deleted,
            kept,
            missing,
            removed_directories,
            install_root_removed,
            environment_reverted,
            environment_conflicts,
            user_data_deleted,
            user_data_kept,
            processes_using,
        })
    }

    /// Resumes a crashed or cancelled install from its journal.
    ///
    /// Artifacts recorded as finished are neither fetched nor installed again.
    /// When the receipt was already committed, only the state file and journal
    /// are repaired. Returns `AwaitingElevation` when a remaining artifact
    /// needs privileged actions.
    pub async fn resume_recovery(
        &self,
        plan: InstallPlan,
        install_id: &str,
    ) -> Result<InstallOutcome> {
        let store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;
        let journal = store.load_journal(install_id).await?.ok_or_else(|| {
            Error::Receipt(format!("no journal recorded for install `{install_id}`"))
        })?;

        if journal.schema_version != JOURNAL_SCHEMA_VERSION
            || journal.base_root.is_none()
            || journal.install_root.is_none()
        {
            return Err(Error::Unsupported(format!(
                "journal `{install_id}` predates recovery support; only abandon is available"
            )));
        }

        let software_id = journal.software_id.clone();
        self.log(
            LogLevel::Info,
            "larder::engine",
            &format!("resume started for install {install_id}"),
            Some(software_id.as_str()),
            Some(install_id),
            None,
        );
        self.observe(Observation {
            name: "recovery.resume",
            phase: ObservationPhase::Started,
            software_id: software_id.as_str(),
            install_id: Some(install_id),
            artifact_id: None,
            elapsed: None,
            error: None,
        });

        let base_root = self.resolve_base_root(&plan)?;
        let _guard = self
            .begin_job(Some(plan.software().id.as_str()), Some(&base_root), true)
            .await?;

        // A crash between the receipt write and the journal cleanup only
        // needs the state file and the journal repaired.
        match store.load(install_id).await {
            Ok(receipt) => {
                return self
                    .finish_committed_recovery(plan, &journal, &receipt)
                    .await;
            }
            Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let result = self
            .run_job(
                plan,
                false,
                JobKind::Fresh,
                None,
                Some(journal),
                None,
                self.cancel.clone(),
            )
            .await;
        if result.is_ok() {
            self.log(
                LogLevel::Info,
                "larder::engine",
                &format!("resume finished for install {install_id}"),
                Some(software_id.as_str()),
                Some(install_id),
                None,
            );
            self.observe(Observation {
                name: "recovery.resume",
                phase: ObservationPhase::Finished,
                software_id: software_id.as_str(),
                install_id: Some(install_id),
                artifact_id: None,
                elapsed: None,
                error: None,
            });
        }
        result
    }

    async fn finish_committed_recovery(
        &self,
        plan: InstallPlan,
        journal: &Journal,
        receipt: &Receipt,
    ) -> Result<InstallOutcome> {
        let software = plan.software();
        if receipt.software_id != software.id
            || receipt.software_version != software.version.to_string()
        {
            return Err(Error::Plan(format!(
                "receipt `{}` does not belong to {} {}",
                receipt.install_id, software.id, software.version
            )));
        }

        let install_root = journal.install_root.clone().ok_or_else(|| {
            Error::Unsupported(format!(
                "journal `{}` has no recorded install root; only abandon is available",
                journal.install_id
            ))
        })?;
        if receipt.install_root != install_root {
            return Err(Error::Plan(format!(
                "receipt install root `{}` does not match the journal `{}`",
                receipt.install_root.display(),
                install_root.display()
            )));
        }

        let store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;

        let mut events = EventEmitter {
            sink: self.event_sink.as_deref(),
            clock: self.clock.as_ref(),
            software_id: software.id.clone(),
            install_id: Some(journal.install_id.clone()),
            seq: Arc::new(AtomicU64::new(0)),
        };
        events.emit(Phase::Preflight, None);

        let entries = journal.completed.clone();
        let environment = build_environment(&plan, &install_root, &entries);
        write_state(
            &install_root,
            &StateFile {
                schema_version: STATE_SCHEMA_VERSION,
                install_id: receipt.install_id.clone(),
                software_id: receipt.software_id.clone(),
                software_version: receipt.software_version.clone(),
                scope: receipt.scope,
                base_root: journal.base_root.clone(),
                environment: Some(environment.clone()),
                user_data: plan.software().user_data.clone(),
                installed_at_unix: receipt.installed_at_unix,
            },
        )?;
        store.clear_journal(&receipt.install_id).await?;

        events.emit(Phase::Done, None);
        Ok(InstallOutcome::Done(Outcome {
            installed: entries
                .iter()
                .map(|entry| entry.artifact_id.clone())
                .collect(),
            receipt_id: Some(receipt.install_id.clone()),
            environment,
            warnings: Vec::new(),
            paths: InstalledPaths {
                install_root: install_root.clone(),
                files: entries
                    .iter()
                    .flat_map(|entry| entry.files.iter().map(|file| install_root.join(&file.path)))
                    .collect(),
            },
        }))
    }

    /// Rolls back a crashed install using its journal.
    ///
    /// Only files the journal proves belong to this install are removed, and
    /// only while their hash still matches. A root still owned by an active
    /// receipt is never touched. System-level vendor installs (MSI, system
    /// packages, PKG) cannot be undone from file records and are refused so
    /// the caller can uninstall them manually and then abandon.
    pub async fn rollback_recovery(&self, install_id: &str) -> Result<RollbackReport> {
        let store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;
        let journal = store.load_journal(install_id).await?.ok_or_else(|| {
            Error::Receipt(format!("no journal recorded for install `{install_id}`"))
        })?;

        if journal.schema_version != JOURNAL_SCHEMA_VERSION {
            return Err(Error::Unsupported(format!(
                "journal `{install_id}` predates recovery support; only abandon is available"
            )));
        }
        let (Some(base_root), Some(install_root)) = (&journal.base_root, &journal.install_root)
        else {
            return Err(Error::Unsupported(format!(
                "journal `{install_id}` has no recorded roots; only abandon is available"
            )));
        };
        let started = self.clock.now();
        self.log(
            LogLevel::Info,
            "larder::engine",
            &format!("rollback started for install {install_id}"),
            Some(journal.software_id.as_str()),
            Some(install_id),
            None,
        );
        self.observe(Observation {
            name: "recovery.rollback",
            phase: ObservationPhase::Started,
            software_id: journal.software_id.as_str(),
            install_id: Some(install_id),
            artifact_id: None,
            elapsed: None,
            error: None,
        });
        if !install_root.starts_with(base_root) || install_root == base_root {
            return Err(Error::Plan(format!(
                "journal install root `{}` is not inside the journal base root `{}`",
                install_root.display(),
                base_root.display()
            )));
        }

        for entry in &journal.completed {
            if entry.files.is_empty()
                && entry.directories.is_empty()
                && is_system_install_kind(&entry.kind)
            {
                return Err(Error::Unsupported(format!(
                    "artifact `{}` used `{}`, which installs outside the install root; uninstall it manually, then abandon the journal",
                    entry.artifact_id, entry.kind
                )));
            }
        }

        if let Some(receipt) = store
            .list()
            .await?
            .into_iter()
            .find(|receipt| receipt.install_root == *install_root)
        {
            return Err(Error::Conflict(format!(
                "install root `{}` is still owned by receipt `{}`; uninstall it first or abandon the journal",
                install_root.display(),
                receipt.install_id
            )));
        }

        match self.risk_policy.level(RiskKind::DestructiveDelete) {
            RiskLevel::Deny => {
                return Err(Error::RiskDenied {
                    kind: RiskKind::DestructiveDelete,
                });
            }
            RiskLevel::RequireApproval => {
                let broker = self
                    .approval_broker
                    .as_ref()
                    .ok_or(Error::MissingApprovalBroker)?;
                let request = ApprovalRequest {
                    id: new_request_id(),
                    install_id: Some(install_id.to_owned()),
                    software_id: journal.software_id.clone(),
                    summary_code: "rollback_recovery",
                    summary: format!("Roll back crashed install `{install_id}`"),
                    risks: vec![RiskItem {
                        kind: RiskKind::DestructiveDelete,
                        detail: format!(
                            "delete files recorded by the journal under `{}`",
                            install_root.display()
                        ),
                    }],
                };
                if broker.request(request).await == ApprovalDecision::Reject {
                    return Err(Error::ApprovalDenied {
                        software_id: journal.software_id.clone(),
                    });
                }
            }
            RiskLevel::Allow => {}
        }

        let mut report = RollbackReport {
            deleted: Vec::new(),
            kept: Vec::new(),
            missing: Vec::new(),
            removed_directories: Vec::new(),
            install_root_removed: false,
        };

        if let Some(state) = read_state(install_root)?
            && state.install_id == install_id
        {
            match std::fs::remove_file(install_root.join("state.json")) {
                Ok(()) => report.deleted.push(PathBuf::from("state.json")),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }

        for entry in journal.completed.iter().rev() {
            for file in entry.files.iter().rev() {
                if !is_safe_journal_path(&file.path) {
                    return Err(Error::UnsafeReceiptPath {
                        path: file.path.display().to_string(),
                    });
                }

                let path = install_root.join(&file.path);
                if !path.exists() {
                    report.missing.push(file.path.clone());
                    continue;
                }

                let actual = sha256_file(&path)?;
                if actual.eq_ignore_ascii_case(&file.sha256) {
                    std::fs::remove_file(&path)?;
                    report.deleted.push(file.path.clone());
                } else {
                    report.kept.push(file.path.clone());
                }
            }
        }

        let mut directories: HashSet<PathBuf> = HashSet::new();
        for entry in &journal.completed {
            for directory in &entry.directories {
                if !is_safe_journal_path(directory) {
                    return Err(Error::UnsafeReceiptPath {
                        path: directory.display().to_string(),
                    });
                }
                directories.insert(directory.clone());
            }
        }
        let mut directories: Vec<PathBuf> = directories.into_iter().collect();
        directories.sort_by_key(|directory| std::cmp::Reverse(directory.components().count()));
        for relative in directories {
            match std::fs::remove_dir(install_root.join(&relative)) {
                Ok(()) => report.removed_directories.push(relative),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                // A non-empty directory is kept: its remaining files are not
                // provably ours.
                Err(_) => {}
            }
        }

        report.install_root_removed = std::fs::remove_dir(install_root).is_ok();
        remove_staging_root(&journal)?;
        store.clear_journal(install_id).await?;

        self.log(
            LogLevel::Info,
            "larder::engine",
            &format!("rollback finished for install {install_id}"),
            Some(journal.software_id.as_str()),
            Some(install_id),
            None,
        );
        self.observe(Observation {
            name: "recovery.rollback",
            phase: ObservationPhase::Finished,
            software_id: journal.software_id.as_str(),
            install_id: Some(install_id),
            artifact_id: None,
            elapsed: Some(self.elapsed_since(started)),
            error: None,
        });
        Ok(report)
    }

    /// Clears one orphan journal without touching installed files.
    pub async fn abandon_recovery(&self, install_id: &str) -> Result<()> {
        let store = self
            .receipt_store
            .as_ref()
            .ok_or(Error::MissingReceiptStore)?;
        if let Some(journal) = store.load_journal(install_id).await? {
            remove_staging_root(&journal)?;
        }
        store.clear_journal(install_id).await?;
        self.log(
            LogLevel::Info,
            "larder::engine",
            &format!("abandoned journal {install_id}"),
            None,
            Some(install_id),
            None,
        );
        Ok(())
    }

    async fn plan_user_data(
        &self,
        state: Option<&StateFile>,
        software_id: &str,
        install_id: &str,
        install_root: &Path,
    ) -> Result<Vec<(PathBuf, UserDataDecision)>> {
        let Some(state) = state else {
            return Ok(Vec::new());
        };
        if state.user_data.is_empty() {
            return Ok(Vec::new());
        }

        let folders = self.known_folders.as_ref().ok_or_else(|| {
            Error::Configuration("resolving user_data requires known folders".to_owned())
        })?;

        let mut actions = Vec::new();
        let mut delete_paths = Vec::new();

        for entry in &state.user_data {
            let path = resolve_user_data_path(&entry.path, folders.as_ref())?;
            validate_user_data_path(&path, install_root)?;

            match entry.on_uninstall {
                OnUninstall::Keep => actions.push((path, UserDataDecision::Keep)),
                OnUninstall::Ask => {
                    let decision = match &self.user_data_broker {
                        Some(broker) => {
                            broker
                                .decide_with(&crate::user_data::UserDataCtx {
                                    software_id,
                                    install_id,
                                    path: &path,
                                })
                                .await
                        }
                        None => UserDataDecision::Keep,
                    };
                    actions.push((path, decision));
                }
                OnUninstall::Delete => {
                    actions.push((path.clone(), UserDataDecision::Delete));
                    delete_paths.push(path);
                }
            }
        }

        if !delete_paths.is_empty() {
            self.approve_user_data_deletion(software_id, install_id, &delete_paths)
                .await?;
        }

        Ok(actions)
    }

    async fn approve_user_data_deletion(
        &self,
        software_id: &str,
        install_id: &str,
        paths: &[PathBuf],
    ) -> Result<()> {
        match self.risk_policy.level(RiskKind::DestructiveDelete) {
            RiskLevel::Deny => {
                return Err(Error::RiskDenied {
                    kind: RiskKind::DestructiveDelete,
                });
            }
            RiskLevel::Allow => return Ok(()),
            RiskLevel::RequireApproval => {}
        }

        let broker = self
            .approval_broker
            .as_ref()
            .ok_or(Error::MissingApprovalBroker)?;
        let summary = format!(
            "Delete user data for {software_id}: {}",
            paths
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        let request = ApprovalRequest {
            id: new_request_id(),
            install_id: Some(install_id.to_owned()),
            software_id: software_id.to_owned(),
            summary_code: "user_data_delete",
            summary,
            risks: vec![RiskItem {
                kind: RiskKind::DestructiveDelete,
                detail: "deletes declared user data".to_owned(),
            }],
        };

        let decision = tokio::select! {
            decision = broker.request(request) => decision,
            _ = self.cancel.cancelled() => return Err(Error::Cancelled),
        };

        if decision == ApprovalDecision::Reject {
            return Err(Error::ApprovalDenied {
                software_id: software_id.to_owned(),
            });
        }

        Ok(())
    }

    async fn approve_elevated_uninstall(&self, receipt: &Receipt) -> Result<()> {
        match self.risk_policy.level(RiskKind::Elevation) {
            RiskLevel::Deny => {
                return Err(Error::RiskDenied {
                    kind: RiskKind::Elevation,
                });
            }
            RiskLevel::Allow => return Ok(()),
            RiskLevel::RequireApproval => {}
        }

        let broker = self
            .approval_broker
            .as_ref()
            .ok_or(Error::MissingApprovalBroker)?;
        let request = ApprovalRequest {
            id: new_request_id(),
            install_id: Some(receipt.install_id.clone()),
            software_id: receipt.software_id.clone(),
            summary_code: "uninstall",
            summary: format!(
                "Uninstall {} {} with elevated permissions",
                receipt.software_id, receipt.software_version
            ),
            risks: vec![RiskItem {
                kind: RiskKind::Elevation,
                detail: "runs a vendor uninstaller with elevated permissions".to_owned(),
            }],
        };

        let decision = tokio::select! {
            decision = broker.request(request) => decision,
            _ = self.cancel.cancelled() => return Err(Error::Cancelled),
        };

        if decision == ApprovalDecision::Reject {
            return Err(Error::ApprovalDenied {
                software_id: receipt.software_id.clone(),
            });
        }

        Ok(())
    }

    fn root_lock_key(&self, plan: &InstallPlan) -> Option<PathBuf> {
        match plan.scope() {
            Scope::Private => plan.private_root_path().map(Path::to_path_buf),
            Scope::User | Scope::Machine => self
                .root_policy
                .as_ref()
                .and_then(|policy| policy.root_for(plan.scope())),
        }
    }

    /// Acquires the in-process and cross-process locks for one job.
    ///
    /// The order is fixed — software, root, OS lock, global permit — so callers
    /// cannot deadlock each other by acquiring in a different order.
    async fn begin_job(
        &self,
        software_id: Option<&str>,
        root: Option<&Path>,
        acquire_permit: bool,
    ) -> Result<JobGuard> {
        let software = match software_id {
            Some(id) => Some(self.scheduler.lock_software(id).await),
            None => None,
        };
        let root_guard = match root {
            Some(root) => Some(self.scheduler.lock_root(root).await),
            None => None,
        };
        let root_lock = match (root, &self.root_lock) {
            (Some(root), Some(lock)) => Some(lock.acquire(root).await?),
            _ => None,
        };
        let permit = if acquire_permit {
            Some(self.scheduler.acquire().await?)
        } else {
            None
        };

        Ok(JobGuard {
            _software: software,
            _root: root_guard,
            _root_lock: root_lock,
            _permit: permit,
        })
    }

    fn resolve_base_root(&self, plan: &InstallPlan) -> Result<PathBuf> {
        match plan.scope() {
            Scope::Private => plan
                .private_root_path()
                .map(Path::to_path_buf)
                .ok_or(Error::MissingPrivateRoot),
            Scope::User | Scope::Machine => self
                .root_policy
                .as_ref()
                .and_then(|policy| policy.root_for(plan.scope()))
                .ok_or(Error::MissingRootPolicy {
                    scope: plan.scope(),
                }),
        }
    }

    async fn active_receipt(&self, software_id: &str, base_root: &Path) -> Result<Option<Receipt>> {
        let Some(store) = &self.receipt_store else {
            return Ok(None);
        };

        let mut matching: Vec<Receipt> = store
            .active_for_root(base_root)
            .await?
            .into_iter()
            .filter(|receipt| receipt.software_id == software_id)
            .collect();

        match matching.len() {
            0 => Ok(None),
            1 => Ok(matching.pop()),
            _ => Err(Error::Unsupported(format!(
                "software `{software_id}` has multiple active versions in `{}`",
                base_root.display()
            ))),
        }
    }

    fn enforce_risk_policy(&self, plan: &InstallPlan, skip: &HashSet<String>) -> Result<()> {
        for artifact in plan.artifacts_in_install_order() {
            if skip.contains(&artifact.id) {
                continue;
            }
            for kind in risks_for(artifact, artifact.effective_scope(plan.scope())) {
                if matches!(self.risk_policy.level(*kind), RiskLevel::Deny) {
                    return Err(Error::RiskDenied { kind: *kind });
                }
            }
        }

        Ok(())
    }

    fn collect_risks(&self, staged: &[(Artifact, FetchedArtifact)], scope: Scope) -> Vec<RiskItem> {
        let mut items = Vec::new();

        for (artifact, _) in staged {
            for kind in risks_for(artifact, artifact.effective_scope(scope)) {
                if matches!(self.risk_policy.level(*kind), RiskLevel::RequireApproval) {
                    items.push(RiskItem {
                        kind: *kind,
                        detail: format!(
                            "artifact `{}` uses `{}`",
                            artifact.id,
                            artifact.installer.kind()
                        ),
                    });
                }
            }
        }

        items
    }

    async fn cleanup_in_place(&self, old: &Receipt, new_receipt_id: Option<&str>) -> Result<()> {
        let Some(store) = &self.receipt_store else {
            return Ok(());
        };

        let new_files = match new_receipt_id {
            Some(install_id) => store
                .load(install_id)
                .await
                .map(|receipt| receipt.files)
                .unwrap_or_default(),
            None => Vec::new(),
        };

        for file in &old.files {
            if new_files.iter().any(|new_file| new_file.path == file.path) {
                continue;
            }

            let path = old.install_root.join(&file.path);
            if !path.exists() {
                continue;
            }

            let actual = sha256_file(&path)?;
            if actual.eq_ignore_ascii_case(&file.sha256) {
                std::fs::remove_file(&path)?;
            }
        }

        Ok(())
    }

    async fn verify_staged(
        &self,
        software: &Software,
        staged: &[(Artifact, FetchedArtifact)],
        installers: &[Arc<dyn Installer>],
        install_root: &Path,
        scope: Scope,
    ) -> Result<Vec<String>> {
        if self.codesign_policy == CodesignPolicy::Skip {
            return Ok(Vec::new());
        }

        let mut warnings = Vec::new();
        for ((artifact, fetched), installer) in staged.iter().zip(installers) {
            let report = installer
                .verify(&VerifyCtx {
                    software,
                    artifact,
                    fetched,
                    install_root,
                    scope: artifact.effective_scope(scope),
                })
                .await?;

            match report.status {
                SignatureStatus::Verified | SignatureStatus::NotApplicable => {}
                SignatureStatus::Invalid | SignatureStatus::Unavailable => {
                    let message = report.message.unwrap_or_else(|| {
                        format!(
                            "signature verification failed for artifact `{}`",
                            artifact.id
                        )
                    });

                    match self.codesign_policy {
                        CodesignPolicy::Enforce => {
                            return Err(Error::Signature { reason: message });
                        }
                        CodesignPolicy::Warn => warnings.push(message),
                        CodesignPolicy::Skip => {}
                    }
                }
            }
        }

        Ok(warnings)
    }

    /// Rejects artifact sources that could be fetched over an insecure scheme.
    fn validate_source_transport(&self, plan: &InstallPlan) -> Result<()> {
        if self.allow_insecure_transport {
            return Ok(());
        }

        for artifact in &plan.software().artifacts {
            self.validate_source_spec(&artifact.id, &artifact.source)?;
        }

        Ok(())
    }

    /// Rejects one source whose URLs would use an insecure scheme.
    fn validate_source_spec(&self, artifact_id: &str, source: &SourceSpec) -> Result<()> {
        if self.allow_insecure_transport {
            return Ok(());
        }

        for url in source.url.iter().chain(source.mirrors.iter()) {
            if url.scheme() != "https" {
                return Err(Error::Source(format!(
                    "artifact `{artifact_id}` uses source scheme `{}`; only https is allowed unless insecure transport is enabled",
                    url.scheme()
                )));
            }
        }

        Ok(())
    }

    /// Resolves an artifact through the registered sources, falling back to the
    /// manifest source when every source returns `None`.
    #[cfg(feature = "sources")]
    async fn resolve_source<'a>(
        &self,
        artifact: &'a Artifact,
        software: &Software,
    ) -> Result<Cow<'a, Artifact>> {
        if self.sources.is_empty() {
            return Ok(Cow::Borrowed(artifact));
        }

        let ctx = SourceCtx { software, artifact };
        for source in &self.sources {
            let Some(spec) = source.resolve(&ctx).await? else {
                continue;
            };

            if spec.url.is_none() && spec.mirrors.is_empty() {
                return Err(Error::Source(format!(
                    "source resolved no download locations for artifact `{}`",
                    artifact.id
                )));
            }
            self.validate_source_spec(&artifact.id, &spec)?;

            let mut resolved = artifact.clone();
            resolved.source = spec;
            return Ok(Cow::Owned(resolved));
        }

        Ok(Cow::Borrowed(artifact))
    }

    fn resolve_installers(
        &self,
        staged: &[(Artifact, FetchedArtifact)],
    ) -> Result<Vec<Arc<dyn Installer>>> {
        staged
            .iter()
            .map(|(artifact, _)| self.installer_for_artifact(artifact))
            .collect()
    }

    fn installer_for_artifact(&self, artifact: &Artifact) -> Result<Arc<dyn Installer>> {
        let kind = artifact.installer.kind();
        if let Some(installer) = self
            .installers
            .iter()
            .find(|installer| installer.kind() == kind)
        {
            return Ok(installer.clone());
        }

        if let Some(factory) = &self.installer_factory {
            return factory.from_spec(&artifact.installer);
        }

        Err(Error::UnsupportedInstaller {
            kind: kind.to_owned(),
        })
    }

    fn installer_for(&self, kind: &str) -> Result<Arc<dyn Installer>> {
        self.installers
            .iter()
            .find(|installer| installer.kind() == kind)
            .cloned()
            .ok_or_else(|| Error::UnsupportedInstaller {
                kind: kind.to_owned(),
            })
    }
}

struct FinishJob<'a> {
    plan: &'a InstallPlan,
    base_root: &'a Path,
    install_root: &'a Path,
    install_id: &'a str,
    staged: Vec<(Artifact, FetchedArtifact)>,
    installers: &'a [Arc<dyn Installer>],
    /// The journal this job owns, when a receipt store is configured.
    journal: Option<Journal>,
    elevated_artifacts: &'a HashSet<String>,
    /// Shared event sequence, so resumed jobs keep one monotonic counter.
    seq: Arc<AtomicU64>,
    /// The job's cancellation token (a child of the session token for
    /// [`Session::start`] jobs).
    cancel: &'a CancellationToken,
    warnings: Vec<String>,
}
