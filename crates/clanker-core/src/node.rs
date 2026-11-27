//! The network node: iroh endpoint, membership enforcement, heartbeat and the peer API.
//!
//! PCs connect directly over encrypted QUIC (iroh). Each install has an Ed25519 key whose
//! public key is its node ID; iroh dials by that ID, punches through NAT, and falls back to
//! a relay, end-to-end encrypted either way.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use iroh::endpoint::{presets, Connection, RelayMode};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use serde::Serialize;
use tokio::sync::{broadcast, Mutex, RwLock};

use crate::membership::{Consent, Invite, Member, NetworkFile, NetworkState};
use crate::paths::ClankerPaths;
use crate::proto::{
    ErrorCode, Request, Response, Status, SubtaskResult, SubtaskSpec, ALPN, MAX_MESSAGE,
};
use crate::worker::WorkerService;

/// How the endpoint finds and reaches peers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetMode {
    /// n0 DNS discovery and relays: works across homes and NATs.
    Internet,
    /// Loopback only, no relays, no discovery (tests and same-machine demos).
    Loopback,
}

#[derive(Debug, Clone)]
pub struct NodeConfig {
    pub mode: NetMode,
    pub heartbeat: Duration,
    pub request_timeout: Duration,
    /// Subtasks may take minutes on a slow PC.
    pub subtask_timeout: Duration,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            mode: NetMode::Internet,
            heartbeat: Duration::from_secs(10),
            request_timeout: Duration::from_secs(10),
            subtask_timeout: Duration::from_secs(600),
        }
    }
}

/// What this node advertises about itself, updated by the app.
#[derive(Debug, Clone, Default)]
pub struct LocalInfo {
    pub display_name: String,
    pub model_id: Option<String>,
    pub model_quality: f64,
    pub free_vram_gb: f64,
    pub tokens_per_sec: f64,
}

#[derive(Debug, Clone)]
struct PeerEntry {
    status: Status,
    last_seen: Instant,
}

/// A member as the UI shows it.
#[derive(Debug, Clone, Serialize)]
pub struct PeerView {
    pub node_id: String,
    pub display_name: String,
    pub online: bool,
    pub is_self: bool,
    pub is_owner: bool,
    pub status: Option<Status>,
    pub last_seen_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NetEvent {
    PeersChanged,
    MembershipChanged,
    /// The owner removed this PC from the network.
    Removed,
}

struct Shared {
    paths: ClankerPaths,
    cfg: NodeConfig,
    secret: SecretKey,
    file: RwLock<NetworkFile>,
    peers: RwLock<HashMap<EndpointId, PeerEntry>>,
    conns: Mutex<HashMap<EndpointId, Connection>>,
    local: RwLock<LocalInfo>,
    worker: Arc<WorkerService>,
    events: broadcast::Sender<NetEvent>,
    started: Instant,
    endpoint: Endpoint,
}

#[derive(Clone)]
pub struct Node {
    shared: Arc<Shared>,
    router: Router,
}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Node")
            .field("id", &self.id().to_string())
            .finish()
    }
}

#[derive(Clone)]
struct Handler(Arc<Shared>);

impl std::fmt::Debug for Handler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Handler")
    }
}

impl Node {
    pub async fn start(
        paths: &ClankerPaths,
        cfg: NodeConfig,
        worker: Arc<WorkerService>,
        local: LocalInfo,
    ) -> Result<Self> {
        let file = NetworkFile::load_or_create(paths)?;
        let secret = file.secret()?;
        let endpoint = match cfg.mode {
            NetMode::Internet => {
                Endpoint::builder(presets::N0)
                    .secret_key(secret.clone())
                    .alpns(vec![ALPN.to_vec()])
                    .bind()
                    .await?
            }
            NetMode::Loopback => {
                Endpoint::builder(presets::Minimal)
                    .secret_key(secret.clone())
                    .alpns(vec![ALPN.to_vec()])
                    .relay_mode(RelayMode::Disabled)
                    .bind_addr("127.0.0.1:0")?
                    .bind()
                    .await?
            }
        };
        let shared = Arc::new(Shared {
            paths: paths.clone(),
            cfg,
            secret,
            file: RwLock::new(file),
            peers: RwLock::new(HashMap::new()),
            conns: Mutex::new(HashMap::new()),
            local: RwLock::new(local),
            worker,
            events: broadcast::channel(64).0,
            started: Instant::now(),
            endpoint: endpoint.clone(),
        });
        let router = Router::builder(endpoint)
            .accept(ALPN, Handler(shared.clone()))
            .spawn();
        let node = Self { shared, router };
        node.spawn_heartbeat();
        Ok(node)
    }

