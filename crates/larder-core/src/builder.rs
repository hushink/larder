//! Typed builders for manifests.
//!
//! Builders perform structural and format validation only (`schema_version`,
//! semver, URLs, SHA-256 shape, required fields). Plan-level rules such as
//! dependency cycles, path safety, and environment conflicts run in
//! [`crate::InstallPlan::validate`].

use semver::Version;
use url::Url;

use crate::manifest::{
    AppImageSpec, ArchiveTarGzSpec, ArchiveTarXzSpec, ArchiveZipSpec, Artifact, CustomSpec,
    EnvironmentSpec, ExeTemplate, ExposeSpec, InstallerSpec, LinuxDebSpec, LinuxRpmSpec,
    MacosDmgSpec, MacosPkgSpec, Manifest, OnUninstall, SUPPORTED_SCHEMA_VERSION, Software,
    SourceSpec, UserData, VerifySpec, WindowsExeSpec, WindowsMsiSpec, WindowsPortableSpec,
};
use crate::model::{Scope, Target};
use crate::{Error, Result};

/// Builds a [`Manifest`] with a fixed schema version.
#[derive(Debug, Clone)]
pub struct ManifestBuilder {
    schema_version: u32,
    software: Vec<SoftwareBuilder>,
}

impl Default for ManifestBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ManifestBuilder {
    /// Starts a manifest with the current schema version.
    pub fn new() -> Self {
        Self {
            schema_version: SUPPORTED_SCHEMA_VERSION,
            software: Vec::new(),
        }
    }

    pub fn schema_version(mut self, version: u32) -> Self {
        self.schema_version = version;
        self
    }

    pub fn software(mut self, software: SoftwareBuilder) -> Self {
        self.software.push(software);
        self
    }

    pub fn build(self) -> Result<Manifest> {
        if self.schema_version != SUPPORTED_SCHEMA_VERSION {
            return Err(Error::UnsupportedSchema {
                found: self.schema_version,
                supported: SUPPORTED_SCHEMA_VERSION,
            });
        }

        let software = self
            .software
            .into_iter()
            .map(SoftwareBuilder::build)
            .collect::<Result<Vec<_>>>()?;

        Ok(Manifest {
            schema_version: self.schema_version,
            software,
        })
    }
}

/// Builds one [`Software`] entry.
#[derive(Debug, Clone)]
pub struct SoftwareBuilder {
    id: Option<String>,
    name: Option<String>,
    version: Option<String>,
    publisher: Option<String>,
    default_scope: Scope,
    channel: Option<String>,
    artifacts: Vec<ArtifactBuilder>,
    user_data: Vec<UserData>,
}

impl Default for SoftwareBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl SoftwareBuilder {
    pub fn new() -> Self {
        Self {
            id: None,
            name: None,
            version: None,
            publisher: None,
            default_scope: Scope::Private,
            channel: None,
            artifacts: Vec::new(),
            user_data: Vec::new(),
        }
    }

    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// A semver version string, parsed during [`SoftwareBuilder::build`].
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = Some(version.into());
        self
    }

    pub fn publisher(mut self, publisher: impl Into<String>) -> Self {
        self.publisher = Some(publisher.into());
        self
    }

    pub fn default_scope(mut self, scope: Scope) -> Self {
        self.default_scope = scope;
        self
    }

    pub fn channel(mut self, channel: impl Into<String>) -> Self {
        self.channel = Some(channel.into());
        self
    }

    pub fn artifact(mut self, artifact: ArtifactBuilder) -> Self {
        self.artifacts.push(artifact);
        self
    }

    pub fn user_data(mut self, path: impl Into<String>, on_uninstall: OnUninstall) -> Self {
        self.user_data.push(UserData {
            path: path.into(),
            on_uninstall,
        });
        self
    }

    /// Keeps matching user data on uninstall.
    pub fn user_data_keep(self, path: impl Into<String>) -> Self {
        self.user_data(path, OnUninstall::Keep)
    }

    /// Asks the `UserDataBroker` whether to keep matching user data.
    pub fn user_data_ask(self, path: impl Into<String>) -> Self {
        self.user_data(path, OnUninstall::Ask)
    }

    /// Deletes matching user data after `DestructiveDelete` approval.
    pub fn user_data_delete(self, path: impl Into<String>) -> Self {
        self.user_data(path, OnUninstall::Delete)
    }

    pub fn build(self) -> Result<Software> {
        let id = required(self.id, "software id")?;
        let name = required(self.name, "software name")?;
        let version = required(self.version, &format!("software `{id}` version"))?;
        let version = Version::parse(&version).map_err(|error| {
            Error::Plan(format!("software `{id}` has an invalid version: {error}"))
        })?;

        let artifacts = self
            .artifacts
            .into_iter()
            .map(ArtifactBuilder::build)
            .collect::<Result<Vec<_>>>()?;

        Ok(Software {
            id,
            name,
            version,
            publisher: self.publisher,
            default_scope: self.default_scope,
            channel: self.channel,
            artifacts,
            user_data: self.user_data,
        })
    }
}

