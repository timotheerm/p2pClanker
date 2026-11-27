//! The one folder the user owns: `Documents/ClankerNetwork/`.
//!
//! ```text
//! ClankerNetwork/
//!   convo/                    one JSON file per chat
//!   models/                   the model files currently in use, nothing else
//!   config/hardware.json      cached PC specs and GPU unlock state
//!   config/network.json       node identity key, trusted peers, invite settings
//!   config/settings.json      user settings
//!   config/models.json        which model file serves which role
//!   config/registry-cache.json last verified model registry
//! ```

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Serialize};

/// Environment variable that overrides the data folder (used by tests and portable installs).
pub const HOME_ENV: &str = "CLANKER_HOME";

#[derive(Debug, Clone)]
pub struct ClankerPaths {
    root: PathBuf,
}

impl ClankerPaths {
    /// `Documents/ClankerNetwork`, or `$CLANKER_HOME` when set.
    pub fn default_root() -> PathBuf {
        if let Some(p) = std::env::var_os(HOME_ENV) {
            return PathBuf::from(p);
        }
        dirs::document_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ClankerNetwork")
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Create the folder layout if missing.
    pub fn ensure(&self) -> Result<()> {
        for d in [self.convo_dir(), self.models_dir(), self.config_dir()] {
            std::fs::create_dir_all(&d).with_context(|| format!("creating {}", d.display()))?;
        }
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn convo_dir(&self) -> PathBuf {
        self.root.join("convo")
    }
    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }
    pub fn config_dir(&self) -> PathBuf {
        self.root.join("config")
    }
    pub fn hardware_json(&self) -> PathBuf {
        self.config_dir().join("hardware.json")
    }
    pub fn network_json(&self) -> PathBuf {
        self.config_dir().join("network.json")
    }
    pub fn settings_json(&self) -> PathBuf {
        self.config_dir().join("settings.json")
    }
    pub fn models_json(&self) -> PathBuf {
        self.config_dir().join("models.json")
    }
    pub fn registry_cache_json(&self) -> PathBuf {
        self.config_dir().join("registry-cache.json")
    }
    pub fn crash_dir(&self) -> PathBuf {
        self.config_dir().join("crash")
    }
}

/// Read a JSON file, returning `None` when it does not exist.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes)
                .with_context(|| format!("parsing {}", path.display()))?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Write JSON atomically (temp file + rename) so a crash never leaves half a file.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_design() {
        let dir = tempfile::tempdir().unwrap();
        let p = ClankerPaths::new(dir.path());
        p.ensure().unwrap();
        assert!(dir.path().join("convo").is_dir());
        assert!(dir.path().join("models").is_dir());
        assert!(dir.path().join("config").is_dir());
        assert_eq!(
            p.hardware_json(),
            dir.path().join("config").join("hardware.json")
        );
        assert_eq!(
            p.network_json(),
            dir.path().join("config").join("network.json")
        );
    }

    #[test]
    fn json_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a").join("b.json");
        assert!(read_json::<Vec<u32>>(&f).unwrap().is_none());
        write_json(&f, &vec![1u32, 2, 3]).unwrap();
        assert_eq!(read_json::<Vec<u32>>(&f).unwrap().unwrap(), vec![1, 2, 3]);
    }
}