    pub fn id(&self) -> EndpointId {
        self.shared.secret.public()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<NetEvent> {
        self.shared.events.subscribe()
    }

    pub fn worker(&self) -> &Arc<WorkerService> {
        &self.shared.worker
    }

    pub async fn set_local_info(&self, info: LocalInfo) {
        *self.shared.local.write().await = info;
    }

    pub async fn local_info(&self) -> LocalInfo {
        self.shared.local.read().await.clone()
    }

    /// Direct addresses this node can be reached on (hints for invites and tests).
    pub fn direct_addrs(&self) -> Vec<SocketAddr> {
        direct_addrs(&self.shared.endpoint)
    }

    pub async fn network(&self) -> Option<NetworkState> {
        self.shared.file.read().await.network.clone()
    }

    pub async fn removed_from(&self) -> Option<String> {
        self.shared.file.read().await.removed_from.clone()
    }

    pub async fn shutdown(&self) {
        let _ = self.router.shutdown().await;
    }

    // ---- owner actions ----

    pub async fn create_network(&self, name: &str) -> Result<NetworkState> {
        let mut f = self.shared.file.write().await;
        if f.network.is_some() {
            bail!("this PC is already in a network; leave it first");
        }
        let display = self.shared.local.read().await.display_name.clone();
        let net = NetworkState::create(name, &self.shared.secret, &display, self.direct_addrs())?;
        f.network = Some(net.clone());
        f.removed_from = None;
        f.save(&self.shared.paths)?;
        drop(f);
        let _ = self.shared.events.send(NetEvent::MembershipChanged);
        Ok(net)
    }

    pub async fn create_invite(&self, ttl_hours: i64) -> Result<Invite> {
        let mut f = self.shared.file.write().await;
        let addrs = self.direct_addrs();
        let net = f.network.as_mut().context("create a network first")?;
        let inv = net.issue_invite(
            &self.shared.secret,
            chrono::Duration::hours(ttl_hours.max(1)),
            addrs,
        )?;
        f.save(&self.shared.paths)?;
        Ok(inv)
    }

    pub async fn revoke(&self, member: EndpointId) -> Result<()> {
        {
            let mut f = self.shared.file.write().await;
            let net = f.network.as_mut().context("not in a network")?;
            net.revoke(&self.shared.secret, member)?;
            f.save(&self.shared.paths)?;
        }
        self.drop_peer(&member).await;
        let _ = self.shared.events.send(NetEvent::MembershipChanged);
        // Push the new lists to everyone now, the removed PC included so it knows,
        // so revocation spreads in seconds.
        self.push_sync_to_all(Some(member)).await;
        Ok(())
    }

    // ---- member actions ----

    /// Accept an invite after the consent screen.
    pub async fn accept_invite(&self, invite: &Invite, consent: Consent) -> Result<NetworkState> {
        if !consent.join {
            bail!("you did not agree to join");
        }
        if invite.is_expired() {
            bail!("this invite has expired; ask for a new one");
        }
        if self.shared.file.read().await.network.is_some() {
            bail!("this PC is already in a network; leave it first");
        }
        let display = self.shared.local.read().await.display_name.clone();
        self.remember_addrs(invite.owner_id, &invite.owner_addrs)
            .await;
        let resp = self
            .request(
                invite.owner_id,
                &Request::Join {
                    network_id: invite.network_id.clone(),
                    secret: invite.secret.clone(),
                    display_name: display,
                    works_for_others: consent.works_for_others,
                    allow_abliterated: consent.allow_abliterated,
                    addrs: self.direct_addrs(),
                },
                self.shared.cfg.request_timeout,
            )
            .await
            .context("could not reach the network owner")?;
        match resp {
            Response::Joined {
                network_id,
                name,
                owner,
                owner_name,
                membership,
                revocations,
            } => {
                if owner != invite.owner_id || network_id != invite.network_id {
                    bail!("owner answered for a different network");
                }
                let net = NetworkState {
                    network_id,
                    name,
                    owner,
                    owner_name,
                    membership,
                    revocations,
                    invites: vec![],
                };
                net.membership.verify(&owner)?;
                net.revocations.verify(&owner)?;
                let mut f = self.shared.file.write().await;
                f.network = Some(net.clone());
                f.removed_from = None;
                f.save(&self.shared.paths)?;
                drop(f);
                let _ = self.shared.events.send(NetEvent::MembershipChanged);
                Ok(net)
            }
            Response::Error { message, .. } => bail!("invite refused: {message}"),
            _ => bail!("unexpected answer from the owner"),
        }
    }

    pub async fn leave_network(&self) -> Result<()> {
        let mut f = self.shared.file.write().await;
        f.network = None;
        f.save(&self.shared.paths)?;
        drop(f);
        self.shared.peers.write().await.clear();
        let conns: Vec<Connection> = self
            .shared
            .conns
            .lock()
            .await
            .drain()
            .map(|(_, c)| c)
            .collect();
        for c in conns {
            c.close(0u32.into(), b"left");
        }
        let _ = self.shared.events.send(NetEvent::MembershipChanged);
        Ok(())
    }

    // ---- peers ----

    pub async fn peers(&self) -> Vec<PeerView> {
        let Some(net) = self.network().await else {
            return vec![];
        };
        let peers = self.shared.peers.read().await;
        let online_window = self.shared.cfg.heartbeat * 3 + Duration::from_secs(1);
        let me = self.id();
        net.members()
            .members
            .into_iter()
            .map(|m| {
                let p = peers.get(&m.node_id);
                let is_self = m.node_id == me;
                PeerView {
                    node_id: m.node_id.to_string(),
                    display_name: m.display_name,
                    online: is_self
                        || p.map(|p| p.last_seen.elapsed() < online_window)
                            .unwrap_or(false),
                    is_self,
                    is_owner: m.node_id == net.owner,
                    status: p.map(|p| p.status.clone()),
                    last_seen_secs: p.map(|p| p.last_seen.elapsed().as_secs()),
                }
            })
            .collect()
    }

    /// Online, idle members (not this PC) with their last status.
    pub async fn online_peers(&self) -> Vec<Status> {
        self.peers()
            .await
            .into_iter()
            .filter(|p| p.online && !p.is_self)
            .filter_map(|p| p.status)
            .collect()
    }

    pub async fn my_status(&self) -> Status {
        build_status(&self.shared).await
    }

    /// `run_subtask` on a peer.
    pub async fn run_subtask(
        &self,
        peer: EndpointId,
        task_id: &str,
        spec: SubtaskSpec,
    ) -> Result<SubtaskResult> {
        let resp = self
            .request(
                peer,
                &Request::RunSubtask {
                    task_id: task_id.to_string(),
                    spec,
                },
                self.shared.cfg.subtask_timeout,
            )
            .await?;
        match resp {
            Response::SubtaskResult { result } => Ok(result),
            Response::Error { code, message } => Err(anyhow!("{code:?}: {message}")),
            _ => bail!("unexpected answer"),
        }
    }

    /// Send one heartbeat round now (the loop does this every 10 s).
    pub async fn heartbeat_now(&self) {
        heartbeat_round(&self.shared).await;
    }

    async fn push_sync_to_all(&self, also: Option<EndpointId>) {
        let Some(net) = self.network().await else {
            return;
        };
        let me = self.id();
        let req = Request::Sync {
            membership: Some(net.membership.clone()),
            revocations: Some(net.revocations.clone()),
        };
        let mut targets: Vec<EndpointId> = net
            .members()
            .members
            .iter()
            .map(|m| m.node_id)
            .filter(|id| *id != me)
            .collect();
        targets.extend(also);
        let futs = targets.into_iter().map(|id| {
            let req = req.clone();
            let s = self.shared.clone();
            async move {
                let _ = send_request(&s, id, &req, s.cfg.request_timeout).await;
            }
        });
        futures::future::join_all(futs).await;
    }

    async fn drop_peer(&self, id: &EndpointId) {
        drop_peer(&self.shared, id).await;
    }

    async fn remember_addrs(&self, id: EndpointId, addrs: &[SocketAddr]) {
        remember_addrs(&self.shared, id, addrs).await;
    }

    async fn request(
        &self,
        peer: EndpointId,
        req: &Request,
        timeout: Duration,
    ) -> Result<Response> {
        send_request(&self.shared, peer, req, timeout).await
    }

    fn spawn_heartbeat(&self) {
        let weak = Arc::downgrade(&self.shared);
        let every = self.shared.cfg.heartbeat;
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                let Some(s) = weak.upgrade() else { return };
                if s.endpoint.is_closed() {
                    return;
                }
                heartbeat_round(&s).await;
            }
        });
    }
}

