use std::str::FromStr;

use larder_core::{Error, Manifest, Target};

const MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "windows-app"
targets = ["windows-x86_64"]
source = { url = "https://example.com/app.exe" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "windows.portable", file_name = "app.exe" }

[[software.artifacts]]
id = "mac-app"
targets = ["darwin-aarch64"]
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }

[[software.artifacts]]
id = "shared"
source = { url = "https://example.com/shared.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
"#;

const DEPENDENT_MANIFEST: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "runtime"
targets = ["windows-x86_64"]
source = { url = "https://example.com/runtime.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }

[[software.artifacts]]
id = "app"
targets = ["macos-aarch64"]
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824" }
installer = { kind = "archive.zip" }
depends_on = ["runtime"]
"#;

fn target(value: &str) -> Target {
    Target::from_str(value).expect("valid target")
}

#[test]
fn plan_for_keeps_matching_targets_and_platform_independent_artifacts() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plan = manifest
        .plan_for("demo-app", &[target("macos-aarch64")])
        .expect("target selection succeeds");

    let ids: Vec<&str> = plan
        .software()
        .artifacts
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    assert_eq!(ids, ["mac-app", "shared"]);
}

#[test]
fn plan_for_accepts_target_aliases() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plan = manifest
        .plan_for("demo-app", &[target("macos-aarch64")])
        .expect("target selection succeeds");

    assert!(
        plan.software().artifacts.iter().any(|a| a.id == "mac-app"),
        "darwin-* must match macos-*"
    );
}

#[test]
fn plan_for_rejects_a_filtered_dependency() {
    let manifest = Manifest::from_toml(DEPENDENT_MANIFEST).expect("manifest");

    let error = manifest
        .plan_for("demo-app", &[target("macos-aarch64")])
        .expect_err("missing filtered dependency must be rejected");

    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}

#[test]
fn plan_without_targets_keeps_every_artifact() {
    let manifest = Manifest::from_toml(MANIFEST).expect("manifest");
    let plan = manifest.plan("demo-app").expect("software");

    assert_eq!(plan.software().artifacts.len(), 3);
}
