use std::path::Path;

use anyhow::Result;
use serde::Serialize;

use super::agents::AgentCard;
use crate::command::chat::{self, CHAT_SESSION, CHAT_WINDOW};
use crate::config::Config;
use crate::multiplexer::{AgentPane, Multiplexer};
use crate::state::StateStore;

pub const UNSENT: &str = "Not sent. The dashboard has unsent text in this chat. \
                      Send or clear it there, then try again.";
pub const UNREADABLE: &str = "Not sent. Could not read the chat's input box. \
                          Send it from the dashboard instead.";

#[derive(Serialize, Clone, Default)]
pub struct ChatStatus {
    pub supported: bool,
    pub harness: String,
    pub chat: Option<AgentCard>,
}

#[derive(Serialize, Clone)]
pub struct ChatStarted {
    pub pane_id: String,
    pub not_resumed: Option<&'static str>,
}

pub fn running_agent(
    mux: &dyn Multiplexer,
    store: &StateStore,
    config: &Config,
    home: &Path,
) -> Result<Option<(AgentPane, Option<String>)>> {
    let Some(running) = chat::running(mux, store)? else {
        return Ok(None);
    };
    let state = running.state.as_ref();
    let agent = AgentPane {
        name: None,
        session: CHAT_SESSION.to_string(),
        window_name: CHAT_WINDOW.to_string(),
        pane_id: running.pane_id,
        window_id: String::new(),
        window_index: None,
        path: state.map_or_else(|| home.to_path_buf(), |s| s.workdir.clone()),
        pane_title: state.and_then(|s| s.pane_title.clone()),
        status: state.and_then(|s| s.status),
        status_ts: state.and_then(|s| s.status_ts),
        activity_ts: state.and_then(|s| s.activity_ts()),
        updated_ts: state.map(|s| s.updated_ts),
        window_cmd: None,
        agent_command: state.map(|s| s.command.clone()),
        agent_kind: state
            .and_then(|s| s.agent_kind.clone())
            .or_else(|| Some(config.chat.harness().to_string())),
        label: None,
        parent: None,
        codemaxxing: false,
        waiting_reason: state.and_then(|s| s.waiting_reason.clone()),
        prompt: None,
        remote: None,
    };
    Ok(Some((agent, running.session_id)))
}
