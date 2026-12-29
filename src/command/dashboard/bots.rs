use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::bot_store::{Bot, BotStore, Damaged};
use crate::command::bot;
use crate::command::bot_chat::{self, ChatStatus};
use crate::command::bots::{AnyBot, ChatBot, ForemanBot, Windows, Work, WorkStatus, foremen};
use crate::command::foreman::PAUSED_BY_USER;
use crate::command::foreman_state::ForemanState;
use crate::command::foreman_store::{Action, Decision, InFlight, Store};
use crate::multiplexer::{AgentPane, AgentStatus, Multiplexer};
use crate::state::StateStore;
use crate::util::format_compact_age;

const RECENT_DECISIONS: usize = 50;

pub struct Loaded {
    pub bots: Vec<LoadedBot>,
    pub damaged: Vec<Damaged>,
    pub chat_agents: Vec<AgentPane>,
}

pub struct LoadedBot {
    pub bot: AnyBot,
    pub foreman: Option<ForemanDetail>,
}

#[derive(Debug, Clone, Default)]
pub struct ForemanDetail {
    pub paused_at: Option<String>,
    pub sleep_reason: Option<String>,
    pub max_orchestrators: Option<usize>,
    pub flights: Vec<InFlight>,
    pub decisions: Vec<Decision>,
    pub last_pause: Option<Decision>,
    pub parked_reason: HashMap<String, String>,
}

#[derive(Default)]
pub struct DecisionLogs {
    entries: HashMap<PathBuf, CachedDecisions>,
    #[cfg(test)]
    reads: usize,
}

struct CachedDecisions {
    stamp: Option<(u64, SystemTime)>,
    decisions: Vec<Decision>,
}

impl DecisionLogs {
    pub fn read(&mut self, store: &Store) -> Vec<Decision> {
        let dir = store.dir().to_path_buf();
        let stamp = store.decisions_stamp();
        if let Some(cached) = self.entries.get(&dir)
            && cached.stamp == stamp
        {
            return cached.decisions.clone();
        }
        #[cfg(test)]
        {
            self.reads += 1;
        }
        let decisions = match store.decisions() {
            Ok(decisions) => decisions,
            Err(error) => {
                tracing::warn!(dir = %dir.display(), %error, "could not read foreman decisions");
                return Vec::new();
            }
        };
        self.entries.insert(
            dir,
            CachedDecisions {
                stamp,
                decisions: decisions.clone(),
            },
        );
        decisions
    }

    #[cfg(test)]
    pub fn reads(&self) -> usize {
        self.reads
    }
}

pub type LoadBots = fn(Arc<dyn Multiplexer>, &Mutex<DecisionLogs>) -> Result<Loaded, String>;

pub fn load_bots(mux: Arc<dyn Multiplexer>, logs: &Mutex<DecisionLogs>) -> Result<Loaded, String> {
    let state_dir = crate::xdg::state_dir().map_err(|error| format!("{error:#}"))?;
    let windows = Windows::from_mux(mux.clone());
    let found = foremen(&state_dir, &windows).map_err(|error| format!("{error:#}"))?;
    let mut damaged = found.damaged;
    let (chat_bots, chat_agents) = load_chat_bots(&state_dir, mux.as_ref(), &mut damaged);

    let mut bots = Vec::with_capacity(found.bots.len() + chat_bots.len());
    for bot in found.bots {
        let foreman = load_foreman_detail(&bot, logs);
        bots.push(LoadedBot {
            bot: AnyBot::Foreman(bot),
            foreman: Some(foreman),
        });
    }
    for bot in chat_bots {
        bots.push(LoadedBot { bot, foreman: None });
    }

    Ok(Loaded {
        bots,
        damaged,
        chat_agents,
    })
}

fn load_chat_bots(
    state_dir: &std::path::Path,
    mux: &dyn Multiplexer,
    damaged: &mut Vec<Damaged>,
) -> (Vec<AnyBot>, Vec<AgentPane>) {
    let store = BotStore::new(state_dir);
    let listing = match store.list() {
        Ok(listing) => listing,
        Err(error) => {
            damaged.push(Damaged {
                dir: state_dir.join("bots"),
                error: format!("{error:#}"),
            });
            return (Vec::new(), Vec::new());
        }
    };
    damaged.extend(listing.damaged);
    let agents = match StateStore::open_read_only() {
        Ok(agents) => agents,
        Err(error) => {
            damaged.push(Damaged {
                dir: state_dir.join("agents"),
                error: format!("{error:#}"),
            });
            let bots = listing
                .bots
                .into_iter()
                .map(|bot| {
                    AnyBot::Chat(ChatBot {
                        bot,
                        chat: ChatStatus::Unknown,
                        work: None,
                        updates: None,
                    })
                })
                .collect();
            return (bots, Vec::new());
        }
    };
    read_chat_bots(mux, &agents, &store, listing.bots)
}

