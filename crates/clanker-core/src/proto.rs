//! Wire protocol between nodes (ALPN `p2pclanker/1`), one JSON request and one JSON
//! response per QUIC bi-directional stream.
//!
//! The only call that does inference is `RunSubtask`: text in, text out. There are no
//! tools, no file access and no shell. Everything else is membership bookkeeping.

use std::net::SocketAddr;

use iroh::EndpointId;
use serde::{Deserialize, Serialize};

use crate::membership::{MembershipList, RevocationList, Signed};

pub const ALPN: &[u8] = b"p2pclanker/1";
/// Largest request or response accepted, in bytes.
pub const MAX_MESSAGE: usize = 1024 * 1024;

/// Heartbeat payload. Nothing about prompts is in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub node_id: EndpointId,
    pub display_name: String,
    pub model_id: Option<String>,
    pub model_quality: f64,
    pub free_vram_gb: f64,
    pub tokens_per_sec: f64,
    pub busy: bool,
    pub accepting_work: bool,
    pub allow_abliterated: bool,
    /// Has an abliterated model loaded and ready.
    pub abliterated_ready: bool,
    pub uptime_secs: u64,
    pub membership_version: u64,
    pub revocation_version: u64,
    #[serde(default)]
    pub addrs: Vec<SocketAddr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubtaskKind {
    /// Answer a piece of the task.
    Answer,
    /// Coordinator: write the JSON plan.
    Plan,
    /// Coordinator: merge the pieces into the final answer.
    Merge,
}

/// `run_subtask(text, params)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubtaskSpec {
    pub kind: SubtaskKind,
    /// The text the model must work on (subtask goal plus the minimum context).
    pub text: String,
    pub max_tokens: u32,
    pub needs_abliterated: bool,
    pub temperature: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubtaskResult {
    pub text: String,
    pub tokens: u32,
    pub model_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    Join {
        network_id: String,
        secret: String,
        display_name: String,
        works_for_others: bool,
        allow_abliterated: bool,
        addrs: Vec<SocketAddr>,
    },
    Heartbeat {
        status: Status,
    },
    Sync {
        membership: Option<Signed<MembershipList>>,
        revocations: Option<Signed<RevocationList>>,
    },
    RunSubtask {
        task_id: String,
        spec: SubtaskSpec,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    NotMember,
    BadInvite,
    Busy,
    NotAccepting,
    NoModel,
    NoAbliterated,
    Failed,
    BadRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Joined {
        network_id: String,
        name: String,
        owner: EndpointId,
        owner_name: String,
        membership: Signed<MembershipList>,
        revocations: Signed<RevocationList>,
    },
    Status {
        status: Status,
    },
    Sync {
        membership: Signed<MembershipList>,
        revocations: Signed<RevocationList>,
    },
    SubtaskResult {
        result: SubtaskResult,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

impl Response {
    pub fn error(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
        }
    }
}
