use larder_core::{Error, Manifest};

const CYCLE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "a"
source = { url = "https://example.com/a.zip" }
verify = { sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }
installer = { kind = "archive.zip" }
depends_on = ["b"]

[[software.artifacts]]
id = "b"
source = { url = "https://example.com/b.zip" }
verify = { sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }
installer = { kind = "archive.zip" }
depends_on = ["a"]
"#;

fn manifest_with_id(id: &str) -> String {
    format!(
        r#"
schema_version = 1

[[software]]
id = '{id}'
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = {{ url = "https://example.com/app.zip" }}
verify = {{ sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }}
installer = {{ kind = "archive.zip" }}
"#
    )
}

#[test]
fn software_id_cannot_escape_the_layout_root() {
    for id in ["../evil", "a/b", "a\\b", "", "."] {
        let manifest = Manifest::from_toml(&manifest_with_id(id)).expect("manifest parses");
        let plan = manifest
            .plan(id)
            .expect("software exists")
            .private_root(std::env::temp_dir());

        let error = plan.validate().expect_err("unsafe id must be rejected");
        assert!(
            matches!(error, Error::Plan(_)),
            "unexpected error for `{id}`: {error}"
        );
    }
}

#[test]
fn artifact_dependency_cycle_is_rejected() {
    let manifest = Manifest::from_toml(CYCLE).expect("manifest parses");
    let plan = manifest.plan("demo-app").expect("software exists");

    let error = plan.validate().expect_err("cycle must be rejected");

    assert!(
        matches!(error, Error::DependencyCycle { .. }),
        "unexpected error: {error}"
    );
}

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }
installer = { kind = "archive.zip", install_to = '__INSTALL_TO__' }
"#;

fn manifest_with_install_to(install_to: &str) -> String {
    TEMPLATE.replace("__INSTALL_TO__", install_to)
}

#[test]
fn private_scope_requires_private_root() {
    let manifest = Manifest::from_toml(&manifest_with_install_to("app")).expect("manifest parses");
    let plan = manifest.plan("demo-app").expect("software exists");

    let error = plan
        .validate()
        .expect_err("private scope without a root must fail");

    assert!(
        matches!(error, Error::MissingPrivateRoot),
        "unexpected error: {error}"
    );
}

#[test]
fn install_to_cannot_escape_root() {
    for install_to in ["../escape", "/absolute", "..\\escape", "C:\\escape"] {
        let manifest =
            Manifest::from_toml(&manifest_with_install_to(install_to)).expect("manifest parses");
        let plan = manifest
            .plan("demo-app")
            .expect("software exists")
            .private_root(std::env::temp_dir());

        let error = plan
            .validate()
            .expect_err("escaping install_to must be rejected");

        assert!(
            matches!(error, Error::UnsafeInstallPath { .. }),
            "install_to `{install_to}` should be rejected, got: {error}"
        );
    }
}

const VALID_SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn invalid_sha256_is_rejected() {
    let input = manifest_with_install_to("app").replace(VALID_SHA256, "not-a-hash");
    let manifest = Manifest::from_toml(&input).expect("manifest parses");
    let plan = manifest
        .plan("demo-app")
        .expect("software exists")
        .private_root(std::env::temp_dir());

    let error = plan
        .validate()
        .expect_err("invalid sha256 must be rejected");

    assert!(
        matches!(error, Error::InvalidSha256 { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn valid_private_plan_passes_validation() {
    let manifest = Manifest::from_toml(&manifest_with_install_to("app")).expect("manifest parses");
    let plan = manifest
        .plan("demo-app")
        .expect("software exists")
        .private_root(std::env::temp_dir());

    assert!(plan.validate().is_ok(), "safe plan must validate");
}
