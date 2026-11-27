//! p2pClanker core service.
//!
//! A local chat app that runs open models on your own PC and, when invited friends are
//! online, splits a task across their PCs: the strongest one coordinates, the rest work.
//! It works fully offline on one PC; the network is a bonus, not a dependency.

pub mod app;
pub mod convo;
pub mod election;
pub mod gpu_unlock;
pub mod hardware;
pub mod llm;
pub mod membership;
pub mod models;
pub mod node;
pub mod paths;
pub mod picker;
pub mod proto;
pub mod registry;
pub mod settings;
pub mod sidecar;
pub mod team;
pub mod worker;

pub use app::Core;
pub use paths::ClankerPaths;
