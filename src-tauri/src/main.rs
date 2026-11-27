//! Tauri shell: exposes `clanker_core::Core` to the React UI as commands and events.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;
use std::time::Duration;

use clanker_core::app::{install_crash_hook, Core, EngineState};
use clanker_core::convo::{Conversation, ConversationSummary, Message};
use clanker_core::hardware::{Benchmark, HardwareProfile};
use clanker_core::membership::{Consent, Invite, NetworkState};
use clanker_core::models::InstalledModels;
use clanker_core::node::{NetMode, NodeConfig, PeerView};
use clanker_core::picker::Candidate;
use clanker_core::settings::Settings;
use clanker_core::ClankerPaths;
use serde::Serialize;
use tauri::{Emitter, Manager, State};

type Res<T> = Result<T, String>;
type CoreState<'a> = State<'a, Arc<Core>>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
struct AppStatus {
    engine: EngineState,
    hardware_summary: String,
    node_id: String,
    display_name: String,
    data_dir: String,
    registry_source: clanker_core::registry::RegistrySource,
    network_name: Option<String>,
}

#[tauri::command]
async fn app_status(core: CoreState<'_>) -> Res<AppStatus> {
    let (_, src) = core.registry().await;
    Ok(AppStatus {
        engine: core.engine_state().await,
        hardware_summary: core.hardware().await.summary(),
        node_id: core.node.id().to_string(),
        display_name: core.settings().await.display_name,
        data_dir: core.paths.root().display().to_string(),
        registry_source: src,
        network_name: core.node.network().await.map(|n| n.name),
    })
}

// ---- chats ----

#[tauri::command]
fn list_chats(core: CoreState<'_>) -> Res<Vec<ConversationSummary>> {
    core.list_chats().map_err(err)
}

#[tauri::command]
fn load_chat(core: CoreState<'_>, id: String) -> Res<Option<Conversation>> {
    core.load_chat(&id).map_err(err)
}

#[tauri::command]
async fn new_chat(core: CoreState<'_>) -> Res<Conversation> {
    core.new_chat().await.map_err(err)
}

#[tauri::command]
fn delete_chat(core: CoreState<'_>, id: String) -> Res<()> {
    core.delete_chat(&id).map_err(err)
}

#[tauri::command]
fn set_local_only(core: CoreState<'_>, id: String, local_only: bool) -> Res<Conversation> {
    core.set_local_only(&id, local_only).map_err(err)
}

#[derive(Clone, Serialize)]
struct TokenEvent<'a> {
    chat_id: &'a str,
    token: &'a str,
}

#[derive(Clone, Serialize)]
struct TeamEventMsg<'a> {
    chat_id: &'a str,
    event: clanker_core::team::TeamEvent,
}

#[tauri::command]
async fn send_message(
    app: tauri::AppHandle,
    core: CoreState<'_>,
    chat_id: String,
    text: String,
    abliterated: bool,
) -> Res<Message> {
    let on_token = |t: &str| {
        let _ = app.emit(
            "chat-token",
            TokenEvent {
                chat_id: &chat_id,
                token: t,
            },
        );
    };
    let on_team = |e| {
        let _ = app.emit(
            "team-event",
            TeamEventMsg {
                chat_id: &chat_id,
                event: e,
            },
        );
    };
    core.send_message(&chat_id, &text, abliterated, &on_token, &on_team)
        .await
        .map_err(err)
}

// ---- settings, hardware, models ----

#[tauri::command]
async fn get_settings(core: CoreState<'_>) -> Res<Settings> {
    Ok(core.settings().await)
}

#[tauri::command]
async fn save_settings(core: CoreState<'_>, settings: Settings) -> Res<()> {
    core.update_settings(settings).await.map_err(err)
}

#[tauri::command]
async fn get_hardware(core: CoreState<'_>) -> Res<HardwareProfile> {
    Ok(core.hardware().await)
}

#[tauri::command]
async fn reprofile(core: CoreState<'_>) -> Res<HardwareProfile> {
    core.reprofile().await.map_err(err)
}

#[tauri::command]
async fn run_benchmark(core: CoreState<'_>) -> Res<Benchmark> {
    core.run_benchmark(Duration::from_secs(20))
        .await
        .map_err(err)
}

#[tauri::command]
async fn recommendations(core: CoreState<'_>) -> Res<Vec<Candidate>> {
    Ok(core.recommendations().await)
}

#[tauri::command]
async fn auto_pick(core: CoreState<'_>) -> Res<Option<Candidate>> {
    Ok(core.auto_pick().await)
}

#[tauri::command]
async fn installed_models(core: CoreState<'_>) -> Res<InstalledModels> {
    Ok(core.installed().await)
}

#[tauri::command]
async fn refresh_registry(core: CoreState<'_>) -> Res<clanker_core::registry::RegistrySource> {
    core.refresh_registry().await.map_err(err)
}

#[tauri::command]
async fn install_model(app: tauri::AppHandle, core: CoreState<'_>, model_id: String) -> Res<()> {
    let id = model_id.clone();
    core.install_model(&model_id, move |p| {
        let _ = app.emit(
            "model-progress",
            serde_json::json!({ "model_id": id, "downloaded": p.downloaded, "total": p.total }),
        );
    })
    .await
    .map_err(err)
}

