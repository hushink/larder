use larder_core::EnvironmentStore;
use larder_platform::EnvironmentDStore;

fn store(dir: &std::path::Path) -> EnvironmentDStore {
    EnvironmentDStore::with_config_dir(dir)
}

fn drop_in(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("environment.d").join("larder.conf")
}

#[tokio::test]
async fn sets_and_reads_values() {
    let dir = tempfile::tempdir().expect("config dir");
    let store = store(dir.path());

    assert_eq!(store.get("DEMO_HOME").await.expect("get"), None);

    store
        .set("DEMO_HOME", "/opt/demo")
        .await
        .expect("set succeeds");
    assert_eq!(
        store.get("DEMO_HOME").await.expect("get"),
        Some("/opt/demo".to_owned())
    );
    assert!(drop_in(dir.path()).exists());

    store
        .set("DEMO_HOME", "/opt/demo2")
        .await
        .expect("overwrite succeeds");
    assert_eq!(
        store.get("DEMO_HOME").await.expect("get"),
        Some("/opt/demo2".to_owned())
    );
}

#[tokio::test]
async fn preserves_unrelated_lines_and_comments() {
    let dir = tempfile::tempdir().expect("config dir");
    let path = drop_in(dir.path());
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
    std::fs::write(&path, "# keep me\nOTHER=one\nDEMO_HOME=old\n").expect("seed drop-in");

    store(dir.path())
        .set("DEMO_HOME", "new")
        .await
        .expect("set succeeds");

    let text = std::fs::read_to_string(&path).expect("read drop-in");
    assert!(text.contains("# keep me"), "comments must be preserved");
    assert!(text.contains("OTHER=one"), "other variables must be kept");
    assert_eq!(text.matches("DEMO_HOME=").count(), 1);
    assert!(text.contains("DEMO_HOME=new"));
}

#[tokio::test]
async fn removes_values_and_deletes_the_empty_drop_in() {
    let dir = tempfile::tempdir().expect("config dir");
    let store = store(dir.path());

    store.set("DEMO_HOME", "/opt/demo").await.expect("set");
    store.remove("DEMO_HOME").await.expect("remove");

    assert_eq!(store.get("DEMO_HOME").await.expect("get"), None);
    assert!(
        !drop_in(dir.path()).exists(),
        "an empty drop-in must be removed"
    );

    store
        .remove("DEMO_HOME")
        .await
        .expect("removing a missing variable is a no-op");
}

#[tokio::test]
async fn keeps_comments_when_removing_the_last_variable() {
    let dir = tempfile::tempdir().expect("config dir");
    let path = drop_in(dir.path());
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
    std::fs::write(&path, "# managed by larder\nDEMO_HOME=old\n").expect("seed drop-in");

    store(dir.path())
        .remove("DEMO_HOME")
        .await
        .expect("remove succeeds");

    let text = std::fs::read_to_string(&path).expect("read drop-in");
    assert!(text.contains("# managed by larder"));
    assert!(!text.contains("DEMO_HOME="));
}

#[tokio::test]
async fn rejects_values_that_would_break_the_file_format() {
    let dir = tempfile::tempdir().expect("config dir");
    let store = store(dir.path());

    let error = store
        .set("DEMO_HOME", "line one\nline two")
        .await
        .expect_err("a newline must be rejected");

    assert!(
        matches!(error, larder_core::Error::Configuration(_)),
        "unexpected error: {error}"
    );
    assert_eq!(store.get("DEMO_HOME").await.expect("get"), None);
}
