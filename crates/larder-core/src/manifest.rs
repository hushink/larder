use std::collections::BTreeMap;

use semver::Version;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::model::{Scope, Target};
use crate::{Error, Result};

/// The newest manifest schema version this build understands.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

/// A versioned, signed catalog of software that can be installed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    #[serde(default)]
    pub software: Vec<Software>,
}

impl Manifest {
    /// Starts a typed builder for manifests.
    pub fn builder() -> crate::builder::ManifestBuilder {
        crate::builder::ManifestBuilder::new()
    }

    /// Parses a TOML manifest and rejects unsupported schema versions.
    pub fn from_toml(input: &str) -> Result<Self> {
        let manifest: Self = toml::from_str(input).map_err(crate::error::ManifestError::from)?;
        if manifest.schema_version != SUPPORTED_SCHEMA_VERSION {
            return Err(Error::UnsupportedSchema {
                found: manifest.schema_version,
                supported: SUPPORTED_SCHEMA_VERSION,
            });
        }
        Ok(manifest)
    }

    /// Verifies a detached minisign signature over the raw manifest bytes, then parses it.
    ///
    /// Verification always happens before parsing. Trusted keys are supplied by
    /// the caller; the manifest can never contribute trust material.
    pub fn from_signed_toml(input: &[u8], signature: &str, trusted_keys: &[&str]) -> Result<Self> {
        verify_signature(input, signature, trusted_keys)?;
        let input = std::str::from_utf8(input).map_err(|_| Error::ManifestEncoding)?;
        Self::from_toml(input)
    }
}

fn verify_signature(input: &[u8], signature: &str, trusted_keys: &[&str]) -> Result<()> {
    crate::signature::verify_minisign(input, signature, trusted_keys)
}

/// A top-level installable unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Software {
    pub id: String,
    pub name: String,
    pub version: Version,
    pub publisher: Option<String>,
    pub default_scope: Scope,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub artifacts: Vec<Artifact>,
    #[serde(default)]
    pub user_data: Vec<UserData>,
}

/// One downloadable, verifiable, installable unit of a [`Software`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub id: String,
    #[serde(default)]
    pub targets: Vec<Target>,
    #[serde(default)]
    pub optional: bool,
    pub source: SourceSpec,
    pub verify: VerifySpec,
    pub installer: InstallerSpec,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub scope: Option<Scope>,
    #[serde(default)]
    pub environment: Option<EnvironmentSpec>,
    #[serde(default)]
    pub expose: Vec<ExposeSpec>,
    #[serde(default)]
    pub requires_system: Vec<String>,
}

impl Artifact {
    /// The scope this artifact actually executes in.
    ///
    /// An artifact-level `scope` overrides the plan's default scope for risk
    /// assessment, installation contexts, and vendor uninstall descriptors. It
    /// never changes where the install root lives.
    pub fn effective_scope(&self, plan_scope: Scope) -> Scope {
        self.scope.unwrap_or(plan_scope)
    }
}

/// Where an artifact comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSpec {
    #[serde(default)]
    pub url: Option<Url>,
    #[serde(default)]
    pub mirrors: Vec<Url>,
}

/// Integrity data that must be checked before installation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifySpec {
    pub sha256: String,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub minisign: Option<String>,
}

/// Process-scoped environment additions declared by an artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentSpec {
    #[serde(default)]
    pub path: Vec<String>,
    #[serde(default)]
    pub vars: BTreeMap<String, String>,
}

/// A command exposed as a shim by an artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExposeSpec {
    pub command: String,
    pub path: String,
}

/// User data owned by the application rather than by the install receipt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserData {
    pub path: String,
    pub on_uninstall: OnUninstall,
}

/// What to do with user data when the software is uninstalled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnUninstall {
    Keep,
    Ask,
    Delete,
}

