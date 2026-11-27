//! The llama.cpp server sidecar.
//!
//! The model runs in a separate `llama-server` process bound to 127.0.0.1, so a model
//! crash never takes down the app. A supervisor restarts it if it dies (up to a limit).
//! The process only ever receives text through its local OpenAI-style API.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::llm::HttpEngine;

pub const BINARY_ENV: &str = "CLANKER_LLAMA_SERVER";

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    }
}

/// Find `llama-server`: `$CLANKER_LLAMA_SERVER`, the given dirs (the app's bundled
/// `binaries/` folder), next to the current executable, then `PATH`.
pub fn find_llama_server(extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(BINARY_ENV).map(PathBuf::from) {
        if p.is_file() {
            return Some(p);
        }
    }
    let mut dirs: Vec<PathBuf> = extra_dirs.to_vec();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
            dirs.push(d.join("binaries"));
            dirs.push(d.join("llama"));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter()
        .map(|d| d.join(exe_name()))
        .find(|p| p.is_file())
}

#[derive(Debug, Clone)]
pub struct SidecarConfig {
    pub binary: PathBuf,
    pub model_path: PathBuf,
    /// Name the server reports for the model (the registry id).
    pub alias: String,
    pub context_len: u32,
    /// Layers to offload to the GPU; 0 for CPU-only, 999 for "all".
    pub gpu_layers: u32,
    pub port: Option<u16>,
    /// Restarts allowed after unexpected exits.
    pub max_restarts: u32,
}

struct Inner {
    child: Option<Child>,
    stopping: bool,
    restarts: u32,
}

/// A running llama-server.
pub struct Sidecar {
    cfg: SidecarConfig,
    port: u16,
    inner: Arc<Mutex<Inner>>,
}

impl Sidecar {
    pub async fn start(cfg: SidecarConfig) -> Result<Self> {
        if !cfg.model_path.is_file() {
            bail!("model file not found: {}", cfg.model_path.display());
        }
        let port = match cfg.port {
            Some(p) => p,
            None => free_port()?,
        };
        let child = spawn(&cfg, port)?;
        let s = Self {
            cfg,
            port,
            inner: Arc::new(Mutex::new(Inner {
                child: Some(child),
                stopping: false,
                restarts: 0,
            })),
        };
        s.wait_ready(Duration::from_secs(180)).await?;
        s.supervise();
        Ok(s)
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    pub fn engine(&self) -> HttpEngine {
        HttpEngine::new(self.base_url(), self.cfg.alias.clone())
    }

    pub fn alias(&self) -> &str {
        &self.cfg.alias
    }

    async fn wait_ready(&self, timeout: Duration) -> Result<()> {
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{}/health", self.port);
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let mut g = self.inner.lock().await;
                if let Some(c) = g.child.as_mut() {
                    if let Some(status) = c.try_wait()? {
                        bail!("llama-server exited during start-up ({status})");
                    }
                }
            }
            if let Ok(r) = client
                .get(&url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                if r.status().is_success() {
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() > deadline {
                bail!("llama-server did not become ready in {timeout:?}");
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    /// Restart the server if it exits unexpectedly.
    fn supervise(&self) {
        let inner = self.inner.clone();
        let cfg = self.cfg.clone();
        let port = self.port;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let mut g = inner.lock().await;
                if g.stopping {
                    return;
                }
                let exited = match g.child.as_mut() {
                    Some(c) => c.try_wait().ok().flatten().is_some(),
                    None => true,
                };
                if exited {
                    if g.restarts >= cfg.max_restarts {
                        tracing::error!("llama-server keeps crashing; giving up");
                        g.child = None;
                        return;
                    }
                    g.restarts += 1;
                    tracing::warn!(
                        "llama-server exited; restarting ({}/{})",
                        g.restarts,
                        cfg.max_restarts
                    );
                    g.child = spawn(&cfg, port).ok();
                }
            }
        });
    }

    pub async fn is_running(&self) -> bool {
        let mut g = self.inner.lock().await;
        match g.child.as_mut() {
            Some(c) => c.try_wait().ok().flatten().is_none(),
            None => false,
        }
    }

    pub async fn stop(&self) {
        let mut g = self.inner.lock().await;
        g.stopping = true;
        if let Some(mut c) = g.child.take() {
            let _ = c.kill().await;
        }
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        if let Ok(mut g) = self.inner.try_lock() {
            g.stopping = true;
            if let Some(c) = g.child.as_mut() {
                let _ = c.start_kill();
            }
        }
    }
}

fn spawn(cfg: &SidecarConfig, port: u16) -> Result<Child> {
    let mut cmd = Command::new(&cfg.binary);
    cmd.arg("-m")
        .arg(&cfg.model_path)
        .args(["--host", "127.0.0.1", "--port", &port.to_string()])
        .args(["-c", &cfg.context_len.to_string()])
        .args(["-ngl", &cfg.gpu_layers.to_string()])
        .args(["--alias", &cfg.alias])
        .stdin(std::process::Stdio::null())
        // Prompts are never logged: discard the server's output.
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(dir) = cfg.binary.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
        .with_context(|| format!("starting {}", cfg.binary.display()))
}

fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(l.local_addr()?.port())
}

/// One-prompt smoke test used before a new model replaces the old one.
pub async fn smoke_test(
    binary: &Path,
    model_path: &Path,
    alias: &str,
    gpu_layers: u32,
) -> Result<()> {
    use crate::llm::{ChatMessage, CompletionRequest, LlmEngine};
    let s = Sidecar::start(SidecarConfig {
        binary: binary.to_path_buf(),
        model_path: model_path.to_path_buf(),
        alias: alias.to_string(),
        context_len: 2048,
        gpu_layers,
        port: None,
        max_restarts: 0,
    })
    .await?;
    let r = s
        .engine()
        .complete(&CompletionRequest::new(
            vec![ChatMessage::user("Reply with the single word: ready")],
            16,
        ))
        .await;
    s.stop().await;
    let c = r?;
    if c.text.trim().is_empty() {
        bail!("model returned an empty answer");
    }
    Ok(())
}
