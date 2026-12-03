//! Core domain model, engine, and extension traits for larder.
//!
//! See `AGENTS.md` at the repository root for the frozen design contract.

#![forbid(unsafe_code)]

mod builder;
#[cfg(feature = "cache")]
mod cache;
mod clock;
mod elevation;
mod engine;
mod environment;
mod error;
mod folders;
mod hash;
mod local_fetcher;
mod manifest;
mod model;
mod plan;
mod process;
mod receipt;
mod risk;
mod root;
mod signature;
mod sinks;
#[cfg(feature = "sources")]
mod source;
mod telemetry;
mod user_data;

pub use builder::{ArtifactBuilder, ManifestBuilder, SoftwareBuilder};
#[cfg(feature = "cache")]
pub use cache::CachingFetcher;
pub use clock::{Clock, SystemClock};
pub use elevation::{
    ElevationAction, ElevationActionExecutor, ElevationEnvelope, ElevationPlan, ElevationResult,
    execute_elevation,
};
pub use engine::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, CodesignPolicy, Conflict, ConflictDecision,
    ConflictResolver, ElevationHandoff, ElevationUninstallOutcome, Event, EventSeverity, EventSink,
    FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstallOutcome, InstalledArtifact,
    InstalledFile, InstalledPaths, Installer, InstallerFactory, JobHandle, JobId, Outcome,
    PersistOutcome, Phase, PreviousVersion, ProcessInspector, ProcessUsage, Progress, ProgressSink,
    QuarantineCtx, RollbackReport, Session, SessionBuilder, SignatureReport, SignatureStatus,
    UninstallCtx, UninstallHandoff, UninstallOutcome, UpgradeElevationOutcome,
    UpgradeInstallHandoff, UpgradeOutcome, UpgradeRequest, UpgradeStrategy, VerifyCtx,
};
pub use environment::{EnvironmentPlan, EnvironmentStore};
pub use error::{Error, ManifestError, Result};
pub use folders::KnownFolders;
pub use local_fetcher::LocalFetcher;
pub use manifest::{
    AppImageSpec, Archive7zSpec, ArchiveTarGzSpec, ArchiveTarXzSpec, ArchiveZipSpec, Artifact,
    CustomSpec, EnvironmentSpec, ExeTemplate, ExposeSpec, InstallerSpec, LinuxDebSpec,
    LinuxRpmSpec, MacosDmgSpec, MacosPkgSpec, Manifest, OnUninstall, SUPPORTED_SCHEMA_VERSION,
    Software, SourceSpec, UserData, VerifySpec, WindowsExeSpec, WindowsMsiSpec,
    WindowsPortableSpec,
};
pub use model::{Abi, Arch, InvalidTarget, Os, Scope, Target};
pub use plan::InstallPlan;
pub use process::{ProcessOutput, ProcessRequest, ProcessRunner};
pub use receipt::{
    EnvironmentChange, EnvironmentRecord, JOURNAL_SCHEMA_VERSION, Journal, JournalArtifact,
    JournalPhase, JsonReceiptStore, RECEIPT_SCHEMA_VERSION, Receipt, ReceiptFile, ReceiptStore,
    UninstallDescriptor,
};
pub use risk::{RiskItem, RiskKind, RiskLevel, RiskPolicy};
pub use root::{RootLock, RootLockGuard, RootPolicy};
pub use sinks::{BlockingChannelSink, CallbackSink, ChannelSink};
#[cfg(feature = "sources")]
pub use source::{Source, SourceCtx};
pub use telemetry::{
    LogLevel, LogRecord, Logger, NoopLogger, NoopObserver, Observation, ObservationPhase, Observer,
};
#[cfg(feature = "tracing")]
pub use telemetry::{TracingLogger, TracingObserver};
pub use tokio_util::sync::CancellationToken;
pub use user_data::{UserDataBroker, UserDataCtx, UserDataDecision};
