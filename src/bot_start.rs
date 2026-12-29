use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::command::orchestrator::is_command_on_path;
use crate::multiplexer::{BotPane, Multiplexer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    Direct,
    Orchestrator,
}

impl Link {
    fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Orchestrator => "orchestrator",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [Self::Direct, Self::Orchestrator]
            .into_iter()
            .find(|link| link.as_str() == value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Worker,
    Orchestrator,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Orchestrator => "orchestrator",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotOwner {
    pub bot_id: String,
    pub link: Link,
    pub work_id: String,
}

impl BotOwner {
    pub fn encode(&self) -> String {
        format!("{}:{}:{}", self.bot_id, self.link.as_str(), self.work_id)
    }

    pub fn decode(value: &str) -> Option<Self> {
        let (bot_id, rest) = value.trim().split_once(':')?;
        let (link, work_id) = rest.split_once(':')?;
        if !is_id(bot_id) || !is_id(work_id) {
            return None;
        }
        Some(Self {
            bot_id: bot_id.to_string(),
            link: Link::parse(link)?,
            work_id: work_id.to_string(),
        })
    }
}

fn is_id(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

pub struct OwnedPane {
    pub owner: BotOwner,
    pub pane: BotPane,
}

impl OwnedPane {
    pub fn kind(&self) -> Kind {
        if self.pane.orchestrator {
            Kind::Orchestrator
        } else {
            Kind::Worker
        }
    }
}

pub fn has_tmux_server(mux: &dyn Multiplexer) -> Result<bool> {
    if mux.name() != "tmux" {
        return Ok(false);
    }
    match mux.is_running() {
        Err(_) if !is_command_on_path("tmux") => Ok(false),
        answer => answer,
    }
}

pub fn owned_panes(mux: &dyn Multiplexer) -> Result<Vec<OwnedPane>> {
    if !has_tmux_server(mux)? {
        return Ok(Vec::new());
    }
    mux.bot_owned_panes()?
        .into_iter()
        .map(|pane| {
            let owner = BotOwner::decode(&pane.owner).with_context(|| {
                format!("The bot mark on window '{}' can't be read", pane.window)
            })?;
            Ok(OwnedPane { owner, pane })
        })
        .collect()
}

pub fn owner_of_pane(mux: &dyn Multiplexer, pane_id: &str) -> Option<BotOwner> {
    let panes = mux
        .bot_owned_panes()
        .inspect_err(|error| tracing::warn!(%error, pane_id, "could not read the pane's bot mark"))
        .ok()?;
    let pane = panes.into_iter().find(|pane| pane.pane_id == pane_id)?;
    BotOwner::decode(&pane.owner)
}

#[cfg(test)]
#[path = "bot_start_tests.rs"]
mod tests;