/// The installer used for an artifact, tagged by `kind`.
///
/// New installer kinds are added as variants; match with a wildcard arm.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum InstallerSpec {
    #[serde(rename = "archive.zip")]
    ArchiveZip(ArchiveZipSpec),
    #[serde(rename = "windows.msi")]
    WindowsMsi(WindowsMsiSpec),
    #[serde(rename = "linux.deb")]
    LinuxDeb(LinuxDebSpec),
    #[serde(rename = "appimage")]
    AppImage(AppImageSpec),
    #[serde(rename = "windows.exe")]
    WindowsExe(WindowsExeSpec),
    #[serde(rename = "macos.pkg")]
    MacosPkg(MacosPkgSpec),
    #[serde(rename = "archive.tar.gz")]
    ArchiveTarGz(ArchiveTarGzSpec),
    #[serde(rename = "archive.tar.xz")]
    ArchiveTarXz(ArchiveTarXzSpec),
    #[serde(rename = "archive.7z")]
    Archive7z(Archive7zSpec),
    #[serde(rename = "macos.dmg")]
    MacosDmg(MacosDmgSpec),
    #[serde(rename = "linux.rpm")]
    LinuxRpm(LinuxRpmSpec),
    #[serde(rename = "windows.portable")]
    WindowsPortable(WindowsPortableSpec),
    #[serde(rename = "custom")]
    Custom(CustomSpec),
}

impl InstallerSpec {
    /// The registry key used to select an [`crate::Installer`] implementation.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ArchiveZip(_) => "archive.zip",
            Self::WindowsMsi(_) => "windows.msi",
            Self::LinuxDeb(_) => "linux.deb",
            Self::AppImage(_) => "appimage",
            Self::WindowsExe(_) => "windows.exe",
            Self::MacosPkg(_) => "macos.pkg",
            Self::ArchiveTarGz(_) => "archive.tar.gz",
            Self::ArchiveTarXz(_) => "archive.tar.xz",
            Self::Archive7z(_) => "archive.7z",
            Self::MacosDmg(_) => "macos.dmg",
            Self::LinuxRpm(_) => "linux.rpm",
            Self::WindowsPortable(_) => "windows.portable",
            Self::Custom(_) => "custom",
        }
    }
}

/// Options for the built-in zip archive installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveZipSpec {
    #[serde(default)]
    pub strip_components: u32,
    #[serde(default)]
    pub install_to: Option<String>,
}

/// Options for the built-in Windows MSI installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowsMsiSpec {
    pub product_code: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Options for a host-provided custom installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomSpec {
    /// Name the host installer uses to dispatch this artifact.
    pub name: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Options for the built-in RPM package installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinuxRpmSpec {
    /// RPM package name used to remove a Machine-scope install with `rpm -e`.
    #[serde(default)]
    pub package: Option<String>,
}

/// Options for the built-in portable file installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowsPortableSpec {
    /// Destination file name inside the install root.
    pub file_name: String,
    #[serde(default)]
    pub install_to: Option<String>,
}

/// Options for the built-in Debian package installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinuxDebSpec {
    #[serde(default)]
    pub install_to: Option<String>,
    /// Debian package name used to remove a Machine-scope install with `dpkg -r`.
    #[serde(default)]
    pub package: Option<String>,
}

/// Options for the built-in AppImage installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppImageSpec {
    #[serde(default)]
    pub install_to: Option<String>,
}

/// Silent-install argument template for a vendor EXE installer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExeTemplate {
    #[default]
    Nsis,
    Inno,
}

/// Options for the built-in Windows EXE installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowsExeSpec {
    #[serde(default)]
    pub template: ExeTemplate,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Options for the built-in macOS PKG installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacosPkgSpec {
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
}

/// Options for the built-in gzip-compressed tar archive installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveTarGzSpec {
    #[serde(default)]
    pub strip_components: u32,
    #[serde(default)]
    pub install_to: Option<String>,
}

/// Options for the built-in xz-compressed tar archive installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveTarXzSpec {
    #[serde(default)]
    pub strip_components: u32,
    #[serde(default)]
    pub install_to: Option<String>,
}

/// Options for the built-in 7z archive installer (requires the `sevenz` feature).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Archive7zSpec {
    #[serde(default)]
    pub strip_components: u32,
    #[serde(default)]
    pub install_to: Option<String>,
}

/// Options for the built-in macOS DMG installer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacosDmgSpec {
    #[serde(default)]
    pub install_to: Option<String>,
}