fn read_chat_bots(
    mux: &dyn Multiplexer,
    agents: &StateStore,
    store: &BotStore,
    bots: Vec<Bot>,
) -> (Vec<AnyBot>, Vec<AgentPane>) {
    let bots = bot::with_chats(mux, agents, store, bots);
    let chat_agents = bots
        .iter()
        .filter_map(|bot| match bot {
            AnyBot::Chat(chat) if matches!(chat.chat, ChatStatus::Running { .. }) => {
                chat_agent(mux, agents, &chat.bot.id)
            }
            _ => None,
        })
        .collect();
    (bots, chat_agents)
}

fn chat_agent(mux: &dyn Multiplexer, store: &StateStore, id: &str) -> Option<AgentPane> {
    let running = bot_chat::running(mux, store, id)
        .inspect_err(|error| tracing::warn!(bot = id, %error, "could not read the chat's state"))
        .ok()??;
    let state = running.state?;
    Some(state.to_agent_pane(String::new(), String::new()))
}

pub fn load_foreman_detail(bot: &ForemanBot, logs: &Mutex<DecisionLogs>) -> ForemanDetail {
    let store = bot.store();
    let record = store.load().ok().flatten();
    let all_decisions = logs
        .lock()
        .map(|mut cache| cache.read(&store))
        .unwrap_or_default();
    let (decisions, last_pause, parked_reason) = summarize_decisions(&all_decisions);
    let Some(record) = record else {
        return ForemanDetail {
            decisions,
            last_pause,
            parked_reason,
            ..ForemanDetail::default()
        };
    };
    ForemanDetail {
        paused_at: record.paused_at,
        sleep_reason: record.paused_until.map(|pause| pause.reason),
        max_orchestrators: record.config.max_orchestrators,
        flights: record.in_flight,
        decisions,
        last_pause,
        parked_reason,
    }
}

