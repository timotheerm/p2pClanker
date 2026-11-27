//! Three real iroh nodes on loopback: invites, heartbeat, access control, a team task,
//! and revocation. Models are scripted so the test runs anywhere in a few seconds.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use clanker_core::election::Contender;
use clanker_core::llm::{CompletionRequest, FnEngine, SharedEngine};
use clanker_core::membership::{Consent, Invite};
use clanker_core::node::{LocalInfo, NetEvent, NetMode, Node, NodeConfig};
use clanker_core::paths::ClankerPaths;
use clanker_core::proto::{SubtaskKind, SubtaskSpec};
use clanker_core::team::{self, NodeBackend, TeamOptions};
use clanker_core::worker::{WorkerPolicy, WorkerService, MERGE_SYSTEM, PLANNER_SYSTEM};

const SECRET_PROMPT: &str = "Plan a surprise party for Zorblax";

/// One model per PC: calls are serialised like a single GPU would.
fn engine(name: &str, delay: Duration) -> SharedEngine {
    let gpu = Arc::new(std::sync::Mutex::new(()));
    let name2 = name.to_string();
    Arc::new(FnEngine {
        name: name.into(),
        delay: Duration::ZERO,
        f: move |r: &CompletionRequest| -> Result<String> {
            let _g = gpu.lock().unwrap();
            std::thread::sleep(delay);
            let sys = &r.messages[0].content;
            let user = &r.messages.last().unwrap().content;
            Ok(if sys == PLANNER_SYSTEM {
                r#"{"single": false, "subtasks": [
                    {"goal": "Choose a party venue", "context": "small budget", "max_tokens": 200},
                    {"goal": "Write a guest invitation message", "context": "", "max_tokens": 200},
                    {"goal": "Suggest party food and drinks", "context": "", "max_tokens": 200}]}"#
                    .to_string()
            } else if sys == MERGE_SYSTEM {
                format!(
                    "Final plan (merged by {name2}) from {} pieces",
                    user.matches("<piece").count()
                )
            } else {
                let goal = user
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim_start_matches("Subtask: ");
                format!("{name2}: for '{goal}' here is a party suggestion with venue invitation food details")
            })
        },
    })
}

struct Pc {
    _dir: tempfile::TempDir,
    paths: ClankerPaths,
    node: Node,
    worker: Arc<WorkerService>,
}

async fn pc(name: &str, quality: f64, delay: Duration) -> Pc {
    let dir = tempfile::tempdir().unwrap();
    let paths = ClankerPaths::new(dir.path());
    paths.ensure().unwrap();
    let worker = Arc::new(WorkerService::new());
    worker.set_engine(Some(engine(name, delay))).await;
    worker
        .set_policy(WorkerPolicy {
            accepting: true,
            allow_abliterated: false,
            max_gpu_percent: 100,
        })
        .await;
    let cfg = NodeConfig {
        mode: NetMode::Loopback,
        heartbeat: Duration::from_millis(300),
        request_timeout: Duration::from_secs(5),
        subtask_timeout: Duration::from_secs(30),
    };
    let node = Node::start(
        &paths,
        cfg,
        worker.clone(),
        LocalInfo {
            display_name: name.into(),
            model_id: Some(format!("{name}-model")),
            model_quality: quality,
            free_vram_gb: 12.0,
            tokens_per_sec: 40.0,
        },
    )
    .await
    .unwrap();
    Pc {
        _dir: dir,
        paths,
        node,
        worker,
    }
}

