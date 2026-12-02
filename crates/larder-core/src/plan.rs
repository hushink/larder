use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::manifest::{Artifact, InstallerSpec, Manifest, Software};
use crate::model::{Scope, Target};
use crate::{Error, Result};

/// A validated selection of software to install.
#[derive(Debug, Clone)]
pub struct InstallPlan {
    software: Software,
    scope: Scope,
    private_root: Option<PathBuf>,
}

impl Manifest {
    /// Resolves one software entry into an [`InstallPlan`].
    pub fn plan(&self, software_id: &str) -> Result<InstallPlan> {
        let software = self
            .software
            .iter()
            .find(|software| software.id == software_id)
            .cloned()
            .ok_or_else(|| Error::Plan(format!("software `{software_id}` not found")))?;

        let scope = software.default_scope;

        Ok(InstallPlan {
            software,
            scope,
            private_root: None,
        })
    }

    /// Resolves one software entry and keeps only artifacts that run on `targets`.
    ///
    /// Artifacts with an empty `targets` list are platform-independent and always
    /// kept. A dependency filtered out by target selection is rejected.
    pub fn plan_for(&self, software_id: &str, targets: &[Target]) -> Result<InstallPlan> {
        let mut plan = self.plan(software_id)?;
        retain_artifacts(
            &mut plan,
            |artifact| {
                artifact.targets.is_empty()
                    || artifact
                        .targets
                        .iter()
                        .any(|candidate| targets.contains(candidate))
            },
            "filtered out for the requested targets",
        )?;
        Ok(plan)
    }
}

impl InstallPlan {
    /// The software this plan installs.
    pub fn software(&self) -> &Software {
        &self.software
    }

