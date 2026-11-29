use std::collections::HashMap;
use std::fmt;

/// Categories of operations that can affect the host system.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RiskKind {
    Elevation,
    DestructiveDelete,
    OverwriteExternal,
    PersistEnvironment,
    ServiceOrAutostart,
    RunScript,
    SystemPackageManager,
    TerminateProcess,
    Downgrade,
    SystemRegistryWrite,
    SecurityAttributeChange,
}

impl fmt::Display for RiskKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Elevation => "elevation",
            Self::DestructiveDelete => "destructive-delete",
            Self::OverwriteExternal => "overwrite-external",
            Self::PersistEnvironment => "persist-environment",
            Self::ServiceOrAutostart => "service-or-autostart",
            Self::RunScript => "run-script",
            Self::SystemPackageManager => "system-package-manager",
            Self::TerminateProcess => "terminate-process",
            Self::Downgrade => "downgrade",
            Self::SystemRegistryWrite => "system-registry-write",
            Self::SecurityAttributeChange => "security-attribute-change",
        };
        formatter.write_str(name)
    }
}

/// How a risk category is handled.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RiskLevel {
    Deny,
    RequireApproval,
    Allow,
}

/// Per-risk policy applied before any work starts.
#[derive(Debug, Clone)]
pub struct RiskPolicy {
    levels: HashMap<RiskKind, RiskLevel>,
}

impl Default for RiskPolicy {
    fn default() -> Self {
        let mut levels = HashMap::new();

        for kind in [
            RiskKind::RunScript,
            RiskKind::TerminateProcess,
            RiskKind::OverwriteExternal,
            RiskKind::DestructiveDelete,
        ] {
            levels.insert(kind, RiskLevel::Deny);
        }

        for kind in [
            RiskKind::Elevation,
            RiskKind::PersistEnvironment,
            RiskKind::ServiceOrAutostart,
            RiskKind::SystemPackageManager,
            RiskKind::Downgrade,
            RiskKind::SystemRegistryWrite,
            RiskKind::SecurityAttributeChange,
        ] {
            levels.insert(kind, RiskLevel::RequireApproval);
        }

        Self { levels }
    }
}

impl RiskPolicy {
    /// The level for one risk category.
    pub fn level(&self, kind: RiskKind) -> RiskLevel {
        self.levels
            .get(&kind)
            .copied()
            .unwrap_or(RiskLevel::RequireApproval)
    }

    /// Returns a policy with one category overridden.
    pub fn with(mut self, kind: RiskKind, level: RiskLevel) -> Self {
        self.levels.insert(kind, level);
        self
    }
}

/// One concrete risk discovered while planning a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskItem {
    pub kind: RiskKind,
    pub detail: String,
}
