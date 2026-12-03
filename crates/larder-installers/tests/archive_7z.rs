#![cfg(feature = "sevenz")]

use std::path::Path;

use larder_core::{
    Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest, Scope,
};
use larder_installers::{Archive7zInstaller, ArchiveLimits};
use sevenz_rust2::{ArchiveEntry, ArchiveWriter};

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
source = { url = "https://example.com/app.7z" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = {installer}
"#;

fn manifest(installer: &str) -> Manifest {
    let text = TEMPLATE.replace("{installer}", installer);
    Manifest::from_toml(&text).expect("manifest")
}

fn write_7z(path: &Path, entries: &[(&str, &[u8])]) {
    let mut writer = ArchiveWriter::create(path).expect("create 7z");

    for (name, contents) in entries {
        let mut entry = ArchiveEntry::new();
        entry.name = (*name).to_owned();
        writer
            .push_archive_entry(entry, Some(std::io::Cursor::new(contents.to_vec())))
            .expect("push entry");
    }

    writer.finish().expect("finish 7z");
}

async fn install_7z_with_limits(
    install_root: &Path,
    archive: &Path,
    installer: &str,
    limits: ArchiveLimits,
) -> Result<InstalledArtifact, Error> {
    let manifest = manifest(installer);
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(install_root);
    let software = plan.software();
    let artifact = &software.artifacts[0];
    let fetched = FetchedArtifact {
        path: archive.to_path_buf(),
        size: 0,
    };

    Archive7zInstaller::with_limits(limits)
        .install(&InstallCtx::new(
            software,
            artifact,
            &fetched,
            install_root,
            &install_root.join(".larder-staging"),
            Scope::Private,
        ))
        .await
}

async fn install_7z(install_root: &Path, archive: &Path) -> Result<InstalledArtifact, Error> {
    install_7z_with_limits(
        install_root,
        archive,
        r#"{ kind = "archive.7z", install_to = "app" }"#,
        ArchiveLimits::default(),
    )
    .await
}

fn install_root_fixture(base: &Path) -> std::path::PathBuf {
    let install_root = base.join("install");
    std::fs::create_dir_all(&install_root).expect("install root");
    install_root
}

#[tokio::test]
async fn extracts_7z_and_reports_files() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let archive = base.path().join("app.7z");

    write_7z(
        &archive,
        &[("hello.txt", b"hello"), ("sub/abc.txt", b"abc")],
    );

    let installed = install_7z(&install_root, &archive)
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
async fn strips_components() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let archive = base.path().join("app.7z");

    write_7z(
        &archive,
        &[("pkg/hello.txt", b"hello"), ("pkg/sub/abc.txt", b"abc")],
    );

    install_7z_with_limits(
        &install_root,
        &archive,
        r#"{ kind = "archive.7z", strip_components = 1, install_to = "app" }"#,
        ArchiveLimits::default(),
    )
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
    assert!(!install_root.join("app/pkg").exists());
}

#[tokio::test]
async fn rejects_7z_slip_paths() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let archive = base.path().join("evil.7z");

    write_7z(&archive, &[("../escape.txt", b"evil")]);

    let error = install_7z(&install_root, &archive)
        .await
        .expect_err("7z slip must be rejected");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!base.path().join("escape.txt").exists());
    assert!(!install_root.join("escape.txt").exists());
    assert!(!install_root.join("app/escape.txt").exists());
}

#[tokio::test]
async fn rejects_absolute_and_backslash_paths() {
    for name in ["/absolute.txt", "C:/drive.txt", "sub\\escape.txt"] {
        let base = tempfile::tempdir().expect("base");
        let install_root = install_root_fixture(base.path());
        let archive = base.path().join("evil.7z");

        write_7z(&archive, &[(name, b"evil")]);

        let error = install_7z(&install_root, &archive)
            .await
            .expect_err("unsafe paths must be rejected");

        assert!(
            matches!(error, Error::Archive(_)),
            "`{name}`: unexpected error: {error}"
        );
        assert!(!base.path().join("absolute.txt").exists());
        assert!(!base.path().join("drive.txt").exists());
    }
}

#[tokio::test]
async fn zero_length_files_are_installed() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let archive = base.path().join("empty.7z");

    let mut writer = ArchiveWriter::create(&archive).expect("create 7z");
    let mut entry = ArchiveEntry::new();
    entry.name = "empty.txt".to_owned();
    writer
        .push_archive_entry(entry, Some(std::io::Cursor::new(Vec::<u8>::new())))
        .expect("push entry");
    writer.finish().expect("finish 7z");

    let installed = install_7z(&install_root, &archive)
        .await
        .expect("empty entries must install");

    let empty = install_root.join("app/empty.txt");
    assert_eq!(
        std::fs::metadata(&empty).expect("empty file").len(),
        0,
        "an empty 7z entry must become an empty regular file"
    );
    assert!(installed.files.iter().any(|file| file.path == empty));
}

#[tokio::test]
async fn rejects_anti_items() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let archive = base.path().join("anti.7z");

    let mut writer = ArchiveWriter::create(&archive).expect("create 7z");
    let mut entry = ArchiveEntry::new();
    entry.name = "deleted.txt".to_owned();
    entry.is_anti_item = true;
    writer
        .push_archive_entry::<std::io::Empty>(entry, None)
        .expect("push entry");
    writer.finish().expect("finish 7z");

    let error = install_7z(&install_root, &archive)
        .await
        .expect_err("anti-items must be rejected");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!install_root.join("app/deleted.txt").exists());
}

#[tokio::test]
async fn rejects_too_many_entries() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let archive = base.path().join("many.7z");

    write_7z(&archive, &[("a.txt", b"a"), ("b.txt", b"b")]);

    let limits = ArchiveLimits::default().with_max_entries(1);

    let error = install_7z_with_limits(
        &install_root,
        &archive,
        r#"{ kind = "archive.7z", install_to = "app" }"#,
        limits,
    )
    .await
    .expect_err("entry limit must reject");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!install_root.join("app/a.txt").exists());
}

#[tokio::test]
async fn rejects_oversized_file_and_total_size() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let archive = base.path().join("large.7z");

    write_7z(
        &archive,
        &[("one.bin", b"123456789"), ("two.bin", b"123456789")],
    );

    let error = install_7z_with_limits(
        &install_root,
        &archive,
        r#"{ kind = "archive.7z", install_to = "app" }"#,
        ArchiveLimits::default().with_max_file_size(8),
    )
    .await
    .expect_err("file size limit must reject");
    assert!(matches!(error, Error::Archive(_)));

    let error = install_7z_with_limits(
        &install_root,
        &archive,
        r#"{ kind = "archive.7z", install_to = "app" }"#,
        ArchiveLimits::default().with_max_total_size(17),
    )
    .await
    .expect_err("total size limit must reject");
    assert!(matches!(error, Error::Archive(_)));

    assert!(!install_root.join("app/one.bin").exists());
    assert!(!install_root.join("app/two.bin").exists());
}

#[tokio::test]
async fn rejects_excessive_compression_ratio() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let archive = base.path().join("bomb.7z");

    write_7z(&archive, &[("zeros.bin", &vec![0_u8; 1_000_000])]);

    let limits = ArchiveLimits::default()
        .with_compression_ratio(10)
        .with_compression_ratio_min_size(0);

    let error = install_7z_with_limits(
        &install_root,
        &archive,
        r#"{ kind = "archive.7z", install_to = "app" }"#,
        limits,
    )
    .await
    .expect_err("a highly compressed archive must be rejected");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!install_root.join("app/zeros.bin").exists());
}
