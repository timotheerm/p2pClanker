//! The curated, signed model registry.
//!
//! The registry is a JSON document hosted in the project's GitHub repo
//! (`registry/registry.signed.json`). It is signed with the publisher's Ed25519 key; the
//! public key is compiled into the app ([`PUBLISHER_KEY`]). The app fetches it at launch,
//! verifies the signature, caches it in `config/registry-cache.json`, and falls back to the
//! cache and then to the copy bundled at build time when offline.

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use iroh::{PublicKey, SecretKey, Signature};
use serde::{Deserialize, Serialize};

use crate::paths::{read_json, write_json, ClankerPaths};

/// Public key of the registry publisher (hex). Its secret key is never committed; see
/// `AGENTS.md` for how the registry is re-signed.
pub const PUBLISHER_KEY: &str = include_str!("../../../registry/publisher.pub");

/// The copy bundled into the binary for offline first runs.
pub const BUNDLED: &str = include_str!("../../../registry/registry.signed.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelRole {
    Coordinator,
    Worker,
    Coder,
    Summariser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Variant {
    Standard,
    Abliterated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSource {
    /// Direct download URL (Hugging Face `resolve/main/...`).
    pub url: String,
    /// Lowercase hex SHA-256 of the file.
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    pub family: String,
    pub version: String,
    pub variant: Variant,
    pub quant: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub min_vram_gb: f64,
    pub min_ram_gb: f64,
    pub context_len: u32,
    /// 0 to 100, from public benchmarks.
    pub quality_score: f64,
    pub roles: Vec<ModelRole>,
    pub source: ModelSource,
}

impl ModelEntry {
    pub fn size_gb(&self) -> f64 {
        self.size_bytes as f64 / 1024f64.powi(3)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Registry {
    /// Monotonic; a fetched registry older than the cache is ignored.
    pub version: u64,
    pub generated_at: DateTime<Utc>,
    pub models: Vec<ModelEntry>,
}

impl Registry {
    pub fn get(&self, id: &str) -> Option<&ModelEntry> {
        self.models.iter().find(|m| m.id == id)
    }
}

/// Wire/disk form: the exact registry JSON string plus a signature over its bytes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignedRegistry {
    pub payload: String,
    /// Hex public key of the signer.
    pub signer: String,
    /// Hex Ed25519 signature over `payload`.
    pub signature: String,
}

impl SignedRegistry {
    pub fn sign(registry: &Registry, key: &SecretKey) -> Result<Self> {
        let payload = serde_json::to_string_pretty(registry)?;
        let sig = key.sign(payload.as_bytes());
        Ok(Self {
            payload,
            signer: hex::encode(key.public().as_bytes()),
            signature: hex::encode(sig.to_bytes()),
        })
    }

    /// Verify against `trusted` (hex public key) and parse.
    pub fn verify(&self, trusted: &str) -> Result<Registry> {
        let trusted = trusted.trim();
        if !self.signer.eq_ignore_ascii_case(trusted) {
            bail!("registry signed by an untrusted key");
        }
        let pk_bytes: [u8; 32] = hex::decode(trusted)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("bad public key length"))?;
        let pk = PublicKey::from_bytes(&pk_bytes)?;
        let sig_bytes: [u8; 64] = hex::decode(&self.signature)?
            .try_into()
            .map_err(|_| anyhow::anyhow!("bad signature length"))?;
        pk.verify(self.payload.as_bytes(), &Signature::from_bytes(&sig_bytes))
            .map_err(|_| anyhow::anyhow!("registry signature is invalid"))?;
        let reg: Registry = serde_json::from_str(&self.payload).context("parsing registry")?;
        for m in &reg.models {
            if m.source.sha256.len() != 64
                || !m.source.sha256.chars().all(|c| c.is_ascii_hexdigit())
            {
                bail!("model {} has a malformed sha256", m.id);
            }
            if m.file_name.contains(['/', '\\']) || m.file_name.contains("..") {
                bail!("model {} has an unsafe file name", m.id);
            }
        }
        Ok(reg)
    }
}

/// Where the registry in use came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RegistrySource {
    Network,
    Cache,
    Bundled,
}

/// Fetch, verify and cache; fall back to cache then bundled copy.
pub async fn load(
    paths: &ClankerPaths,
    url: &str,
    trusted: &str,
) -> Result<(Registry, RegistrySource)> {
    let cached: Option<Registry> = read_json::<SignedRegistry>(&paths.registry_cache_json())?
        .and_then(|s| s.verify(trusted).ok());
    let bundled: Option<Registry> = serde_json::from_str::<SignedRegistry>(BUNDLED)
        .ok()
        .and_then(|s| s.verify(trusted).ok());

    let best_local = match (cached, bundled) {
        (Some(c), Some(b)) if b.version > c.version => Some((b, RegistrySource::Bundled)),
        (Some(c), _) => Some((c, RegistrySource::Cache)),
        (None, Some(b)) => Some((b, RegistrySource::Bundled)),
        (None, None) => None,
    };

    match fetch(url, trusted).await {
        Ok((signed, reg)) => {
            if best_local
                .as_ref()
                .map(|(l, _)| reg.version >= l.version)
                .unwrap_or(true)
            {
                write_json(&paths.registry_cache_json(), &signed)?;
                return Ok((reg, RegistrySource::Network));
            }
            Ok(best_local.unwrap())
        }
        Err(e) => {
            tracing::warn!("registry fetch failed: {e:#}");
            best_local.context("no verified model registry available")
        }
    }
}

async fn fetch(url: &str, trusted: &str) -> Result<(SignedRegistry, Registry)> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()?;
    let signed: SignedRegistry = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let reg = signed.verify(trusted)?;
    Ok((signed, reg))
}

/// The bundled registry, verified. Used by tests and as the offline default.
pub fn bundled() -> Result<Registry> {
    serde_json::from_str::<SignedRegistry>(BUNDLED)?.verify(PUBLISHER_KEY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_registry_verifies() {
        let reg = bundled().expect("bundled registry must be signed by PUBLISHER_KEY");
        assert!(!reg.models.is_empty());
        assert!(reg.models.iter().any(|m| m.variant == Variant::Abliterated));
    }

    #[test]
    fn tampering_is_detected() {
        let key = SecretKey::generate();
        let reg = bundled().unwrap();
        let signed = SignedRegistry::sign(&reg, &key).unwrap();
        let pk = hex::encode(key.public().as_bytes());
        assert_eq!(signed.verify(&pk).unwrap(), reg);

        let mut bad = signed.clone();
        bad.payload = bad
            .payload
            .replace(&reg.models[0].source.sha256, &"0".repeat(64));
        assert!(bad.verify(&pk).is_err(), "edited payload must fail");
        assert!(
            signed.verify(PUBLISHER_KEY).is_err(),
            "other signer must fail"
        );
    }

    #[tokio::test]
    async fn offline_falls_back_to_bundled() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ClankerPaths::new(dir.path());
        paths.ensure().unwrap();
        let (reg, src) = load(&paths, "http://127.0.0.1:9/nope.json", PUBLISHER_KEY)
            .await
            .unwrap();
        assert_eq!(src, RegistrySource::Bundled);
        assert!(!reg.models.is_empty());
    }
}