fn direct_addrs(ep: &Endpoint) -> Vec<SocketAddr> {
    let mut v: Vec<SocketAddr> = ep.addr().ip_addrs().copied().collect();
    for s in ep.bound_sockets() {
        if !s.ip().is_unspecified() && !v.contains(&s) {
            v.push(s);
        }
    }
    v
}

async fn remember_addrs(s: &Shared, id: EndpointId, addrs: &[SocketAddr]) {
    if addrs.is_empty() {
        return;
    }
    let mut f = s.file.write().await;
    let entry = f.addr_book.entry(id).or_default();
    if entry.as_slice() != addrs {
        *entry = addrs.to_vec();
        let _ = f.save(&s.paths);
    }
}

async fn drop_peer(s: &Shared, id: &EndpointId) {
    s.peers.write().await.remove(id);
    if let Some(c) = s.conns.lock().await.remove(id) {
        c.close(1u32.into(), b"revoked");
    }
    let _ = s.events.send(NetEvent::PeersChanged);
}

async fn build_status(s: &Shared) -> Status {
    let local = s.local.read().await.clone();
    let policy = s.worker.policy().await;
    let (mv, rv) = match &s.file.read().await.network {
        Some(n) => (n.members().version, n.revoked().version),
        None => (0, 0),
    };
    Status {
        node_id: s.secret.public(),
        display_name: local.display_name,
        model_id: local.model_id,
        model_quality: local.model_quality,
        free_vram_gb: local.free_vram_gb,
        tokens_per_sec: local.tokens_per_sec,
        busy: s.worker.is_busy(),
        accepting_work: policy.accepting,
        allow_abliterated: policy.allow_abliterated,
        abliterated_ready: s.worker.has_abliterated().await,
        uptime_secs: s.started.elapsed().as_secs(),
        membership_version: mv,
        revocation_version: rv,
        addrs: direct_addrs(&s.endpoint),
    }
}

