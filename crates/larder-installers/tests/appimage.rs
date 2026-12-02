use std::path::Path;

use larder_core::{
    Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest, Scope,
};
use larder_installers::AppImageInstaller;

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
source = { url = "https://example.com/Demo.AppImage" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = { kind = "appimage", install_to = "app" }
"#;

async fn install_appimage(source: &Path, install_root: &Path) -> Result<InstalledArtifact, Error> {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: source.to_path_buf(),
        size: 0,
    };

    AppImageInstaller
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

#[tokio::test]
async fn copies_appimage_and_reports_files() {
    let base = tempfile::tempdir().expect("base");
    let source_dir = base.path().join("source");
    std::fs::create_dir_all(&source_dir).expect("source dir");
    let source = source_dir.join("Demo.AppImage");
    std::fs::write(&source, b"binary").expect("write source");

    let install_root = base.path().join("install");
    std::fs::create_dir_all(&install_root).expect("install root");

    let installed = install_appimage(&source, &install_root)
        .await
        .expect("install succeeds");

    let target = install_root.join("app").join("Demo.AppImage");
    assert_eq!(std::fs::read(&target).expect("read target"), b"binary");
    assert!(installed.files.iter().any(|file| file.path == target));
    assert!(installed.directories.contains(&install_root.join("app")));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let mode = std::fs::metadata(&target)
            .expect("target metadata")
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "appimage must be executable");
    }
}
