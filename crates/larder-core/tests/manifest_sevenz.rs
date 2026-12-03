use larder_core::{Error, InstallerSpec, Manifest};

const MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.7z" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.7z", strip_components = 1, install_to = "app" }
"#;

#[test]
fn manifest_parses_an_archive_7z_installer() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");

    let spec = &manifest.software[0].artifacts[0].installer;
    assert_eq!(spec.kind(), "archive.7z");
    match spec {
        InstallerSpec::Archive7z(spec) => {
            assert_eq!(spec.strip_components, 1);
            assert_eq!(spec.install_to.as_deref(), Some("app"));
        }
        other => panic!("expected archive.7z, got {other:?}"),
    }
}

#[test]
fn archive_7z_defaults_round_trip_through_toml() {
    let input = MANIFEST.replace(
        r#"{ kind = "archive.7z", strip_components = 1, install_to = "app" }"#,
        r#"{ kind = "archive.7z" }"#,
    );
    let manifest = Manifest::from_toml(&input).expect("manifest");

    let encoded = toml::to_string(&manifest).expect("serialize");
    let reparsed = Manifest::from_toml(&encoded).expect("reparse");

    assert_eq!(manifest, reparsed);
    match &reparsed.software[0].artifacts[0].installer {
        InstallerSpec::Archive7z(spec) => {
            assert_eq!(spec.strip_components, 0);
            assert!(spec.install_to.is_none());
        }
        other => panic!("expected archive.7z, got {other:?}"),
    }
}

#[test]
fn archive_7z_rejects_unknown_fields() {
    let input = MANIFEST.replace(
        r#"{ kind = "archive.7z", strip_components = 1, install_to = "app" }"#,
        r#"{ kind = "archive.7z", surprise = true }"#,
    );

    let error = Manifest::from_toml(&input).expect_err("unknown fields must be rejected");

    assert!(
        matches!(error, Error::Manifest(_)),
        "expected Error::Manifest, got {error:?}"
    );
}