async fn wait_for(what: &str, mut f: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

fn consent() -> Consent {
    Consent {
        join: true,
        works_for_others: true,
        allow_abliterated: false,
    }
}

fn all_text_under(dir: &std::path::Path) -> String {
    let mut out = String::new();
    for e in walk(dir) {
        if let Ok(s) = std::fs::read_to_string(&e) {
            out.push_str(&s);
        }
    }
    out
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v = vec![];
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                v.extend(walk(&p));
            } else {
                v.push(p);
            }
        }
    }
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invite_heartbeat_team_task_and_revoke() {
    let delay = Duration::from_millis(300);
    let owner = pc("tim", 74.0, delay).await;
    let alice = pc("alice", 66.0, delay).await;
    let bob = pc("bob", 60.0, delay).await;
    let stranger = pc("mallory", 90.0, delay).await;

    // Create a network and invite two friends.
    owner.node.create_network("friends").await.unwrap();
    let inv_a = owner.node.create_invite(48).await.unwrap();
    let link = inv_a.to_link();
    let parsed = Invite::parse(&link).unwrap();
    assert_eq!(parsed.network_name, "friends");
    alice.node.accept_invite(&parsed, consent()).await.unwrap();
    let inv_b = owner.node.create_invite(48).await.unwrap();
    bob.node.accept_invite(&inv_b, consent()).await.unwrap();

    // One-time links: the stranger cannot reuse alice's invite.
    let err = stranger
        .node
        .accept_invite(&inv_a, consent())
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("already used"), "{err:#}");
    assert!(stranger.node.network().await.is_none());

    // Everyone sees everyone online through the heartbeat.
    for p in [&owner, &alice, &bob] {
        wait_for("all three online", async || {
            let peers = p.node.peers().await;
            peers.len() == 3 && peers.iter().all(|x| x.online)
        })
        .await;
    }
    let st = alice.node.online_peers().await;
    assert!(st
        .iter()
        .all(|s| s.model_id.is_some() && s.tokens_per_sec > 0.0));

    // Strangers cannot call run_subtask.
    let spec = SubtaskSpec {
        kind: SubtaskKind::Answer,
        text: "hi".into(),
        max_tokens: 50,
        needs_abliterated: false,
        temperature: 0.2,
    };
    let err = stranger
        .node
        .run_subtask(owner.node.id(), "t", spec.clone())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("NotMember"), "{err}");

    // A team task from alice: tim (strongest) coordinates, everyone works.
    let mut activity = owner.worker.subscribe();
    let backend = NodeBackend {
        node: alice.node.clone(),
        local: alice.worker.clone(),
    };
    let contenders = team::gather_contenders(&alice.node).await;
    assert_eq!(contenders.len(), 3);
    let t0 = Instant::now();
    let out = team::run_team_task(
        &backend,
        contenders,
        SECRET_PROMPT,
        &TeamOptions::default(),
        &|_| {},
    )
    .await
    .unwrap();
    let team_time = t0.elapsed();
    assert_eq!(out.coordinator, "tim");
    assert!(
        out.text.contains("merged by tim") && out.text.contains("3 pieces"),
        "{}",
        out.text
    );
    assert!(
        out.helpers.contains(&"tim".to_string()) && out.helpers.contains(&"bob".to_string()),
        "{:?}",
        out.helpers
    );

    // The worker UI only got the requester's name, never the prompt.
    let ev = activity.recv().await.unwrap();
    let ev = serde_json::to_string(&ev).unwrap();
    assert!(ev.contains("alice") && !ev.contains("Zorblax"), "{ev}");

    // Same task with alice's PC alone (one GPU) is slower.
    let solo_backend = NodeBackend {
        node: alice.node.clone(),
        local: alice.worker.clone(),
    };
    let me_only: Vec<Contender> = team::gather_contenders(&alice.node)
        .await
        .into_iter()
        .filter(|c| c.is_self)
        .collect();
    let t1 = Instant::now();
    team::run_team_task(
        &solo_backend,
        me_only,
        SECRET_PROMPT,
        &TeamOptions::default(),
        &|_| {},
    )
    .await
    .unwrap();
    let solo_time = t1.elapsed();
    assert!(
        team_time < solo_time,
        "team {team_time:?} should beat solo {solo_time:?}"
    );

    // No worker saved the prompt anywhere in its folder.
    for p in [&owner, &bob] {
        assert!(!all_text_under(p.paths.root()).contains("Zorblax"));
        assert_eq!(std::fs::read_dir(p.paths.convo_dir()).unwrap().count(), 0);
    }

    // Revoke bob: he is told, dropped, and can no longer use the network.
    let mut bob_events = bob.node.subscribe();
    owner.node.revoke(bob.node.id()).await.unwrap();
    let got_removed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(NetEvent::Removed) = bob_events.recv().await {
                return;
            }
        }
    })
    .await;
    assert!(got_removed.is_ok(), "bob should learn he was removed");
    assert!(bob.node.network().await.is_none());
    assert_eq!(bob.node.removed_from().await.as_deref(), Some("friends"));
    wait_for("alice learns of the revocation", async || {
        alice
            .node
            .network()
            .await
            .map(|n| n.is_revoked(&bob.node.id()))
            .unwrap_or(false)
    })
    .await;
    let err = bob
        .node
        .run_subtask(alice.node.id(), "t", spec)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("NotMember") || err.to_string().contains("connect"),
        "{err}"
    );
    wait_for("bob gone from owner's peer list", async || {
        owner
            .node
            .peers()
            .await
            .iter()
            .all(|p| p.display_name != "bob")
    })
    .await;
    assert_eq!(team::gather_contenders(&alice.node).await.len(), 2);

    for p in [owner, alice, bob, stranger] {
        p.node.shutdown().await;
    }
}
