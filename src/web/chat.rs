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
    let agent = running.agent(config, home, CHAT_SESSION, CHAT_WINDOW);
    Ok(Some((agent, running.session_id)))
}
