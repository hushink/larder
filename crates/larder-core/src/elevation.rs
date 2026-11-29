use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
#[cfg(feature = "hmac")]
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::hash::{hex_encode, sha256_file};
use crate::receipt::unix_now;
use crate::{Error, Result};

/// One privileged action approved as part of an elevation plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum ElevationAction {
    CreateDir {
        path: PathBuf,
    },
    WriteFile {
        path: PathBuf,
        contents: Vec<u8>,
    },
    RunProgram {
        program: PathBuf,
        args: Vec<String>,
        sha256: String,
    },
}

/// A closed set of privileged actions approved as one unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElevationPlan {
    pub actions: Vec<ElevationAction>,
}

impl ElevationPlan {
    pub fn new(actions: Vec<ElevationAction>) -> Self {
        Self { actions }
    }

    /// SHA-256 over the canonical JSON form of this plan.
    pub fn digest(&self) -> Result<String> {
        let bytes =
            serde_json::to_vec(self).map_err(|error| Error::Elevation(error.to_string()))?;
        Ok(hex_encode(&Sha256::digest(&bytes)))
    }
}

/// A one-shot authorization envelope for an elevation plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElevationEnvelope {
    pub plan: ElevationPlan,
    pub plan_digest: String,
    pub nonce: String,
    pub expires_at_unix: u64,
    pub mac: Option<Vec<u8>>,
}

impl ElevationEnvelope {
    pub fn new(
        plan: ElevationPlan,
        nonce: impl Into<String>,
        expires_at_unix: u64,
    ) -> Result<Self> {
        let plan_digest = plan.digest()?;
        Ok(Self {
            plan,
            plan_digest,
            nonce: nonce.into(),
            expires_at_unix,
            mac: None,
        })
    }

    #[cfg(feature = "hmac")]
    pub fn with_mac(mut self, key: &[u8]) -> Result<Self> {
        self.mac = Some(compute_mac(
            key,
            &self.plan_digest,
            &self.nonce,
            self.expires_at_unix,
        )?);
        Ok(self)
    }
}

/// Executes one approved elevation action inside an already-elevated process.
#[async_trait]
pub trait ElevationActionExecutor: Send + Sync {
    async fn execute(&self, action: &ElevationAction) -> Result<()>;
}

/// The result of executing an elevation envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElevationResult {
    pub executed_actions: usize,
}

/// Verifies an envelope and executes only its declared actions.
pub async fn execute_elevation(
    envelope: &ElevationEnvelope,
    mac_key: Option<&[u8]>,
    executor: &dyn ElevationActionExecutor,
) -> Result<ElevationResult> {
    let actual_digest = envelope.plan.digest()?;
    if actual_digest != envelope.plan_digest {
        return Err(Error::Elevation(
            "elevation plan digest mismatch".to_owned(),
        ));
    }

    if unix_now() > envelope.expires_at_unix {
        return Err(Error::Elevation(
            "elevation envelope has expired".to_owned(),
        ));
    }

    if let Some(expected) = &envelope.mac {
        #[cfg(feature = "hmac")]
        {
            let key = mac_key
                .ok_or_else(|| Error::Elevation("elevation MAC key is required".to_owned()))?;
            verify_mac(key, envelope, expected)?;
        }
        #[cfg(not(feature = "hmac"))]
        {
            let _ = (expected, mac_key);
            return Err(Error::Elevation(
                "elevation envelope is MAC-protected but this build has the `hmac` feature disabled"
                    .to_owned(),
            ));
        }
    }

    for action in &envelope.plan.actions {
        validate_action(action)?;
    }

    for action in &envelope.plan.actions {
        verify_action(action)?;
    }

    for action in &envelope.plan.actions {
        executor.execute(action).await?;
    }

    Ok(ElevationResult {
        executed_actions: envelope.plan.actions.len(),
    })
}

fn validate_action(action: &ElevationAction) -> Result<()> {
    match action {
        ElevationAction::CreateDir { path } | ElevationAction::WriteFile { path, .. } => {
            validate_absolute_path(path)
        }
        ElevationAction::RunProgram { program, .. } => validate_absolute_path(program),
    }
}

fn validate_absolute_path(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        return Err(Error::Elevation(format!(
            "path `{}` is not absolute",
            path.display()
        )));
    }

    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(Error::Elevation(format!(
            "path `{}` contains `..`",
            path.display()
        )));
    }

    Ok(())
}

fn verify_action(action: &ElevationAction) -> Result<()> {
    let ElevationAction::RunProgram {
        program, sha256, ..
    } = action
    else {
        return Ok(());
    };

    let actual = sha256_file(program).map_err(|error| {
        Error::Elevation(format!(
            "cannot read program `{}`: {error}",
            program.display()
        ))
    })?;

    if !actual.eq_ignore_ascii_case(sha256) {
        return Err(Error::Elevation(format!(
            "program `{}` failed verification: expected {sha256}, got {actual}",
            program.display()
        )));
    }

    Ok(())
}

#[cfg(feature = "hmac")]
fn compute_mac(
    key: &[u8],
    plan_digest: &str,
    nonce: &str,
    expires_at_unix: u64,
) -> Result<Vec<u8>> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key).map_err(|error| Error::Elevation(error.to_string()))?;
    mac.update(plan_digest.as_bytes());
    mac.update(b"\0");
    mac.update(nonce.as_bytes());
    mac.update(b"\0");
    mac.update(&expires_at_unix.to_le_bytes());
    Ok(mac.finalize().into_bytes().to_vec())
}

#[cfg(feature = "hmac")]
fn verify_mac(key: &[u8], envelope: &ElevationEnvelope, expected: &[u8]) -> Result<()> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key).map_err(|error| Error::Elevation(error.to_string()))?;
    mac.update(envelope.plan_digest.as_bytes());
    mac.update(b"\0");
    mac.update(envelope.nonce.as_bytes());
    mac.update(b"\0");
    mac.update(&envelope.expires_at_unix.to_le_bytes());
    mac.verify_slice(expected)
        .map_err(|_| Error::Elevation("elevation MAC mismatch".to_owned()))
}
