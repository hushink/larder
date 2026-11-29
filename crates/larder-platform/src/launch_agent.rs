//! macOS LaunchAgent environment store.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use larder_core::{EnvironmentStore, Error, Result};
use plist::{Dictionary, Value};

const LABEL: &str = "com.larder.environment";
const PLIST_NAME: &str = "com.larder.environment.plist";

/// Manages `~/Library/LaunchAgents/com.larder.environment.plist`.
pub struct LaunchAgentStore {
    home: Option<PathBuf>,
}

impl Default for LaunchAgentStore {
    fn default() -> Self {
        Self::new()
    }
}

impl LaunchAgentStore {
    /// Uses `$HOME/Library/LaunchAgents`.
    pub fn new() -> Self {
        Self {
            home: std::env::var_os("HOME").map(PathBuf::from),
        }
    }

    /// Uses an explicit home directory (tests and embedded hosts).
    pub fn with_home_dir(home: impl Into<PathBuf>) -> Self {
        Self {
            home: Some(home.into()),
        }
    }

    fn plist_path(&self) -> Result<PathBuf> {
        let home = self
            .home
            .as_ref()
            .ok_or_else(|| Error::Configuration("HOME is required".to_owned()))?;
        Ok(home.join("Library").join("LaunchAgents").join(PLIST_NAME))
    }

    fn read_root(&self) -> Result<Dictionary> {
        let path = self.plist_path()?;
        if !path.exists() {
            return Ok(Dictionary::new());
        }

        let parsed: Value = plist::from_file(&path).map_err(|error| {
            Error::Configuration(format!("launch agent plist is corrupt: {error}"))
        })?;

        match parsed {
            Value::Dictionary(root) => Ok(root),
            _ => Err(Error::Configuration(
                "launch agent plist root is not a dictionary".to_owned(),
            )),
        }
    }

    fn write_root(&self, root: &Dictionary) -> Result<()> {
        let path = self.plist_path()?;
        let parent = path.parent().ok_or_else(|| {
            Error::Configuration("launch agent path has no parent directory".to_owned())
        })?;
        std::fs::create_dir_all(parent)?;

        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let temp = parent.join(format!(
            "{PLIST_NAME}.tmp.{}.{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));

        plist::to_file_xml(&temp, &Value::Dictionary(root.clone())).map_err(|error| {
            Error::Configuration(format!("cannot write launch agent plist: {error}"))
        })?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }
}

#[async_trait]
impl EnvironmentStore for LaunchAgentStore {
    async fn get(&self, name: &str) -> Result<Option<String>> {
        let root = self.read_root()?;

        match root.get("EnvironmentVariables") {
            None => Ok(None),
            Some(Value::Dictionary(environment)) => Ok(match environment.get(name) {
                Some(Value::String(value)) => Some(value.clone()),
                _ => None,
            }),
            Some(_) => Err(Error::Configuration(
                "EnvironmentVariables is not a dictionary".to_owned(),
            )),
        }
    }

    async fn set(&self, name: &str, value: &str) -> Result<()> {
        let mut root = self.read_root()?;

        if root.get("Label").is_none() {
            root.insert("Label".to_owned(), Value::String(LABEL.to_owned()));
        }
        if root.get("EnvironmentVariables").is_none() {
            root.insert(
                "EnvironmentVariables".to_owned(),
                Value::Dictionary(Dictionary::new()),
            );
        }

        let Some(Value::Dictionary(environment)) = root.get_mut("EnvironmentVariables") else {
            return Err(Error::Configuration(
                "EnvironmentVariables is not a dictionary".to_owned(),
            ));
        };
        environment.insert(name.to_owned(), Value::String(value.to_owned()));

        self.write_root(&root)
    }

    async fn remove(&self, name: &str) -> Result<()> {
        let mut root = self.read_root()?;

        let Some(Value::Dictionary(environment)) = root.get_mut("EnvironmentVariables") else {
            return Ok(());
        };
        environment.remove(name);
        if environment.is_empty() {
            root.remove("EnvironmentVariables");
        }

        let only_our_label = root.len() == 1
            && matches!(root.get("Label"), Some(Value::String(label)) if label == LABEL);

        if root.is_empty() || only_our_label {
            let path = self.plist_path()?;
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            }
        } else {
            self.write_root(&root)
        }
    }
}
