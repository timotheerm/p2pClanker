//! `Core`: the whole local service wired together. The Tauri layer is a thin shell over
//! this, so everything here is testable without a window.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::Serialize;
use tokio::sync::{Mutex, RwLock};

use crate::convo::{Conversation, ConversationSummary, ConvoStore, Message, Role};
use crate::hardware::{self, Benchmark, HardwareProfile};
use crate::llm::{benchmark, ChatMessage, CompletionRequest, HttpEngine, SharedEngine};
use crate::models::{ModelManager, Progress};
use crate::node::{LocalInfo, Node, NodeConfig};
use crate::paths::ClankerPaths;
use crate::picker::{self, Candidate, PickOptions};
use crate::registry::{self, ModelRole, Registry, RegistrySource, Variant};
use crate::settings::{LlmBackend, Settings};
use crate::sidecar::{self, Sidecar, SidecarConfig};
use crate::team::{self, NodeBackend, TeamEvent, TeamOptions};
use crate::worker::{WorkerPolicy, WorkerService};

pub const SYSTEM_PROMPT: &str = "You are p2pClanker, a helpful assistant running entirely on \
the user's own computers. Answer clearly and concisely. Use Markdown when it helps.";

#[derive(Debug, Clone, Serialize)]
pub struct ActiveModel {
    pub id: String,
    pub name: String,
    pub quality: f64,
    pub backend: String,
    pub abliterated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineState {
    pub ready: bool,
    pub model: Option<ActiveModel>,
    pub message: String,
    pub llama_server: Option<String>,
}

pub struct Core {
    pub paths: ClankerPaths,
    settings: RwLock<Settings>,
    convos: ConvoStore,
    hardware: RwLock<HardwareProfile>,
    pub hardware_changed: bool,
    registry: RwLock<(Registry, RegistrySource)>,
    models: Mutex<ModelManager>,
    sidecar: Mutex<Option<Sidecar>>,
    engine_state: RwLock<EngineState>,
    worker: Arc<WorkerService>,
    pub node: Node,
    binary_dirs: Vec<PathBuf>,
}

impl Core {
    pub async fn start(
        paths: ClankerPaths,
        node_cfg: NodeConfig,
        binary_dirs: Vec<PathBuf>,
    ) -> Result<Arc<Self>> {
        paths.ensure()?;
        let settings = Settings::load(&paths)?;
        let (hw, changed) = hardware::load_or_detect(&paths)?;
        let reg = registry::bundled().map(|r| (r, RegistrySource::Bundled))?;
        let models = ModelManager::load(&paths)?;
        let worker = Arc::new(WorkerService::new());
        let node = Node::start(
            &paths,
            node_cfg,
            worker.clone(),
            LocalInfo {
                display_name: settings.display_name.clone(),
                ..Default::default()
            },
        )
        .await?;
        let core = Arc::new(Self {
            convos: ConvoStore::new(&paths),
            paths,
            settings: RwLock::new(settings),
            hardware: RwLock::new(hw),
            hardware_changed: changed,
            registry: RwLock::new(reg),
            models: Mutex::new(models),
            sidecar: Mutex::new(None),
            engine_state: RwLock::new(EngineState {
                ready: false,
                model: None,
                message: "starting".into(),
                llama_server: None,
            }),
            worker,
            node,
            binary_dirs,
        });
        core.apply_policy().await;
        // Work hours change with the clock: refresh the worker policy every minute.
        let weak = Arc::downgrade(&core);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let Some(c) = weak.upgrade() else { return };
                c.apply_policy().await;
            }
        });
        Ok(core)
    }

    /// Fetch the signed registry from the network (falls back to cache/bundled).
    pub async fn refresh_registry(&self) -> Result<RegistrySource> {
        let url = self.settings.read().await.registry_url.clone();
        let (reg, src) = registry::load(&self.paths, &url, registry::PUBLISHER_KEY).await?;
        *self.registry.write().await = (reg, src);
        Ok(src)
    }

    pub async fn registry(&self) -> (Registry, RegistrySource) {
        self.registry.read().await.clone()
    }

    pub async fn settings(&self) -> Settings {
        self.settings.read().await.clone()
    }

    pub async fn update_settings(&self, s: Settings) -> Result<()> {
        let old = self.settings.read().await.clone();
        s.save(&self.paths)?;
        *self.settings.write().await = s.clone();
        self.apply_policy().await;
        if old.llm_backend != s.llm_backend || old.pinned_model != s.pinned_model {
            self.start_engine().await;
        }
        Ok(())
    }

    pub async fn hardware(&self) -> HardwareProfile {
        self.hardware.read().await.clone()
    }

    pub async fn reprofile(&self) -> Result<HardwareProfile> {
        let mut p = hardware::detect();
        p.benchmark = self.hardware.read().await.benchmark.clone();
        hardware::save(&self.paths, &p)?;
        *self.hardware.write().await = p.clone();
        self.refresh_local_info().await;
        Ok(p)
    }

    pub async fn engine_state(&self) -> EngineState {
        self.engine_state.read().await.clone()
    }

    pub fn llama_server_path(&self) -> Option<PathBuf> {
        sidecar::find_llama_server(&self.binary_dirs)
    }

    async fn apply_policy(&self) {
        let s = self.settings.read().await.clone();
        let ready = self.worker.engine().await.is_some();
        self.worker
            .set_policy(WorkerPolicy {
                accepting: ready && s.accepting_work_now(),
                allow_abliterated: s.allow_abliterated,
                max_gpu_percent: s.max_gpu_percent,
            })
            .await;
    }

    async fn refresh_local_info(&self) {
        let s = self.settings.read().await.clone();
        let hw = self.hardware.read().await.clone();
        let st = self.engine_state.read().await.clone();
        let (reg, _) = self.registry().await;
        let entry = st.model.as_ref().and_then(|m| reg.get(&m.id).cloned());
        let tps = match (&hw.benchmark, &entry) {
            (Some(b), Some(e)) if b.model_id == e.id => b.tokens_per_sec,
            (_, Some(e)) => picker::estimate_tps(&hw, e, hw.usable_vram_gb() >= e.min_vram_gb),
            (Some(b), None) => b.tokens_per_sec,
            _ => 10.0,
        };
        self.node
            .set_local_info(LocalInfo {
                display_name: s.display_name,
                model_id: st.model.as_ref().map(|m| m.id.clone()),
                model_quality: st.model.as_ref().map(|m| m.quality).unwrap_or(0.0),
                free_vram_gb: hw.usable_vram_gb(),
                tokens_per_sec: tps,
            })
            .await;
    }

    /// Recommended models for this PC, best first.
    pub async fn recommendations(&self) -> Vec<Candidate> {
        let (reg, _) = self.registry().await;
        let hw = self.hardware().await;
        let s = self.settings().await;
        picker::rank(
            &reg,
            &hw,
            &PickOptions {
                role: Some(ModelRole::Coordinator),
                allow_abliterated: s.allow_abliterated,
                ..Default::default()
            },
        )
    }

    pub async fn auto_pick(&self) -> Option<Candidate> {
        let (reg, _) = self.registry().await;
        let hw = self.hardware().await;
        let s = self.settings().await;
        picker::pick(
            &reg,
            &hw,
            &PickOptions {
                role: Some(ModelRole::Coordinator),
                allow_abliterated: s.allow_abliterated,
                pinned: s.pinned_model.clone(),
                ..Default::default()
            },
        )
    }

    pub async fn installed(&self) -> crate::models::InstalledModels {
        self.models.lock().await.state().clone()
    }

    /// Download, verify, smoke-test and switch to a registry model.
    pub async fn install_model(
        &self,
        model_id: &str,
        progress: impl Fn(Progress) + Send,
    ) -> Result<()> {
        let (reg, _) = self.registry().await;
        let entry = reg.get(model_id).cloned().context("unknown model")?;
        let s = self.settings().await;
        if entry.variant == Variant::Abliterated && !s.allow_abliterated {
            bail!("abliterated models are off on this PC (Settings → Abliterated models)");
        }
        let binary = self.llama_server_path().context(
            "llama-server was not found; run scripts/fetch-llama-server.ps1 (or .sh) or set CLANKER_LLAMA_SERVER",
        )?;
        let hw = self.hardware().await;
        let ngl = if hw.usable_vram_gb() >= entry.min_vram_gb {
            999
        } else {
            0
        };
        // Stop the running sidecar first so the smoke test has the GPU to itself.
        if let Some(sc) = self.sidecar.lock().await.take() {
            sc.stop().await;
        }
        let alias = entry.id.clone();
        let r = self
            .models
            .lock()
            .await
            .install(
                &entry,
                ModelRole::Coordinator,
                s.disk_budget_gb,
                progress,
                |path| async move { sidecar::smoke_test(&binary, &path, &alias, ngl).await },
            )
            .await;
        self.start_engine().await;
        r
    }

    /// (Re)start the model engine from settings and installed models.
    pub async fn start_engine(&self) {
        let s = self.settings().await;
        if let Some(sc) = self.sidecar.lock().await.take() {
            sc.stop().await;
        }
        let (reg, _) = self.registry().await;
        let result: Result<(SharedEngine, ActiveModel)> = async {
            match &s.llm_backend {
                LlmBackend::External { base_url, model } => {
                    let e = HttpEngine::new(base_url.clone(), model.clone());
                    let quality = reg.get(model).map(|m| m.quality_score).unwrap_or(60.0);
                    Ok((
                        Arc::new(e) as SharedEngine,
                        ActiveModel {
                            id: model.clone(),
                            name: model.clone(),
                            quality,
                            backend: format!("external ({base_url})"),
                            abliterated: false,
                        },
                    ))
                }
                LlmBackend::Managed => {
                    let installed = self
                        .models
                        .lock()
                        .await
                        .model_for(ModelRole::Coordinator)
                        .cloned();
                    let f =
                        installed.context("no model installed yet: pick one on the Models page")?;
                    let entry = reg.get(&f.model_id).cloned();
                    let binary = self
                        .llama_server_path()
                        .context("llama-server was not found")?;
                    let path = self.models.lock().await.path_of(&f);
                    let hw = self.hardware().await;
                    let (ngl, ctx) = match &entry {
                        Some(e) => (
                            if hw.usable_vram_gb() >= e.min_vram_gb {
                                999
                            } else {
                                0
                            },
                            e.context_len.min(16384),
                        ),
                        None => (999, 8192),
                    };
                    let sc = Sidecar::start(SidecarConfig {
                        binary,
                        model_path: path,
                        alias: f.model_id.clone(),
                        context_len: ctx,
                        gpu_layers: ngl,
                        port: None,
                        max_restarts: 5,
                    })
                    .await?;
                    let e = sc.engine();
                    *self.sidecar.lock().await = Some(sc);
                    Ok((
                        Arc::new(e) as SharedEngine,
                        ActiveModel {
                            id: f.model_id.clone(),
                            name: entry
                                .as_ref()
                                .map(|e| e.name.clone())
                                .unwrap_or(f.model_id.clone()),
                            quality: entry.as_ref().map(|e| e.quality_score).unwrap_or(50.0),
                            backend: "llama.cpp".into(),
                            abliterated: entry
                                .map(|e| e.variant == Variant::Abliterated)
                                .unwrap_or(false),
                        },
                    ))
                }
            }
        }
        .await;
        let llama = self.llama_server_path().map(|p| p.display().to_string());
        match result {
            Ok((engine, model)) => {
                self.worker.set_engine(Some(engine.clone())).await;
                self.worker
                    .set_abliterated_engine(if model.abliterated {
                        Some(engine)
                    } else {
                        None
                    })
                    .await;
                *self.engine_state.write().await = EngineState {
                    ready: true,
                    message: format!("{} ready", model.name),
                    model: Some(model),
                    llama_server: llama,
                };
            }
            Err(e) => {
                self.worker.set_engine(None).await;
                self.worker.set_abliterated_engine(None).await;
                *self.engine_state.write().await = EngineState {
                    ready: false,
                    model: None,
                    message: format!("{e:#}"),
                    llama_server: llama,
                };
            }
        }
        self.apply_policy().await;
        self.refresh_local_info().await;
    }

    /// Measure tokens/sec on the loaded model (about 20 seconds).
    pub async fn run_benchmark(&self, duration: Duration) -> Result<Benchmark> {
        let engine = self.worker.engine().await.context("no model loaded")?;
        let st = self.engine_state().await;
        let model = st.model.context("no model loaded")?;
        let (reg, _) = self.registry().await;
        let size = reg.get(&model.id).map(|e| e.size_gb()).unwrap_or(5.0);
        self.worker.set_local_busy(true);
        let tps = benchmark(engine.as_ref(), duration).await;
        self.worker.set_local_busy(false);
        let b = Benchmark {
            tokens_per_sec: tps?,
            model_id: model.id,
            model_size_gb: size,
            measured_at: chrono::Utc::now(),
        };
        let mut hw = self.hardware.write().await;
        hw.benchmark = Some(b.clone());
        hardware::save(&self.paths, &hw)?;
        drop(hw);
        self.refresh_local_info().await;
        Ok(b)
    }

    // ---- chats ----

    pub fn list_chats(&self) -> Result<Vec<ConversationSummary>> {
        self.convos.list()
    }

    pub fn load_chat(&self, id: &str) -> Result<Option<Conversation>> {
        self.convos.load(id)
    }

    pub async fn new_chat(&self) -> Result<Conversation> {
        let mut c = Conversation::new("New chat");
        c.local_only = self.settings.read().await.local_only_default;
        self.convos.save(&c)?;
        Ok(c)
    }

    pub fn delete_chat(&self, id: &str) -> Result<()> {
        self.convos.delete(id)
    }

    pub fn set_local_only(&self, id: &str, local_only: bool) -> Result<Conversation> {
        let mut c = self.convos.load(id)?.context("chat not found")?;
        c.local_only = local_only;
        self.convos.save(&c)?;
        Ok(c)
    }

    /// Send a message. Uses the team when peers are online and the chat is not
    /// local-only; otherwise streams from the local model.
    pub async fn send_message(
        &self,
        chat_id: &str,
        text: &str,
        abliterated: bool,
        on_token: &(dyn Fn(&str) + Send + Sync),
        on_team: &(dyn Fn(TeamEvent) + Send + Sync),
    ) -> Result<Message> {
        let mut c = self.convos.load(chat_id)?.context("chat not found")?;
        let history = c.messages.clone();
        c.push(Message::new(Role::User, text));
        self.convos.save(&c)?;

        self.worker.set_local_busy(true);
        let result = self
            .answer(&c, &history, text, abliterated, on_token, on_team)
            .await;
        self.worker.set_local_busy(false);

        let (content, model, helpers) = result?;
        let mut reply = Message::new(Role::Assistant, content);
        reply.model = model;
        reply.helpers = helpers;
        c.push(reply.clone());
        self.convos.save(&c)?;
        Ok(reply)
    }

    async fn answer(
        &self,
        c: &Conversation,
        history: &[Message],
        text: &str,
        abliterated: bool,
        on_token: &(dyn Fn(&str) + Send + Sync),
        on_team: &(dyn Fn(TeamEvent) + Send + Sync),
    ) -> Result<(String, Option<String>, Vec<String>)> {
        let model_name = self.engine_state().await.model.map(|m| m.id);
        if !c.local_only && self.node.network().await.is_some() {
            let contenders = team::gather_contenders(&self.node).await;
            let peers_ok = contenders.iter().filter(|x| !x.is_self).count() > 0;
            if peers_ok {
                let backend = NodeBackend {
                    node: self.node.clone(),
                    local: self.worker.clone(),
                };
                let s = self.settings().await;
                let task = team::task_text(history, text);
                let out = team::run_team_task(
                    &backend,
                    contenders,
                    &task,
                    &TeamOptions {
                        abliterated: abliterated && s.allow_abliterated,
                        max_workers: 5,
                    },
                    on_team,
                )
                .await?;
                on_token(&out.text);
                let model = if out.model.is_empty() {
                    model_name
                } else {
                    Some(out.model)
                };
                return Ok((out.text, model, out.helpers));
            }
        }
        let engine = self.worker.engine().await.context(
            "no model is loaded yet. Open Models to download one, or set an external server in Settings",
        )?;
        let mut msgs = vec![ChatMessage::system(SYSTEM_PROMPT)];
        for m in history
            .iter()
            .rev()
            .take(20)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            match m.role {
                Role::User => msgs.push(ChatMessage::user(m.content.clone())),
                Role::Assistant => msgs.push(ChatMessage::assistant(m.content.clone())),
                Role::System => {}
            }
        }
        msgs.push(ChatMessage::user(text));
        let comp = engine
            .complete_stream(&CompletionRequest::new(msgs, 2048), on_token)
            .await?;
        Ok((comp.text, Some(engine.model_name()), vec![]))
    }

    pub async fn shutdown(&self) {
        if let Some(sc) = self.sidecar.lock().await.take() {
            sc.stop().await;
        }
        self.node.shutdown().await;
    }
}

/// Opt-in crash reports: panics are written to `config/crash/` and never uploaded.
pub fn install_crash_hook(paths: &ClankerPaths) {
    let dir = paths.crash_dir();
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join(format!(
            "crash-{}.txt",
            chrono::Utc::now().format("%Y%m%d-%H%M%S")
        ));
        let _ = std::fs::write(
            f,
            format!(
                "p2pClanker {} crashed\n{info}\n{}",
                env!("CARGO_PKG_VERSION"),
                std::backtrace::Backtrace::force_capture()
            ),
        );
        prev(info);
    }));
}
