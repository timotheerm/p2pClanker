//! User settings, stored in `config/settings.json`.

use anyhow::Result;
use chrono::{Local, Timelike};
use serde::{Deserialize, Serialize};

use crate::paths::{read_json, write_json, ClankerPaths};

/// Where chat completions come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LlmBackend {
    /// The bundled llama.cpp server, started and supervised by the app (the default).
    Managed,
    /// Any OpenAI-compatible server the user already runs (for example Ollama at
    /// `http://127.0.0.1:11434/v1`). Handy for development.
    External { base_url: String, model: String },
}

/// Hours of the day (local time) during which this PC accepts work from peers.
/// `start == end` means all day. Wraps past midnight when `start > end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkHours {
    pub start_hour: u8,
    pub end_hour: u8,
}

impl WorkHours {
    pub fn contains(&self, hour: u8) -> bool {
        let (s, e) = (self.start_hour % 24, self.end_hour % 24);
        if s == e {
            true
        } else if s < e {
            hour >= s && hour < e
        } else {
            hour >= s || hour < e
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Name shown to other members ("working for <name>").
    pub display_name: String,
    /// Cap on the models folder, in GB.
    pub disk_budget_gb: f64,
    /// A registry model id the user pinned; overrides the automatic pick.
    pub pinned_model: Option<String>,
    /// Let this PC work for other members.
    pub work_for_others: bool,
    /// Hours this PC accepts work; `None` = any time.
    pub work_hours: Option<WorkHours>,
    /// Upper bound on the share of time this PC spends on peers' work (1-100).
    pub max_gpu_percent: u8,
    /// Pause button: refuse all peer work while set.
    pub paused: bool,
    /// Allow abliterated models on this PC (opt-in, also asked at invite time).
    pub allow_abliterated: bool,
    /// Send no prompt to peers by default for new chats.
    pub local_only_default: bool,
    pub llm_backend: LlmBackend,
    /// Where the signed model registry is fetched from.
    pub registry_url: String,
    /// Opt-in local crash reports (written to `config/crash/`, never uploaded).
    pub crash_reports: bool,
}

pub const DEFAULT_REGISTRY_URL: &str =
    "https://raw.githubusercontent.com/timotheerm/p2pClanker/main/registry/registry.signed.json";

impl Default for Settings {
    fn default() -> Self {
        Self {
            display_name: whoami(),
            disk_budget_gb: 50.0,
            pinned_model: None,
            work_for_others: false,
            work_hours: None,
            max_gpu_percent: 80,
            paused: false,
            allow_abliterated: false,
            local_only_default: false,
            llm_backend: LlmBackend::Managed,
            registry_url: DEFAULT_REGISTRY_URL.to_string(),
            crash_reports: false,
        }
    }
}

fn whoami() -> String {
    std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "me".to_string())
}

impl Settings {
    pub fn load(paths: &ClankerPaths) -> Result<Self> {
        Ok(read_json(&paths.settings_json())?.unwrap_or_default())
    }

    pub fn save(&self, paths: &ClankerPaths) -> Result<()> {
        write_json(&paths.settings_json(), self)
    }

    /// Whether this PC currently accepts work from peers.
    pub fn accepting_work_now(&self) -> bool {
        self.accepting_work_at(Local::now().hour() as u8)
    }

    pub fn accepting_work_at(&self, hour: u8) -> bool {
        self.work_for_others
            && !self.paused
            && self.max_gpu_percent > 0
            && self.work_hours.map(|w| w.contains(hour)).unwrap_or(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_hours_wrap() {
        let day = WorkHours {
            start_hour: 9,
            end_hour: 17,
        };
        assert!(day.contains(9) && day.contains(16) && !day.contains(17) && !day.contains(3));
        let night = WorkHours {
            start_hour: 22,
            end_hour: 6,
        };
        assert!(night.contains(23) && night.contains(2) && !night.contains(12));
        assert!(WorkHours {
            start_hour: 0,
            end_hour: 0
        }
        .contains(13));
    }

    #[test]
    fn accepting_work_rules() {
        let mut s = Settings::default();
        assert!(!s.accepting_work_at(12), "off by default");
        s.work_for_others = true;
        assert!(s.accepting_work_at(12));
        s.paused = true;
        assert!(!s.accepting_work_at(12));
        s.paused = false;
        s.work_hours = Some(WorkHours {
            start_hour: 20,
            end_hour: 23,
        });
        assert!(!s.accepting_work_at(12) && s.accepting_work_at(21));
    }

    #[test]
    fn defaults_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ClankerPaths::new(dir.path());
        let s = Settings::load(&paths).unwrap();
        assert_eq!(s.disk_budget_gb, 50.0);
        let mut s2 = s.clone();
        s2.llm_backend = LlmBackend::External {
            base_url: "http://x/v1".into(),
            model: "m".into(),
        };
        s2.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), s2);
    }
}
