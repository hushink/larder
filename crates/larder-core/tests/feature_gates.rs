//! Behavior of builds that disable the optional `hmac`/`shims` features.
//!
//! The default feature set keeps these tests out; run them with
//! `cargo test -p larder-core --no-default-features`.

#![cfg(any(not(feature = "hmac"), not(feature = "shims")))]

#[cfg(not(feature = "hmac"))]
mod hmac_disabled {
    use larder_core::{
        ElevationAction, ElevationActionExecutor, ElevationEnvelope, ElevationPlan, Error,
        JsonReceiptStore, ReceiptStore, execute_elevation,
    };

    struct NoopExecutor;

    #[async_trait::async_trait]
    impl ElevationActionExecutor for NoopExecutor {
        async fn execute(&self, _action: &ElevationAction) -> Result<(), Error> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn receipts_with_a_mac_file_are_rejected() {
        let dir = tempfile::tempdir().expect("receipt dir");
        let install_dir = dir.path().join("install-1");
        std::fs::create_dir_all(&install_dir).expect("install dir");
        std::fs::write(
            install_dir.join("receipt.json"),
            br#"{
  "schema_version": 1,
  "install_id": "install-1",
  "software_id": "demo-app",
  "software_version": "1.0.0",
  "scope": "private",
  "install_root": "install-root",
  "files": [],
  "directories": [],
  "installed_at_unix": 0
}"#,
        )
        .expect("receipt json");
        std::fs::write(install_dir.join("receipt.mac"), b"stale mac").expect("receipt mac");

        let store = JsonReceiptStore::new(dir.path());
        let error = store
            .load("install-1")
            .await
            .expect_err("a MAC-protected receipt must not be trusted without the hmac feature");

        assert!(
            matches!(error, Error::Receipt(ref message) if message.contains("hmac")),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn envelopes_with_a_mac_are_rejected() {
        let plan = ElevationPlan::new(vec![ElevationAction::CreateDir {
            path: std::env::temp_dir().join("larder-feature-gates"),
        }]);
        let mut envelope = ElevationEnvelope::new(plan, "nonce", u64::MAX).expect("envelope");
        envelope.mac = Some(vec![0; 32]);

        let error = execute_elevation(&envelope, Some(b"key"), &NoopExecutor)
            .await
            .expect_err("MAC-protected envelopes must be rejected without the hmac feature");

        assert!(
            matches!(error, Error::Elevation(ref message) if message.contains("hmac")),
            "unexpected error: {error}"
        );
    }
}

#[cfg(not(feature = "shims"))]
mod shims_disabled {
    use larder_core::{Error, Manifest};

    #[test]
    fn expose_requires_the_shims_feature() {
        let root = tempfile::tempdir().expect("root");
        let manifest = Manifest::from_toml(
            r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
expose = [{ command = "demo", path = "bin/demo" }]
"#,
        )
        .expect("manifest");

        let plan = manifest
            .plan("demo-app")
            .expect("software")
            .private_root(root.path());

        let error = plan
            .validate()
            .expect_err("expose declarations must not be silently ignored");

        assert!(
            matches!(error, Error::Unsupported(ref message) if message.contains("shims")),
            "unexpected error: {error}"
        );
    }
}
