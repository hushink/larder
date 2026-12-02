use std::io::Write;
use std::path::Path;

use larder_core::{
    Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest, Scope,
};
use larder_installers::{ArchiveLimits, ArchiveZipInstaller};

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
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = { kind = "archive.zip", install_to = "app" }
"#;

fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = std::fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();

    for (name, contents) in entries {
        writer.start_file(*name, options).expect("start file");
        writer.write_all(contents).expect("write file");
    }

    writer.finish().expect("finish zip");
}

async fn install_zip(install_root: &Path, zip_path: &Path) -> Result<InstalledArtifact, Error> {
    install_zip_with_limits(install_root, zip_path, ArchiveLimits::default()).await
}

async fn install_zip_with_limits(
    install_root: &Path,
    zip_path: &Path,
    limits: ArchiveLimits,
) -> Result<InstalledArtifact, Error> {
    let manifest = Manifest::from_toml(TEMPLATE).expect("manifest");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: zip_path.to_path_buf(),
        size: 0,
    };

    ArchiveZipInstaller::with_limits(limits)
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

fn install_root_fixture(base: &Path) -> std::path::PathBuf {
    let install_root = base.join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    install_root
}

#[tokio::test]
async fn rejects_entries_that_expand_past_the_compression_ratio_limit() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let zip_path = base.path().join("bomb.zip");

    let file = std::fs::File::create(&zip_path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer.start_file("zeros.bin", options).expect("start file");
    writer
        .write_all(&vec![0_u8; 1_000_000])
        .expect("write zeros");
    writer.finish().expect("finish zip");

    let limits = ArchiveLimits {
        max_compression_ratio: 10,
        compression_ratio_min_size: 0,
        ..ArchiveLimits::default()
    };

    let error = install_zip_with_limits(&install_root, &zip_path, limits)
        .await
        .expect_err("a highly compressed archive must be rejected");

    assert!(
        matches!(error, Error::Archive(_)),
        "expected Error::Archive, got {error:?}"
    );
}

#[tokio::test]
async fn extracts_zip_and_reports_files() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let zip_path = base.path().join("app.zip");

    write_zip(
        &zip_path,
        &[("hello.txt", b"hello"), ("sub/abc.txt", b"abc")],
    );

    let installed = install_zip(&install_root, &zip_path)
        .await
        .expect("install succeeds");

    assert_eq!(
        std::fs::read(install_root.join("app/hello.txt")).expect("hello bytes"),
        b"hello"
    );
    assert_eq!(
        std::fs::read(install_root.join("app/sub/abc.txt")).expect("abc bytes"),
        b"abc"
    );
    assert!(
        installed
            .files
            .iter()
            .any(|file| file.path == install_root.join("app/hello.txt"))
    );
    assert!(
        installed
            .files
            .iter()
            .any(|file| file.path == install_root.join("app/sub/abc.txt"))
    );
    assert!(installed.directories.contains(&install_root.join("app")));
    assert!(
        installed
            .directories
            .contains(&install_root.join("app/sub"))
    );
}

#[tokio::test]
async fn rejects_zip_slip_paths() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let zip_path = base.path().join("evil.zip");

    write_zip(&zip_path, &[("../escape.txt", b"evil")]);

    let error = install_zip(&install_root, &zip_path)
        .await
        .expect_err("zip slip must be rejected");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!base.path().join("escape.txt").exists());
    assert!(!install_root.join("escape.txt").exists());
}

#[tokio::test]
async fn rejects_too_many_entries() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let zip_path = base.path().join("many.zip");

    write_zip(&zip_path, &[("a.txt", b"a"), ("b.txt", b"b")]);

    let limits = ArchiveLimits {
        max_entries: 1,
        ..ArchiveLimits::default()
    };

    let error = install_zip_with_limits(&install_root, &zip_path, limits)
        .await
        .expect_err("entry limit must reject");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!install_root.join("app/a.txt").exists());
}

#[tokio::test]
async fn rejects_oversized_file() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let zip_path = base.path().join("large.zip");

    write_zip(&zip_path, &[("large.bin", b"0123456789")]);

    let limits = ArchiveLimits {
        max_file_size: 9,
        ..ArchiveLimits::default()
    };

    let error = install_zip_with_limits(&install_root, &zip_path, limits)
        .await
        .expect_err("file size limit must reject");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!install_root.join("app/large.bin").exists());
}

#[tokio::test]
async fn rejects_excessive_total_size() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let zip_path = base.path().join("total.zip");

    write_zip(
        &zip_path,
        &[("one.bin", b"123456789"), ("two.bin", b"123456789")],
    );

    let limits = ArchiveLimits {
        max_total_size: 17,
        ..ArchiveLimits::default()
    };

    let error = install_zip_with_limits(&install_root, &zip_path, limits)
        .await
        .expect_err("total size limit must reject");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!install_root.join("app/one.bin").exists());
    assert!(!install_root.join("app/two.bin").exists());
}

#[cfg(unix)]
fn write_zip_with_symlink(path: &Path, link_name: &str, target: &str) {
    let file = std::fs::File::create(path).expect("create zip");
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();

    writer.start_file("hello.txt", options).expect("start file");
    writer.write_all(b"hello").expect("write file");
    writer
        .add_symlink(link_name, target, options)
        .expect("add symlink");
    writer.finish().expect("finish zip");
}

#[cfg(unix)]
#[tokio::test]
async fn allows_relative_symlink_within_root() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let zip_path = base.path().join("links.zip");

    write_zip_with_symlink(&zip_path, "link.txt", "hello.txt");

    let installed = install_zip(&install_root, &zip_path)
        .await
        .expect("install succeeds");

    let link = install_root.join("app/link.txt");
    assert_eq!(
        std::fs::read_link(&link).expect("read link"),
        Path::new("hello.txt")
    );
    assert!(installed.files.iter().any(|file| file.path == link));
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_escaping_symlink() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let zip_path = base.path().join("evil-link.zip");

    write_zip_with_symlink(&zip_path, "link.txt", "../../outside.txt");

    let error = install_zip(&install_root, &zip_path)
        .await
        .expect_err("escaping symlink must be rejected");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!install_root.join("app/link.txt").exists());
}
