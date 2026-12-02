use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
#[cfg(feature = "hmac")]
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::environment::EnvironmentPlan;
use crate::hash::hex_encode;
use crate::manifest::UserData;
use crate::model::Scope;
use crate::{Error, Result};

/// The newest receipt schema version this build understands.
pub const RECEIPT_SCHEMA_VERSION: u32 = 1;

/// The newest journal schema version this build understands.
pub const JOURNAL_SCHEMA_VERSION: u32 = 2;

/// The newest layout state file schema version this build understands.
pub(crate) const STATE_SCHEMA_VERSION: u32 = 1;

/// The newest environment record schema version this build understands.
pub(crate) const ENVIRONMENT_SCHEMA_VERSION: u32 = 1;

/// The newest root index schema version this build understands.
pub(crate) const INDEX_SCHEMA_VERSION: u32 = 1;

/// One environment variable change persisted for an install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentChange {
    pub name: String,
    pub previous: Option<String>,
    pub written: String,
}

/// The sidecar record used to roll back persisted environment changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentRecord {
    pub schema_version: u32,
    pub install_id: String,
    pub changes: Vec<EnvironmentChange>,
}

/// How to remove state a vendor installer owns outside the file receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum UninstallDescriptor {
    /// Uninstalls through the Windows Installer database.
    #[serde(rename = "windows.msi")]
    WindowsMsi {
        product_code: String,
        /// Effective scope of the artifact that recorded this descriptor.
        scope: Scope,
    },
    /// Uninstalls a Machine-scope Debian package.
    #[serde(rename = "linux.deb")]
    LinuxDeb {
        package: String,
        /// Effective scope of the artifact that recorded this descriptor.
        scope: Scope,
    },
    /// Uninstalls a Machine-scope RPM package.
    #[serde(rename = "linux.rpm")]
    LinuxRpm {
        package: String,
        /// Effective scope of the artifact that recorded this descriptor.
        scope: Scope,
    },
}

impl UninstallDescriptor {
    /// The installer kind that can execute this descriptor.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::WindowsMsi { .. } => "windows.msi",
            Self::LinuxDeb { .. } => "linux.deb",
            Self::LinuxRpm { .. } => "linux.rpm",
        }
    }

    /// The effective scope the vendor install used.
    pub fn scope(&self) -> Scope {
        match self {
            Self::WindowsMsi { scope, .. }
            | Self::LinuxDeb { scope, .. }
            | Self::LinuxRpm { scope, .. } => *scope,
        }
    }
}

/// A record of everything one install created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub schema_version: u32,
    pub install_id: String,
    pub software_id: String,
    pub software_version: String,
    pub scope: Scope,
    pub install_root: PathBuf,
    pub files: Vec<ReceiptFile>,
    pub directories: Vec<PathBuf>,
    /// Vendor-owned uninstall actions, in install order.
    #[serde(default)]
    pub uninstall: Vec<UninstallDescriptor>,
    pub installed_at_unix: u64,
}

/// One file recorded in a receipt, relative to the install root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptFile {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

/// Intent recorded before an install starts mutating the system.
///
/// From schema version 2 the journal also records where the install was going
/// and which artifacts already finished, so a crashed job can be resumed or
/// rolled back without guessing. Version 1 journals load with the recovery
/// fields unset and only support [`crate::Session::abandon_recovery`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub schema_version: u32,
    pub install_id: String,
    pub software_id: String,
    pub software_version: String,
    pub created_at_unix: u64,
    /// The root the install was resolving under.
    #[serde(default)]
    pub base_root: Option<PathBuf>,
    /// The versioned install root the job was writing to.
    #[serde(default)]
    pub install_root: Option<PathBuf>,
    /// How far the job got before it crashed or was cancelled.
    #[serde(default)]
    pub phase: JournalPhase,
    /// Artifacts whose installers returned successfully, in install order.
    #[serde(default)]
    pub completed: Vec<JournalArtifact>,
    /// The staging root this job wrote to, inside the install root.
    ///
    /// Recorded so resume can reuse it and rollback/abandon can remove it.
    #[serde(default)]
    pub staging_root: Option<PathBuf>,
}