    /// Provides the application-private root required by [`Scope::Private`].
    pub fn private_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.private_root = Some(root.into());
        self
    }

    /// The application-private root, if one was provided.
    pub fn private_root_path(&self) -> Option<&Path> {
        self.private_root.as_deref()
    }

    /// The scope this plan installs into.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Selects the scope at runtime, for hosts that let the user choose.
    ///
    /// The plan is re-validated on install; `Private` still requires a private
    /// root and vendor scope overrides are still checked.
    pub fn with_scope(mut self, scope: Scope) -> Self {
        self.scope = scope;
        self
    }

    /// Removes the named artifacts from this plan.
    ///
    /// Skipping is orthogonal to the `optional` flag: the caller decides which
    /// artifacts to install, and the flag only decides whether runtime fetch or
    /// verification failures are fatal. Unknown ids and dependencies on skipped
    /// artifacts are rejected.
    pub fn skip_artifacts(mut self, ids: &[&str]) -> Result<Self> {
        for id in ids {
            if !self
                .software
                .artifacts
                .iter()
                .any(|artifact| artifact.id == *id)
            {
                return Err(Error::Plan(format!("artifact `{id}` not found")));
            }
        }

        retain_artifacts(
            &mut self,
            |artifact| !ids.contains(&artifact.id.as_str()),
            "skipped by the caller",
        )?;
        Ok(self)
    }

    /// Validates cross-field constraints that parsing alone cannot catch.
    pub fn validate(&self) -> Result<()> {
        self.validate_software_id()?;
        self.validate_dependencies()?;
        self.validate_optional_dependencies()?;
        self.validate_scope()?;
        self.validate_artifact_scopes()?;
        self.validate_install_paths()?;
        self.validate_sources()?;
        self.validate_uninstall_specs()?;
        self.validate_expose_specs()?;
        self.validate_verify_specs()?;
        self.validate_environment()?;
        Ok(())
    }

    fn validate_software_id(&self) -> Result<()> {
        let id = self.software.id.as_str();
        let safe = !id.is_empty()
            && id != "."
            && id != ".."
            && !id.contains(['/', '\\', '\0'])
            && !is_unsafe_relative_path(id);
        if !safe {
            return Err(Error::Plan(format!(
                "software id `{id}` is not a safe path segment"
            )));
        }
        Ok(())
    }

    fn validate_scope(&self) -> Result<()> {
        if self.scope == Scope::Private && self.private_root.is_none() {
            return Err(Error::MissingPrivateRoot);
        }
        Ok(())
    }

    fn validate_artifact_scopes(&self) -> Result<()> {
        for artifact in &self.software.artifacts {
            let Some(scope) = artifact.scope else {
                continue;
            };
            if scope == self.scope {
                continue;
            }

            let vendor_installer = matches!(
                &artifact.installer,
                InstallerSpec::WindowsMsi(_)
                    | InstallerSpec::WindowsExe(_)
                    | InstallerSpec::MacosPkg(_)
                    | InstallerSpec::MacosDmg(_)
                    | InstallerSpec::LinuxDeb(_)
                    | InstallerSpec::LinuxRpm(_)
            );
            if !vendor_installer {
                return Err(Error::Plan(format!(
                    "artifact `{}` declares scope `{scope:?}` but `{}` always installs into the plan root; scope overrides are only supported for vendor installers",
                    artifact.id,
                    artifact.installer.kind()
                )));
            }
        }

        Ok(())
    }

    fn validate_install_paths(&self) -> Result<()> {
        for artifact in &self.software.artifacts {
            let install_to = match &artifact.installer {
                InstallerSpec::ArchiveZip(spec) => spec.install_to.as_deref(),
                InstallerSpec::WindowsPortable(spec) => spec.install_to.as_deref(),
                _ => None,
            };

            if let Some(path) = install_to
                && is_unsafe_relative_path(path)
            {
                return Err(Error::UnsafeInstallPath {
                    artifact: artifact.id.clone(),
                    path: path.to_owned(),
                });
            }

            if let InstallerSpec::WindowsPortable(spec) = &artifact.installer {
                let file_name = spec.file_name.as_str();
                if is_unsafe_relative_path(file_name) || file_name.contains(['/', '\\']) {
                    return Err(Error::UnsafeInstallPath {
                        artifact: artifact.id.clone(),
                        path: file_name.to_owned(),
                    });
                }
            }
        }

        Ok(())
    }

    fn validate_sources(&self) -> Result<()> {
        for artifact in &self.software.artifacts {
            if artifact.source.url.is_none() && artifact.source.mirrors.is_empty() {
                return Err(Error::Plan(format!(
                    "artifact `{}` declares no source url or mirror",
                    artifact.id
                )));
            }
        }

        Ok(())
    }

    fn validate_expose_specs(&self) -> Result<()> {
        #[cfg(not(feature = "shims"))]
        if self
            .software
            .artifacts
            .iter()
            .any(|artifact| !artifact.expose.is_empty())
        {
            return Err(Error::Unsupported(
                "`expose` requires the `shims` feature, which is disabled in this build".to_owned(),
            ));
        }

        let mut commands = HashSet::new();

        for artifact in &self.software.artifacts {
            for expose in &artifact.expose {
                if !is_safe_command(&expose.command) {
                    return Err(Error::Plan(format!(
                        "artifact `{}` exposes an unsafe command `{}`",
                        artifact.id, expose.command
                    )));
                }

                if !commands.insert(expose.command.as_str()) {
                    return Err(Error::Plan(format!(
                        "duplicate exposed command `{}`",
                        expose.command
                    )));
                }

                if is_unsafe_relative_path(&expose.path)
                    || expose.path.contains('"')
                    || expose.path.chars().any(char::is_control)
                {
                    return Err(Error::UnsafeInstallPath {
                        artifact: artifact.id.clone(),
                        path: expose.path.clone(),
                    });
                }
            }
        }

        Ok(())
    }

    fn validate_uninstall_specs(&self) -> Result<()> {
        for artifact in &self.software.artifacts {
            let scope = artifact.effective_scope(self.scope);
            match &artifact.installer {
                InstallerSpec::LinuxDeb(spec) => {
                    if scope == Scope::Machine && spec.package.is_none() {
                        return Err(Error::Plan(format!(
                            "artifact `{}` is a machine-scope linux.deb and requires a `package`",
                            artifact.id
                        )));
                    }
                }
                InstallerSpec::LinuxRpm(spec) => {
                    if scope != Scope::Machine {
                        return Err(Error::Plan(format!(
                            "artifact `{}` uses linux.rpm, which is only supported for machine scope",
                            artifact.id
                        )));
                    }
                    if spec.package.is_none() {
                        return Err(Error::Plan(format!(
                            "artifact `{}` is a machine-scope linux.rpm and requires a `package`",
                            artifact.id
                        )));
                    }
                }
                _ => {}
            }
        }

        Ok(())
    }

    /// Artifacts ordered so that dependencies are installed first.
    pub(crate) fn artifacts_in_install_order(&self) -> Vec<&Artifact> {
        let artifacts: HashMap<&str, &Artifact> = self
            .software
            .artifacts
            .iter()
            .map(|artifact| (artifact.id.as_str(), artifact))
            .collect();

        let mut visited = HashSet::new();
        let mut ordered = Vec::new();

        for artifact in &self.software.artifacts {
            collect_install_order(&artifact.id, &artifacts, &mut visited, &mut ordered);
        }

        ordered
    }

    fn validate_environment(&self) -> Result<()> {
        let mut values: HashMap<&str, &str> = HashMap::new();

        for artifact in &self.software.artifacts {
            let Some(environment) = &artifact.environment else {
                continue;
            };

            for (name, value) in &environment.vars {
                match values.get(name.as_str()) {
                    Some(existing) if *existing != value.as_str() => {
                        return Err(Error::EnvironmentConflict { name: name.clone() });
                    }
                    Some(_) => {}
                    None => {
                        values.insert(name, value);
                    }
                }
            }

            for path in &environment.path {
                if is_unsafe_relative_path(path) {
                    return Err(Error::Plan(format!(
                        "environment path `{path}` escapes the install root"
                    )));
                }
            }
        }

        Ok(())
    }

    fn validate_verify_specs(&self) -> Result<()> {
        for artifact in &self.software.artifacts {
            if !is_valid_sha256(&artifact.verify.sha256) {
                return Err(Error::InvalidSha256 {
                    artifact: artifact.id.clone(),
                });
            }
        }
        Ok(())
    }

    fn validate_optional_dependencies(&self) -> Result<()> {
        for artifact in &self.software.artifacts {
            for dependency in &artifact.depends_on {
                if let Some(dependency) = self
                    .software
                    .artifacts
                    .iter()
                    .find(|candidate| candidate.id == *dependency)
                    && dependency.optional
                {
                    return Err(Error::Plan(format!(
                        "artifact `{}` depends on optional artifact `{}`; optional artifacts may not be dependencies",
                        artifact.id, dependency.id
                    )));
                }
            }
        }
        Ok(())
    }

    fn validate_dependencies(&self) -> Result<()> {
        let artifacts: HashMap<&str, &Artifact> = self
            .software
            .artifacts
            .iter()
            .map(|artifact| (artifact.id.as_str(), artifact))
            .collect();

        let mut state: HashMap<&str, VisitState> = HashMap::new();
        for artifact in &self.software.artifacts {
            let mut stack = Vec::new();
            visit(&artifact.id, &artifacts, &mut state, &mut stack)?;
        }

        Ok(())
    }
}

