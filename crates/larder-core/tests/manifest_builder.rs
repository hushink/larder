use std::str::FromStr;

use larder_core::{
    ArchiveZipSpec, ArtifactBuilder, Error, ExeTemplate, InstallerSpec, Manifest, ManifestBuilder,
    OnUninstall, Scope, SoftwareBuilder, Target,
};

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

fn artifact() -> ArtifactBuilder {
    ArtifactBuilder::new("app")
        .source_url("https://example.com/app.zip")
        .sha256(HELLO_SHA256)
        .installer(InstallerSpec::ArchiveZip(ArchiveZipSpec {
            strip_components: 1,
            install_to: Some("app".to_owned()),
        }))
}

#[test]
fn builder_builds_an_equivalent_manifest() {
    let target = Target::from_str("linux-x86_64-gnu").expect("target");
    let manifest = Manifest::builder()
        .software(
            SoftwareBuilder::new()
                .id("demo-app")
                .name("Demo App")
                .version("1.2.3")
                .publisher("Acme")
                .default_scope(Scope::User)
                .channel("stable")
                .artifact(
                    artifact()
                        .targets([target])
                        .depends_on(["runtime"])
                        .expose("demo", "app/bin/demo"),
                )
                .artifact(
                    ArtifactBuilder::new("runtime")
                        .source_url("https://example.com/runtime.zip")
                        .sha256(HELLO_SHA256)
                        .installer(InstallerSpec::ArchiveZip(ArchiveZipSpec {
                            strip_components: 0,
                            install_to: None,
                        })),
                )
                .user_data("{appdata}/Demo", OnUninstall::Keep),
        )
        .build()
        .expect("manifest builds");

    assert_eq!(manifest.schema_version, 1);
    let software = &manifest.software[0];
    assert_eq!(software.id, "demo-app");
    assert_eq!(software.name, "Demo App");
    assert_eq!(software.version.to_string(), "1.2.3");
    assert_eq!(software.publisher.as_deref(), Some("Acme"));
    assert_eq!(software.default_scope, Scope::User);
    assert_eq!(software.channel.as_deref(), Some("stable"));
    assert_eq!(software.artifacts.len(), 2);
    assert_eq!(software.artifacts[0].id, "app");
    assert_eq!(software.artifacts[0].targets, [target]);
    assert_eq!(software.artifacts[0].depends_on, ["runtime"]);
    assert_eq!(software.artifacts[0].expose[0].command, "demo");
    assert_eq!(software.artifacts[0].installer.kind(), "archive.zip");
    assert_eq!(software.user_data[0].on_uninstall, OnUninstall::Keep);

    let plan = manifest.plan("demo-app").expect("software");
    assert_eq!(plan.scope(), Scope::User);
}

#[test]
fn builder_has_installer_presets() {
    let manifest = Manifest::builder()
        .software(
            SoftwareBuilder::new()
                .id("demo-app")
                .name("Demo")
                .version("1.0.0")
                .artifact(
                    ArtifactBuilder::new("zip")
                        .source_url("https://example.com/a.zip")
                        .sha256(HELLO_SHA256)
                        .archive_zip(),
                )
                .artifact(
                    ArtifactBuilder::new("msi")
                        .source_url("https://example.com/a.msi")
                        .sha256(HELLO_SHA256)
                        .windows_msi("{GUID}"),
                )
                .artifact(
                    ArtifactBuilder::new("exe")
                        .source_url("https://example.com/a.exe")
                        .sha256(HELLO_SHA256)
                        .windows_exe(ExeTemplate::Inno),
                )
                .artifact(
                    ArtifactBuilder::new("portable")
                        .source_url("https://example.com/a.exe")
                        .sha256(HELLO_SHA256)
                        .windows_portable("Demo.exe"),
                )
                .artifact(
                    ArtifactBuilder::new("deb")
                        .source_url("https://example.com/a.deb")
                        .sha256(HELLO_SHA256)
                        .linux_deb(Some("demo-app")),
                )
                .artifact(
                    ArtifactBuilder::new("rpm")
                        .source_url("https://example.com/a.rpm")
                        .sha256(HELLO_SHA256)
                        .linux_rpm("demo-app"),
                )
                .artifact(
                    ArtifactBuilder::new("custom")
                        .source_url("https://example.com/a.bin")
                        .sha256(HELLO_SHA256)
                        .custom("my-installer"),
                ),
        )
        .build()
        .expect("manifest builds");

    let artifacts = &manifest.software[0].artifacts;
    assert_eq!(artifacts[0].installer.kind(), "archive.zip");
    assert_eq!(artifacts[1].installer.kind(), "windows.msi");
    match &artifacts[1].installer {
        InstallerSpec::WindowsMsi(spec) => assert_eq!(spec.product_code, "{GUID}"),
        other => panic!("unexpected installer: {other:?}"),
    }
    match &artifacts[2].installer {
        InstallerSpec::WindowsExe(spec) => assert_eq!(spec.template, ExeTemplate::Inno),
        other => panic!("unexpected installer: {other:?}"),
    }
    match &artifacts[3].installer {
        InstallerSpec::WindowsPortable(spec) => assert_eq!(spec.file_name, "Demo.exe"),
        other => panic!("unexpected installer: {other:?}"),
    }
    match &artifacts[4].installer {
        InstallerSpec::LinuxDeb(spec) => assert_eq!(spec.package.as_deref(), Some("demo-app")),
        other => panic!("unexpected installer: {other:?}"),
    }
    match &artifacts[5].installer {
        InstallerSpec::LinuxRpm(spec) => assert_eq!(spec.package.as_deref(), Some("demo-app")),
        other => panic!("unexpected installer: {other:?}"),
    }
    match &artifacts[6].installer {
        InstallerSpec::Custom(spec) => assert_eq!(spec.name, "my-installer"),
        other => panic!("unexpected installer: {other:?}"),
    }
}