impl Journal {
    /// Starts a journal for a job that has not recorded any roots or artifacts.
    pub fn new(
        install_id: impl Into<String>,
        software_id: impl Into<String>,
        software_version: impl Into<String>,
        created_at_unix: u64,
    ) -> Self {
        Self {
            schema_version: JOURNAL_SCHEMA_VERSION,
            install_id: install_id.into(),
            software_id: software_id.into(),
            software_version: software_version.into(),
            created_at_unix,
            base_root: None,
            install_root: None,
            phase: JournalPhase::Started,
            completed: Vec::new(),
            staging_root: None,
        }
    }

    /// Records the base and versioned install roots.
    pub fn with_roots(mut self, base_root: PathBuf, install_root: PathBuf) -> Self {
        self.base_root = Some(base_root);
        self.install_root = Some(install_root);
        self
    }

    /// Records how far the job got.
    pub fn with_phase(mut self, phase: JournalPhase) -> Self {
        self.phase = phase;
        self
    }

    /// Records the artifacts that already finished.
    pub fn with_completed(mut self, completed: Vec<JournalArtifact>) -> Self {
        self.completed = completed;
        self
    }

    /// Records the staging root the job writes to.
    pub fn with_staging_root(mut self, staging_root: Option<PathBuf>) -> Self {
        self.staging_root = staging_root;
        self
    }
}

/// The last stage a job reached.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JournalPhase {
    /// Preflight, fetching, and verification; nothing was installed.
    #[default]
    Started,
    /// At least one installer may have run.
    Installing,
    /// Every artifact finished; the receipt was being written.
    Committing,
}

/// One artifact recorded as finished in a journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalArtifact {
    pub artifact_id: String,
    /// The installer kind that produced the artifact.
    ///
    /// Rollback uses this to refuse system-level installs (MSI, system
    /// packages) that cannot be undone from file records alone.
    #[serde(default)]
    pub kind: String,
    /// Files relative to the install root, with the hash recorded at install time.
    pub files: Vec<ReceiptFile>,
    /// Directories relative to the install root.
    pub directories: Vec<PathBuf>,
}

/// The marker written into an install root to prove who created it.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct StateFile {
    pub schema_version: u32,
    pub install_id: String,
    pub software_id: String,
    pub software_version: String,
    pub scope: Scope,
    #[serde(default)]
    pub base_root: Option<PathBuf>,
    #[serde(default)]
    pub environment: Option<EnvironmentPlan>,
    #[serde(default)]
    pub user_data: Vec<UserData>,
    pub installed_at_unix: u64,
}

/// Persists and loads receipts and journals.
#[async_trait]
pub trait ReceiptStore: Send + Sync {
    async fn save(&self, receipt: &Receipt) -> Result<()>;
    async fn load(&self, install_id: &str) -> Result<Receipt>;
    /// Lists every active (non-retired) readable receipt. Corrupt receipts are skipped.
    async fn list(&self) -> Result<Vec<Receipt>>;
    /// Lists the active receipts installed under `base_root`.
    async fn active_for_root(&self, base_root: &Path) -> Result<Vec<Receipt>>;
    /// Marks a receipt as no longer active.
    ///
    /// Retired receipts stay readable through [`ReceiptStore::load`] but are
    /// excluded from [`ReceiptStore::list`].
    async fn mark_removed(&self, install_id: &str) -> Result<()>;
    async fn save_journal(&self, journal: &Journal) -> Result<()>;
    /// Loads one journal by install id.
    ///
    /// Stores that cannot answer return `None`; recovery then refuses to
    /// resume or roll back rather than guessing.
    async fn load_journal(&self, install_id: &str) -> Result<Option<Journal>> {
        let _ = install_id;
        Ok(None)
    }
    async fn clear_journal(&self, install_id: &str) -> Result<()>;
    async fn orphan_journals(&self) -> Result<Vec<Journal>>;
    async fn save_environment(&self, record: &EnvironmentRecord) -> Result<()>;
    async fn load_environment(&self, install_id: &str) -> Result<Option<EnvironmentRecord>>;
}

