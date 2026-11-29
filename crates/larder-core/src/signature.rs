use std::io::Read;
use std::path::Path;

use minisign_verify::{PublicKey, Signature};

use crate::{Error, Result};

pub(crate) fn verify_minisign(data: &[u8], signature: &str, trusted_keys: &[&str]) -> Result<()> {
    let keys = parse_keys(trusted_keys)?;
    let signature = decode_signature(signature)?;

    for key in &keys {
        if key.verify(data, &signature, false).is_ok() {
            return Ok(());
        }
    }

    Err(no_match())
}

pub(crate) fn verify_minisign_file(
    path: &Path,
    signature: &str,
    trusted_keys: &[&str],
) -> Result<()> {
    let keys = parse_keys(trusted_keys)?;
    let signature = decode_signature(signature)?;

    let mut verifiers = Vec::with_capacity(keys.len());
    for key in &keys {
        // Keys that do not match the signature's key id cannot verify it;
        // rotation relies on trying the remaining trusted keys.
        if let Ok(verifier) = key.verify_stream(&signature) {
            verifiers.push(verifier);
        }
    }

    if verifiers.is_empty() {
        return Err(no_match());
    }

    let mut file = std::fs::File::open(path)?;
    let mut buffer = [0_u8; 64 * 1024];

    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        for verifier in &mut verifiers {
            verifier.update(&buffer[..read]);
        }
    }

    for verifier in &mut verifiers {
        if verifier.finalize().is_ok() {
            return Ok(());
        }
    }

    Err(no_match())
}

fn parse_keys(trusted_keys: &[&str]) -> Result<Vec<PublicKey>> {
    if trusted_keys.is_empty() {
        return Err(Error::Signature {
            reason: "no trusted keys were provided".to_owned(),
        });
    }

    trusted_keys
        .iter()
        .map(|key| {
            PublicKey::from_base64(key).map_err(|error| Error::Signature {
                reason: format!("invalid trusted key: {error}"),
            })
        })
        .collect()
}

fn decode_signature(signature: &str) -> Result<Signature> {
    Signature::decode(signature).map_err(|error| Error::Signature {
        reason: format!("invalid signature: {error}"),
    })
}

fn no_match() -> Error {
    Error::Signature {
        reason: "signature does not match any trusted key".to_owned(),
    }
}