fn retain_artifacts(
    plan: &mut InstallPlan,
    keep: impl Fn(&Artifact) -> bool,
    reason: &str,
) -> Result<()> {
    let original: HashSet<String> = plan
        .software
        .artifacts
        .iter()
        .map(|artifact| artifact.id.clone())
        .collect();

    plan.software.artifacts.retain(keep);

    let remaining: HashSet<&str> = plan
        .software
        .artifacts
        .iter()
        .map(|artifact| artifact.id.as_str())
        .collect();

    for artifact in &plan.software.artifacts {
        for dependency in &artifact.depends_on {
            if original.contains(dependency) && !remaining.contains(dependency.as_str()) {
                return Err(Error::Plan(format!(
                    "artifact `{}` depends on `{dependency}`, which was {reason}",
                    artifact.id
                )));
            }
        }
    }

    Ok(())
}

fn is_safe_command(command: &str) -> bool {
    !command.is_empty()
        && command != "."
        && command != ".."
        && command.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
}

fn is_valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn is_unsafe_relative_path(value: &str) -> bool {
    if value.is_empty() || value.contains('\0') || value.starts_with('/') || value.starts_with('\\')
    {
        return true;
    }

    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }

    value.split(['/', '\\']).any(|segment| segment == "..")
}

fn collect_install_order<'a>(
    id: &'a str,
    artifacts: &HashMap<&'a str, &'a Artifact>,
    visited: &mut HashSet<&'a str>,
    ordered: &mut Vec<&'a Artifact>,
) {
    if !visited.insert(id) {
        return;
    }

    if let Some(artifact) = artifacts.get(id) {
        for dependency in &artifact.depends_on {
            if artifacts.contains_key(dependency.as_str()) {
                collect_install_order(dependency, artifacts, visited, ordered);
            }
        }
        ordered.push(artifact);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum VisitState {
    Visiting,
    Done,
}

fn visit<'a>(
    id: &'a str,
    artifacts: &HashMap<&'a str, &'a Artifact>,
    state: &mut HashMap<&'a str, VisitState>,
    stack: &mut Vec<&'a str>,
) -> Result<()> {
    match state.get(id) {
        Some(VisitState::Done) => return Ok(()),
        Some(VisitState::Visiting) => {
            let start = stack.iter().position(|entry| *entry == id).unwrap_or(0);
            let mut path: Vec<&str> = stack[start..].to_vec();
            path.push(id);
            return Err(Error::DependencyCycle {
                path: path.join(" -> "),
            });
        }
        None => {}
    }

    state.insert(id, VisitState::Visiting);
    stack.push(id);

    if let Some(artifact) = artifacts.get(id) {
        for dependency in &artifact.depends_on {
            if artifacts.contains_key(dependency.as_str()) {
                visit(dependency, artifacts, state, stack)?;
            }
        }
    }

    stack.pop();
    state.insert(id, VisitState::Done);
    Ok(())
}
