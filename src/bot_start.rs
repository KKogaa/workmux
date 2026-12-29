use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::command::orchestrator::is_command_on_path;
use crate::command::set_window_status::pane_of_this_process;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    Person,
    Chat {
        bot_id: String,
        pane_id: String,
    },
    Work {
        owner: BotOwner,
        orchestrator: bool,
        pane_id: String,
    },
}

impl Caller {
    pub fn bot_id(&self) -> Option<&str> {
        match self {
            Self::Person => None,
            Self::Chat { bot_id, .. } => Some(bot_id),
            Self::Work { owner, .. } => Some(&owner.bot_id),
        }
    }
}

struct Marks {
    chats: HashMap<String, String>,
    work: HashMap<String, BotPane>,
}

impl Marks {
    fn read(mux: &dyn Multiplexer) -> Result<Self> {
        let chats = mux.bot_chat_panes()?;
        let work = mux.bot_owned_panes()?;
        Ok(Self {
            chats: chats
                .into_iter()
                .map(|(bot_id, chat)| (chat.pane_id, bot_id))
                .collect(),
            work: work
                .into_iter()
                .map(|pane| (pane.pane_id.clone(), pane))
                .collect(),
        })
    }

    fn is_empty(&self) -> bool {
        self.chats.is_empty() && self.work.is_empty()
    }

    fn caller_in(&self, pane_id: &str) -> Result<Caller> {
        if let Some(bot_id) = self.chats.get(pane_id) {
            return Ok(Caller::Chat {
                bot_id: bot_id.clone(),
                pane_id: pane_id.to_string(),
            });
        }
        let Some(pane) = self.work.get(pane_id) else {
            return Ok(Caller::Person);
        };
        let owner = BotOwner::decode(&pane.owner)
            .with_context(|| format!("The bot mark on window '{}' can't be read", pane.window))?;
        Ok(Caller::Work {
            owner,
            orchestrator: pane.orchestrator,
            pane_id: pane_id.to_string(),
        })
    }
}

pub fn caller(mux: &dyn Multiplexer) -> Result<Caller> {
    find_caller(mux).context("Can't tell whether a bot is asking, so nothing was done")
}

fn find_caller(mux: &dyn Multiplexer) -> Result<Caller> {
    if !has_tmux_server(mux)? {
        return Ok(Caller::Person);
    }
    let marks = Marks::read(mux)?;
    if marks.is_empty() {
        return Ok(Caller::Person);
    }
    let caller_in = |pane_id: Option<String>| match pane_id {
        Some(pane_id) => marks.caller_in(&pane_id),
        None => Ok(Caller::Person),
    };
    let by_process = caller_in(pane_of_this_process(mux)?)?;
    let by_variable = caller_in(mux.current_pane_id())?;
    match (by_process.bot_id(), by_variable.bot_id()) {
        (Some(process), Some(variable)) if process != variable => {
            bail!("This command runs in the window of one bot and names the window of another")
        }
        (None, Some(_)) => Ok(by_variable),
        _ => Ok(by_process),
    }
}

pub fn refuse_bots(mux: &dyn Multiplexer, action: &str) -> Result<()> {
    if caller(mux)? == Caller::Person {
        return Ok(());
    }
    bail!("Only a person can {action}. Ask them to run this in their own terminal.")
}

#[cfg(test)]
#[path = "bot_start_tests.rs"]
mod tests;