/// JSON receipt store using atomic file replacement.
pub struct JsonReceiptStore {
    root: PathBuf,
    #[cfg(feature = "hmac")]
    hmac_key: Option<Vec<u8>>,
}

impl JsonReceiptStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            #[cfg(feature = "hmac")]
            hmac_key: None,
        }
    }

    /// Protects written receipts with an HMAC over their exact bytes.
    #[cfg(feature = "hmac")]
    pub fn with_hmac_key(mut self, key: impl Into<Vec<u8>>) -> Self {
        self.hmac_key = Some(key.into());
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn mac_path(&self, install_id: &str) -> PathBuf {
        self.receipt_dir(install_id).join("receipt.mac")
    }

    fn receipt_dir(&self, install_id: &str) -> PathBuf {
        self.root.join(install_id)
    }

    fn receipt_path(&self, install_id: &str) -> PathBuf {
        self.receipt_dir(install_id).join("receipt.json")
    }

    fn journal_path(&self, install_id: &str) -> PathBuf {
        self.receipt_dir(install_id).join("journal.json")
    }

    fn environment_path(&self, install_id: &str) -> PathBuf {
        self.receipt_dir(install_id).join("environment.json")
    }

    fn removed_path(&self, install_id: &str) -> PathBuf {
        self.receipt_dir(install_id).join(REMOVED_MARKER)
    }

    fn index_path(&self, base_root: &Path) -> PathBuf {
        self.root
            .join("index")
            .join(index_key(base_root))
            .join("index.json")
    }

    fn read_index(&self, base_root: &Path) -> Option<RootIndex> {
        let path = self.index_path(base_root);
        let bytes = std::fs::read(&path).ok()?;

        match serde_json::from_slice::<RootIndex>(&bytes) {
            Ok(index) if index.schema_version == INDEX_SCHEMA_VERSION => Some(index),
            _ => {
                let quarantined_to = quarantine_path(&path);
                let _ = std::fs::rename(&path, quarantined_to);
                None
            }
        }
    }

    async fn build_index(&self, base_root: &Path) -> Result<RootIndex> {
        let mut installs = Vec::new();
        for receipt in self.list().await? {
            if receipt_base_root(&receipt) == Some(base_root) {
                installs.push(IndexEntry::from_receipt(&receipt));
            }
        }

        Ok(RootIndex {
            schema_version: INDEX_SCHEMA_VERSION,
            base_root: base_root.to_path_buf(),
            installs,
        })
    }

    async fn update_index(&self, receipt: &Receipt) -> Result<()> {
        let Some(base_root) = receipt_base_root(receipt) else {
            return Ok(());
        };

        let mut index = match self.read_index(base_root) {
            Some(index) => index,
            None => self.build_index(base_root).await?,
        };

        index
            .installs
            .retain(|entry| entry.install_id != receipt.install_id);
        index.installs.push(IndexEntry::from_receipt(receipt));
        index
            .installs
            .sort_by(|left, right| left.install_id.cmp(&right.install_id));

        write_json_atomic(&self.index_path(base_root), &index)
    }

    fn remove_from_indexes(&self, install_id: &str) -> Result<()> {
        let entries = match std::fs::read_dir(self.root.join("index")) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };

        for entry in entries {
            let path = entry?.path().join("index.json");
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(mut index) = serde_json::from_slice::<RootIndex>(&bytes) else {
                continue;
            };
            if index.schema_version != INDEX_SCHEMA_VERSION {
                continue;
            }

            let before = index.installs.len();
            index.installs.retain(|item| item.install_id != install_id);
            if index.installs.len() != before {
                write_json_atomic(&path, &index)?;
            }
        }

        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct IndexEntry {
    install_id: String,
    software_id: String,
    software_version: String,
    scope: Scope,
}

impl IndexEntry {
    fn from_receipt(receipt: &Receipt) -> Self {
        Self {
            install_id: receipt.install_id.clone(),
            software_id: receipt.software_id.clone(),
            software_version: receipt.software_version.clone(),
            scope: receipt.scope,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RootIndex {
    schema_version: u32,
    base_root: PathBuf,
    installs: Vec<IndexEntry>,
}

fn receipt_base_root(receipt: &Receipt) -> Option<&Path> {
    receipt.install_root.parent().and_then(Path::parent)
}

fn index_key(base_root: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(base_root.as_os_str().to_string_lossy().as_bytes());
    hex_encode(&hasher.finalize())
}

const REMOVED_MARKER: &str = "removed.json";

#[async_trait]
impl ReceiptStore for JsonReceiptStore {
    async fn save(&self, receipt: &Receipt) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(receipt)
            .map_err(|error| Error::Receipt(error.to_string()))?;
        write_bytes_atomic(&self.receipt_path(&receipt.install_id), &bytes)?;

        #[cfg(feature = "hmac")]
        if let Some(key) = &self.hmac_key {
            let mut mac = Hmac::<Sha256>::new_from_slice(key)
                .map_err(|error| Error::Receipt(error.to_string()))?;
            mac.update(&bytes);
            let mac_bytes = mac.finalize().into_bytes();
            write_bytes_atomic(&self.mac_path(&receipt.install_id), &mac_bytes)?;
        }

        self.update_index(receipt).await
    }

    async fn load(&self, install_id: &str) -> Result<Receipt> {
        let path = self.receipt_path(install_id);
        let bytes = std::fs::read(&path)?;

        #[cfg(not(feature = "hmac"))]
        if self.mac_path(install_id).exists() {
            return Err(Error::Receipt(format!(
                "receipt `{install_id}` is HMAC-protected but this build has the `hmac` feature disabled"
            )));
        }

        #[cfg(feature = "hmac")]
        if let Some(key) = &self.hmac_key {
            let expected = match std::fs::read(self.mac_path(install_id)) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(quarantine_receipt(
                        &path,
                        "receipt MAC is missing".to_owned(),
                    ));
                }
                Err(error) => return Err(error.into()),
            };

            let mut mac = Hmac::<Sha256>::new_from_slice(key)
                .map_err(|error| Error::Receipt(error.to_string()))?;
            mac.update(&bytes);
            if mac.verify_slice(&expected).is_err() {
                return Err(quarantine_receipt(&path, "receipt MAC mismatch".to_owned()));
            }
        }

        match serde_json::from_slice(&bytes) {
            Ok(receipt) => Ok(receipt),
            Err(error) => Err(quarantine_receipt(&path, error.to_string())),
        }
    }

    async fn list(&self) -> Result<Vec<Receipt>> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };

        let mut receipts = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }

            let Some(install_id) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };

            if self.removed_path(&install_id).exists() {
                continue;
            }

            match self.load(&install_id).await {
                Ok(receipt) => receipts.push(receipt),
                Err(Error::ReceiptCorrupt { .. }) => {}
                Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }

        receipts.sort_by(|left, right| left.install_id.cmp(&right.install_id));
        Ok(receipts)
    }

    async fn active_for_root(&self, base_root: &Path) -> Result<Vec<Receipt>> {
        let index = match self.read_index(base_root) {
            Some(index) => index,
            None => {
                let index = self.build_index(base_root).await?;
                write_json_atomic(&self.index_path(base_root), &index)?;
                index
            }
        };

        let mut receipts = Vec::new();
        for entry in index.installs {
            match self.load(&entry.install_id).await {
                Ok(receipt) => receipts.push(receipt),
                Err(Error::ReceiptCorrupt { .. }) => {}
                Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }

        Ok(receipts)
    }

    async fn mark_removed(&self, install_id: &str) -> Result<()> {
        #[derive(Serialize)]
        struct RemovedAt {
            removed_at_unix: u64,
        }

        write_json_atomic(
            &self.removed_path(install_id),
            &RemovedAt {
                removed_at_unix: unix_now(),
            },
        )?;
        self.remove_from_indexes(install_id)
    }

    async fn save_journal(&self, journal: &Journal) -> Result<()> {
        write_json_atomic(&self.journal_path(&journal.install_id), journal)
    }

    async fn load_journal(&self, install_id: &str) -> Result<Option<Journal>> {
        let path = self.journal_path(install_id);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };

        let journal: Journal =
            serde_json::from_slice(&bytes).map_err(|error| Error::Receipt(error.to_string()))?;
        Ok(Some(journal))
    }

    async fn clear_journal(&self, install_id: &str) -> Result<()> {
        match std::fs::remove_file(self.journal_path(install_id)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn save_environment(&self, record: &EnvironmentRecord) -> Result<()> {
        write_json_atomic(&self.environment_path(&record.install_id), record)
    }

    async fn load_environment(&self, install_id: &str) -> Result<Option<EnvironmentRecord>> {
        let path = self.environment_path(install_id);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };

        match serde_json::from_slice::<EnvironmentRecord>(&bytes) {
            Ok(record) if record.schema_version == ENVIRONMENT_SCHEMA_VERSION => Ok(Some(record)),
            Ok(_) => Ok(None),
            Err(_) => {
                let quarantined_to = quarantine_path(&path);
                std::fs::rename(&path, &quarantined_to)?;
                Ok(None)
            }
        }
    }

    async fn orphan_journals(&self) -> Result<Vec<Journal>> {
        let entries = match std::fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };

        let mut journals = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }

            let path = entry.path().join("journal.json");
            if !path.exists() {
                continue;
            }

            let bytes = std::fs::read(&path)?;
            let journal: Journal = serde_json::from_slice(&bytes)
                .map_err(|error| Error::Receipt(error.to_string()))?;
            journals.push(journal);
        }

        journals.sort_by(|left, right| left.install_id.cmp(&right.install_id));
        Ok(journals)
    }
}

