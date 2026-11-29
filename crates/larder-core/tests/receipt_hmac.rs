#![cfg(feature = "hmac")]

use std::path::{Path, PathBuf};

use larder_core::{Error, JsonReceiptStore, RECEIPT_SCHEMA_VERSION, Receipt, ReceiptStore, Scope};

fn receipt(install_id: &str, base_root: &Path) -> Receipt {
    Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        install_id: install_id.to_owned(),
        software_id: "demo-app".to_owned(),
        software_version: "1.0.0".to_owned(),
        scope: Scope::Private,
        install_root: base_root.join("demo-app").join("1.0.0"),
        files: Vec::new(),
        directories: Vec::new(),
        uninstall: Vec::new(),
        installed_at_unix: 0,
    }
}

fn receipt_path(receipt_dir: &Path, install_id: &str) -> PathBuf {
    receipt_dir.join(install_id).join("receipt.json")
}

fn mac_path(receipt_dir: &Path, install_id: &str) -> PathBuf {
    receipt_dir.join(install_id).join("receipt.mac")
}

#[tokio::test]
async fn signed_receipts_round_trip() {
    let base = tempfile::tempdir().expect("base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = JsonReceiptStore::new(receipt_dir.path()).with_hmac_key(b"secret".to_vec());

    store
        .save(&receipt("install-1", base.path()))
        .await
        .expect("save signed receipt");

    assert!(
        mac_path(receipt_dir.path(), "install-1").exists(),
        "a MAC sidecar must be written"
    );

    let loaded = store.load("install-1").await.expect("load signed receipt");
    assert_eq!(loaded.install_id, "install-1");

    let unsigned_store = JsonReceiptStore::new(receipt_dir.path());
    unsigned_store
        .load("install-1")
        .await
        .expect("HMAC is optional for readers without a key");
}

#[tokio::test]
async fn tampered_receipt_is_rejected_and_quarantined() {
    let base = tempfile::tempdir().expect("base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = JsonReceiptStore::new(receipt_dir.path()).with_hmac_key(b"secret".to_vec());

    store
        .save(&receipt("install-1", base.path()))
        .await
        .expect("save signed receipt");

    let path = receipt_path(receipt_dir.path(), "install-1");
    let bytes = std::fs::read(&path).expect("read receipt");
    let tampered = String::from_utf8(bytes)
        .expect("utf-8 receipt")
        .replace("\"1.0.0\"", "\"9.9.9\"");
    std::fs::write(&path, tampered).expect("tamper receipt");

    match store.load("install-1").await {
        Err(Error::ReceiptCorrupt { quarantined_to, .. }) => {
            assert!(
                Path::new(&quarantined_to).exists(),
                "the tampered receipt must be quarantined"
            );
        }
        other => panic!("expected a corrupt receipt, got {other:?}"),
    }
    assert!(!path.exists(), "the tampered receipt must be moved away");
}

#[tokio::test]
async fn missing_mac_is_rejected() {
    let base = tempfile::tempdir().expect("base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = JsonReceiptStore::new(receipt_dir.path()).with_hmac_key(b"secret".to_vec());

    store
        .save(&receipt("install-1", base.path()))
        .await
        .expect("save signed receipt");
    std::fs::remove_file(mac_path(receipt_dir.path(), "install-1")).expect("remove mac");

    let error = store
        .load("install-1")
        .await
        .expect_err("a missing MAC must be rejected");

    assert!(
        matches!(error, Error::ReceiptCorrupt { .. }),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn a_different_key_is_rejected() {
    let base = tempfile::tempdir().expect("base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let writer = JsonReceiptStore::new(receipt_dir.path()).with_hmac_key(b"secret".to_vec());
    writer
        .save(&receipt("install-1", base.path()))
        .await
        .expect("save signed receipt");

    let reader = JsonReceiptStore::new(receipt_dir.path()).with_hmac_key(b"other".to_vec());
    let error = reader
        .load("install-1")
        .await
        .expect_err("a different key must be rejected");

    assert!(
        matches!(error, Error::ReceiptCorrupt { .. }),
        "unexpected error: {error}"
    );
}
