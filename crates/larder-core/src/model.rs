use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Where an installation is allowed to touch the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Application-private directory; never touches system state.
    Private,
    /// The current user's profile.
    User,
    /// The whole machine; requires an approved elevation plan.
    Machine,
}

/// Operating system family.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Os {
    Windows,
    Macos,
    Linux,
}

impl Os {
    /// Canonical string used in manifest target selectors.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Macos => "macos",
            Self::Linux => "linux",
        }
    }
}

/// CPU architecture.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Arch {
    X86_64,
    Aarch64,
}

impl Arch {
    /// Canonical string used in manifest target selectors.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }
}

/// ABI variant, currently only meaningful for Linux.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Abi {
    Gnu,
    Musl,
}

impl Abi {
    /// Canonical string used in manifest target selectors.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gnu => "gnu",
            Self::Musl => "musl",
        }
    }
}

/// A platform target assembled from orthogonal OS, architecture, and ABI parts.
///
/// Manifests write targets as canonical strings such as `windows-x86_64`,
/// `macos-aarch64`, or `linux-x86_64-gnu`. The legacy `darwin-*` spelling is
/// accepted as an alias for `macos-*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Target {
    os: Os,
    arch: Arch,
    abi: Option<Abi>,
}

impl Target {
    /// Builds a target without an ABI.
    pub const fn new(os: Os, arch: Arch) -> Self {
        Self {
            os,
            arch,
            abi: None,
        }
    }

    /// Adds an ABI to this target.
    pub const fn with_abi(self, abi: Abi) -> Self {
        Self {
            os: self.os,
            arch: self.arch,
            abi: Some(abi),
        }
    }

    pub const fn os(self) -> Os {
        self.os
    }

    pub const fn arch(self) -> Arch {
        self.arch
    }

    pub const fn abi(self) -> Option<Abi> {
        self.abi
    }
}

impl fmt::Display for Target {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}-{}", self.os.as_str(), self.arch.as_str())?;
        if let Some(abi) = self.abi {
            write!(formatter, "-{}", abi.as_str())?;
        }
        Ok(())
    }
}

impl FromStr for Target {
    type Err = InvalidTarget;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut parts = value.split('-');

        let os = match parts.next() {
            Some("windows") => Os::Windows,
            Some("macos" | "darwin") => Os::Macos,
            Some("linux") => Os::Linux,
            Some(other) => {
                return Err(InvalidTarget::new(value, format!("unknown OS `{other}`")));
            }
            None => {
                return Err(InvalidTarget::new(value, "missing OS"));
            }
        };

        let arch = match parts.next() {
            Some("x86_64") => Arch::X86_64,
            Some("aarch64") => Arch::Aarch64,
            Some(other) => {
                return Err(InvalidTarget::new(
                    value,
                    format!("unknown architecture `{other}`"),
                ));
            }
            None => {
                return Err(InvalidTarget::new(value, "missing architecture"));
            }
        };

        let abi = match parts.next() {
            Some("gnu") => Some(Abi::Gnu),
            Some("musl") => Some(Abi::Musl),
            Some(other) => {
                return Err(InvalidTarget::new(value, format!("unknown ABI `{other}`")));
            }
            None => None,
        };

        if parts.next().is_some() {
            return Err(InvalidTarget::new(value, "too many components"));
        }

        match (os, abi) {
            (Os::Linux, None) => {
                return Err(InvalidTarget::new(
                    value,
                    "linux targets require an ABI (`gnu` or `musl`)",
                ));
            }
            (Os::Linux, Some(_)) | (_, None) => {}
            (_, Some(_)) => {
                return Err(InvalidTarget::new(
                    value,
                    "only linux targets may carry an ABI",
                ));
            }
        }

        Ok(Self { os, arch, abi })
    }
}

impl Serialize for Target {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Target {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value
            .parse()
            .map_err(|error: InvalidTarget| serde::de::Error::custom(error))
    }
}

/// Error returned when parsing a canonical target string fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidTarget {
    value: String,
    reason: String,
}

impl InvalidTarget {
    fn new(value: &str, reason: impl Into<String>) -> Self {
        Self {
            value: value.to_owned(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for InvalidTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "invalid target `{}`: {}",
            self.value, self.reason
        )
    }
}

impl std::error::Error for InvalidTarget {}
