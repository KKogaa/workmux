use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use serde::Serialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::bot_start::{self, Kind, Link, OwnedPane};
use crate::bot_store::{Bot, BotStore, Damaged};
use crate::command::bot_chat::ChatStatus;
use crate::command::foreman_state::{ForemanState, state};
use crate::command::foreman_store::{Decision, InFlight, Store};
use crate::command::orchestrator;
use crate::issue_ref::IssueRef;
use crate::multiplexer::{AgentStatus, LivePaneInfo, Multiplexer};
use crate::state::{PaneKey, StateStore};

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
    pub work: Option<Vec<BotWork>>,
    pub updates: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BotWork {
    pub id: String,
    pub kind: Kind,
    pub window: String,
    pub pane_id: String,
    pub dir: PathBuf,
    pub state: Option<AgentStatus>,
    pub since: Option<u64>,
    pub runs: bool,
    pub through_orchestrator: bool,
    pub issue: Option<IssueRef>,
    #[serde(skip)]
    pub from_person: bool,
}

pub struct WorkByBot(Option<HashMap<String, Vec<BotWork>>>);

impl WorkByBot {
    pub fn read(mux: &dyn Multiplexer, agents: &StateStore) -> Self {
        if mux.name() != "tmux" {
            return Self(None);
        }
        Self(
            work_by_bot(mux, agents)
                .inspect_err(|error| tracing::warn!(%error, "could not read the work of bots"))
                .ok(),
        )
    }

    pub fn take(&mut self, bot_id: &str) -> Option<Vec<BotWork>> {
        Some(self.0.as_mut()?.remove(bot_id).unwrap_or_default())
    }
}

fn work_by_bot(
    mux: &dyn Multiplexer,
    agents: &StateStore,
) -> Result<HashMap<String, Vec<BotWork>>> {
    let mut panes_by_work: BTreeMap<String, Vec<OwnedPane>> = BTreeMap::new();
    bot_start::owned_panes(mux)?.into_iter().for_each(|owned| {
        let work = panes_by_work.entry(owned.owner.encode()).or_default();
        work.push(owned);
    });
    let boot_id = if panes_by_work.is_empty() {
        None
    } else {
        mux.server_boot_id()?
    };
    let status_of = |owned: &OwnedPane| -> Result<Option<(AgentStatus, Option<u64>)>> {
        let key = PaneKey {
            backend: mux.name().to_string(),
            instance: mux.instance_id(),
            pane_id: owned.pane.pane_id.clone(),
        };
        let state = agents.get_agent(&key)?;
        Ok(state
            .filter(|state| state.boot_id == boot_id)
            .and_then(|state| Some((state.status?, state.status_ts))))
    };
    let mut found: HashMap<String, Vec<BotWork>> = HashMap::new();
    for panes in panes_by_work.into_values() {
        let (bot_id, work) = one_work(panes, &status_of)?;
        found.entry(bot_id).or_default().push(work);
    }
    Ok(found)
}

fn one_work(
    panes: Vec<OwnedPane>,
    status_of: &impl Fn(&OwnedPane) -> Result<Option<(AgentStatus, Option<u64>)>>,
) -> Result<(String, BotWork)> {
    let now = bot_start::unix_now();
    let runs = panes.iter().any(|owned| owned.runs(now));
    let mut seen = panes
        .into_iter()
        .map(|owned| Ok((status_of(&owned)?, owned)))
        .collect::<Result<Vec<_>>>()?;
    let with_agent = seen.iter().position(|(state, _)| state.is_some());
    let (state, owned) = seen.swap_remove(with_agent.unwrap_or_default());
    let kind = owned.kind();
    Ok((
        owned.owner.bot_id,
        BotWork {
            id: owned.owner.work_id,
            kind,
            window: owned.pane.window,
            pane_id: owned.pane.pane_id,
            dir: owned.pane.dir,
            state: state.map(|(status, _)| status),
            since: state.and_then(|(_, since)| since),
            runs,
            through_orchestrator: owned.owner.link == Link::Orchestrator,
            issue: owned.owner.issue,
            from_person: owned.owner.from_person,
        },
    ))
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

type LoopLookup<'a> = Box<dyn Fn(&str) -> Option<String> + 'a>;

pub struct Windows<'a> {
    panes: Option<HashMap<String, LivePaneInfo>>,
    loop_of: LoopLookup<'a>,
    now: i64,
}

impl<'a> Windows<'a> {
    pub fn from_mux(mux: Arc<dyn Multiplexer>) -> Self {
        let panes = read_live_panes(mux.as_ref());
        Self {
            panes,
            loop_of: Box::new(move |pane_id| mux.pane_foreman_loop(pane_id)),
            now: bot_start::unix_now(),
        }
    }

    pub fn borrowing(mux: &'a dyn Multiplexer) -> Self {
        let panes = read_live_panes(mux);
        Self {
            panes,
            loop_of: Box::new(move |pane_id| mux.pane_foreman_loop(pane_id)),
            now: bot_start::unix_now(),
        }
    }

    pub(crate) fn at(mut self, now: i64) -> Self {
        self.now = now;
        self
    }

    #[cfg(test)]
    pub(crate) fn fake(
        panes: Option<HashMap<String, LivePaneInfo>>,
        loop_of: impl Fn(&str) -> Option<String> + 'a,
    ) -> Self {
        Self {
            panes,
            loop_of: Box::new(loop_of),
            now: bot_start::unix_now(),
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
        if let Some(pane) = panes.get(&flight.pane_id)
            && pane.window.as_deref() == Some(flight.window.as_str())
        {
            let other_foreman =
                (self.loop_of)(&flight.pane_id).is_some_and(|owner| owner != loop_id);
            if !other_foreman
                && (!orchestrator::is_shell_command(pane.current_command.as_deref())
                    || flight_just_started(flight, self.now))
            {
                return WorkStatus::Alive;
            }
        }
        self.restored_status(panes, flight, loop_id)
    }

    fn restored_status(
        &self,
        panes: &HashMap<String, LivePaneInfo>,
        flight: &InFlight,
        loop_id: &str,
    ) -> WorkStatus {
        let mut saw_untagged = false;
        for (pane_id, pane) in panes {
            if pane_id == &flight.pane_id
                || pane.window.as_deref() != Some(flight.window.as_str())
                || orchestrator::is_shell_command(pane.current_command.as_deref())
            {
                continue;
            }
            match (self.loop_of)(pane_id).as_deref() {
                Some(owner) if owner == loop_id => return WorkStatus::Alive,
                None => saw_untagged = true,
                Some(_) => {}
            }
        }
        if saw_untagged {
            WorkStatus::Unknown
        } else {
            WorkStatus::Gone
        }
    }
}

fn read_live_panes(mux: &dyn Multiplexer) -> Option<HashMap<String, LivePaneInfo>> {
    match mux.is_running() {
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
    }
}

fn flight_just_started(flight: &InFlight, now: i64) -> bool {
    let parse = |raw: &str| {
        OffsetDateTime::parse(raw, &Rfc3339)
            .ok()
            .map(OffsetDateTime::unix_timestamp)
    };
    let latest = parse(&flight.started_at)
        .into_iter()
        .chain(flight.restored_at.as_deref().and_then(parse))
        .max();
    latest.is_some_and(|started| bot_start::just_started(started, now))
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
