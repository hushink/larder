use std::path::PathBuf;

use thiserror::Error;

use crate::model::Scope;
use crate::risk::RiskKind;

/// A manifest parse failure, kept opaque so the public API does not expose the
/// TOML crate's error type.
#[derive(Debug, Error)]
#[error("{0}")]
pub struct ManifestError(#[from] toml::de::Error);

/// Errors produced by `larder-core`.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("manifest error: {0}")]
    Manifest(#[from] ManifestError),

    #[error("unsupported manifest schema_version {found}; this build supports {supported}")]
    UnsupportedSchema { found: u32, supported: u32 },

    #[error("plan error: {0}")]
    Plan(String),

    #[error("artifact dependency cycle detected: {path}")]
    DependencyCycle { path: String },

    #[error("private scope requires a private_root to be provided")]
    MissingPrivateRoot,

    #[error("scope `{scope:?}` requires a root policy, but none is configured")]
    MissingRootPolicy { scope: Scope },

    #[error("root `{root}` is locked by another installation")]
    Locked { root: PathBuf },

    #[error("artifact `{artifact}` install path `{path}` escapes the install root")]
    UnsafeInstallPath { artifact: String, path: String },

    #[error("artifact `{artifact}` has an invalid sha256; expected 64 hexadecimal characters")]
    InvalidSha256 { artifact: String },

    #[error("signature verification failed: {reason}")]
    Signature { reason: String },

    #[error("manifest is not valid UTF-8")]
    ManifestEncoding,

    #[error("internal error: {0}")]
    Internal(String),

    #[error("source error: {0}")]
    Source(String),

    #[error("fetch error: {0}")]
    Fetch(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("configuration error: {0}")]
    Configuration(String),

    #[error("artifact `{artifact}` failed verification: expected sha256 {expected}, got {actual}")]
    VerifyMismatch {
        artifact: String,
        expected: String,
        actual: String,
    },

    #[error(
        "artifact `{artifact}` failed size verification: expected {expected} bytes, got {actual}"
    )]
    SizeMismatch {
        artifact: String,
        expected: u64,
        actual: u64,
    },

    #[error("no installer registered for kind `{kind}`")]
    UnsupportedInstaller { kind: String },

    #[error("unsupported: {0}")]
    Unsupported(String),

    #[error("installer error: {0}")]
    Installer(String),

    #[error("a reboot is required to finish the installation")]
    RebootRequired,

    #[error("the installer was cancelled by the user")]
    UserCancelled,

    #[error("process error: {0}")]
    Process(String),

    #[error("process `{program}` timed out after {timeout_ms} ms")]
    ProcessTimeout { program: String, timeout_ms: u64 },

    #[error("elevation error: {0}")]
    Elevation(String),

    #[error("environment variable `{name}` has conflicting values across artifacts")]
    EnvironmentConflict { name: String },

    #[error("risk `{kind}` is denied by policy")]
    RiskDenied { kind: RiskKind },

    #[error("approval was rejected for software `{software_id}`")]
    ApprovalDenied { software_id: String },

    #[error(
        "software `{software_id}` version {version} is already active in this root; use upgrade"
    )]
    AlreadyInstalled {
        software_id: String,
        version: String,
    },

    #[error("downgrade for software `{software_id}` from {current} to {requested} is not allowed")]
    DowngradeDenied {
        software_id: String,
        current: String,
        requested: String,
    },

    #[error("approval is required but no approval broker is configured")]
    MissingApprovalBroker,

    #[error("operation cancelled")]
    Cancelled,

    #[error("archive error: {0}")]
    Archive(String),

    #[error("receipt error: {0}")]
    Receipt(String),

    #[error("receipt contains an unsafe path `{path}`")]
    UnsafeReceiptPath { path: String },

    #[error("receipt store is required for uninstall")]
    MissingReceiptStore,

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("recovery is required for installs: {install_ids:?}")]
    RecoveryRequired { install_ids: Vec<String> },

    #[error("receipt `{path}` is corrupt and was quarantined to `{quarantined_to}`: {message}")]
    ReceiptCorrupt {
        path: String,
        quarantined_to: String,
        message: String,
    },
}

impl Error {
    /// A stable, machine-readable identifier for this error kind.
    ///
    /// Codes never change for a released variant, so hosts can use them for
    /// localization and metrics without parsing [`Display`](std::fmt::Display).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Manifest(_) => "manifest",
            Self::UnsupportedSchema { .. } => "unsupported_schema",
            Self::Plan(_) => "plan",
            Self::DependencyCycle { .. } => "dependency_cycle",
            Self::MissingPrivateRoot => "missing_private_root",
            Self::MissingRootPolicy { .. } => "missing_root_policy",
            Self::Locked { .. } => "locked",
            Self::UnsafeInstallPath { .. } => "unsafe_install_path",
            Self::InvalidSha256 { .. } => "invalid_sha256",
            Self::Signature { .. } => "signature",
            Self::ManifestEncoding => "manifest_encoding",
            Self::Internal(_) => "internal",
            Self::Source(_) => "source",
            Self::Fetch(_) => "fetch",
            Self::Io(_) => "io",
            Self::Configuration(_) => "configuration",
            Self::VerifyMismatch { .. } => "verify_mismatch",
            Self::SizeMismatch { .. } => "size_mismatch",
            Self::UnsupportedInstaller { .. } => "unsupported_installer",
            Self::Unsupported(_) => "unsupported",
            Self::Installer(_) => "installer",
            Self::RebootRequired => "reboot_required",
            Self::UserCancelled => "user_cancelled",
            Self::Process(_) => "process",
            Self::ProcessTimeout { .. } => "process_timeout",
            Self::Elevation(_) => "elevation",
            Self::EnvironmentConflict { .. } => "environment_conflict",
            Self::RiskDenied { .. } => "risk_denied",
            Self::ApprovalDenied { .. } => "approval_denied",
            Self::AlreadyInstalled { .. } => "already_installed",
            Self::DowngradeDenied { .. } => "downgrade_denied",
            Self::MissingApprovalBroker => "missing_approval_broker",
            Self::Cancelled => "cancelled",
            Self::Archive(_) => "archive",
            Self::Receipt(_) => "receipt",
            Self::UnsafeReceiptPath { .. } => "unsafe_receipt_path",
            Self::MissingReceiptStore => "missing_receipt_store",
            Self::Conflict(_) => "conflict",
            Self::RecoveryRequired { .. } => "recovery_required",
            Self::ReceiptCorrupt { .. } => "receipt_corrupt",
        }
    }
}

/// Result alias used throughout the crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;
