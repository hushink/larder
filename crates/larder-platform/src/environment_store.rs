//! Windows user environment store.

use std::io;

use async_trait::async_trait;
use larder_core::{EnvironmentStore, Result};
use winreg::RegKey;
use winreg::RegValue;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegType};

/// Reads and writes the current user's environment variables.
pub struct WindowsEnvironmentStore {
    key_path: String,
    broadcast: bool,
}

impl Default for WindowsEnvironmentStore {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsEnvironmentStore {
    /// Uses `HKCU\Environment` and broadcasts changes.
    pub fn new() -> Self {
        Self {
            key_path: "Environment".to_owned(),
            broadcast: true,
        }
    }

    /// Uses a custom key below `HKCU`; custom keys do not broadcast changes.
    pub fn with_key_path(path: impl Into<String>) -> Self {
        Self {
            key_path: path.into(),
            broadcast: false,
        }
    }
}

#[async_trait]
impl EnvironmentStore for WindowsEnvironmentStore {
    async fn get(&self, name: &str) -> Result<Option<String>> {
        let key = match RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(&self.key_path, KEY_READ)
        {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };

        match key.get_value::<String, _>(name) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn set(&self, name: &str, value: &str) -> Result<()> {
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(&self.key_path)
            .map(|(key, _)| key)?;

        let value_type = match key.get_raw_value(name) {
            Ok(raw) if raw.vtype == RegType::REG_EXPAND_SZ => RegType::REG_EXPAND_SZ,
            _ => RegType::REG_SZ,
        };
        key.set_raw_value(name, &string_value(value, value_type))?;

        if self.broadcast {
            broadcast_environment_change();
        }
        Ok(())
    }

    async fn remove(&self, name: &str) -> Result<()> {
        let key = match RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(&self.key_path, KEY_WRITE)
        {
            Ok(key) => key,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };

        match key.delete_value(name) {
            Ok(()) => {
                if self.broadcast {
                    broadcast_environment_change();
                }
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn string_value(value: &str, value_type: RegType) -> RegValue<'_> {
    let bytes: Vec<u8> = value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();

    RegValue {
        bytes: bytes.into(),
        vtype: value_type,
    }
}

fn broadcast_environment_change() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    let message: Vec<u16> = "Environment\0".encode_utf16().collect();
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            message.as_ptr() as isize,
            SMTO_ABORTIFHUNG,
            5_000,
            std::ptr::null_mut(),
        );
    }
}