#[tauri::command]
async fn restart_engine(core: CoreState<'_>) -> Res<EngineState> {
    core.start_engine().await;
    Ok(core.engine_state().await)
}

// ---- network ----

#[derive(Serialize)]
struct NetworkInfo {
    node_id: String,
    network: Option<NetworkSummary>,
    peers: Vec<PeerView>,
    removed_from: Option<String>,
}

#[derive(Serialize)]
struct NetworkSummary {
    network_id: String,
    name: String,
    owner_name: String,
    i_am_owner: bool,
}

fn summary(n: &NetworkState, me: &str) -> NetworkSummary {
    NetworkSummary {
        network_id: n.network_id.clone(),
        name: n.name.clone(),
        owner_name: n.owner_name.clone(),
        i_am_owner: n.owner.to_string() == me,
    }
}

#[tauri::command]
async fn network_info(core: CoreState<'_>) -> Res<NetworkInfo> {
    let me = core.node.id().to_string();
    Ok(NetworkInfo {
        network: core.node.network().await.map(|n| summary(&n, &me)),
        peers: core.node.peers().await,
        removed_from: core.node.removed_from().await,
        node_id: me,
    })
}

#[tauri::command]
async fn create_network(core: CoreState<'_>, name: String) -> Res<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err("give the network a name".into());
    }
    core.node
        .create_network(name)
        .await
        .map(|_| ())
        .map_err(err)
}

#[tauri::command]
async fn create_invite(core: CoreState<'_>, hours: i64) -> Res<String> {
    core.node
        .create_invite(hours)
        .await
        .map(|i| i.to_link())
        .map_err(err)
}

#[tauri::command]
fn parse_invite(link: String) -> Res<Invite> {
    let mut inv = Invite::parse(&link).map_err(err)?;
    inv.secret = String::new(); // the UI never needs the secret
    Ok(inv)
}

#[tauri::command]
async fn accept_invite(core: CoreState<'_>, link: String, consent: Consent) -> Res<()> {
    let inv = Invite::parse(&link).map_err(err)?;
    core.node.accept_invite(&inv, consent).await.map_err(err)?;
    // The consent screen's answers become this PC's settings.
    let mut s = core.settings().await;
    s.work_for_others = consent.works_for_others;
    s.allow_abliterated = consent.allow_abliterated;
    core.update_settings(s).await.map_err(err)
}

#[tauri::command]
async fn revoke_member(core: CoreState<'_>, node_id: String) -> Res<()> {
    let id = node_id.parse().map_err(|_| "bad node id".to_string())?;
    core.node.revoke(id).await.map_err(err)
}

#[tauri::command]
async fn leave_network(core: CoreState<'_>) -> Res<()> {
    core.node.leave_network().await.map_err(err)
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,clanker_core=info".into()),
        )
        .init();

    tauri::Builder::default()
        .setup(|app| {
            let paths = ClankerPaths::new(ClankerPaths::default_root());
            let resource_bin = app.path().resource_dir().ok().map(|d| d.join("binaries"));
            let dev_bin = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("binaries");
            let dirs = resource_bin.into_iter().chain([dev_bin]).collect();
            let core = tauri::async_runtime::block_on(Core::start(
                paths.clone(),
                NodeConfig {
                    mode: NetMode::Internet,
                    ..Default::default()
                },
                dirs,
            ))?;
            if tauri::async_runtime::block_on(core.settings()).crash_reports {
                install_crash_hook(&paths);
            }
            app.manage(core.clone());

            // Start the model and fetch the registry in the background.
            let handle = app.handle().clone();
            let c = core.clone();
            tauri::async_runtime::spawn(async move {
                let _ = c.refresh_registry().await;
                c.start_engine().await;
                let _ = handle.emit("engine-changed", c.engine_state().await);
                if c.hardware_changed && c.engine_state().await.ready {
                    if c.run_benchmark(Duration::from_secs(20)).await.is_ok() {
                        let _ = handle.emit("hardware-changed", ());
                    }
                }
            });

            // Forward worker activity ("working for <user>") and network changes.
            let handle = app.handle().clone();
            let mut rx = core.node.worker().subscribe();
            tauri::async_runtime::spawn(async move {
                while let Ok(ev) = rx.recv().await {
                    let _ = handle.emit("worker-activity", ev);
                }
            });
            let handle = app.handle().clone();
            let mut rx = core.node.subscribe();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(ev) => {
                            let _ = handle.emit("net-event", ev);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => return,
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_status,
            list_chats,
            load_chat,
            new_chat,
            delete_chat,
            set_local_only,
            send_message,
            get_settings,
            save_settings,
            get_hardware,
            reprofile,
            run_benchmark,
            recommendations,
            auto_pick,
            installed_models,
            refresh_registry,
            install_model,
            restart_engine,
            network_info,
            create_network,
            create_invite,
            parse_invite,
            accept_invite,
            revoke_member,
            leave_network,
        ])
        .build(tauri::generate_context!())
        .expect("error while building p2pClanker")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(core) = app.try_state::<Arc<Core>>() {
                    tauri::async_runtime::block_on(core.shutdown());
                }
            }
        });
}
