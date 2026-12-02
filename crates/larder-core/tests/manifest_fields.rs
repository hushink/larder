use larder_core::Manifest;

#[test]
fn manifest_rejects_unknown_top_level_fields() {
    let input = r#"
schema_version = 1
unexpected = true
"#;

    let error = Manifest::from_toml(input).expect_err("unknown top-level fields must be rejected");

    assert!(
        error.to_string().contains("unexpected"),
        "error should name the unknown field, got: {error}"
    );
}

#[test]
fn manifest_rejects_unknown_artifact_fields() {
    let input = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }
installer = { kind = "archive.zip" }
surprise = true
"#;

    let error = Manifest::from_toml(input).expect_err("unknown artifact fields must be rejected");

    assert!(
        error.to_string().contains("surprise"),
        "error should name the unknown field, got: {error}"
    );
}