async fn heartbeat_round(s: &Arc<Shared>) {
    let Some(net) = s.file.read().await.network.clone() else {
        return;
    };
    let me = s.secret.public();
    let status = build_status(s).await;
    let targets: Vec<EndpointId> = net
        .members()
        .members
        .iter()
        .map(|m| m.node_id)
        .filter(|id| *id != me && !net.is_revoked(id))
        .collect();
    let futs = targets.into_iter().map(|id| {
        let s = s.clone();
        let req = Request::Heartbeat {
            status: status.clone(),
        };
        async move {
            if let Ok(Response::Status { status }) =
                send_request(&s, id, &req, s.cfg.request_timeout).await
            {
                on_status(&s, id, status).await;
            }
        }
    });
    futures::future::join_all(futs).await;
}

/// Record a peer's status; fetch newer membership lists if it has them.
async fn on_status(s: &Arc<Shared>, from: EndpointId, status: Status) {
    if status.node_id != from {
        return;
    }
    remember_addrs(s, from, &status.addrs).await;
    let (my_mv, my_rv) = match &s.file.read().await.network {
        Some(n) => (n.members().version, n.revoked().version),
        None => return,
    };
    let newer = status.membership_version > my_mv || status.revocation_version > my_rv;
    s.peers.write().await.insert(
        from,
        PeerEntry {
            status,
            last_seen: Instant::now(),
        },
    );
    let _ = s.events.send(NetEvent::PeersChanged);
    if newer {
        let req = Request::Sync {
            membership: None,
            revocations: None,
        };
        if let Ok(Response::Sync {
            membership,
            revocations,
        }) = send_request(s, from, &req, s.cfg.request_timeout).await
        {
            apply_sync(s, Some(&membership), Some(&revocations)).await;
        }
    }
}

