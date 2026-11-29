use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use larder_core::{
    Conflict, ConflictDecision, ConflictResolver, Error, JsonReceiptStore, RECEIPT_SCHEMA_VERSION,
    Receipt, ReceiptFile, ReceiptStore, Scope, Session,
};

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn receipt_with_files(install_root: &Path, files: Vec<ReceiptFile>) -> Receipt {
    Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        install_id: "install-1".to_owned(),
        software_id: "demo-app".to_owned(),
        software_version: "1.0.0".to_owned(),
        scope: Scope::Private,
        install_root: install_root.to_path_buf(),
        files,
        directories: vec![PathBuf::from("app")],
        uninstall: Vec::new(),
        installed_at_unix: 0,
    }
}

fn hello_receipt_file() -> ReceiptFile {
    ReceiptFile {
        path: PathBuf::from("app/hello.txt"),
        size: 5,
        sha256: HELLO_SHA256.to_owned(),
    }
}

async fn store_with(receipt: &Receipt) -> (tempfile::TempDir, Arc<JsonReceiptStore>) {
    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    store.save(receipt).await.expect("save receipt");
    (receipt_dir, store)
}

#[tokio::test]
async fn matching_files_are_deleted() {
    let root = tempfile::tempdir().expect("root");
    let app_dir = root.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app dir");
    let hello = app_dir.join("hello.txt");
    std::fs::write(&hello, b"hello").expect("write hello");

    let receipt = receipt_with_files(root.path(), vec![hello_receipt_file()]);
    let (_receipt_dir, store) = store_with(&receipt).await;

    let session = Session::builder()
        .receipt_store(store)
        .build()
        .expect("session");

    let outcome = session.uninstall("install-1").await.expect("uninstall");

    assert!(!hello.exists(), "matching file must be deleted");
    assert!(!app_dir.exists(), "empty created directory must be removed");
    assert_eq!(outcome.deleted, [PathBuf::from("app/hello.txt")]);
    assert!(outcome.kept.is_empty());
    assert_eq!(outcome.removed_directories, [PathBuf::from("app")]);
}

#[tokio::test]
async fn modified_file_is_kept_without_resolver() {
    let root = tempfile::tempdir().expect("root");
    let app_dir = root.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app dir");
    let hello = app_dir.join("hello.txt");
    std::fs::write(&hello, b"changed after install").expect("write hello");

    let receipt = receipt_with_files(root.path(), vec![hello_receipt_file()]);
    let (_receipt_dir, store) = store_with(&receipt).await;

    let session = Session::builder()
        .receipt_store(store)
        .build()
        .expect("session");

    let outcome = session.uninstall("install-1").await.expect("uninstall");

    assert!(hello.exists(), "modified file must be kept");
    assert_eq!(outcome.kept, [PathBuf::from("app/hello.txt")]);
    assert!(outcome.deleted.is_empty());
    assert!(outcome.removed_directories.is_empty());
}

struct DeleteResolver;

#[async_trait]
impl ConflictResolver for DeleteResolver {
    async fn resolve(&self, _conflict: Conflict) -> ConflictDecision {
        ConflictDecision::Delete
    }
}

#[tokio::test]
async fn modified_file_can_be_deleted_by_resolver() {
    let root = tempfile::tempdir().expect("root");
    let app_dir = root.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app dir");
    let hello = app_dir.join("hello.txt");
    std::fs::write(&hello, b"changed after install").expect("write hello");

    let receipt = receipt_with_files(root.path(), vec![hello_receipt_file()]);
    let (_receipt_dir, store) = store_with(&receipt).await;

    let session = Session::builder()
        .receipt_store(store)
        .conflict_resolver(Arc::new(DeleteResolver))
        .build()
        .expect("session");

    let outcome = session.uninstall("install-1").await.expect("uninstall");

    assert!(!hello.exists(), "resolver-approved file must be deleted");
    assert_eq!(outcome.deleted, [PathBuf::from("app/hello.txt")]);
    assert!(outcome.kept.is_empty());
}

fn receipt_for(install_id: &str, install_root: &Path, files: Vec<ReceiptFile>) -> Receipt {
    Receipt {
        schema_version: RECEIPT_SCHEMA_VERSION,
        install_id: install_id.to_owned(),
        software_id: format!("software-{install_id}"),
        software_version: "1.0.0".to_owned(),
        scope: Scope::Private,
        install_root: install_root.to_path_buf(),
        files,
        directories: vec![PathBuf::from("app")],
        uninstall: Vec::new(),
        installed_at_unix: 0,
    }
}

#[tokio::test]
async fn escaping_receipt_path_is_rejected_before_deleting() {
    let root = tempfile::tempdir().expect("root");
    let app_dir = root.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app dir");
    let hello = app_dir.join("hello.txt");
    std::fs::write(&hello, b"hello").expect("write hello");

    let outside = tempfile::tempdir().expect("outside dir");
    let outside_file = outside.path().join("outside.txt");
    std::fs::write(&outside_file, b"outside").expect("write outside");

    let escaping = Path::new("..")
        .join(outside.path().file_name().expect("outside name"))
        .join("outside.txt");

    let receipt = receipt_with_files(
        root.path(),
        vec![
            hello_receipt_file(),
            ReceiptFile {
                path: escaping,
                size: 7,
                sha256: "0000000000000000000000000000000000000000000000000000000000000000"
                    .to_owned(),
            },
        ],
    );
    let (_receipt_dir, store) = store_with(&receipt).await;

    let session = Session::builder()
        .receipt_store(store)
        .build()
        .expect("session");

    let error = session
        .uninstall("install-1")
        .await
        .expect_err("escaping receipt path must be rejected");

    assert!(
        matches!(error, Error::UnsafeReceiptPath { .. }),
        "unexpected error: {error}"
    );
    assert!(hello.exists(), "no file may be deleted before validation");
    assert!(outside_file.exists(), "outside file must never be touched");
}

