use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use larder_core::{
    Error, FetchRequest, FetchedArtifact, Fetcher, InstallCtx, InstalledArtifact, Installer,
    Manifest, Session,
};

const HELLO_SHA256: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

const MANIFEST_TEMPLATE: &str = r#"
schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
default_scope = "private"

[[software.artifacts]]
id = "app"
source = { url = "https://example.com/app.zip" }
verify = { sha256 = "__SHA256__", minisign = '''__SIGNATURE__''' }
installer = { kind = "archive.zip" }
"#;

fn manifest(signature: &str, sha256: &str) -> String {
    MANIFEST_TEMPLATE
        .replace("__SHA256__", sha256)
        .replace("__SIGNATURE__", signature)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Signer {
    keypair: minisign::KeyPair,
}

impl Signer {
    fn generate() -> Self {
        Self {
            keypair: minisign::KeyPair::generate_unencrypted_keypair().expect("generate keypair"),
        }
    }

    fn public_key(&self) -> String {
        self.keypair.pk.to_base64()
    }

    fn sign(&self, data: &[u8]) -> String {
        minisign::sign(
            Some(&self.keypair.pk),
            &self.keypair.sk,
            data,
            Some("test trusted comment"),
            Some("test untrusted comment"),
        )
        .expect("sign artifact")
        .to_string()
    }
}

struct BytesFetcher {
    bytes: Vec<u8>,
}

#[async_trait]
impl Fetcher for BytesFetcher {
    async fn fetch(&self, request: FetchRequest<'_>) -> Result<FetchedArtifact, Error> {
        std::fs::create_dir_all(request.destination_dir)?;
        let path = request
            .destination_dir
            .join(format!("{}.bin", request.artifact.id));
        std::fs::write(&path, &self.bytes)?;
        Ok(FetchedArtifact {
            path,
            size: self.bytes.len() as u64,
        })
    }
}

struct CountingInstaller {
    calls: AtomicUsize,
}

impl CountingInstaller {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl Installer for CountingInstaller {
    fn kind(&self) -> &'static str {
        "archive.zip"
    }

    async fn install(&self, ctx: &InstallCtx<'_>) -> Result<InstalledArtifact, Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(InstalledArtifact {
            artifact_id: ctx.artifact.id.clone(),
            files: Vec::new(),
            directories: Vec::new(),
        })
    }
}

async fn install_with(
    bytes: &[u8],
    signature: &str,
    sha256: &str,
    trusted_keys: &[String],
) -> (Result<larder_core::Outcome, Error>, Arc<CountingInstaller>) {
    let manifest = Manifest::from_toml(&manifest(signature, sha256)).expect("manifest");
    let root = tempfile::tempdir().expect("root");
    let work_dir = tempfile::tempdir().expect("work dir");
    let plan = manifest
        .plan("demo-app")
        .expect("software")
        .private_root(root.path());

    let installer = Arc::new(CountingInstaller::new());
    let mut builder = Session::builder()
        .fetcher(Arc::new(BytesFetcher {
            bytes: bytes.to_vec(),
        }))
        .installer(installer.clone())
        .work_dir(work_dir.path());

    for key in trusted_keys {
        builder = builder.trusted_artifact_key(key.clone());
    }

    let session = builder.build().expect("session");
    (session.install(plan).await, installer)
}

#[tokio::test]
async fn signed_artifact_verifies_and_installs() {
    let signer = Signer::generate();
    let signature = signer.sign(b"hello");

    let (result, installer) =
        install_with(b"hello", &signature, HELLO_SHA256, &[signer.public_key()]).await;

    result.expect("signed artifact installs");
    assert_eq!(installer.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn untrusted_artifact_key_is_rejected() {
    let signer = Signer::generate();
    let stranger = Signer::generate();
    let signature = signer.sign(b"hello");

    let (result, installer) =
        install_with(b"hello", &signature, HELLO_SHA256, &[stranger.public_key()]).await;

    let error = result.expect_err("an untrusted key must be rejected");
    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn tampered_artifact_is_rejected_before_install() {
    let signer = Signer::generate();
    let signature = signer.sign(b"hello");
    let tampered = b"tampered";

    let (result, installer) = install_with(
        tampered,
        &signature,
        &sha256_hex(tampered),
        &[signer.public_key()],
    )
    .await;

    let error = result.expect_err("a tampered artifact must be rejected");
    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn signature_without_trusted_keys_is_rejected() {
    let signer = Signer::generate();
    let signature = signer.sign(b"hello");

    let (result, installer) = install_with(b"hello", &signature, HELLO_SHA256, &[]).await;

    let error = result.expect_err("a signature without trusted keys must fail");
    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
    assert_eq!(installer.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn any_of_multiple_artifact_keys_verifies() {
    let signer = Signer::generate();
    let stranger = Signer::generate();
    let signature = signer.sign(b"hello");

    let (result, installer) = install_with(
        b"hello",
        &signature,
        HELLO_SHA256,
        &[stranger.public_key(), signer.public_key()],
    )
    .await;

    result.expect("any trusted key may verify");
    assert_eq!(installer.calls.load(Ordering::SeqCst), 1);
}