/// Adopt newer signed lists and enforce them.
async fn apply_sync(
    s: &Arc<Shared>,
    membership: Option<&crate::membership::Signed<crate::membership::MembershipList>>,
    revocations: Option<&crate::membership::Signed<crate::membership::RevocationList>>,
) {
    let mut f = s.file.write().await;
    let Some(net) = f.network.as_mut() else {
        return;
    };
    let changed = match net.merge(membership, revocations) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("ignored membership update: {e}");
            return;
        }
    };
    if !changed {
        return;
    }
    let me = s.secret.public();
    let revoked = net.revoked().revoked;
    let still_member = net.members().members.iter().any(|m| m.node_id == me);
    if revoked.contains(&me) || !still_member {
        f.removed_from = Some(net.name.clone());
        f.network = None;
        let _ = f.save(&s.paths);
        drop(f);
        s.peers.write().await.clear();
        let conns: Vec<Connection> = s.conns.lock().await.drain().map(|(_, c)| c).collect();
        for c in conns {
            c.close(1u32.into(), b"removed");
        }
        let _ = s.events.send(NetEvent::Removed);
        return;
    }
    let _ = f.save(&s.paths);
    drop(f);
    for id in revoked {
        drop_peer(s, &id).await;
    }
    let _ = s.events.send(NetEvent::MembershipChanged);
}

async fn connection(s: &Shared, peer: EndpointId) -> Result<Connection> {
    if let Some(c) = s.conns.lock().await.get(&peer) {
        if c.close_reason().is_none() {
            return Ok(c.clone());
        }
    }
    let hints = {
        let f = s.file.read().await;
        let mut h = f.addr_book.get(&peer).cloned().unwrap_or_default();
        if let Some(m) = f.network.as_ref().and_then(|n| n.member(&peer)) {
            for a in m.addrs {
                if !h.contains(&a) {
                    h.push(a);
                }
            }
        }
        h
    };
    let mut addr = EndpointAddr::new(peer);
    for a in hints {
        addr = addr.with_ip_addr(a);
    }
    let conn = s
        .endpoint
        .connect(addr, ALPN)
        .await
        .map_err(|e| anyhow!("connect failed: {e}"))?;
    s.conns.lock().await.insert(peer, conn.clone());
    Ok(conn)
}

async fn send_request(
    s: &Shared,
    peer: EndpointId,
    req: &Request,
    timeout: Duration,
) -> Result<Response> {
    let fut = async {
        let conn = connection(s, peer).await?;
        let r = exchange(&conn, req).await;
        if r.is_err() {
            s.conns.lock().await.remove(&peer);
        }
        r
    };
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| anyhow!("peer timed out"))?
}

async fn exchange(conn: &Connection, req: &Request) -> Result<Response> {
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| anyhow!("open stream: {e}"))?;
    send.write_all(&serde_json::to_vec(req)?)
        .await
        .map_err(|e| anyhow!("send: {e}"))?;
    send.finish().map_err(|e| anyhow!("finish: {e}"))?;
    let bytes = recv
        .read_to_end(MAX_MESSAGE)
        .await
        .map_err(|e| anyhow!("read: {e}"))?;
    Ok(serde_json::from_slice(&bytes)?)
}