/// Builds one [`Artifact`] entry.
#[derive(Debug, Clone)]
pub struct ArtifactBuilder {
    id: Option<String>,
    targets: Vec<Target>,
    optional: bool,
    source_url: Option<String>,
    mirrors: Vec<String>,
    sha256: Option<String>,
    size: Option<u64>,
    minisign: Option<String>,
    installer: Option<InstallerSpec>,
    depends_on: Vec<String>,
    scope: Option<Scope>,
    environment: Option<EnvironmentSpec>,
    expose: Vec<ExposeSpec>,
    requires_system: Vec<String>,
}

impl ArtifactBuilder {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: Some(id.into()),
            targets: Vec::new(),
            optional: false,
            source_url: None,
            mirrors: Vec::new(),
            sha256: None,
            size: None,
            minisign: None,
            installer: None,
            depends_on: Vec::new(),
            scope: None,
            environment: None,
            expose: Vec::new(),
            requires_system: Vec::new(),
        }
    }

    pub fn targets(mut self, targets: impl IntoIterator<Item = Target>) -> Self {
        self.targets = targets.into_iter().collect();
        self
    }

    pub fn optional(mut self, optional: bool) -> Self {
        self.optional = optional;
        self
    }

    pub fn source_url(mut self, url: impl Into<String>) -> Self {
        self.source_url = Some(url.into());
        self
    }

    pub fn mirrors(mut self, mirrors: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.mirrors = mirrors.into_iter().map(Into::into).collect();
        self
    }

    pub fn sha256(mut self, sha256: impl Into<String>) -> Self {
        self.sha256 = Some(sha256.into());
        self
    }

    pub fn size(mut self, size: u64) -> Self {
        self.size = Some(size);
        self
    }

    pub fn minisign(mut self, signature: impl Into<String>) -> Self {
        self.minisign = Some(signature.into());
        self
    }

    pub fn installer(mut self, installer: InstallerSpec) -> Self {
        self.installer = Some(installer);
        self
    }

    /// Uses `archive.zip` with default options.
    pub fn archive_zip(self) -> Self {
        self.installer(InstallerSpec::ArchiveZip(ArchiveZipSpec {
            strip_components: 0,
            install_to: None,
        }))
    }

    /// Uses `archive.tar.gz` with default options.
    pub fn archive_tar_gz(self) -> Self {
        self.installer(InstallerSpec::ArchiveTarGz(ArchiveTarGzSpec {
            strip_components: 0,
            install_to: None,
        }))
    }

    /// Uses `archive.tar.xz` with default options.
    pub fn archive_tar_xz(self) -> Self {
        self.installer(InstallerSpec::ArchiveTarXz(ArchiveTarXzSpec {
            strip_components: 0,
            install_to: None,
        }))
    }

    /// Uses `appimage` with default options.
    pub fn appimage(self) -> Self {
        self.installer(InstallerSpec::AppImage(AppImageSpec { install_to: None }))
    }

    /// Uses `windows.msi` with the required product code.
    pub fn windows_msi(self, product_code: impl Into<String>) -> Self {
        self.installer(InstallerSpec::WindowsMsi(WindowsMsiSpec {
            product_code: product_code.into(),
            args: Vec::new(),
        }))
    }

    /// Uses `windows.exe` with a silent-install template.
    pub fn windows_exe(self, template: ExeTemplate) -> Self {
        self.installer(InstallerSpec::WindowsExe(WindowsExeSpec {
            template,
            args: Vec::new(),
        }))
    }

    /// Uses `windows.portable` with the destination file name.
    pub fn windows_portable(self, file_name: impl Into<String>) -> Self {
        self.installer(InstallerSpec::WindowsPortable(WindowsPortableSpec {
            file_name: file_name.into(),
            install_to: None,
        }))
    }

    /// Uses `macos.pkg` with default options.
    pub fn macos_pkg(self) -> Self {
        self.installer(InstallerSpec::MacosPkg(MacosPkgSpec {
            target: None,
            args: Vec::new(),
        }))
    }

    /// Uses `macos.dmg` with default options.
    pub fn macos_dmg(self) -> Self {
        self.installer(InstallerSpec::MacosDmg(MacosDmgSpec { install_to: None }))
    }

    /// Uses `linux.deb`; `package` is required for Machine scope.
    pub fn linux_deb(self, package: Option<impl Into<String>>) -> Self {
        self.installer(InstallerSpec::LinuxDeb(LinuxDebSpec {
            install_to: None,
            package: package.map(Into::into),
        }))
    }

    /// Uses `linux.rpm` (Machine scope only).
    pub fn linux_rpm(self, package: impl Into<String>) -> Self {
        self.installer(InstallerSpec::LinuxRpm(LinuxRpmSpec {
            package: Some(package.into()),
        }))
    }

    /// Uses the host-defined `custom` installer kind.
    pub fn custom(self, name: impl Into<String>) -> Self {
        self.installer(InstallerSpec::Custom(CustomSpec {
            name: name.into(),
            args: Vec::new(),
        }))
    }

    pub fn depends_on<S: Into<String>>(
        mut self,
        dependencies: impl IntoIterator<Item = S>,
    ) -> Self {
        self.depends_on = dependencies.into_iter().map(Into::into).collect();
        self
    }

    pub fn scope(mut self, scope: Scope) -> Self {
        self.scope = Some(scope);
        self
    }

    pub fn environment(mut self, environment: EnvironmentSpec) -> Self {
        self.environment = Some(environment);
        self
    }

    pub fn expose(mut self, command: impl Into<String>, path: impl Into<String>) -> Self {
        self.expose.push(ExposeSpec {
            command: command.into(),
            path: path.into(),
        });
        self
    }

    pub fn requires_system<S: Into<String>>(mut self, names: impl IntoIterator<Item = S>) -> Self {
        self.requires_system = names.into_iter().map(Into::into).collect();
        self
    }

    pub fn build(self) -> Result<Artifact> {
        let id = required(self.id, "artifact id")?;
        let installer = self
            .installer
            .ok_or_else(|| Error::Plan(format!("artifact `{id}` requires an installer")))?;
        let sha256 = required(self.sha256, &format!("artifact `{id}` sha256"))?;
        if !is_valid_sha256(&sha256) {
            return Err(Error::Plan(format!(
                "artifact `{id}` sha256 must be 64 hexadecimal characters"
            )));
        }

        let url = match self.source_url {
            Some(url) => Some(Url::parse(&url).map_err(|error| {
                Error::Plan(format!(
                    "artifact `{id}` has an invalid source URL: {error}"
                ))
            })?),
            None => None,
        };
        let mirrors = self
            .mirrors
            .iter()
            .map(|mirror| {
                Url::parse(mirror).map_err(|error| {
                    Error::Plan(format!(
                        "artifact `{id}` has an invalid mirror URL: {error}"
                    ))
                })
            })
            .collect::<Result<Vec<_>>>()?;

        Ok(Artifact {
            id,
            targets: self.targets,
            optional: self.optional,
            source: SourceSpec { url, mirrors },
            verify: VerifySpec {
                sha256,
                size: self.size,
                minisign: self.minisign,
            },
            installer,
            depends_on: self.depends_on,
            scope: self.scope,
            environment: self.environment,
            expose: self.expose,
            requires_system: self.requires_system,
        })
    }
}

fn required(value: Option<String>, field: &str) -> Result<String> {
    match value {
        Some(value) if !value.trim().is_empty() => Ok(value),
        _ => Err(Error::Plan(format!("{field} is required"))),
    }
}

fn is_valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
