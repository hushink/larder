use std::path::{Path, PathBuf};

use larder_core::{JsonReceiptStore, RECEIPT_SCHEMA_VERSION, Receipt, ReceiptStore, Scope};

fn receipt(install_id: &str, base_root: &Path, version: &str) -> Receipt {
    Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        install_id: install_id.to_owned(),
        software_id: "demo-app".to_owned(),
        software_version: version.to_owned(),
        scope: Scope::Private,
        install_root: base_root.join("demo-app").join(version),
        files: Vec::new(),
        directories: Vec::new(),
        uninstall: Vec::new(),
        installed_at_unix: 0,
    }
}

fn index_file(receipt_dir: &Path) -> PathBuf {
    let buckets: Vec<_> = std::fs::read_dir(receipt_dir.join("index"))
        .expect("index dir exists")
        .collect();
    assert_eq!(buckets.len(), 1, "one index bucket per root");
    let bucket = buckets[0].as_ref().expect("index bucket entry").path();
    bucket.join("index.json")
}

async fn ids(store: &JsonReceiptStore, base_root: &Path) -> Vec<String> {
    store
        .active_for_root(base_root)
        .await
        .expect("active receipts")
        .into_iter()
        .map(|receipt| receipt.install_id)
        .collect()
}

#[tokio::test]
async fn index_is_rebuilt_when_missing() {
    let base = tempfile::tempdir().expect("base");
    let other_base = tempfile::tempdir().expect("other base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = JsonReceiptStore::new(receipt_dir.path());

    store
        .save(&receipt("install-1", base.path(), "1.0.0"))
        .await
        .expect("save first");
    store
        .save(&receipt("install-2", base.path(), "2.0.0"))
        .await
        .expect("save second");
    store
        .save(&receipt("install-3", other_base.path(), "1.0.0"))
        .await
        .expect("save third");

    std::fs::remove_dir_all(receipt_dir.path().join("index")).expect("remove index");

    assert_eq!(
        ids(&store, base.path()).await,
        ["install-1".to_owned(), "install-2".to_owned()]
    );
    assert!(
        receipt_dir.path().join("index").exists(),
        "the index must be rebuilt"
    );
}

#[tokio::test]
async fn corrupt_index_is_rebuilt() {
    let base = tempfile::tempdir().expect("base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = JsonReceiptStore::new(receipt_dir.path());

    store
        .save(&receipt("install-1", base.path(), "1.0.0"))
        .await
        .expect("save receipt");

    let index_path = index_file(receipt_dir.path());
    std::fs::write(&index_path, b"not an index").expect("corrupt index");

    assert_eq!(ids(&store, base.path()).await, ["install-1".to_owned()]);

    let bytes = std::fs::read(&index_path).expect("rebuilt index");
    let rebuilt: serde_json::Value = serde_json::from_slice(&bytes).expect("index parses");
    assert_eq!(rebuilt["schema_version"], 1);
}

#[tokio::test]
async fn retired_receipts_leave_the_index() {
    let base = tempfile::tempdir().expect("base");
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = JsonReceiptStore::new(receipt_dir.path());

    store
        .save(&receipt("install-1", base.path(), "1.0.0"))
        .await
        .expect("save first");
    store
        .save(&receipt("install-2", base.path(), "2.0.0"))
        .await
        .expect("save second");

    store.mark_removed("install-1").await.expect("retire");

    assert_eq!(ids(&store, base.path()).await, ["install-2".to_owned()]);
    assert!(
        store.load("install-1").await.is_ok(),
        "retired receipts stay readable"
    );
}
