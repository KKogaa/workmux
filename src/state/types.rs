use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(crate) const FILENAME_ENCODE_SET: &AsciiSet =
    &CONTROLS.add(b'/').add(b'\\').add(b':').add(b'%');

use crate::bot_start::BotOwner;
use crate::multiplexer::types::{AgentPane, AgentStatus, OrchestratorRef, RemoteAgent, RemoteRef};

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Hash)]
pub struct PaneKey {
    pub backend: String,

    pub instance: String,

    pub pane_id: String,
}

impl PaneKey {
    pub fn to_filename(&self) -> String {
        let safe_instance = utf8_percent_encode(&self.instance, FILENAME_ENCODE_SET).to_string();
        let safe_pane_id = utf8_percent_encode(&self.pane_id, FILENAME_ENCODE_SET).to_string();
        format!("{}__{}__{}.json", self.backend, safe_instance, safe_pane_id)
    }

    #[allow(dead_code)]
    pub fn from_filename(filename: &str) -> Option<Self> {
        let stem = filename.strip_suffix(".json")?;
        let parts: Vec<&str> = stem.splitn(3, "__").collect();
        if parts.len() == 3 {
            Some(PaneKey {
                backend: parts[0].to_string(),
                instance: percent_decode_str(parts[1])
                    .decode_utf8_lossy()
                    .into_owned(),
                pane_id: percent_decode_str(parts[2])
                    .decode_utf8_lossy()
                    .into_owned(),
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct OrchestratorStateMeta {
    pub harness: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub window_name: String,
    #[serde(default)]
    pub codemaxxing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreman_loop: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TurnFrom {
    Person,
    Update,
    Bot,
}

/// Older binaries skip an agent whose `turn_from` they don't know, so a bot's turn has its own key.
mod stored_turn {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::TurnFrom;

    #[derive(Serialize, Deserialize)]
    struct Stored {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_from: Option<TurnFrom>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        turn_from_bot: bool,
    }

    pub fn serialize<S: Serializer>(
        turn: &Option<TurnFrom>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        Stored {
            turn_from: turn.filter(|turn| *turn != TurnFrom::Bot),
            turn_from_bot: *turn == Some(TurnFrom::Bot),
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<TurnFrom>, D::Error> {
        let stored = Stored::deserialize(deserializer)?;
        Ok(if stored.turn_from_bot {
            Some(TurnFrom::Bot)
        } else {
            stored.turn_from
        })
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AgentState {
    pub pane_key: PaneKey,

    pub workdir: PathBuf,

    pub status: Option<AgentStatus>,

    pub status_ts: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_ts: Option<u64>,

    pub pane_title: Option<String>,

    pub pane_pid: u32,

    pub command: String,

    pub updated_ts: u64,

    #[serde(default)]
    pub window_name: Option<String>,

    #[serde(default)]
    pub session_name: Option<String>,

    #[serde(default)]
    pub boot_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<OrchestratorRef>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<BotOwner>,

    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codemaxxing: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,

    #[serde(flatten, with = "stored_turn")]
    pub turn_from: Option<TurnFrom>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteRef>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_token: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator: Option<OrchestratorStateMeta>,
}

impl AgentState {
    pub fn activity_ts(&self) -> Option<u64> {
        self.activity_ts
            .or(self.status_ts)
            .or_else(|| self.status.is_none().then_some(self.updated_ts))
    }

    pub fn to_agent_pane(&self, session: String, window_name: String) -> AgentPane {
        AgentPane {
            name: match &self.remote {
                Some(at) => Some(crate::remote::agents::detached_pane_id(&at.ws_id, at.pane)),
                None => self.name.clone(),
            },
            session,
            window_name,
            pane_id: self.pane_key.pane_id.clone(),
            window_id: String::new(),
            window_index: None,
            path: self.workdir.clone(),
            pane_title: self.pane_title.clone(),
            status: self.status,
            status_ts: self.status_ts,
            activity_ts: self.activity_ts(),
            updated_ts: Some(self.updated_ts),
            window_cmd: None,
            agent_command: Some(self.command.clone()),
            agent_kind: self.agent_kind.clone(),
            label: self.label.clone(),
            parent: self.parent.clone(),
            codemaxxing: self.codemaxxing,
            prompt: self.prompt.clone(),
            waiting_reason: self.waiting_reason.clone(),
            remote: self.remote.clone().map(RemoteAgent::new),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct GlobalSettings {
    pub sort_mode: String,

    pub preview_size: Option<u8>,

    pub last_pane_id: Option<String>,

    #[serde(default)]
    pub graph_show_ended: Option<bool>,

    #[serde(default)]
    pub graph_density: Option<String>,

    #[serde(default)]
    pub worktree_sort_mode: Option<String>,

    #[serde(default)]
    pub last_done_cycle: Option<LastDoneCycleState>,

    #[serde(default)]
    pub sidebar_layout: Option<String>,

    #[serde(default)]
    pub sidebar_width: Option<u16>,

    #[serde(default)]
    pub sidebar_height: Option<u16>,

    #[serde(default)]
    pub sidebar_filter: Option<String>,

    #[serde(default)]
    pub sidebar_group_by: Option<String>,

    #[serde(default)]
    pub sidebar_hint_version: Option<String>,

    #[serde(default)]
    pub sidebar_hint_since: Option<u64>,

    #[serde(default)]
    pub sidebar_hint_dismissed: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct LastDoneCycleState {
    pub target: PaneKey,
    pub head_ts: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct RuntimeState {
    #[serde(default)]
    pub interrupted_pane_ids: std::collections::HashSet<String>,

    pub updated_ts: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_state(status: Option<&str>, status_ts: Option<u64>, updated_ts: u64) -> AgentState {
        serde_json::from_value(serde_json::json!({
            "pane_key": {
                "backend": "tmux",
                "instance": "default",
                "pane_id": "%1"
            },
            "workdir": "/tmp/project",
            "status": status,
            "status_ts": status_ts,
            "pane_title": null,
            "pane_pid": 123,
            "command": "node",
            "updated_ts": updated_ts,
            "window_name": "wm-test",
            "session_name": "main",
            "boot_id": null
        }))
        .unwrap()
    }

    #[test]
    fn orchestrator_meta_round_trips_and_is_omitted_when_absent() {
        let mut state = legacy_state(None, None, 200);
        assert_eq!(state.orchestrator, None);
        let json = serde_json::to_value(&state).unwrap();
        assert!(json.get("orchestrator").is_none());

        state.orchestrator = Some(OrchestratorStateMeta {
            harness: "claude".to_string(),
            model: "sonnet".to_string(),
            effort: None,
            window_name: "orchestrator".to_string(),
            codemaxxing: false,
            foreman_loop: None,
        });
        let json = serde_json::to_string(&state).unwrap();
        let loaded: AgentState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.orchestrator, state.orchestrator);
    }

    #[test]
    fn label_round_trips_and_is_omitted_when_absent() {
        let mut state = legacy_state(Some("working"), Some(100), 200);
        assert_eq!(
            state.label, None,
            "state files from before labels still load"
        );
        let json = serde_json::to_value(&state).unwrap();
        assert!(json.get("label").is_none());

        state.label = Some("developer · sonnet/medium".to_string());
        let json = serde_json::to_string(&state).unwrap();
        let loaded: AgentState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.label.as_deref(), Some("developer · sonnet/medium"));
        let pane = loaded.to_agent_pane("main".into(), "wm-test".into());
        assert_eq!(pane.label.as_deref(), Some("developer · sonnet/medium"));
    }

    #[test]
    fn bot_round_trips_and_is_omitted_when_absent() {
        let mut state = legacy_state(Some("working"), Some(100), 200);
        assert_eq!(state.bot, None, "state files from before bots still load");
        let json = serde_json::to_value(&state).unwrap();
        assert!(json.get("bot").is_none());

        state.bot = BotOwner::decode("abc123:direct:w1");
        let json = serde_json::to_string(&state).unwrap();
        let loaded: AgentState = serde_json::from_str(&json).unwrap();
        assert!(loaded.bot.is_some());
        assert_eq!(loaded.bot, state.bot);
        assert!(
            loaded
                .bot
                .as_ref()
                .is_some_and(|owner| owner.issue.is_none())
        );

        let mut legacy_json = serde_json::to_value(&state).unwrap();
        legacy_json["bot"].as_object_mut().unwrap().remove("issue");
        let from_legacy: AgentState = serde_json::from_value(legacy_json).unwrap();
        assert_eq!(from_legacy.bot, state.bot);
    }

    #[test]
    fn codemaxxing_round_trips_and_is_omitted_when_false() {
        let mut state = legacy_state(Some("working"), Some(100), 200);
        assert!(!state.codemaxxing);
        let json = serde_json::to_value(&state).unwrap();
        assert!(json.get("codemaxxing").is_none());

        state.codemaxxing = true;
        let json = serde_json::to_string(&state).unwrap();
        let loaded: AgentState = serde_json::from_str(&json).unwrap();
        assert!(loaded.codemaxxing);
        let pane = loaded.to_agent_pane("main".into(), "wm-test".into());
        assert!(pane.codemaxxing);
    }

    #[test]
    fn legacy_status_state_uses_status_time_for_activity() {
        let state = legacy_state(Some("done"), Some(100), 200);
        assert_eq!(state.activity_ts, None);
        assert_eq!(state.activity_ts(), Some(100));
        assert_eq!(
            state
                .to_agent_pane("main".into(), "wm-test".into())
                .activity_ts,
            Some(100)
        );
    }

    #[test]
    fn legacy_statusless_registration_uses_update_time_for_activity() {
        let state = legacy_state(None, None, 200);
        assert_eq!(state.activity_ts, None);
        assert_eq!(state.activity_ts(), Some(200));
    }

    #[test]
    fn test_pane_key_to_filename() {
        let key = PaneKey {
            backend: "tmux".to_string(),
            instance: "default".to_string(),
            pane_id: "%1".to_string(),
        };
        assert_eq!(key.to_filename(), "tmux__default__%251.json");
    }

    #[test]
    fn test_pane_key_from_filename() {
        let key = PaneKey::from_filename("tmux__default__%251.json").unwrap();
        assert_eq!(key.backend, "tmux");
        assert_eq!(key.instance, "default");
        assert_eq!(key.pane_id, "%1");
    }

    #[test]
    fn test_pane_key_roundtrip() {
        let original = PaneKey {
            backend: "wezterm".to_string(),
            instance: "mux-123".to_string(),
            pane_id: "tab_5".to_string(),
        };
        let filename = original.to_filename();
        let parsed = PaneKey::from_filename(&filename).unwrap();
        assert_eq!(original, parsed);
    }

    #[test]
    fn test_pane_key_from_invalid_filename() {
        assert!(PaneKey::from_filename("invalid.json").is_none());
        assert!(PaneKey::from_filename("only__two.json").is_none());
        assert!(PaneKey::from_filename("no_extension").is_none());
    }

    #[test]
    fn test_pane_key_with_underscores_in_pane_id() {
        let key = PaneKey {
            backend: "tmux".to_string(),
            instance: "default".to_string(),
            pane_id: "pane_with_underscores".to_string(),
        };
        let filename = key.to_filename();
        let parsed = PaneKey::from_filename(&filename).unwrap();
        assert_eq!(parsed.pane_id, "pane_with_underscores");
    }

    #[test]
    fn test_pane_key_with_socket_path() {
        let key = PaneKey {
            backend: "tmux".to_string(),
            instance: "/private/tmp/tmux-501/default".to_string(),
            pane_id: "%79".to_string(),
        };
        let filename = key.to_filename();
        assert!(!filename.contains('/'));
        let parsed = PaneKey::from_filename(&filename).unwrap();
        assert_eq!(parsed.instance, "/private/tmp/tmux-501/default");
        assert_eq!(parsed.pane_id, "%79");
    }
}