#[test]
fn builder_has_user_data_helpers() {
    let manifest = Manifest::builder()
        .software(
            SoftwareBuilder::new()
                .id("demo-app")
                .name("Demo")
                .version("1.0.0")
                .user_data_keep("{appdata}/Keep")
                .user_data_ask("{appdata}/Ask")
                .user_data_delete("{appdata}/Delete"),
        )
        .build()
        .expect("manifest builds");

    let rules: Vec<OnUninstall> = manifest.software[0]
        .user_data
        .iter()
        .map(|entry| entry.on_uninstall)
        .collect();
    assert_eq!(
        rules,
        [OnUninstall::Keep, OnUninstall::Ask, OnUninstall::Delete]
    );
}

#[test]
fn builder_requires_software_identity() {
    let error = Manifest::builder()
        .software(SoftwareBuilder::new().id("demo-app").version("1.0.0"))
        .build()
        .expect_err("name is required");
    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");

    let error = Manifest::builder()
        .software(SoftwareBuilder::new().id("demo-app").name("Demo"))
        .build()
        .expect_err("version is required");
    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}

#[test]
fn builder_rejects_an_unsupported_schema_version() {
    let error = ManifestBuilder::new()
        .schema_version(2)
        .build()
        .expect_err("schema_version 2 is unsupported");

    assert!(
        matches!(error, Error::UnsupportedSchema { found: 2, .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn builder_requires_an_installer_and_a_valid_sha256() {
    let error = Manifest::builder()
        .software(
            SoftwareBuilder::new()
                .id("demo-app")
                .name("Demo")
                .version("1.0.0")
                .artifact(
                    ArtifactBuilder::new("app")
                        .source_url("https://example.com/app.zip")
                        .sha256(HELLO_SHA256),
                ),
        )
        .build()
        .expect_err("installer is required");
    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");

    let error = Manifest::builder()
        .software(
            SoftwareBuilder::new()
                .id("demo-app")
                .name("Demo")
                .version("1.0.0")
                .artifact(
                    ArtifactBuilder::new("app")
                        .source_url("https://example.com/app.zip")
                        .sha256("not-a-hash")
                        .installer(InstallerSpec::ArchiveZip(ArchiveZipSpec {
                            strip_components: 0,
                            install_to: None,
                        })),
                ),
        )
        .build()
        .expect_err("invalid sha256 must be rejected");
    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}

#[test]
fn builder_rejects_an_invalid_source_url() {
    let error = Manifest::builder()
        .software(
            SoftwareBuilder::new()
                .id("demo-app")
                .name("Demo")
                .version("1.0.0")
                .artifact(artifact().source_url("not a url")),
        )
        .build()
        .expect_err("invalid URL must be rejected");

    assert!(matches!(error, Error::Plan(_)), "unexpected error: {error}");
}
