//! Model files on disk: exactly one model per role, nothing else in `models/`.
//!
//! Replacing a model: download to `<file>.part` while hashing, check the SHA-256 against
//! the signed registry, run a one-prompt smoke test, and only then point the role at the
//! new file and delete the old one. If any step fails the old model stays.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::paths::{read_json, write_json, ClankerPaths};
use crate::registry::{ModelEntry, ModelRole};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledFile {
    pub model_id: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub installed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InstalledModels {
    /// role -> model id
    pub roles: BTreeMap<ModelRole, String>,
    /// model id -> file
    pub files: BTreeMap<String, InstalledFile>,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Progress {
    pub downloaded: u64,
    pub total: u64,
}

pub struct ModelManager {
    paths: ClankerPaths,
    state: InstalledModels,
}

impl ModelManager {
    pub fn load(paths: &ClankerPaths) -> Result<Self> {
        let state = read_json(&paths.models_json())?.unwrap_or_default();
        Ok(Self {
            paths: paths.clone(),
            state,
        })
    }

    pub fn state(&self) -> &InstalledModels {
        &self.state
    }

    fn save(&self) -> Result<()> {
        write_json(&self.paths.models_json(), &self.state)
    }

    pub fn model_for(&self, role: ModelRole) -> Option<&InstalledFile> {
        self.state
            .roles
            .get(&role)
            .and_then(|id| self.state.files.get(id))
    }

    pub fn path_of(&self, f: &InstalledFile) -> PathBuf {
        self.paths.models_dir().join(&f.file_name)
    }

    pub fn total_bytes(&self) -> u64 {
        self.state.files.values().map(|f| f.size_bytes).sum()
    }

    /// Install `entry` for `role`, replacing whatever served that role.
    ///
    /// `smoke_test` gets the path of the new file and must load it and answer one prompt.
    pub async fn install<F, Fut>(
        &mut self,
        entry: &ModelEntry,
        role: ModelRole,
        budget_gb: f64,
        progress: impl Fn(Progress) + Send,
        smoke_test: F,
    ) -> Result<()>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        if self.state.files.contains_key(&entry.id) {
            self.state.roles.insert(role, entry.id.clone());
            self.gc()?;
            return self.save();
        }

        // Budget: what stays after this replacement must fit, and during the swap the
        // old file is still on disk, so both must fit too.
        let budget = (budget_gb * 1024f64.powi(3)) as u64;
        if self.total_bytes() + entry.size_bytes > budget {
            let freed = self.bytes_freed_by_replacing(role);
            if self.total_bytes() - freed + entry.size_bytes > budget {
                bail!(
                    "{} ({:.1} GB) does not fit the {budget_gb} GB disk budget",
                    entry.name,
                    entry.size_gb()
                );
            }
            bail!(
                "not enough budget to download {} before removing the old model; raise the disk budget temporarily",
                entry.name
            );
        }

        let dest = self.paths.models_dir().join(&entry.file_name);
        let part = dest.with_extension("gguf.part");
        if let Err(e) = download_verified(
            &entry.source.url,
            &part,
            &entry.source.sha256,
            entry.size_bytes,
            progress,
        )
        .await
        {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(e);
        }
        tokio::fs::rename(&part, &dest)
            .await
            .context("moving downloaded model into place")?;

        if let Err(e) = smoke_test(dest.clone()).await {
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(e.context(format!(
                "{} failed its smoke test; keeping the old model",
                entry.name
            )));
        }

        self.state.files.insert(
            entry.id.clone(),
            InstalledFile {
                model_id: entry.id.clone(),
                file_name: entry.file_name.clone(),
                size_bytes: entry.size_bytes,
                sha256: entry.source.sha256.clone(),
                installed_at: Utc::now(),
            },
        );
        self.state.roles.insert(role, entry.id.clone());
        self.gc()?;
        self.save()
    }

    /// Register a model file that is already in `models/` (e.g. copied by hand), after
    /// checking its hash.
    pub async fn adopt(&mut self, entry: &ModelEntry, role: ModelRole) -> Result<()> {
        let path = self.paths.models_dir().join(&entry.file_name);
        let got = sha256_file(&path).await?;
        if got != entry.source.sha256.to_ascii_lowercase() {
            bail!("hash mismatch for {}", path.display());
        }
        self.state.files.insert(
            entry.id.clone(),
            InstalledFile {
                model_id: entry.id.clone(),
                file_name: entry.file_name.clone(),
                size_bytes: tokio::fs::metadata(&path).await?.len(),
                sha256: got,
                installed_at: Utc::now(),
            },
        );
        self.state.roles.insert(role, entry.id.clone());
        self.gc()?;
        self.save()
    }

    fn bytes_freed_by_replacing(&self, role: ModelRole) -> u64 {
        let Some(old) = self.state.roles.get(&role) else {
            return 0;
        };
        let shared = self
            .state
            .roles
            .iter()
            .any(|(r, id)| *r != role && id == old);
        if shared {
            0
        } else {
            self.state.files.get(old).map(|f| f.size_bytes).unwrap_or(0)
        }
    }

    /// Delete model files no role uses, and any stray file in `models/`.
    pub fn gc(&mut self) -> Result<()> {
        let used: Vec<String> = self.state.roles.values().cloned().collect();
        let unused: Vec<String> = self
            .state
            .files
            .keys()
            .filter(|id| !used.contains(id))
            .cloned()
            .collect();
        for id in unused {
            if let Some(f) = self.state.files.remove(&id) {
                let p = self.paths.models_dir().join(&f.file_name);
                if p.exists() {
                    std::fs::remove_file(&p)
                        .with_context(|| format!("deleting {}", p.display()))?;
                }
            }
        }
        let keep: Vec<String> = self
            .state
            .files
            .values()
            .map(|f| f.file_name.clone())
            .collect();
        if let Ok(rd) = std::fs::read_dir(self.paths.models_dir()) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if e.path().is_file() && !keep.contains(&name) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        Ok(())
    }
}

/// Stream `url` into `dest`, hashing as it goes; fail on hash or size mismatch.
pub async fn download_verified(
    url: &str,
    dest: &std::path::Path,
    sha256: &str,
    expected_size: u64,
    progress: impl Fn(Progress),
) -> Result<()> {
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()?;
    let resp = client.get(url).send().await?.error_for_status()?;
    let total = resp.content_length().unwrap_or(expected_size);
    let mut file = tokio::fs::File::create(dest).await?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut last_report = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        downloaded += chunk.len() as u64;
        if downloaded - last_report >= 4 * 1024 * 1024 || downloaded == total {
            last_report = downloaded;
            progress(Progress { downloaded, total });
        }
    }
    file.flush().await?;
    drop(file);
    progress(Progress { downloaded, total });
    let got = hex::encode(hasher.finalize());
    if !got.eq_ignore_ascii_case(sha256) {
        bail!("SHA-256 mismatch: expected {sha256}, got {got}");
    }
    if expected_size > 0 && downloaded != expected_size {
        bail!("size mismatch: expected {expected_size} bytes, got {downloaded}");
    }
    Ok(())
}

