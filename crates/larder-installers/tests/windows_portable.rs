use std::path::Path;

use larder_core::{
    Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest, Scope,
};
use larder_installers::WindowsPortableInstaller;

const TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.exe" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = { kind = "windows.portable", file_name = "demo.exe" __EXTRA__ }
"#;

async fn install_portable(
    installer: &WindowsPortableInstaller,
    fetched_path: &Path,
    install_root: &Path,
    extra: &str,
) -> Result<InstalledArtifact, Error> {
    let manifest = Manifest::from_toml(&TEMPLATE.replace("__EXTRA__", extra)).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: fetched_path.to_path_buf(),
        size: 0,
    };

    installer
        .install(&InstallCtx {
            software,
            artifact,
            fetched: &fetched,
            install_root,
            staging_root: &install_root.join(".larder-staging"),
            scope: Scope::Private,
        })
        .await
}

fn fetched_file(base: &Path) -> std::path::PathBuf {
    let path = base.join("staged.bin");
    std::fs::write(&path, b"portable-binary").expect("staged file");
    path
}

#[tokio::test]
async fn copies_file_into_the_install_root() {
    let root = tempfile::tempdir().expect("root");
    let install_root = root.path().join("install");
    let fetched = fetched_file(root.path());

    let installed = install_portable(&WindowsPortableInstaller, &fetched, &install_root, "")
        .await
        .expect("install succeeds");

    let destination = install_root.join("demo.exe");
    assert_eq!(
        std::fs::read(&destination).expect("portable file"),
        b"portable-binary"
    );
    assert_eq!(installed.files.len(), 1);
    assert_eq!(installed.files[0].path, destination);
    assert!(installed.directories.is_empty());
}

#[tokio::test]
async fn copies_file_into_install_to_and_tracks_the_directory() {
    let root = tempfile::tempdir().expect("root");
    let install_root = root.path().join("install");
    let fetched = fetched_file(root.path());

    let installed = install_portable(
        &WindowsPortableInstaller,
        &fetched,
        &install_root,
        r#", install_to = "bin""#,
    )
    .await
    .expect("install succeeds");

    let directory = install_root.join("bin");
    let destination = directory.join("demo.exe");
    assert_eq!(
        std::fs::read(&destination).expect("portable file"),
        b"portable-binary"
    );
    assert_eq!(installed.files[0].path, destination);
    assert_eq!(installed.directories, [directory]);
}

#[tokio::test]
async fn refuses_an_escaping_install_to() {
    let root = tempfile::tempdir().expect("root");
    let install_root = root.path().join("install");
    let fetched = fetched_file(root.path());

    let error = install_portable(
        &WindowsPortableInstaller,
        &fetched,
        &install_root,
        r#", install_to = "../escape""#,
    )
    .await
    .expect_err("escaping install_to must be rejected");

    assert!(
        matches!(error, Error::UnsafeInstallPath { .. }),
        "unexpected error: {error}"
    );
    assert!(!root.path().join("escape").exists());
}