pub(crate) fn write_state(install_root: &Path, state: &StateFile) -> Result<()> {
    write_json_atomic(&install_root.join("state.json"), state)
}

/// Reads the layout marker; malformed or foreign-schema markers are ignored.
pub(crate) fn read_state(install_root: &Path) -> Result<Option<StateFile>> {
    let path = install_root.join("state.json");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };

    let Ok(state) = serde_json::from_slice::<StateFile>(&bytes) else {
        return Ok(None);
    };

    if state.schema_version != STATE_SCHEMA_VERSION {
        return Ok(None);
    }

    Ok(Some(state))
}

pub(crate) fn is_only_state_file(install_root: &Path) -> Result<bool> {
    let mut entries = match std::fs::read_dir(install_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };

    let Some(entry) = entries.next().transpose()? else {
        return Ok(false);
    };
    if entry.file_name() != "state.json" {
        return Ok(false);
    }

    Ok(entries.next().is_none())
}

fn write_json_atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|error| Error::Receipt(error.to_string()))?;
    write_bytes_atomic(path, &bytes)
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    let dir = path
        .parent()
        .ok_or_else(|| Error::Receipt("path has no parent directory".to_owned()))?;
    std::fs::create_dir_all(dir)?;

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "receipt".to_owned());
    let temp_path = dir.join(format!(
        "{file_name}.tmp.{}.{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));

    {
        let mut file = std::fs::File::create(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }

    std::fs::rename(&temp_path, path)?;
    Ok(())
}

fn quarantine_receipt(path: &Path, message: String) -> Error {
    let quarantined_to = quarantine_path(path);

    match std::fs::rename(path, &quarantined_to) {
        Ok(()) => Error::ReceiptCorrupt {
            path: path.display().to_string(),
            quarantined_to: quarantined_to.display().to_string(),
            message,
        },
        Err(error) => Error::Io(error),
    }
}

fn quarantine_path(path: &Path) -> PathBuf {
    let mut candidate = path.with_extension("json.corrupt");
    let mut counter = 1;

    while candidate.exists() {
        candidate = path.with_extension(format!("json.corrupt.{counter}"));
        counter += 1;
    }

    candidate
}

pub(crate) fn new_install_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();

    format!("{nanos:x}-{:x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}