pub async fn sha256_file(path: &std::path::Path) -> Result<String> {
    use tokio::io::AsyncReadExt;
    let mut f = tokio::fs::File::open(path).await?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{ModelSource, Variant};
    use axum::{routing::get, Router};

    async fn serve(files: Vec<(&'static str, Vec<u8>)>) -> String {
        let mut app = Router::new();
        for (name, body) in files {
            app = app.route(
                &format!("/{name}"),
                get(move || async move { body.clone() }),
            );
        }
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn entry(id: &str, base: &str, body: &[u8], sha: Option<String>) -> ModelEntry {
        ModelEntry {
            id: id.into(),
            name: id.into(),
            family: "t".into(),
            version: "1".into(),
            variant: Variant::Standard,
            quant: "Q4_K_M".into(),
            file_name: format!("{id}.gguf"),
            size_bytes: body.len() as u64,
            min_vram_gb: 0.0,
            min_ram_gb: 0.0,
            context_len: 2048,
            quality_score: 1.0,
            roles: vec![ModelRole::Worker],
            source: ModelSource {
                url: format!("{base}/{id}.gguf"),
                sha256: sha.unwrap_or_else(|| hex::encode(Sha256::digest(body))),
            },
        }
    }

    #[tokio::test]
    async fn install_replace_and_rollback() {
        let a = b"model-a-bytes".to_vec();
        let b = b"model-b-bytes-longer".to_vec();
        let base = serve(vec![
            ("a.gguf", a.clone()),
            ("b.gguf", b.clone()),
            ("c.gguf", b"c".to_vec()),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let paths = ClankerPaths::new(dir.path());
        paths.ensure().unwrap();
        let mut mm = ModelManager::load(&paths).unwrap();

        let ea = entry("a", &base, &a, None);
        mm.install(&ea, ModelRole::Worker, 1.0, |_| {}, |_| async { Ok(()) })
            .await
            .unwrap();
        assert!(paths.models_dir().join("a.gguf").exists());

        // Replacement: new file in, old file gone.
        let eb = entry("b", &base, &b, None);
        mm.install(&eb, ModelRole::Worker, 1.0, |_| {}, |_| async { Ok(()) })
            .await
            .unwrap();
        assert!(paths.models_dir().join("b.gguf").exists());
        assert!(
            !paths.models_dir().join("a.gguf").exists(),
            "old model must be deleted"
        );

        // Hash mismatch: old model stays, no partial file left.
        let ec = entry("c", &base, b"c", Some("0".repeat(64)));
        assert!(mm
            .install(&ec, ModelRole::Worker, 1.0, |_| {}, |_| async { Ok(()) })
            .await
            .is_err());
        assert_eq!(mm.model_for(ModelRole::Worker).unwrap().model_id, "b");
        assert!(!paths.models_dir().join("c.gguf.part").exists());

        // Smoke test failure: old model stays.
        let ea2 = entry("a", &base, &a, None);
        let r = mm
            .install(
                &ea2,
                ModelRole::Worker,
                1.0,
                |_| {},
                |_| async { anyhow::bail!("no answer") },
            )
            .await;
        assert!(r.is_err());
        assert_eq!(mm.model_for(ModelRole::Worker).unwrap().model_id, "b");
        assert!(!paths.models_dir().join("a.gguf").exists());

        // Persisted.
        let mm2 = ModelManager::load(&paths).unwrap();
        assert_eq!(mm2.model_for(ModelRole::Worker).unwrap().model_id, "b");
        let names: Vec<_> = std::fs::read_dir(paths.models_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names.len(), 1, "models/ holds only the model in use");
    }

    #[tokio::test]
    async fn disk_budget_is_enforced() {
        let big = vec![7u8; 2048];
        let base = serve(vec![("big.gguf", big.clone())]).await;
        let dir = tempfile::tempdir().unwrap();
        let paths = ClankerPaths::new(dir.path());
        paths.ensure().unwrap();
        let mut mm = ModelManager::load(&paths).unwrap();
        let e = entry("big", &base, &big, None);
        let tiny_budget = 1000.0 / 1024f64.powi(3);
        let err = mm
            .install(
                &e,
                ModelRole::Worker,
                tiny_budget,
                |_| {},
                |_| async { Ok(()) },
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("disk budget"), "{err}");
    }
}
