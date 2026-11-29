#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

#[test]
fn default_environment_store_is_available() {
    let store = larder_platform::default_environment_store().expect("default store");
    drop(store);
}
