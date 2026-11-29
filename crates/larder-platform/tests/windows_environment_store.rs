#![cfg(windows)]

use std::sync::atomic::{AtomicU64, Ordering};

use larder_core::EnvironmentStore;
use larder_platform::WindowsEnvironmentStore;
use winreg::RegKey;
use winreg::RegValue;
use winreg::enums::{HKEY_CURRENT_USER, RegType};

struct KeyGuard {
    name: String,
}

impl Drop for KeyGuard {
    fn drop(&mut self) {
        let _ = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(&self.name);
    }
}

fn test_key() -> (KeyGuard, String) {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let name = format!(
        "LarderTestEnvironment-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    (KeyGuard { name: name.clone() }, name)
}

fn utf16_bytes(value: &str) -> Vec<u8> {
    value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[tokio::test]
async fn sets_and_reads_values() {
    let (_guard, key_name) = test_key();
    let store = WindowsEnvironmentStore::with_key_path(key_name.as_str());

    assert_eq!(
        store.get("LARDER_TEST_VAR").await.expect("get"),
        None,
        "a missing key must read as unset"
    );

    store
        .set("LARDER_TEST_VAR", "hello")
        .await
        .expect("set succeeds");
    assert_eq!(
        store.get("LARDER_TEST_VAR").await.expect("get"),
        Some("hello".to_owned())
    );

    store
        .set("LARDER_TEST_VAR", "world")
        .await
        .expect("overwrite succeeds");
    assert_eq!(
        store.get("LARDER_TEST_VAR").await.expect("get"),
        Some("world".to_owned())
    );
}

#[tokio::test]
async fn removes_values_and_ignores_missing_ones() {
    let (_guard, key_name) = test_key();
    let store = WindowsEnvironmentStore::with_key_path(key_name.as_str());

    store.set("LARDER_TEST_VAR", "hello").await.expect("set");
    store.remove("LARDER_TEST_VAR").await.expect("remove");
    assert_eq!(store.get("LARDER_TEST_VAR").await.expect("get"), None);

    store
        .remove("LARDER_TEST_VAR")
        .await
        .expect("removing a missing value is a no-op");
}

#[tokio::test]
async fn preserves_expand_sz_and_uses_reg_sz_for_new_values() {
    let (_guard, key_name) = test_key();
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(&key_name)
        .expect("create test key")
        .0;
    key.set_raw_value(
        "PATH",
        &RegValue {
            bytes: utf16_bytes("%USERPROFILE%\\bin").into(),
            vtype: RegType::REG_EXPAND_SZ,
        },
    )
    .expect("seed PATH");

    let store = WindowsEnvironmentStore::with_key_path(key_name.as_str());
    store
        .set("PATH", "%USERPROFILE%\\bin;custom")
        .await
        .expect("set PATH");
    store.set("FRESH", "value").await.expect("set fresh value");

    let path = key.get_raw_value("PATH").expect("read PATH");
    assert_eq!(path.vtype, RegType::REG_EXPAND_SZ);
    assert_eq!(
        key.get_value::<String, _>("PATH").expect("read PATH value"),
        "%USERPROFILE%\\bin;custom"
    );

    let fresh = key.get_raw_value("FRESH").expect("read FRESH");
    assert_eq!(fresh.vtype, RegType::REG_SZ);
}
