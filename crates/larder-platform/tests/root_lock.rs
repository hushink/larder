use std::time::Duration;

use larder_core::{Error, RootLock};
use larder_platform::StdRootLock;

#[tokio::test]
async fn acquires_and_releases_the_root_lock() {
    let root = tempfile::tempdir().expect("root");
    let lock = StdRootLock::new();

    let guard = lock.acquire(root.path()).await.expect("first lock");
    drop(guard);

    lock.acquire(root.path()).await.expect("lock after release");
}

#[tokio::test]
async fn second_acquire_times_out_while_held() {
    let root = tempfile::tempdir().expect("root");
    let lock = StdRootLock::new();
    let first = lock.acquire(root.path()).await.expect("first lock");

    let error = match StdRootLock::new()
        .with_timeout(Duration::from_millis(200))
        .acquire(root.path())
        .await
    {
        Ok(_) => panic!("second lock must time out"),
        Err(error) => error,
    };

    assert!(
        matches!(&error, Error::Locked { root: locked } if locked == root.path()),
        "unexpected error: {error}"
    );

    drop(first);
    StdRootLock::new()
        .with_timeout(Duration::from_millis(200))
        .acquire(root.path())
        .await
        .expect("lock after release");
}

#[tokio::test]
async fn different_roots_do_not_block() {
    let first_root = tempfile::tempdir().expect("first root");
    let second_root = tempfile::tempdir().expect("second root");
    let lock = StdRootLock::new();
    let _first = lock.acquire(first_root.path()).await.expect("first lock");

    lock.with_timeout(Duration::from_millis(200))
        .acquire(second_root.path())
        .await
        .expect("a different root is free");
}
