use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::Result;

/// Environment additions applied to child processes launched by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EnvironmentPlan {
    /// Absolute PATH entries, in priority order.
    pub path: Vec<PathBuf>,
    /// Environment variables to set.
    pub vars: BTreeMap<String, String>,
}

impl EnvironmentPlan {
    /// Applies this plan to a command, prepending declared PATH entries.
    pub fn apply_to(&self, command: &mut std::process::Command) {
        for (name, value) in &self.vars {
            command.env(name, value);
        }

        if self.path.is_empty() {
            return;
        }

        let host_path = std::env::var_os("PATH");
        let host_entries = host_path
            .as_deref()
            .map(std::env::split_paths)
            .into_iter()
            .flatten();

        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for entry in self.path.iter().cloned().chain(host_entries) {
            if seen.insert(entry.clone()) {
                entries.push(entry);
            }
        }

        if let Ok(joined) = std::env::join_paths(entries) {
            command.env("PATH", joined);
        }
    }
}

/// Persists environment values for the caller's user profile.
#[async_trait]
pub trait EnvironmentStore: Send + Sync {
    /// The current value of `name`, if it is set.
    async fn get(&self, name: &str) -> Result<Option<String>>;
    /// Sets `name` to `value`.
    async fn set(&self, name: &str, value: &str) -> Result<()>;
    /// Removes `name`.
    async fn remove(&self, name: &str) -> Result<()>;
}
