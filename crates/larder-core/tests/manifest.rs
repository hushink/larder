use larder_core::{Abi, Arch, Error, InstallerSpec, Manifest, OnUninstall, Os, Scope, Target};

const MINIMAL: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.2.3"
publisher = "Acme"
default_scope = "private"

[[software.artifacts]]
id = "app"
targets = ["windows-x86_64"]
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }
installer = { kind = "archive.zip" }
"#;

#[test]
fn manifest_parses_minimal_software_and_artifact() {
    let manifest = Manifest::from_toml(MINIMAL).expect("valid manifest");

    assert_eq!(manifest.schema_version, 1);
    assert_eq!(manifest.software.len(), 1);

    let software = &manifest.software[0];
    assert_eq!(software.id, "demo-app");
    assert_eq!(software.name, "Demo App");
    assert_eq!(software.version.to_string(), "1.2.3");
    assert_eq!(software.publisher.as_deref(), Some("Acme"));
    assert_eq!(software.default_scope, Scope::Private);
    assert_eq!(software.artifacts.len(), 1);

    let artifact = &software.artifacts[0];
    assert_eq!(artifact.id, "app");
    assert_eq!(artifact.targets, [Target::new(Os::Windows, Arch::X86_64)]);
    assert_eq!(
        artifact.source.url.as_ref().map(|url| url.as_str()),
        Some("https://example.com/app.zip")
    );
    assert_eq!(
        artifact.verify.sha256,
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
    );
    assert!(matches!(artifact.installer, InstallerSpec::ArchiveZip(_)));
}

#[test]
fn manifest_rejects_unknown_software_field() {
    let input = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.2.3"
publisher = "Acme"
default_scope = "private"
unexpected = true

[[software.artifacts]]
id = "app"
targets = ["windows-x86_64"]
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }
installer = { kind = "archive.zip" }
"#;

    let error = Manifest::from_toml(input).expect_err("unknown field must be rejected");
    assert!(
        error.to_string().contains("unexpected"),
        "error should name the unknown field, got: {error}"
    );
}

#[test]
fn manifest_rejects_unsupported_schema_version() {
    let input = MINIMAL.replace("schema_version = 1", "schema_version = 2");

    let error = Manifest::from_toml(&input).expect_err("future schema must be rejected");

    assert!(
        matches!(
            error,
            Error::UnsupportedSchema {
                found: 2,
                supported: 1
            }
        ),
        "unexpected error: {error}"
    );
}

const DOCUMENTED_EXAMPLE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.2.3"
publisher = "Acme"
default_scope = "private"
channel = "stable"

[[software.artifacts]]
id = "runtime"
targets = ["windows-x86_64", "macos-aarch64", "linux-x86_64-gnu"]
optional = false
source = { url = "https://example.com/runtime.zip", mirrors = ["https://mirror.example.com/runtime.zip"] }
verify = { sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", size = 12345, minisign = "sig" }
installer = { kind = "archive.zip", strip_components = 1, install_to = "runtime" }
environment = { path = ["runtime/bin"], vars = { DEMO_HOME = "{install_root}/runtime" } }
expose = [{ command = "demo-runtime", path = "runtime/bin/demo" }]
requires_system = ["vcredist-2015"]

[[software.artifacts]]
id = "app"
targets = ["windows-x86_64"]
depends_on = ["runtime"]
source = { url = "https://example.com/DemoApp-1.2.3.msi" }
verify = { sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" }
installer = { kind = "windows.msi", product_code = "{GUID}", args = ["/qn", "/norestart"] }
scope = "machine"

[[software.user_data]]
path = "{appdata}/DemoApp"
on_uninstall = "keep"
"#;

#[test]
fn manifest_parses_documented_example() {
    let manifest = Manifest::from_toml(DOCUMENTED_EXAMPLE).expect("documented example must parse");

    let software = &manifest.software[0];
    assert_eq!(software.channel.as_deref(), Some("stable"));
    assert_eq!(software.user_data.len(), 1);
    assert_eq!(software.user_data[0].path, "{appdata}/DemoApp");
    assert_eq!(software.user_data[0].on_uninstall, OnUninstall::Keep);

    let runtime = &software.artifacts[0];
    assert!(!runtime.optional);
    assert_eq!(runtime.source.mirrors.len(), 1);
    assert_eq!(runtime.verify.size, Some(12345));
    assert_eq!(runtime.verify.minisign.as_deref(), Some("sig"));

    let environment = runtime.environment.as_ref().expect("environment block");
    assert_eq!(environment.path, ["runtime/bin"]);
    assert_eq!(
        environment.vars.get("DEMO_HOME").map(String::as_str),
        Some("{install_root}/runtime")
    );
    assert_eq!(runtime.expose[0].command, "demo-runtime");
    assert_eq!(runtime.expose[0].path, "runtime/bin/demo");
    assert_eq!(runtime.requires_system, ["vcredist-2015"]);
    assert_eq!(
        runtime.targets,
        [
            Target::new(Os::Windows, Arch::X86_64),
            Target::new(Os::Macos, Arch::Aarch64),
            Target::new(Os::Linux, Arch::X86_64).with_abi(Abi::Gnu),
        ]
    );

    match &runtime.installer {
        InstallerSpec::ArchiveZip(spec) => {
            assert_eq!(spec.strip_components, 1);
            assert_eq!(spec.install_to.as_deref(), Some("runtime"));
        }
        other => panic!("unexpected installer: {other:?}"),
    }

    let app = &software.artifacts[1];
    assert_eq!(app.depends_on, ["runtime"]);
    assert_eq!(app.scope, Some(Scope::Machine));
    match &app.installer {
        InstallerSpec::WindowsMsi(spec) => {
            assert_eq!(spec.product_code, "{GUID}");
            assert_eq!(spec.args, ["/qn", "/norestart"]);
        }
        other => panic!("unexpected installer: {other:?}"),
    }
}

#[test]
fn target_aliases_are_canonicalized() {
    let input = MINIMAL.replace("windows-x86_64", "darwin-aarch64");

    let manifest = Manifest::from_toml(&input).expect("darwin alias must parse");

    assert_eq!(
        manifest.software[0].artifacts[0].targets,
        [Target::new(Os::Macos, Arch::Aarch64)]
    );
}
