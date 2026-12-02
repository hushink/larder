use std::io::Write;
use std::path::Path;

use larder_core::{
    Error, FetchedArtifact, InstallCtx, InstalledArtifact, Installer, Manifest, Scope,
};
use larder_installers::{ArchiveLimits, ArchiveTarGzInstaller};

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
source = { url = "https://example.com/app.tar.gz" }
verify = { sha256 = "0000000000000000000000000000000000000000000000000000000000000000" }
installer = { kind = "archive.tar.gz", install_to = "app" }
"#;

fn write_tar_gz(path: &Path, entries: &[(&str, &[u8])]) {
    let file = std::fs::File::create(path).expect("create tar.gz");
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);

    for (name, contents) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, name, *contents)
            .expect("append tar entry");
    }

    let encoder = builder.into_inner().expect("finish tar");
    encoder.finish().expect("finish gzip");
}

fn write_raw_tar_gz(path: &Path, name: &str, contents: &[u8]) {
    let mut header = [0_u8; 512];
    header[..name.len()].copy_from_slice(name.as_bytes());
    header[100..108].copy_from_slice(b"0000644\0");
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");
    header[124..136].copy_from_slice(format!("{:011o}\0", contents.len()).as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    header[148..156].copy_from_slice(b"        ");
    header[156] = b'0';
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");

    let checksum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
    header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());

    let mut archive = Vec::new();
    archive.extend_from_slice(&header);
    archive.extend_from_slice(contents);
    archive.extend(std::iter::repeat_n(
        0_u8,
        (512 - contents.len() % 512) % 512,
    ));
    archive.extend(std::iter::repeat_n(0_u8, 1024));

    let file = std::fs::File::create(path).expect("create raw tar.gz");
    let mut encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    encoder.write_all(&archive).expect("write raw tar");
    encoder.finish().expect("finish gzip");
}

async fn install_tar(
    install_root: &Path,
    tar_path: &Path,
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
        path: tar_path.to_path_buf(),
        size: 0,
    };

    ArchiveTarGzInstaller::with_limits(limits)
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
async fn extracts_tar_gz_and_reports_files() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let tar_path = base.path().join("app.tar.gz");

    write_tar_gz(
        &tar_path,
        &[("hello.txt", b"hello"), ("sub/abc.txt", b"abc")],
    );

    let installed = install_tar(&install_root, &tar_path, ArchiveLimits::default())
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
    assert!(installed.directories.contains(&install_root.join("app")));
    assert!(
        installed
            .directories
            .contains(&install_root.join("app/sub"))
    );
}

#[tokio::test]
async fn rejects_tar_slip_paths() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let tar_path = base.path().join("evil.tar.gz");

    write_raw_tar_gz(&tar_path, "../escape.txt", b"evil");

    let error = install_tar(&install_root, &tar_path, ArchiveLimits::default())
        .await
        .expect_err("tar slip must be rejected");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!base.path().join("escape.txt").exists());
    assert!(!install_root.join("escape.txt").exists());
}

#[tokio::test]
async fn rejects_oversized_tar_entry() {
    let base = tempfile::tempdir().expect("base");
    let install_root = install_root_fixture(base.path());
    let tar_path = base.path().join("large.tar.gz");

    write_tar_gz(&tar_path, &[("large.bin", b"0123456789")]);

    let limits = ArchiveLimits {
        max_file_size: 9,
        ..ArchiveLimits::default()
    };

    let error = install_tar(&install_root, &tar_path, limits)
        .await
        .expect_err("file size limit must reject");

    assert!(
        matches!(error, Error::Archive(_)),
        "unexpected error: {error}"
    );
    assert!(!install_root.join("app/large.bin").exists());
}
