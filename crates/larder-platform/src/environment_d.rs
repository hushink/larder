//! Linux `environment.d` drop-in store.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use larder_core::{EnvironmentStore, Error, Result};

/// Manages `$XDG_CONFIG_HOME/environment.d/larder.conf`.
pub struct EnvironmentDStore {
    config_dir: Option<PathBuf>,
}

impl Default for EnvironmentDStore {
    fn default() -> Self {
        Self::new()
    }
}

impl EnvironmentDStore {
    /// Uses `$XDG_CONFIG_HOME`, falling back to `$HOME/.config`.
    pub fn new() -> Self {
        let config_dir = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));

        Self { config_dir }
    }

    /// Uses an explicit configuration directory (tests and embedded hosts).
    pub fn with_config_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: Some(dir.into()),
        }
    }

    fn drop_in_path(&self) -> Result<PathBuf> {
        let config_dir = self.config_dir.as_ref().ok_or_else(|| {
            Error::Configuration("XDG_CONFIG_HOME or HOME is required".to_owned())
        })?;
        Ok(config_dir.join("environment.d").join("larder.conf"))
    }

    fn read_lines(&self) -> Result<Vec<String>> {
        let path = self.drop_in_path()?;
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(text.lines().map(str::to_owned).collect()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error.into()),
        }
    }

    fn write_lines(&self, lines: &[String]) -> Result<()> {
        let path = self.drop_in_path()?;
        let parent = path
            .parent()
            .ok_or_else(|| Error::Configuration("drop-in path has no parent".to_owned()))?;
        std::fs::create_dir_all(parent)?;

        let mut text = lines.join("\n");
        if !text.is_empty() {
            text.push('\n');
        }

        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let temp = parent.join(format!(
            "larder.conf.tmp.{}.{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&temp, text)?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }
}

fn assignment_name(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    let (name, _) = trimmed.split_once('=')?;
    let name = name.trim();
    (!name.is_empty()).then_some(name)
}

fn assignment_value<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    if assignment_name(line)? != name {
        return None;
    }

    line.split_once('=').map(|(_, value)| value)
}

fn validate_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && !name.contains(['=', '\n', '\r', '\0'])
        && !name.chars().any(char::is_whitespace);

    if !valid {
        return Err(Error::Configuration(format!(
            "invalid environment variable name `{name}`"
        )));
    }
    Ok(())
}

fn validate_value(value: &str) -> Result<()> {
    if value.contains(['\n', '\r', '\0']) {
        return Err(Error::Configuration(
            "environment values must not contain newlines or NUL bytes".to_owned(),
        ));
    }
    Ok(())
}

#[async_trait]
impl EnvironmentStore for EnvironmentDStore {
    async fn get(&self, name: &str) -> Result<Option<String>> {
        let mut value = None;
        for line in self.read_lines()? {
            if let Some(found) = assignment_value(&line, name) {
                value = Some(found.to_owned());
            }
        }
        Ok(value)
    }

    async fn set(&self, name: &str, value: &str) -> Result<()> {
        validate_name(name)?;
        validate_value(value)?;

        let mut lines = self.read_lines()?;
        lines.retain(|line| assignment_name(line) != Some(name));
        lines.push(format!("{name}={value}"));
        self.write_lines(&lines)
    }

    async fn remove(&self, name: &str) -> Result<()> {
        validate_name(name)?;

        let mut lines = self.read_lines()?;
        lines.retain(|line| assignment_name(line) != Some(name));

        if lines.iter().any(|line| !line.trim().is_empty()) {
            self.write_lines(&lines)
        } else {
            let path = self.drop_in_path()?;
            match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            }
        }
    }
}
