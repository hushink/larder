use larder_core::{EnvironmentStore, Error};
use larder_platform::LaunchAgentStore;
use plist::{Dictionary, Value};

fn plist_path(home: &std::path::Path) -> std::path::PathBuf {
    home.join("Library")
        .join("LaunchAgents")
        .join("com.larder.environment.plist")
}

fn seed_plist(path: &std::path::Path, label: &str, variables: &[(&str, &str)]) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");

    let mut env = Dictionary::new();
    for (name, value) in variables {
        env.insert((*name).to_owned(), Value::String((*value).to_owned()));
    }
    let mut root = Dictionary::new();
    root.insert("Label".to_owned(), Value::String(label.to_owned()));
    root.insert("EnvironmentVariables".to_owned(), Value::Dictionary(env));
    plist::to_file_xml(path, &Value::Dictionary(root)).expect("seed plist");
}

#[tokio::test]
async fn sets_and_reads_values() {
    let home = tempfile::tempdir().expect("home");
    let store = LaunchAgentStore::with_home_dir(home.path());

    assert_eq!(store.get("DEMO_HOME").await.expect("get"), None);

    store
        .set("DEMO_HOME", "/opt/demo")
        .await
        .expect("set succeeds");
    assert_eq!(
        store.get("DEMO_HOME").await.expect("get"),
        Some("/opt/demo".to_owned())
    );
    assert!(plist_path(home.path()).exists());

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
async fn preserves_unrelated_plist_keys() {
    let home = tempfile::tempdir().expect("home");
    let path = plist_path(home.path());
    seed_plist(&path, "com.example.host", &[("OTHER", "one")]);

    LaunchAgentStore::with_home_dir(home.path())
        .set("DEMO_HOME", "new")
        .await
        .expect("set succeeds");

    let parsed: Value = plist::from_file(&path).expect("parse plist");
    let Value::Dictionary(root) = parsed else {
        panic!("root is not a dictionary");
    };
    assert!(matches!(
        root.get("Label"),
        Some(Value::String(label)) if label == "com.example.host"
    ));

    let Some(Value::Dictionary(env)) = root.get("EnvironmentVariables") else {
        panic!("EnvironmentVariables is missing");
    };
    assert!(matches!(
        env.get("OTHER"),
        Some(Value::String(value)) if value == "one"
    ));
    assert!(matches!(
        env.get("DEMO_HOME"),
        Some(Value::String(value)) if value == "new"
    ));
}

#[tokio::test]
async fn removes_values_and_deletes_the_empty_plist() {
    let home = tempfile::tempdir().expect("home");
    let store = LaunchAgentStore::with_home_dir(home.path());

    store.set("DEMO_HOME", "/opt/demo").await.expect("set");
    store.remove("DEMO_HOME").await.expect("remove");

    assert_eq!(store.get("DEMO_HOME").await.expect("get"), None);
    assert!(
        !plist_path(home.path()).exists(),
        "an empty launch agent plist must be removed"
    );

    store
        .remove("DEMO_HOME")
        .await
        .expect("removing a missing variable is a no-op");
}

#[tokio::test]
async fn keeps_user_keys_when_removing_the_last_variable() {
    let home = tempfile::tempdir().expect("home");
    let path = plist_path(home.path());
    seed_plist(&path, "com.example.host", &[("DEMO_HOME", "old")]);

    LaunchAgentStore::with_home_dir(home.path())
        .remove("DEMO_HOME")
        .await
        .expect("remove succeeds");

    let parsed: Value = plist::from_file(&path).expect("parse plist");
    let Value::Dictionary(root) = parsed else {
        panic!("root is not a dictionary");
    };
    assert!(matches!(
        root.get("Label"),
        Some(Value::String(label)) if label == "com.example.host"
    ));
    assert!(
        root.get("EnvironmentVariables").is_none(),
        "the empty environment dictionary must be removed"
    );
}

#[tokio::test]
async fn rejects_a_corrupt_plist() {
    let home = tempfile::tempdir().expect("home");
    let path = plist_path(home.path());
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create dir");
    std::fs::write(&path, b"not a plist").expect("write corrupt plist");

    let error = LaunchAgentStore::with_home_dir(home.path())
        .set("DEMO_HOME", "x")
        .await
        .expect_err("a corrupt plist must be rejected");

    assert!(
        matches!(error, Error::Configuration(_)),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read(&path).expect("read"), b"not a plist");
}