pub fn summarize_decisions(
    all_decisions: &[Decision],
) -> (Vec<Decision>, Option<Decision>, HashMap<String, String>) {
    let mut parked_reason = HashMap::new();
    let mut last_pause = None;
    for decision in all_decisions {
        if decision.action == Action::Paused {
            last_pause = Some(decision.clone());
        }
        if decision.action == Action::Parked
            && let Some(item) = &decision.item
        {
            parked_reason.insert(item.clone(), decision.reason.clone());
        }
    }
    let decisions = all_decisions
        .iter()
        .rev()
        .take(RECENT_DECISIONS)
        .cloned()
        .collect();
    (decisions, last_pause, parked_reason)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodeId {
    Bot(String),
    Item(String, String),
    Agent(String, String),
    ParkedItem(String, String),
    Damaged(String),
}

impl NodeId {
    pub fn bot_id(&self) -> Option<&str> {
        match self {
            Self::Bot(id) | Self::Item(id, _) | Self::Agent(id, _) | Self::ParkedItem(id, _) => {
                Some(id)
            }
            Self::Damaged(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Foreman,
    Chat,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Self::Foreman => "foreman",
            Self::Chat => "chat",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Waiting,
    Working,
    Done,
    Danger,
    Paused,
    Quiet,
    Dimmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteTone {
    Normal,
    NeedsYou,
    WorkerAsks,
    Danger,
    Dimmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub tone: Tone,
    pub shape: &'static str,
}

impl Word {
    pub fn waiting(age: Option<u64>) -> Self {
        Self::with_age("waiting", Tone::Waiting, "◆", age)
    }

    pub fn working(age: Option<u64>) -> Self {
        Self::with_age("working", Tone::Working, "●", age)
    }

    pub fn running() -> Self {
        Self::plain("running", Tone::Working, "●")
    }

    pub fn done(age: Option<u64>) -> Self {
        Self::with_age("done", Tone::Done, "✓", age)
    }

    pub fn sleeping() -> Self {
        Self::plain("sleeping", Tone::Quiet, "◌")
    }

    pub fn idle(age: Option<u64>) -> Self {
        Self::with_age("idle", Tone::Quiet, "◌", age)
    }

    pub fn paused(age: Option<u64>) -> Self {
        Self::with_age("paused", Tone::Paused, "‖", age)
    }

    pub fn loop_died() -> Self {
        Self::plain("loop died", Tone::Danger, "✗")
    }

    pub fn stopping() -> Self {
        Self::plain("stopping", Tone::Dimmed, "○")
    }

    pub fn stopped() -> Self {
        Self::plain("stopped", Tone::Dimmed, "○")
    }

    pub fn not_running() -> Self {
        Self::plain("not running", Tone::Dimmed, "○")
    }

    pub fn cant_tell() -> Self {
        Self::plain("can't tell", Tone::Dimmed, "○")
    }

    pub fn starting() -> Self {
        Self::plain("starting", Tone::Dimmed, "○")
    }

    pub fn not_started() -> Self {
        Self::plain("not started", Tone::Danger, "✗")
    }

    pub fn chat_ended(age: Option<u64>) -> Self {
        Self::with_age("chat ended", Tone::Danger, "✗", age)
    }

    pub fn ended(age: Option<u64>) -> Self {
        Self::with_age("ended", Tone::Dimmed, "○", age)
    }

    pub fn check(age: Option<u64>) -> Self {
        Self::with_age("check", Tone::Paused, "▲", age)
    }

    fn plain(text: &str, tone: Tone, shape: &'static str) -> Self {
        Self {
            text: text.to_string(),
            tone,
            shape,
        }
    }

    fn with_age(word: &str, tone: Tone, shape: &'static str, age: Option<u64>) -> Self {
        let text = match age {
            Some(secs) => format!("{word} {}", format_compact_age(secs)),
            None => word.to_string(),
        };
        Self { text, tone, shape }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Need {
    AgentWaiting { pane_id: String },
    LoopDied,
    PausedItself,
    ChatWaiting,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrInfo {
    pub number: u32,
    pub title: String,
    pub is_draft: bool,
    pub merged: bool,
    pub closed: bool,
    pub failing_checks: usize,
}

#[derive(Debug, Clone)]
pub struct ForemanView {
    pub dir: PathBuf,
    pub repo: PathBuf,
    pub job: String,
    pub state: ForemanState,
    pub max_orchestrators: Option<usize>,
    pub running_items: usize,
    pub orchestrator_count: usize,
    pub worker_count: usize,
    pub paused_by_user: bool,
    pub pause_reason: Option<String>,
    pub decisions: Vec<Decision>,
    pub failed_action: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChatDetails {
    pub job: String,
    pub repos: Vec<PathBuf>,
    pub pane_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatPhase {
    Starting,
    Failed,
    Ended { at: u64 },
}

#[derive(Debug, Clone)]
pub struct BotNode {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub state: Word,
    pub note: String,
    pub note_tone: NoteTone,
    pub needs_you: Vec<Need>,
    pub children: Vec<Node>,
    pub foreman: Option<ForemanView>,
    pub chat: Option<ChatDetails>,
    pub is_active: bool,
}

impl BotNode {
    pub fn needs_you(&self) -> bool {
        !self.needs_you.is_empty()
    }

    pub fn has_children(&self) -> bool {
        !self.children.is_empty()
    }

    pub fn agent_summary(&self) -> AgentLine {
        let mut waiting = Vec::new();
        let mut working = Vec::new();
        let mut other = Vec::new();
        let mut parked_count = 0usize;

        for node in &self.children {
            match &node.content {
                NodeContent::ParkedItem { .. } => {
                    parked_count += 1;
                }
                NodeContent::Item {
                    label,
                    window,
                    state,
                    pr_number,
                    failing_checks,
                    ..
                } => {
                    let chip = AgentChip {
                        is_orchestrator: true,
                        name: if window.is_empty() {
                            label.clone()
                        } else {
                            window.clone()
                        },
                        shape: state.shape,
                        tone: state.tone,
                        pr_number: *pr_number,
                        failing_checks: *failing_checks,
                    };
                    push_chip(chip, &mut waiting, &mut working, &mut other);
                    push_worker_chips(&node.children, &mut waiting, &mut working, &mut other);
                }
                NodeContent::Worker {
                    name,
                    state,
                    pr_number,
                    failing_checks,
                    ..
                } => {
                    let chip = AgentChip {
                        is_orchestrator: false,
                        name: name.clone(),
                        shape: state.shape,
                        tone: state.tone,
                        pr_number: *pr_number,
                        failing_checks: *failing_checks,
                    };
                    push_chip(chip, &mut waiting, &mut working, &mut other);
                }
            }
        }

        waiting.extend(working);
        waiting.extend(other);
        AgentLine {
            chips: waiting,
            parked_count,
        }
    }
}

fn push_worker_chips(
    children: &[Node],
    waiting: &mut Vec<AgentChip>,
    working: &mut Vec<AgentChip>,
    other: &mut Vec<AgentChip>,
) {
    for worker in children {
        if let NodeContent::Worker {
            name,
            state,
            pr_number,
            failing_checks,
            ..
        } = &worker.content
        {
            let chip = AgentChip {
                is_orchestrator: false,
                name: name.clone(),
                shape: state.shape,
                tone: state.tone,
                pr_number: *pr_number,
                failing_checks: *failing_checks,
            };
            push_chip(chip, waiting, working, other);
        }
    }
}

fn push_chip(
    chip: AgentChip,
    waiting: &mut Vec<AgentChip>,
    working: &mut Vec<AgentChip>,
    other: &mut Vec<AgentChip>,
) {
    match chip.tone {
        Tone::Waiting => waiting.push(chip),
        Tone::Working => working.push(chip),
        _ => other.push(chip),
    }
}

#[derive(Debug, Clone)]
pub struct AgentLine {
    pub chips: Vec<AgentChip>,
    pub parked_count: usize,
}

impl AgentLine {
    pub fn is_empty(&self) -> bool {
        self.chips.is_empty() && self.parked_count == 0
    }
}

#[derive(Debug, Clone)]
pub struct AgentChip {
    pub is_orchestrator: bool,
    pub name: String,
    pub shape: &'static str,
    pub tone: Tone,
    pub pr_number: Option<u32>,
    pub failing_checks: usize,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub id: NodeId,
    pub content: NodeContent,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone)]
pub enum NodeContent {
    Item {
        item: String,
        label: String,
        window: String,
        pane_id: Option<String>,
        state: Word,
        started_age: Option<u64>,
        pr_number: Option<u32>,
        pr_note: Option<String>,
        failing_checks: usize,
    },
    Worker {
        name: String,
        pane_id: String,
        state: Word,
        pr_number: Option<u32>,
        failing_checks: usize,
    },
    ParkedItem {
        item: String,
        short_item: String,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DamagedBot {
    pub id: String,
    pub name: String,
    pub error: String,
}

pub fn damaged_bots(damaged: &[Damaged]) -> Vec<DamagedBot> {
    damaged
        .iter()
        .map(|entry| {
            let name = entry
                .dir
                .file_name()
                .map(|part| part.to_string_lossy().into_owned())
                .unwrap_or_else(|| entry.dir.display().to_string());
            DamagedBot {
                id: name.clone(),
                name,
                error: entry.error.clone(),
            }
        })
        .collect()
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn build_at(
    loaded: &Loaded,
    agents: &[AgentPane],
    prs: &HashMap<String, PrInfo>,
    busy: &HashMap<String, &'static str>,
    failed: &HashMap<String, String>,
    now: u64,
) -> Vec<BotNode> {
    let mut nodes: Vec<BotNode> = loaded
        .bots
        .iter()
        .map(|loaded_bot| match &loaded_bot.bot {
            AnyBot::Foreman(bot) => build_foreman(
                bot,
                loaded_bot.foreman.as_ref(),
                agents,
                prs,
                busy.get(&bot.id).copied(),
                failed.get(&bot.id).map(String::as_str),
                now,
            ),
            AnyBot::Chat(bot) => build_chat(
                bot,
                &loaded.chat_agents,
                busy.get(&bot.bot.id).copied(),
                failed.get(&bot.bot.id).map(String::as_str),
                now,
            ),
        })
        .collect();

    nodes.sort_by(|a, b| {
        (!a.needs_you())
            .cmp(&(!b.needs_you()))
            .then_with(|| (!a.is_active).cmp(&(!b.is_active)))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    nodes
}

pub fn needs_you_count(nodes: &[BotNode]) -> usize {
    nodes.iter().filter(|node| node.needs_you()).count()
}

pub fn active_not_needing_count(nodes: &[BotNode]) -> usize {
    nodes
        .iter()
        .filter(|node| !node.needs_you() && node.is_active)
        .count()
}

pub fn tab_label(nodes: &[BotNode]) -> String {
    let count = needs_you_count(nodes);
    if count == 0 {
        "Bots".to_string()
    } else {
        format!("Bots {count}")
    }
}

pub fn short_item(item: &str) -> String {
    match item.rsplit_once('#') {
        Some((_, num)) if !num.is_empty() => format!("#{num}"),
        _ => item.to_string(),
    }
}

fn parse_rfc3339_secs(raw: &str) -> Option<u64> {
    let parsed = OffsetDateTime::parse(raw, &Rfc3339).ok()?;
    let secs = parsed.unix_timestamp();
    (secs >= 0).then_some(secs as u64)
}

fn age_since_rfc3339(raw: &str, now: u64) -> Option<u64> {
    let ts = parse_rfc3339_secs(raw)?;
    Some(now.saturating_sub(ts))
}

fn local_clock(raw: &str) -> Option<String> {
    let secs = parse_rfc3339_secs(raw)? as libc::time_t;
    // SAFETY: `tm` is plain data initialized to zero, and `localtime_r` fills it.
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the duration of the call.
    unsafe { libc::localtime_r(&secs, &mut parts) };
    Some(format!("{:02}:{:02}", parts.tm_hour, parts.tm_min))
}

fn agent_word(agent: &AgentPane, now: u64) -> Word {
    let age = agent.status_ts.map(|ts| now.saturating_sub(ts));
    match agent.status {
        Some(AgentStatus::Waiting) => Word::waiting(age),
        Some(AgentStatus::Working) => Word::working(age),
        Some(AgentStatus::Check) => Word::check(age),
        Some(AgentStatus::Done) => Word::done(age),
        None => Word::idle(agent.activity_ts.map(|ts| now.saturating_sub(ts))),
    }
}

fn display_worker_name(agent: &AgentPane) -> String {
    if let Some(name) = agent.name.as_deref().filter(|s| !s.is_empty()) {
        return name.to_string();
    }
    if !agent.window_name.is_empty() {
        return agent.window_name.clone();
    }
    agent.pane_id.clone()
}

fn build_foreman(
    bot: &ForemanBot,
    detail: Option<&ForemanDetail>,
    agents: &[AgentPane],
    prs: &HashMap<String, PrInfo>,
    busy: Option<&'static str>,
    failed: Option<&str>,
    now: u64,
) -> BotNode {
    let built = build_foreman_children(bot, detail, agents, prs, now);
    let mut needs_you: Vec<Need> = built
        .waiting
        .iter()
        .map(|w| Need::AgentWaiting {
            pane_id: w.pane_id.clone(),
        })
        .collect();

    let (paused_by_user, pause_reason) = pause_info(&bot.state, detail);
    if matches!(bot.state, ForemanState::Dead) {
        needs_you.push(Need::LoopDied);
    } else if matches!(bot.state, ForemanState::Paused) && !paused_by_user {
        needs_you.push(Need::PausedItself);
    }

    let state = foreman_word(&bot.state);
    let is_active = matches!(bot.state, ForemanState::Running);
    let (note, note_tone) = foreman_note(
        bot,
        detail,
        &built.waiting,
        paused_by_user,
        pause_reason.as_deref(),
        busy,
        failed,
        now,
    );

    let view = ForemanView {
        dir: bot.dir.clone(),
        repo: bot.repo().to_path_buf(),
        job: bot.job.clone(),
        state: bot.state.clone(),
        max_orchestrators: detail.and_then(|d| d.max_orchestrators),
        running_items: bot.work.len(),
        orchestrator_count: built.orchestrators,
        worker_count: built.workers,
        paused_by_user,
        pause_reason,
        decisions: detail.map(|d| d.decisions.clone()).unwrap_or_default(),
        failed_action: failed.map(str::to_string),
    };

    BotNode {
        id: bot.id.clone(),
        name: bot.name.clone(),
        kind: Kind::Foreman,
        state,
        note,
        note_tone,
        needs_you,
        children: built.children,
        foreman: Some(view),
        chat: None,
        is_active,
    }
}

struct WaitingAgent {
    pane_id: String,
    who: String,
    age: Option<u64>,
}

struct BuiltChildren {
    children: Vec<Node>,
    waiting: Vec<WaitingAgent>,
    orchestrators: usize,
    workers: usize,
}

fn build_foreman_children(
    bot: &ForemanBot,
    detail: Option<&ForemanDetail>,
    agents: &[AgentPane],
    prs: &HashMap<String, PrInfo>,
    now: u64,
) -> BuiltChildren {
    let mut children = Vec::new();
    let mut waiting = Vec::new();
    let mut orchestrators = 0usize;
    let mut workers = 0usize;
    let mut claimed_workers: HashSet<String> = HashSet::new();

    for work in &bot.work {
        let flight = detail.and_then(|d| {
            d.flights
                .iter()
                .find(|flight| flight.item == work.item && flight.pane_id == work.pane_id)
                .or_else(|| d.flights.iter().find(|flight| flight.item == work.item))
        });
        let built = build_item_node(
            &bot.id,
            work,
            flight,
            agents,
            prs,
            &mut claimed_workers,
            now,
        );
        if built.is_live_orch {
            orchestrators += 1;
        }
        workers += built.worker_count;
        waiting.extend(built.waiting);
        children.push(built.node);
    }

    for item in &bot.parked {
        let reason = detail.and_then(|d| d.parked_reason.get(item).cloned());
        children.push(Node {
            id: NodeId::ParkedItem(bot.id.clone(), item.clone()),
            content: NodeContent::ParkedItem {
                item: item.clone(),
                short_item: short_item(item),
                reason,
            },
            children: Vec::new(),
        });
    }

    BuiltChildren {
        children,
        waiting,
        orchestrators,
        workers,
    }
}

struct BuiltItem {
    node: Node,
    waiting: Vec<WaitingAgent>,
    is_live_orch: bool,
    worker_count: usize,
}

fn build_item_node(
    bot_id: &str,
    work: &Work,
    flight: Option<&InFlight>,
    agents: &[AgentPane],
    prs: &HashMap<String, PrInfo>,
    claimed_workers: &mut HashSet<String>,
    now: u64,
) -> BuiltItem {
    let mut waiting = Vec::new();
    let orch_agent = if work.status == WorkStatus::Alive {
        agents.iter().find(|agent| agent.pane_id == work.pane_id)
    } else {
        None
    };

    let (state, pane_id, is_live_orch) = match (work.status, orch_agent) {
        (WorkStatus::Alive, Some(agent)) => {
            let age = agent.status_ts.map(|ts| now.saturating_sub(ts));
            if agent.status == Some(AgentStatus::Waiting) {
                waiting.push(WaitingAgent {
                    pane_id: agent.pane_id.clone(),
                    who: format!("orch {}", work.window),
                    age,
                });
            }
            (agent_word(agent, now), Some(agent.pane_id.clone()), true)
        }
        (WorkStatus::Alive, None) => (Word::cant_tell(), None, false),
        (WorkStatus::Gone, _) => (Word::ended(None), None, false),
        (WorkStatus::Unknown, _) => (Word::cant_tell(), None, false),
    };

    let pr = orch_agent.and_then(|agent| prs.get(&agent.pane_id));
    let short = short_item(&work.item);
    let label = build_item_label(&short, pr, orch_agent);
    let (pr_number, pr_note, failing_checks) = format_pr_meta(pr);
    let started_age = flight.and_then(|f| age_since_rfc3339(&f.started_at, now));

    let orch_id = flight.and_then(|f| f.orchestrator_id.as_deref());
    let workers = match_workers(
        agents,
        orch_id,
        &work.window,
        &work.pane_id,
        claimed_workers,
    );
    let mut worker_nodes = Vec::with_capacity(workers.len());
    for worker in &workers {
        let age = worker.status_ts.map(|ts| now.saturating_sub(ts));
        let name = display_worker_name(worker);
        if worker.status == Some(AgentStatus::Waiting) {
            waiting.push(WaitingAgent {
                pane_id: worker.pane_id.clone(),
                who: format!("worker {name}"),
                age,
            });
        }
        let w_pr = prs.get(&worker.pane_id);
        worker_nodes.push(Node {
            id: NodeId::Agent(bot_id.to_string(), worker.pane_id.clone()),
            content: NodeContent::Worker {
                name,
                pane_id: worker.pane_id.clone(),
                state: agent_word(worker, now),
                pr_number: w_pr.map(|p| p.number),
                failing_checks: w_pr.map_or(0, |p| p.failing_checks),
            },
            children: Vec::new(),
        });
    }

    let node = Node {
        id: NodeId::Item(bot_id.to_string(), work.item.clone()),
        content: NodeContent::Item {
            item: work.item.clone(),
            label,
            window: work.window.clone(),
            pane_id,
            state,
            started_age,
            pr_number,
            pr_note,
            failing_checks,
        },
        children: worker_nodes,
    };
    BuiltItem {
        node,
        waiting,
        is_live_orch,
        worker_count: workers.len(),
    }
}

fn match_workers<'a>(
    agents: &'a [AgentPane],
    orch_id: Option<&str>,
    window: &str,
    orch_pane_id: &str,
    claimed: &mut HashSet<String>,
) -> Vec<&'a AgentPane> {
    let mut matched = Vec::new();
    for agent in agents {
        if agent.pane_id == orch_pane_id || claimed.contains(&agent.pane_id) {
            continue;
        }
        let Some(parent) = &agent.parent else {
            continue;
        };
        let by_id = orch_id.is_some_and(|id| !id.is_empty() && parent.id == id);
        let by_name = !window.is_empty() && parent.name == window;
        if by_id || by_name {
            claimed.insert(agent.pane_id.clone());
            matched.push(agent);
        }
    }
    matched
}

fn build_item_label(short: &str, pr: Option<&PrInfo>, agent: Option<&AgentPane>) -> String {
    if let Some(title) = pr.map(|p| p.title.trim()).filter(|t| !t.is_empty()) {
        return format!("{short} {title}");
    }
    if let Some(task) = agent
        .and_then(|a| a.label.as_deref().or(a.prompt.as_deref()))
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        let first_line = task.lines().next().unwrap_or(task).trim();
        return format!("{short} {first_line}");
    }
    short.to_string()
}

fn format_pr_meta(pr: Option<&PrInfo>) -> (Option<u32>, Option<String>, usize) {
    let Some(pr) = pr else {
        return (None, None, 0);
    };
    let note = if pr.merged {
        Some(format!("#{} merged", pr.number))
    } else if pr.closed {
        Some(format!("#{} closed", pr.number))
    } else if pr.failing_checks > 0 {
        Some(format!("#{} {} failing", pr.number, pr.failing_checks))
    } else if pr.is_draft {
        Some(format!("#{} draft", pr.number))
    } else {
        Some(format!("#{}", pr.number))
    };
    (Some(pr.number), note, pr.failing_checks)
}

fn pause_info(state: &ForemanState, detail: Option<&ForemanDetail>) -> (bool, Option<String>) {
    if !matches!(state, ForemanState::Paused) {
        return (false, None);
    }
    let Some(decision) = detail.and_then(|d| d.last_pause.as_ref()) else {
        return (false, None);
    };
    let by_user = decision.reason == PAUSED_BY_USER;
    let reason = if by_user {
        None
    } else {
        Some(decision.reason.clone())
    };
    (by_user, reason)
}

fn foreman_word(state: &ForemanState) -> Word {
    match state {
        ForemanState::Running => Word::running(),
        ForemanState::PausedByPolicy { .. } | ForemanState::OutsideWindow => Word::sleeping(),
        ForemanState::Paused => Word::paused(None),
        ForemanState::Dead => Word::loop_died(),
        ForemanState::Stopping => Word::stopping(),
        ForemanState::Stopped => Word::stopped(),
    }
}

#[allow(clippy::too_many_arguments)]
fn foreman_note(
    bot: &ForemanBot,
    detail: Option<&ForemanDetail>,
    waiting_workers: &[WaitingAgent],
    paused_by_user: bool,
    pause_reason: Option<&str>,
    busy: Option<&'static str>,
    failed: Option<&str>,
    now: u64,
) -> (String, NoteTone) {
    if let Some(label) = busy {
        return (label.to_string(), NoteTone::Normal);
    }
    if let Some(reason) = failed {
        return (reason.to_string(), NoteTone::Danger);
    }
    match &bot.state {
        ForemanState::Dead => {
            return (
                "needs you: s starts it again".to_string(),
                NoteTone::NeedsYou,
            );
        }
        ForemanState::Paused if !paused_by_user => {
            let why = pause_reason.unwrap_or("paused itself");
            return (
                format!("needs you: {why}, r resumes it"),
                NoteTone::NeedsYou,
            );
        }
        _ => {}
    }
    if let Some(first) = waiting_workers.first() {
        let age_part = first
            .age
            .map(|secs| format!(", {}", format_compact_age(secs)))
            .unwrap_or_default();
        let more = waiting_workers.len().saturating_sub(1);
        let extra = if more > 0 {
            format!("  +{more}")
        } else {
            String::new()
        };
        return (
            format!("{} asks you{age_part}{extra}", first.who),
            NoteTone::WorkerAsks,
        );
    }
    match &bot.state {
        ForemanState::Running => {
            let reason = bot
                .last_decision
                .as_ref()
                .map(|d| d.reason.as_str())
                .unwrap_or("");
            (reason.to_string(), NoteTone::Normal)
        }
        ForemanState::PausedByPolicy { until } => {
            let why = detail
                .and_then(|d| d.sleep_reason.as_deref())
                .filter(|s| !s.is_empty())
                .unwrap_or("paused by policy");
            let time = local_clock(until).unwrap_or_else(|| until.clone());
            (format!("{why} until {time}"), NoteTone::Normal)
        }
        ForemanState::OutsideWindow => ("outside its working hours".to_string(), NoteTone::Normal),
        ForemanState::Paused => {
            let ago = detail
                .and_then(|d| d.paused_at.as_deref())
                .and_then(|ts| age_since_rfc3339(ts, now))
                .map(|secs| format!(" {} ago", format_compact_age(secs)))
                .unwrap_or_default();
            (
                format!("you paused it{ago}, r resumes it"),
                NoteTone::Normal,
            )
        }
        ForemanState::Stopping => ("finishing its last cycle".to_string(), NoteTone::Dimmed),
        ForemanState::Stopped => ("s starts it".to_string(), NoteTone::Dimmed),
        ForemanState::Dead => (
            "needs you: s starts it again".to_string(),
            NoteTone::NeedsYou,
        ),
    }
}

pub fn apply_chat_phases(
    nodes: &mut [BotNode],
    phases: &HashMap<String, ChatPhase>,
    opened: Option<&str>,
    now: u64,
) {
    for node in nodes {
        let Some(phase) = phases.get(&node.id) else {
            continue;
        };
        let key = if opened == Some(node.id.as_str()) {
            "r"
        } else {
            "Enter"
        };
        let job = node.chat.as_ref().map_or("", |chat| first_line(&chat.job));
        (node.state, node.note, node.note_tone) = match phase {
            ChatPhase::Starting => (Word::starting(), job.to_string(), NoteTone::Dimmed),
            ChatPhase::Failed => (
                Word::not_started(),
                format!("{key} tries again"),
                NoteTone::Normal,
            ),
            ChatPhase::Ended { at } => (
                Word::chat_ended(Some(now.saturating_sub(*at))),
                format!("{key} starts it again"),
                NoteTone::Normal,
            ),
        };
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim()
}

fn build_chat(
    bot: &ChatBot,
    agents: &[AgentPane],
    busy: Option<&'static str>,
    failed: Option<&str>,
    now: u64,
) -> BotNode {
    let chat_agent = match &bot.chat {
        ChatStatus::Running { pane_id, .. } => agents.iter().find(|a| a.pane_id == *pane_id),
        _ => None,
    };
    let state = match (&bot.chat, chat_agent) {
        (ChatStatus::Running { .. }, Some(agent)) => agent_word(agent, now),
        (ChatStatus::Running { .. }, None) => Word::running(),
        (ChatStatus::NotRunning, _) => Word::not_running(),
        (ChatStatus::Unknown, _) => Word::cant_tell(),
    };
    let waiting = chat_agent.is_some_and(|a| a.status == Some(AgentStatus::Waiting));
    let mut needs_you = Vec::new();
    if waiting {
        needs_you.push(Need::ChatWaiting);
    }
    let is_active = matches!(bot.chat, ChatStatus::Running { .. })
        && matches!(state.tone, Tone::Working | Tone::Waiting);
    let job_line = first_line(&bot.bot.job);
    let (note, note_tone) = if let Some(label) = busy {
        (label.to_string(), NoteTone::Normal)
    } else if let Some(reason) = failed {
        (reason.to_string(), NoteTone::Danger)
    } else if waiting {
        (
            "needs you: its chat asks you something".to_string(),
            NoteTone::NeedsYou,
        )
    } else {
        (job_line.to_string(), NoteTone::Dimmed)
    };

    BotNode {
        id: bot.bot.id.clone(),
        name: bot.bot.name.clone(),
        kind: Kind::Chat,
        state,
        note,
        note_tone,
        needs_you,
        children: Vec::new(),
        foreman: None,
        chat: Some(ChatDetails {
            job: bot.bot.job.clone(),
            repos: bot.bot.repos.clone(),
            pane_id: match &bot.chat {
                ChatStatus::Running { pane_id, .. } => Some(pane_id.clone()),
                _ => None,
            },
        }),
        is_active,
    }
}

#[cfg(test)]
#[path = "bots_tests.rs"]
mod tests;
