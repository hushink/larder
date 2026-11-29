use larder_core::{Error, Manifest};

const MANIFEST: &str = r#"schema_version = 1

[[software]]
id = "demo-app"
name = "Demo App"
version = "1.0.0"
publisher = "Acme"
default_scope = "private"
"#;

struct Signer {
    keypair: minisign::KeyPair,
}

impl Signer {
    fn generate() -> Self {
        Self {
            keypair: minisign::KeyPair::generate_unencrypted_keypair().expect("generate keypair"),
        }
    }

    fn public_key_base64(&self) -> String {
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
        .expect("sign manifest")
        .to_string()
    }
}

#[test]
fn signed_manifest_verifies_then_parses() {
    let signer = Signer::generate();
    let signature = signer.sign(MANIFEST.as_bytes());

    let manifest = Manifest::from_signed_toml(
        MANIFEST.as_bytes(),
        &signature,
        &[signer.public_key_base64().as_str()],
    )
    .expect("signed manifest verifies");

    assert_eq!(manifest.software[0].id, "demo-app");
}

#[test]
fn tampered_bytes_fail_even_when_they_still_parse() {
    let signer = Signer::generate();
    let signature = signer.sign(MANIFEST.as_bytes());

    let tampered = MANIFEST.replace("1.0.0", "1.0.1");
    assert!(
        Manifest::from_toml(&tampered).is_ok(),
        "tampered bytes must still be valid TOML for this test to mean anything"
    );

    let error = Manifest::from_signed_toml(
        tampered.as_bytes(),
        &signature,
        &[signer.public_key_base64().as_str()],
    )
    .expect_err("tampered manifest must not verify");

    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn signature_from_untrusted_key_is_rejected() {
    let signer = Signer::generate();
    let stranger = Signer::generate();
    let signature = signer.sign(MANIFEST.as_bytes());

    let error = Manifest::from_signed_toml(
        MANIFEST.as_bytes(),
        &signature,
        &[stranger.public_key_base64().as_str()],
    )
    .expect_err("signature from an untrusted key must not verify");

    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn any_of_multiple_trusted_keys_verifies() {
    let signer = Signer::generate();
    let rotated = Signer::generate();
    let signature = signer.sign(MANIFEST.as_bytes());

    let trusted = [rotated.public_key_base64(), signer.public_key_base64()];
    let trusted: Vec<&str> = trusted.iter().map(String::as_str).collect();

    let manifest = Manifest::from_signed_toml(MANIFEST.as_bytes(), &signature, &trusted)
        .expect("any trusted key may verify");

    assert_eq!(manifest.schema_version, 1);
}

#[test]
fn empty_trusted_keys_are_rejected() {
    let signer = Signer::generate();
    let signature = signer.sign(MANIFEST.as_bytes());

    let error = Manifest::from_signed_toml(MANIFEST.as_bytes(), &signature, &[])
        .expect_err("a signature without trusted keys cannot be verified");

    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn verification_happens_before_parsing() {
    let signer = Signer::generate();
    let trusted = [signer.public_key_base64()];
    let trusted: Vec<&str> = trusted.iter().map(String::as_str).collect();

    let garbage = b"this is not a toml manifest";
    let signature_over_garbage = signer.sign(garbage);
    let error = Manifest::from_signed_toml(garbage, &signature_over_garbage, &trusted)
        .expect_err("non-TOML bytes must not parse");
    assert!(
        matches!(error, Error::Manifest(_)),
        "a valid signature must be checked before parsing: {error}"
    );

    let signature_over_manifest = signer.sign(MANIFEST.as_bytes());
    let error = Manifest::from_signed_toml(garbage, &signature_over_manifest, &trusted)
        .expect_err("mismatched signature must fail");
    assert!(
        matches!(error, Error::Signature { .. }),
        "an invalid signature must fail before parsing: {error}"
    );
}

#[test]
fn malformed_trusted_key_is_rejected() {
    let signer = Signer::generate();
    let signature = signer.sign(MANIFEST.as_bytes());

    let error = Manifest::from_signed_toml(MANIFEST.as_bytes(), &signature, &["not base64!"])
        .expect_err("a malformed trusted key must be rejected");

    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn malformed_signature_is_rejected() {
    let signer = Signer::generate();

    let error = Manifest::from_signed_toml(
        MANIFEST.as_bytes(),
        "this is not a minisign signature",
        &[signer.public_key_base64().as_str()],
    )
    .expect_err("a malformed signature must be rejected");

    assert!(
        matches!(error, Error::Signature { .. }),
        "unexpected error: {error}"
    );
}

#[test]
fn invalid_utf8_is_rejected_after_verification() {
    let signer = Signer::generate();
    let bytes: &[u8] = b"schema_version = 1\n\xFF";
    let signature = signer.sign(bytes);

    let error =
        Manifest::from_signed_toml(bytes, &signature, &[signer.public_key_base64().as_str()])
            .expect_err("invalid UTF-8 must not parse");

    assert!(
        matches!(error, Error::ManifestEncoding),
        "unexpected error: {error}"
    );
}
