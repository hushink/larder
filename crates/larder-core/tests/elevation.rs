use std::path::PathBuf;
use std::sync::Mutex;

use async_trait::async_trait;
use larder_core::{
    ElevationAction, ElevationActionExecutor, ElevationEnvelope, ElevationPlan, Error,
    execute_elevation,
};

#[derive(Default)]
struct RecordingExecutor {
    actions: Mutex<Vec<ElevationAction>>,
}

#[async_trait]
impl ElevationActionExecutor for RecordingExecutor {
    async fn execute(&self, action: &ElevationAction) -> Result<(), Error> {
        self.actions
            .lock()
            .expect("actions lock")
            .push(action.clone());
        Ok(())
    }
}

fn sample_plan() -> ElevationPlan {
    let root = std::env::temp_dir().join("larder-elevation-test");
    ElevationPlan::new(vec![
        ElevationAction::CreateDir { path: root.clone() },
        ElevationAction::WriteFile {
            path: root.join("marker.txt"),
            contents: b"ok".to_vec(),
        },
    ])
}

#[tokio::test]
async fn executes_declared_actions_in_order() {
    let plan = sample_plan();
    let expected = plan.actions.clone();
    let envelope = ElevationEnvelope::new(plan, "nonce-1", u64::MAX).expect("envelope");

    let executor = RecordingExecutor::default();
    let result = execute_elevation(&envelope, None, &executor)
        .await
        .expect("elevation succeeds");

    assert_eq!(result.executed_actions, 2);
    assert_eq!(*executor.actions.lock().expect("actions lock"), expected);
}

#[tokio::test]
async fn tampered_plan_is_rejected_before_execution() {
    let mut envelope =
        ElevationEnvelope::new(sample_plan(), "nonce-1", u64::MAX).expect("envelope");

    match &mut envelope.plan.actions[0] {
        ElevationAction::CreateDir { path } => {
            *path = std::env::temp_dir().join("tampered");
        }
        other => panic!("unexpected action: {other:?}"),
    }

    let executor = RecordingExecutor::default();
    let error = execute_elevation(&envelope, None, &executor)
        .await
        .expect_err("tampered plan must be rejected");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert!(executor.actions.lock().expect("actions lock").is_empty());
}

#[tokio::test]
async fn expired_envelope_is_rejected_before_execution() {
    let envelope = ElevationEnvelope::new(sample_plan(), "nonce-1", 0).expect("envelope");

    let executor = RecordingExecutor::default();
    let error = execute_elevation(&envelope, None, &executor)
        .await
        .expect_err("expired envelope must be rejected");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert!(executor.actions.lock().expect("actions lock").is_empty());
}

#[cfg(feature = "hmac")]
#[tokio::test]
async fn mac_must_match_and_key_is_required() {
    let key = b"super-secret";
    let envelope = ElevationEnvelope::new(sample_plan(), "nonce-1", u64::MAX)
        .expect("envelope")
        .with_mac(key)
        .expect("mac");

    let executor = RecordingExecutor::default();

    let error = execute_elevation(&envelope, None, &executor)
        .await
        .expect_err("missing key must be rejected");
    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );

    let error = execute_elevation(&envelope, Some(b"wrong"), &executor)
        .await
        .expect_err("wrong key must be rejected");
    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert!(executor.actions.lock().expect("actions lock").is_empty());

    execute_elevation(&envelope, Some(key), &executor)
        .await
        .expect("correct key succeeds");
    assert_eq!(executor.actions.lock().expect("actions lock").len(), 2);
}

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn hello_program() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("program dir");
    let program = dir.path().join("fake-installer");
    std::fs::write(&program, b"hello").expect("write program");
    (dir, program)
}

fn run_program_plan(program: PathBuf, sha256: &str) -> ElevationPlan {
    ElevationPlan::new(vec![ElevationAction::RunProgram {
        program,
        args: vec!["-pkg".to_owned(), "demo.pkg".to_owned()],
        sha256: sha256.to_owned(),
    }])
}

#[tokio::test]
async fn run_program_executes_when_hash_matches() {
    let (_program_dir, program) = hello_program();
    let plan = run_program_plan(program, HELLO_SHA256);
    let expected = plan.actions.clone();
    let envelope = ElevationEnvelope::new(plan, "nonce-1", u64::MAX).expect("envelope");

    let executor = RecordingExecutor::default();
    let result = execute_elevation(&envelope, None, &executor)
        .await
        .expect("program action executes");

    assert_eq!(result.executed_actions, 1);
    assert_eq!(*executor.actions.lock().expect("actions lock"), expected);
}

#[tokio::test]
async fn run_program_is_rejected_when_hash_does_not_match() {
    let (_program_dir, program) = hello_program();
    let plan = run_program_plan(
        program,
        "0000000000000000000000000000000000000000000000000000000000000000",
    );
    let envelope = ElevationEnvelope::new(plan, "nonce-1", u64::MAX).expect("envelope");

    let executor = RecordingExecutor::default();
    let error = execute_elevation(&envelope, None, &executor)
        .await
        .expect_err("mismatched program hash must be rejected");

    assert!(
        matches!(error, Error::Elevation(_)),
        "unexpected error: {error}"
    );
    assert!(executor.actions.lock().expect("actions lock").is_empty());
}

#[tokio::test]
async fn run_program_requires_an_existing_absolute_program() {
    let program_dir = tempfile::tempdir().expect("program dir");
    let relative = run_program_plan(PathBuf::from("installer"), HELLO_SHA256);
    let missing = run_program_plan(program_dir.path().join("missing"), HELLO_SHA256);

    for plan in [relative, missing] {
        let envelope = ElevationEnvelope::new(plan, "nonce-1", u64::MAX).expect("envelope");
        let executor = RecordingExecutor::default();

        let error = execute_elevation(&envelope, None, &executor)
            .await
            .expect_err("unsafe program must be rejected");

        assert!(
            matches!(error, Error::Elevation(_)),
            "unexpected error: {error}"
        );
        assert!(executor.actions.lock().expect("actions lock").is_empty());
    }
}

#[tokio::test]
async fn unsafe_paths_are_rejected_before_execution() {
    let relative = ElevationPlan::new(vec![ElevationAction::CreateDir {
        path: PathBuf::from("relative/dir"),
    }]);
    let escaping = ElevationPlan::new(vec![ElevationAction::CreateDir {
        path: std::env::temp_dir().join("a").join("..").join("b"),
    }]);

    for plan in [relative, escaping] {
        let envelope = ElevationEnvelope::new(plan, "nonce-1", u64::MAX).expect("envelope");
        let executor = RecordingExecutor::default();

        let error = execute_elevation(&envelope, None, &executor)
            .await
            .expect_err("unsafe path must be rejected");

        assert!(
            matches!(error, Error::Elevation(_)),
            "unexpected error: {error}"
        );
        assert!(executor.actions.lock().expect("actions lock").is_empty());
    }
}
