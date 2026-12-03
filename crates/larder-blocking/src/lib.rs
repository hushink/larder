//! Blocking facade for larder.

pub use larder::*;

use tokio::runtime::Runtime;

/// Runs asynchronous larder sessions on a dedicated tokio runtime.
///
/// Do not call [`BlockingSession::install`] from inside another tokio runtime
/// on the same thread; create the blocking session on a dedicated thread
/// instead.
pub struct BlockingSession {
    session: Session,
    runtime: Runtime,
}

impl BlockingSession {
    /// Creates a blocking wrapper with its own current-thread runtime.
    pub fn new(session: Session) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().build()?;
        Ok(Self { session, runtime })
    }

    /// Runs one install plan to completion.
    pub fn install(&self, plan: InstallPlan) -> Result<Outcome> {
        self.runtime.block_on(self.session.install(plan))
    }

    /// Upgrades one software, retiring the previously active version.
    pub fn upgrade(&self, plan: InstallPlan) -> Result<UpgradeOutcome> {
        self.runtime.block_on(self.session.upgrade(plan))
    }

    /// Upgrades one software with an explicit strategy.
    pub fn upgrade_with(
        &self,
        plan: InstallPlan,
        strategy: UpgradeStrategy,
    ) -> Result<UpgradeOutcome> {
        self.runtime
            .block_on(self.session.upgrade_with(plan, strategy))
    }

    /// Upgrades one software, suspending when elevation is required.
    pub fn upgrade_with_elevation(
        &self,
        plan: InstallPlan,
        strategy: UpgradeStrategy,
    ) -> Result<UpgradeElevationOutcome> {
        self.runtime
            .block_on(self.session.upgrade_with_elevation(plan, strategy))
    }

    /// Resumes a suspended upgrade after its envelope was executed.
    pub fn resume_upgrade_after_elevation(
        &self,
        handoff: UpgradeInstallHandoff,
        result: ElevationResult,
    ) -> Result<UpgradeElevationOutcome> {
        self.runtime
            .block_on(self.session.resume_upgrade_after_elevation(handoff, result))
    }

    /// Runs several install plans concurrently, preserving input order.
    pub fn install_many(&self, plans: Vec<InstallPlan>) -> Vec<Result<Outcome>> {
        self.runtime.block_on(self.session.install_many(plans))
    }

    /// Runs several upgrades concurrently, preserving input order.
    pub fn upgrade_many(&self, upgrades: Vec<UpgradeRequest>) -> Vec<Result<UpgradeOutcome>> {
        self.runtime.block_on(self.session.upgrade_many(upgrades))
    }

    /// Runs several upgrades concurrently, suspending each one that needs elevation.
    pub fn upgrade_many_with_elevation(
        &self,
        upgrades: Vec<UpgradeRequest>,
    ) -> Vec<Result<UpgradeElevationOutcome>> {
        self.runtime
            .block_on(self.session.upgrade_many_with_elevation(upgrades))
    }

    /// Runs several install plans concurrently, suspending plans that need elevation.
    pub fn install_many_with_elevation(
        &self,
        plans: Vec<InstallPlan>,
    ) -> Vec<Result<InstallOutcome>> {
        self.runtime
            .block_on(self.session.install_many_with_elevation(plans))
    }

    /// Runs one install plan, suspending for elevation when required.
    pub fn install_with_elevation(&self, plan: InstallPlan) -> Result<InstallOutcome> {
        self.runtime
            .block_on(self.session.install_with_elevation(plan))
    }

    /// Resumes a suspended install after its envelope was executed.
    pub fn resume_after_elevation(
        &self,
        handoff: ElevationHandoff,
        result: ElevationResult,
    ) -> Result<Outcome> {
        self.runtime
            .block_on(self.session.resume_after_elevation(handoff, result))
    }

    /// Persists the resolved environment of an installed software.
    pub fn persist_environment(&self, install_id: &str) -> Result<PersistOutcome> {
        self.runtime
            .block_on(self.session.persist_environment(install_id))
    }

    /// Runs one uninstall to completion.
    pub fn uninstall(&self, install_id: &str) -> Result<UninstallOutcome> {
        self.runtime.block_on(self.session.uninstall(install_id))
    }

    /// Runs one uninstall, suspending when elevation is required.
    pub fn uninstall_with_elevation(&self, install_id: &str) -> Result<ElevationUninstallOutcome> {
        self.runtime
            .block_on(self.session.uninstall_with_elevation(install_id))
    }

    /// Resumes a crashed install from its journal.
    pub fn resume_recovery(&self, plan: InstallPlan, install_id: &str) -> Result<InstallOutcome> {
        self.runtime
            .block_on(self.session.resume_recovery(plan, install_id))
    }

    /// Rolls back a crashed install, deleting files whose hashes still match.
    pub fn rollback_recovery(&self, install_id: &str) -> Result<RollbackReport> {
        self.runtime
            .block_on(self.session.rollback_recovery(install_id))
    }

    /// Clears a crashed install's journal without touching installed files.
    pub fn abandon_recovery(&self, install_id: &str) -> Result<()> {
        self.runtime
            .block_on(self.session.abandon_recovery(install_id))
    }

    /// Resumes a suspended uninstall after its envelope was executed.
    pub fn resume_uninstall_after_elevation(
        &self,
        handoff: UninstallHandoff,
        result: ElevationResult,
    ) -> Result<UninstallOutcome> {
        self.runtime.block_on(
            self.session
                .resume_uninstall_after_elevation(handoff, result),
        )
    }
}