impl ProtocolHandler for Handler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let s = self.0.clone();
        let remote = connection.remote_id();
        // Revoked IDs are dropped at once.
        if let Some(net) = &s.file.read().await.network {
            if net.is_revoked(&remote) {
                connection.close(1u32.into(), b"revoked");
                return Ok(());
            }
        }
        loop {
            let (mut send, mut recv) = match connection.accept_bi().await {
                Ok(x) => x,
                Err(_) => return Ok(()),
            };
            let s = s.clone();
            let conn = connection.clone();
            tokio::spawn(async move {
                let resp = match recv.read_to_end(MAX_MESSAGE).await {
                    Ok(bytes) => match serde_json::from_slice::<Request>(&bytes) {
                        Ok(req) => handle(&s, remote, req).await,
                        Err(_) => Response::error(ErrorCode::BadRequest, "malformed request"),
                    },
                    Err(_) => return,
                };
                let not_member = matches!(
                    resp,
                    Response::Error {
                        code: ErrorCode::NotMember,
                        ..
                    }
                );
                if let Ok(bytes) = serde_json::to_vec(&resp) {
                    let _ = send.write_all(&bytes).await;
                    let _ = send.finish();
                }
                if not_member {
                    // Give the answer a moment to arrive, then hang up on strangers.
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    conn.close(2u32.into(), b"not a member");
                }
            });
        }
    }
}

async fn handle(s: &Arc<Shared>, remote: EndpointId, req: Request) -> Response {
    // Joining is the only call open to non-members.
    if let Request::Join {
        network_id,
        secret,
        display_name,
        works_for_others,
        allow_abliterated,
        addrs,
    } = req
    {
        let mut f = s.file.write().await;
        let Some(net) = f.network.as_mut() else {
            return Response::error(ErrorCode::BadInvite, "no such network here");
        };
        if net.network_id != network_id || net.owner != s.secret.public() {
            return Response::error(ErrorCode::BadInvite, "no such network here");
        }
        let member = Member {
            node_id: remote,
            display_name: display_name.chars().take(40).collect(),
            joined_at: chrono::Utc::now(),
            works_for_others,
            allow_abliterated,
            addrs: addrs.clone(),
        };
        if let Err(e) = net.redeem_invite(&s.secret, &secret, member) {
            return Response::error(ErrorCode::BadInvite, e.to_string());
        }
        let resp = Response::Joined {
            network_id: net.network_id.clone(),
            name: net.name.clone(),
            owner: net.owner,
            owner_name: net.owner_name.clone(),
            membership: net.membership.clone(),
            revocations: net.revocations.clone(),
        };
        f.addr_book.insert(remote, addrs);
        let _ = f.save(&s.paths);
        drop(f);
        let _ = s.events.send(NetEvent::MembershipChanged);
        return resp;
    }

    let net = match s.file.read().await.network.clone() {
        Some(n) => n,
        None => return Response::error(ErrorCode::NotMember, "not in a network"),
    };
    if !net.is_member(&remote) {
        return Response::error(ErrorCode::NotMember, "not a member of this network");
    }

    match req {
        Request::Join { .. } => unreachable!(),
        Request::Heartbeat { status } => {
            let s2 = s.clone();
            tokio::spawn(async move { on_status(&s2, remote, status).await });
            Response::Status {
                status: build_status(s).await,
            }
        }
        Request::Sync {
            membership,
            revocations,
        } => {
            apply_sync(s, membership.as_ref(), revocations.as_ref()).await;
            match s.file.read().await.network.clone() {
                Some(n) => Response::Sync {
                    membership: n.membership,
                    revocations: n.revocations,
                },
                None => Response::error(ErrorCode::NotMember, "removed"),
            }
        }
        Request::RunSubtask { spec, .. } => {
            let requester = net
                .member(&remote)
                .map(|m| m.display_name)
                .unwrap_or_else(|| "a member".into());
            match s.worker.run_for_peer(&requester, spec).await {
                Ok(result) => Response::SubtaskResult { result },
                Err(r) => Response::error(r.code, r.message),
            }
        }
    }
}
