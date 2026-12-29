use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use serde::Serialize;

use crate::bot_store::{Bot, BotStore, Damaged};
use crate::command::bot_chat::ChatStatus;
use crate::command::foreman_policy::pane_runs;
use crate::command::foreman_state::{ForemanState, state};
use crate::command::foreman_store::{Decision, InFlight, Store};
use crate::multiplexer::{LivePaneInfo, Multiplexer};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AnyBot {
    Chat(ChatBot),
    Foreman(ForemanBot),
}

impl AnyBot {
    pub fn name(&self) -> &str {
        match self {
            Self::Chat(chat) => &chat.bot.name,
            Self::Foreman(bot) => &bot.name,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Chat(chat) => &chat.bot.id,
            Self::Foreman(bot) => &bot.id,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatBot {
    #[serde(flatten)]
    pub bot: Bot,
    pub chat: ChatStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct ForemanBot {
    pub id: String,
    pub name: String,
    pub job: String,
    pub repos: [PathBuf; 1],
    pub dir: PathBuf,
    #[serde(flatten)]
    pub state: ForemanState,
    pub cycle: u64,
    pub work: Vec<Work>,
    pub parked: Vec<String>,
    pub last_decision: Option<Decision>,
}

impl ForemanBot {
    pub fn store(&self) -> Store {
        Store::at(self.dir.clone())
    }

    pub fn repo(&self) -> &Path {
        &self.repos[0]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Work {
    pub item: String,
    pub window: String,
    pub pane_id: String,
    pub status: WorkStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkStatus {
    Alive,
    Gone,
    Unknown,
}

pub struct Foremen {
    pub bots: Vec<ForemanBot>,
    pub damaged: Vec<Damaged>,
}

type LoopLookup = Box<dyn Fn(&str) -> Option<String>>;

pub struct Windows {
    panes: Option<HashMap<String, LivePaneInfo>>,
    loop_of: LoopLookup,
}

impl Windows {
    pub fn from_mux(mux: Arc<dyn Multiplexer>) -> Self {
        let panes = match mux.is_running() {
            Ok(false) => Some(HashMap::new()),
            Ok(true) => mux
                .get_all_live_pane_info_strict()
                .inspect_err(
                    |error| tracing::debug!(%error, "could not read live panes for foreman bots"),
                )
                .ok(),
            Err(error) => {
                tracing::debug!(%error, "could not check whether multiplexer server is running");
                None
            }
        };
        Self {
            panes,
            loop_of: Box::new(move |pane_id| mux.pane_foreman_loop(pane_id)),
        }
    }

    #[cfg(test)]
    pub(crate) fn fake(
        panes: Option<HashMap<String, LivePaneInfo>>,
        loop_of: impl Fn(&str) -> Option<String> + 'static,
    ) -> Self {
        Self {
            panes,
            loop_of: Box::new(loop_of),
        }
    }

    fn work_status(&self, flight: &InFlight, loop_id: &str, loop_alive: bool) -> WorkStatus {
        let Some(panes) = &self.panes else {
            return WorkStatus::Unknown;
        };
        if flight.window.is_empty() {
            return if loop_alive {
                WorkStatus::Unknown
            } else {
                WorkStatus::Gone
            };
        }
        if !pane_runs(flight, panes) {
            return WorkStatus::Gone;
        }
        if (self.loop_of)(&flight.pane_id).is_some_and(|owner| owner != loop_id) {
            return WorkStatus::Gone;
        }
        WorkStatus::Alive
    }
}

#[allow(clippy::large_enum_variant)]
pub enum Pick {
    Chat(String),
    Foreman(ForemanBot),
}

pub fn foremen(state_dir: &Path, windows: &Windows) -> Result<Foremen> {
    let mut bots = Vec::new();
    let mut damaged = Vec::new();
    for store in Store::all(state_dir)? {
        match load_foreman(state_dir, &store, windows) {
            Ok(Some(bot)) => bots.push(bot),
            Ok(None) => {}
            Err(error) => damaged.push(Damaged {
                dir: store.dir().to_path_buf(),
                error: format!("{error:#}"),
            }),
        }
    }
    bots.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
    Ok(Foremen { bots, damaged })
}

fn load_foreman(state_dir: &Path, store: &Store, windows: &Windows) -> Result<Option<ForemanBot>> {
    let Some(record) = store.load()? else {
        return Ok(None);
    };
    if Store::for_repo(state_dir, &record.repo).dir() != store.dir() {
        tracing::debug!(
            dir = %store.dir().display(),
            repo = %record.repo.display(),
            "skipping copied foreman state directory"
        );
        return Ok(None);
    }
    let loop_alive = store.loop_alive()?;
    let name = record
        .repo
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let work = record
        .in_flight
        .iter()
        .map(|flight| Work {
            item: flight.item.clone(),
            window: flight.window.clone(),
            pane_id: flight.pane_id.clone(),
            status: windows.work_status(flight, &record.loop_id, loop_alive),
        })
        .collect();
    Ok(Some(ForemanBot {
        id: record.loop_id.clone(),
        name,
        job: record.objective.clone(),
        repos: [record.repo.clone()],
        dir: store.dir().to_path_buf(),
        state: state(&record, loop_alive),
        cycle: record.cycle,
        work,
        parked: record.parked.clone(),
        last_decision: record.last_decision.clone(),
    }))
}

pub fn pick(store: &BotStore, foremen: Vec<ForemanBot>, key: &str) -> Result<Pick> {
    let listing = store.list()?;
    if let Some(picked) = pick_by_id(&listing.bots, &listing.damaged, &foremen, key)? {
        return Ok(picked);
    }
    if let Some(picked) = pick_by_name(&listing.bots, foremen, key)? {
        return Ok(picked);
    }
    store.resolve(key).map(Pick::Chat)
}

fn pick_by_id(
    chats: &[Bot],
    damaged: &[Damaged],
    foremen: &[ForemanBot],
    key: &str,
) -> Result<Option<Pick>> {
    let chat_id = chats
        .iter()
        .find(|bot| bot.id == key)
        .map(|bot| bot.id.as_str())
        .or_else(|| {
            damaged
                .iter()
                .find(|entry| entry.dir.file_name().and_then(|n| n.to_str()) == Some(key))
                .map(|_| key)
        });
    let foreman = foremen.iter().find(|bot| bot.id == key);
    match (chat_id, foreman) {
        (Some(id), Some(bot)) => {
            bail!(
                "More than one bot has id '{key}': chat '{id}', foreman '{}'",
                bot.id
            )
        }
        (Some(id), None) => Ok(Some(Pick::Chat(id.to_string()))),
        (None, Some(bot)) => Ok(Some(Pick::Foreman(bot.clone()))),
        (None, None) => Ok(None),
    }
}

fn pick_by_name(chats: &[Bot], foremen: Vec<ForemanBot>, key: &str) -> Result<Option<Pick>> {
    let chat_ids: Vec<String> = chats
        .iter()
        .filter(|bot| bot.name == key)
        .map(|bot| bot.id.clone())
        .collect();
    let matching_foremen: Vec<ForemanBot> =
        foremen.into_iter().filter(|bot| bot.name == key).collect();
    let total = chat_ids.len() + matching_foremen.len();
    if total == 0 {
        return Ok(None);
    }
    if total > 1 {
        let mut ids = chat_ids;
        ids.extend(matching_foremen.iter().map(|bot| bot.id.clone()));
        bail!("More than one bot is named '{key}': {}", ids.join(", "));
    }
    if let Some(id) = chat_ids.into_iter().next() {
        return Ok(Some(Pick::Chat(id)));
    }
    Ok(matching_foremen.into_iter().next().map(Pick::Foreman))
}

#[cfg(test)]
#[path = "bots_tests.rs"]
mod tests;
