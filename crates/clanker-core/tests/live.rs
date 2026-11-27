//! Live checks against real models. Skipped by default; run with
//! `cargo test -p clanker-core --test live -- --ignored --nocapture`.
//!
//! Needs `llama-server` (run `scripts/fetch-llama-server.ps1`) and internet access to
//! download Qwen2.5 0.5B (~400 MB) from Hugging Face. `live_team_with_ollama` also needs
//! an Ollama server with the model named in `CLANKER_LIVE_OLLAMA_MODEL`.

use std::path::PathBuf;
use std::time::Duration;

use clanker_core::app::Core;
use clanker_core::membership::Consent;
use clanker_core::node::{NetMode, NodeConfig};
use clanker_core::settings::LlmBackend;
use clanker_core::ClankerPaths;

fn bin_dirs() -> Vec<PathBuf> {
    vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/binaries")]
}

fn loopback() -> NodeConfig {
    NodeConfig {
        mode: NetMode::Loopback,
        heartbeat: Duration::from_millis(500),
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_download_smoke_test_and_chat() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::start(ClankerPaths::new(dir.path()), loopback(), bin_dirs())
        .await
        .unwrap();
    assert!(
        core.llama_server_path().is_some(),
        "run scripts/fetch-llama-server first"
    );

    core.install_model("qwen-0.5b", |_| {})
        .await
        .expect("download + hash check + smoke test");
    let st = core.engine_state().await;
    assert!(st.ready, "{}", st.message);
    let files: Vec<_> = std::fs::read_dir(core.paths.models_dir())
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(files.len(), 1, "models/ holds exactly the model in use");

    let chat = core.new_chat().await.unwrap();
    let tokens = std::sync::atomic::AtomicUsize::new(0);
    let reply = core
        .send_message(
            &chat.id,
            "What is the capital of France? One word.",
            false,
            &|_| {
                tokens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
            &|_| {},
        )
        .await
        .unwrap();
    println!("reply: {}", reply.content);
    assert!(reply.content.to_lowercase().contains("paris"));
    assert!(
        tokens.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "reply was streamed"
    );
    let saved = core.load_chat(&chat.id).unwrap().unwrap();
    assert_eq!(saved.messages.len(), 2);

    let b = core.run_benchmark(Duration::from_secs(5)).await.unwrap();
    println!("benchmark: {:.1} tokens/sec", b.tokens_per_sec);
    assert!(b.tokens_per_sec > 1.0);
    core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_team_with_ollama() {
    let Ok(model) = std::env::var("CLANKER_LIVE_OLLAMA_MODEL") else {
        eprintln!("set CLANKER_LIVE_OLLAMA_MODEL (e.g. gemma3:4b) to run");
        return;
    };
    let mk = |name: &str| {
        let mut s = clanker_core::settings::Settings::default();
        s.display_name = name.into();
        s.work_for_others = true;
        s.llm_backend = LlmBackend::External {
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: model.clone(),
        };
        s
    };
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let owner = Core::start(ClankerPaths::new(d1.path()), loopback(), vec![])
        .await
        .unwrap();
    let friend = Core::start(ClankerPaths::new(d2.path()), loopback(), vec![])
        .await
        .unwrap();
    owner.update_settings(mk("owner")).await.unwrap();
    friend.update_settings(mk("friend")).await.unwrap();
    owner.start_engine().await;
    friend.start_engine().await;
    assert!(owner.engine_state().await.ready);

    owner.node.create_network("live").await.unwrap();
    let inv = owner.node.create_invite(1).await.unwrap();
    friend
        .node
        .accept_invite(
            &inv,
            Consent {
                join: true,
                works_for_others: true,
                allow_abliterated: false,
            },
        )
        .await
        .unwrap();
    for _ in 0..40 {
        owner.node.heartbeat_now().await;
        friend.node.heartbeat_now().await;
        if friend.node.online_peers().await.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let chat = friend.new_chat().await.unwrap();
    let events = std::sync::Mutex::new(vec![]);
    let reply = friend
        .send_message(
            &chat.id,
            "Give me a short guide to starting a vegetable garden: what to plant, how to water, and how to deal with pests.",
            false,
            &|_| {},
            &|e| { let j = serde_json::to_string(&e).unwrap(); println!("event {j}"); events.lock().unwrap().push(j) },
        )
        .await
        .unwrap();
    println!("events: {:#?}", events.lock().unwrap());
    println!("helpers: {:?}\n{}", reply.helpers, reply.content);
    assert!(!reply.content.trim().is_empty());
    assert!(
        reply.helpers.contains(&"owner".to_string()),
        "the owner's PC took part"
    );
    owner.shutdown().await;
    friend.shutdown().await;
}