#[tokio::test]
async fn shared_file_is_kept_when_another_receipt_owns_the_same_hash() {
    let root = tempfile::tempdir().expect("root");
    let app_dir = root.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app dir");
    let hello = app_dir.join("hello.txt");
    std::fs::write(&hello, b"hello").expect("write hello");

    let ours = receipt_for("install-1", root.path(), vec![hello_receipt_file()]);
    let other = receipt_for("install-2", root.path(), vec![hello_receipt_file()]);

    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    store.save(&ours).await.expect("save ours");
    store.save(&other).await.expect("save other");

    let session = Session::builder()
        .receipt_store(store)
        .build()
        .expect("session");

    let outcome = session.uninstall("install-1").await.expect("uninstall");

    assert!(hello.exists(), "a shared file must not be deleted");
    assert_eq!(outcome.kept, [PathBuf::from("app/hello.txt")]);
    assert!(outcome.deleted.is_empty());
    assert!(outcome.removed_directories.is_empty());
}

#[tokio::test]
async fn shared_path_with_a_different_hash_is_not_shared() {
    let root = tempfile::tempdir().expect("root");
    let app_dir = root.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app dir");
    let hello = app_dir.join("hello.txt");
    std::fs::write(&hello, b"hello").expect("write hello");

    let ours = receipt_for("install-1", root.path(), vec![hello_receipt_file()]);
    let other = receipt_for(
        "install-2",
        root.path(),
        vec![ReceiptFile {
            path: PathBuf::from("app/hello.txt"),
            size: 5,
            sha256: "0000000000000000000000000000000000000000000000000000000000000000".to_owned(),
        }],
    );

    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    store.save(&ours).await.expect("save ours");
    store.save(&other).await.expect("save other");

    let session = Session::builder()
        .receipt_store(store)
        .build()
        .expect("session");

    let outcome = session.uninstall("install-1").await.expect("uninstall");

    assert!(!hello.exists(), "a different hash is not shared ownership");
    assert_eq!(outcome.deleted, [PathBuf::from("app/hello.txt")]);
    assert!(outcome.kept.is_empty());
}

#[tokio::test]
async fn same_path_in_a_different_root_is_not_shared() {
    let first_root = tempfile::tempdir().expect("first root");
    let second_root = tempfile::tempdir().expect("second root");
    for root in [first_root.path(), second_root.path()] {
        let app_dir = root.join("app");
        std::fs::create_dir_all(&app_dir).expect("app dir");
        std::fs::write(app_dir.join("hello.txt"), b"hello").expect("write hello");
    }

    let ours = receipt_for("install-1", first_root.path(), vec![hello_receipt_file()]);
    let other = receipt_for("install-2", second_root.path(), vec![hello_receipt_file()]);

    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    store.save(&ours).await.expect("save ours");
    store.save(&other).await.expect("save other");

    let session = Session::builder()
        .receipt_store(store)
        .build()
        .expect("session");

    let outcome = session.uninstall("install-1").await.expect("uninstall");

    assert!(
        !first_root.path().join("app/hello.txt").exists(),
        "our file must be deleted"
    );
    assert!(
        second_root.path().join("app/hello.txt").exists(),
        "another root's file must never be touched"
    );
    assert_eq!(outcome.deleted, [PathBuf::from("app/hello.txt")]);
    assert!(outcome.kept.is_empty());
}

#[tokio::test]
async fn corrupt_receipt_is_skipped_when_checking_sharing() {
    let root = tempfile::tempdir().expect("root");
    let app_dir = root.path().join("app");
    std::fs::create_dir_all(&app_dir).expect("app dir");
    let hello = app_dir.join("hello.txt");
    std::fs::write(&hello, b"hello").expect("write hello");

    let receipt = receipt_for("install-1", root.path(), vec![hello_receipt_file()]);

    let receipt_dir = tempfile::tempdir().expect("receipt dir");
    let store = Arc::new(JsonReceiptStore::new(receipt_dir.path()));
    store.save(&receipt).await.expect("save receipt");

    let corrupt_dir = receipt_dir.path().join("install-bad");
    std::fs::create_dir_all(&corrupt_dir).expect("corrupt dir");
    std::fs::write(corrupt_dir.join("receipt.json"), b"not a receipt").expect("write corrupt");

    let session = Session::builder()
        .receipt_store(store)
        .build()
        .expect("session");

    let outcome = session.uninstall("install-1").await.expect("uninstall");

    assert!(
        !hello.exists(),
        "unrelated corrupt receipts must not block uninstall"
    );
    assert_eq!(outcome.deleted, [PathBuf::from("app/hello.txt")]);
}
