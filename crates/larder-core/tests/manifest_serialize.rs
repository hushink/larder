use larder_core::Manifest;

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
fn manifest_round_trips_through_toml() {
    let manifest = Manifest::from_toml(DOCUMENTED_EXAMPLE).expect("parse");

    let encoded = toml::to_string(&manifest).expect("serialize");
    let reparsed = Manifest::from_toml(&encoded).expect("reparse");

    assert_eq!(manifest, reparsed);
}
