//! Chats, one JSON file per chat in `convo/`.

use std::path::PathBuf;

use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::paths::{read_json, write_json, ClankerPaths};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    pub at: DateTime<Utc>,
    /// Model that wrote this message (assistant messages only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Display names of peers that helped produce this message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub helpers: Vec<String>,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            at: Utc::now(),
            model: None,
            helpers: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Last model used in this chat.
    #[serde(default)]
    pub model: Option<String>,
    /// When true, prompts in this chat never leave this PC.
    #[serde(default)]
    pub local_only: bool,
    /// Every peer that helped on any message in this chat.
    #[serde(default)]
    pub peers_helped: Vec<String>,
    pub messages: Vec<Message>,
}

impl Conversation {
    pub fn new(title: impl Into<String>) -> Self {
        let now = Utc::now();
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            title: title.into(),
            created_at: now,
            updated_at: now,
            model: None,
            local_only: false,
            peers_helped: vec![],
            messages: vec![],
        }
    }

    pub fn push(&mut self, msg: Message) {
        if let Some(m) = &msg.model {
            self.model = Some(m.clone());
        }
        for h in &msg.helpers {
            if !self.peers_helped.contains(h) {
                self.peers_helped.push(h.clone());
            }
        }
        if self.title.is_empty() || self.title == "New chat" {
            if msg.role == Role::User {
                self.title = title_from(&msg.content);
            }
        }
        self.messages.push(msg);
        self.updated_at = Utc::now();
    }
}

fn title_from(text: &str) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("New chat")
        .trim();
    let mut t: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        t.push('…');
    }
    t
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationSummary {
    pub id: String,
    pub title: String,
    pub updated_at: DateTime<Utc>,
    pub message_count: usize,
    pub local_only: bool,
}

/// Reads and writes chats in `convo/`.
#[derive(Debug, Clone)]
pub struct ConvoStore {
    dir: PathBuf,
}

impl ConvoStore {
    pub fn new(paths: &ClankerPaths) -> Self {
        Self {
            dir: paths.convo_dir(),
        }
    }

    fn file(&self, id: &str) -> Result<PathBuf> {
        // ids are uuids; refuse anything that could escape the folder.
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            bail!("invalid chat id");
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    pub fn save(&self, c: &Conversation) -> Result<()> {
        write_json(&self.file(&c.id)?, c)
    }

    pub fn load(&self, id: &str) -> Result<Option<Conversation>> {
        read_json(&self.file(id)?)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let f = self.file(id)?;
        if f.exists() {
            std::fs::remove_file(f)?;
        }
        Ok(())
    }

    /// All chats, newest first. Unreadable files are skipped, not fatal.
    pub fn list(&self) -> Result<Vec<ConversationSummary>> {
        let mut out = vec![];
        let rd = match std::fs::read_dir(&self.dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e.into()),
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(Some(c)) = read_json::<Conversation>(&p) {
                out.push(ConversationSummary {
                    id: c.id,
                    title: c.title,
                    updated_at: c.updated_at,
                    message_count: c.messages.len(),
                    local_only: c.local_only,
                });
            }
        }
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_reopen_list_delete() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ClankerPaths::new(dir.path());
        paths.ensure().unwrap();
        let store = ConvoStore::new(&paths);

        let mut c = Conversation::new("New chat");
        c.push(Message::new(Role::User, "How do I bake bread?\nThanks"));
        let mut reply = Message::new(Role::Assistant, "Flour, water, salt, yeast.");
        reply.model = Some("qwen-7b".into());
        reply.helpers = vec!["alice".into()];
        c.push(reply);
        assert_eq!(c.title, "How do I bake bread?");
        assert_eq!(c.peers_helped, vec!["alice".to_string()]);
        store.save(&c).unwrap();

        let back = store.load(&c.id).unwrap().unwrap();
        assert_eq!(back, c);
        let list = store.list().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].message_count, 2);

        store.delete(&c.id).unwrap();
        assert!(store.load(&c.id).unwrap().is_none());
    }

    #[test]
    fn rejects_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConvoStore::new(&ClankerPaths::new(dir.path()));
        assert!(store.load("../secret").is_err());
        assert!(store.delete("..\\x").is_err());
    }
}
