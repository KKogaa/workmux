use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::Serialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::agents::DialogInfo;
use super::foreman::ForemanView;
use super::nesting::ItemView;
use super::pr::PrView;
use crate::bot_store::Bot;
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::AnyBot;
use crate::command::dashboard::bots::{
    self, Asker, BotNode, Kind, Loaded, LoadedBot, Need, Node, NodeContent, Tone, Word,
};
use crate::command::foreman_state::ForemanState;
use crate::util::format_compact_age;

pub struct Found {
    pub loaded: Loaded,
    pub nodes: Vec<BotNode>,
    /// What is on screen in the pane each bot's card asks about, by pane id.
    pub questions: HashMap<String, DialogInfo>,
    pub codemaxxing_repos: HashSet<PathBuf>,
}

impl Default for Found {
    fn default() -> Self {
        Self {
            loaded: Loaded {
                bots: Vec::new(),
                damaged: Vec::new(),
                chat_agents: Vec::new(),
                facts: Default::default(),
            },
            nodes: Vec::new(),
            questions: HashMap::new(),
            codemaxxing_repos: HashSet::new(),
        }
    }
}

#[derive(Serialize)]
pub struct BotsResponse {
    pub bots: Vec<BotView>,
    pub unreadable: Vec<Unreadable>,
    pub orphans: Vec<PathBuf>,
    pub need_you: usize,
    pub timeout_ms: u64,
}

#[derive(Serialize)]
pub struct Unreadable {
    pub name: String,
    pub error: String,
}

#[derive(Serialize)]
pub struct BotView {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub state: StateView,
    pub needs_you: bool,
    pub note: String,
    pub asks: Option<Asks>,
    pub agents: Option<AgentsLine>,
    /// A chat bot's work, each orchestrator followed by the workers it leads.
    pub rows: Vec<AgentRow>,
    pub items: Vec<ItemRow>,
    pub max_items: Option<usize>,
    pub parked: Vec<ParkedRow>,
    pub orchestrator_count: usize,
    pub worker_count: usize,
    pub actions: Vec<&'static str>,
    pub main_action: Option<&'static str>,
    pub foreman: Option<ForemanView>,
    pub chat: Option<ChatView>,
}

#[derive(Serialize)]
pub struct ChatView {
    pub is_paused: bool,
    pub pause_reason: Option<String>,
    pub settings: String,
}

#[derive(Serialize)]
pub struct StateView {
    pub text: String,
    pub tone: &'static str,
}

#[derive(Serialize)]
pub struct Asks {
    pub who: String,
    pub pane_id: String,
    pub question: Option<String>,
    pub detail: Vec<String>,
    pub deletes: bool,
    /// Only for the chat's own question, the one the list card can answer.
    pub dialog: Option<DialogInfo>,
    pub is_own: bool,
    pub age: Option<String>,
    pub total: usize,
}

#[derive(Serialize)]
pub struct AgentsLine {
    pub counts: Vec<(usize, String)>,
    pub names: Vec<String>,
}

#[derive(Serialize)]
pub struct AgentRow {
    pub name: String,
    pub pane_id: Option<String>,
    pub state: StateView,
    pub role: &'static str,
    /// Led by the orchestrator above it.
    pub is_led: bool,
}

#[derive(Serialize)]
pub struct ItemRow {
    pub item: String,
    pub title: Option<String>,
    pub url: Option<String>,
    pub started_at: Option<String>,
    pub pr: Option<PrView>,
    pub orchestrator: AgentRow,
    pub workers: Vec<AgentRow>,
}

#[derive(Serialize)]
pub struct ParkedRow {
    pub item: String,
    pub reason: Option<String>,
}

const COUNT_ORDER: &[&str] = &[
    "waiting",
    "working",
    "done",
    "check",
    "idle",
    "ended",
    "can't tell",
    "parked",
];

pub fn view(
    found: &Found,
    foremen: Vec<ForemanView>,
    orphans: Vec<PathBuf>,
    timeout_ms: u64,
    now: OffsetDateTime,
) -> BotsResponse {
    let mut by_id: HashMap<String, ForemanView> = foremen
        .into_iter()
        .map(|foreman| (foreman.loop_id().to_string(), foreman))
        .collect();
    let loaded_by_id: HashMap<&str, &LoadedBot> = found
        .loaded
        .bots
        .iter()
        .map(|entry| (entry.bot.id(), entry))
        .collect();
    let bots: Vec<BotView> = found
        .nodes
        .iter()
        .map(|node| {
            let foreman = (node.kind == Kind::Foreman)
                .then(|| by_id.remove(&node.id))
                .flatten();
            let loaded = loaded_by_id.get(node.id.as_str()).copied();
            bot_view(node, loaded, foreman, found, now)
        })
        .collect();
    let unreadable = bots::damaged_bots(&found.loaded.damaged)
        .into_iter()
        .map(|entry| Unreadable {
            name: entry.name,
            error: entry.error,
        })
        .collect();
    BotsResponse {
        bots,
        unreadable,
        orphans,
        need_you: bots::needs_you_count(&found.nodes),
        timeout_ms,
    }
}

fn bot_view(
    node: &BotNode,
    loaded: Option<&LoadedBot>,
    foreman: Option<ForemanView>,
    found: &Found,
    now: OffsetDateTime,
) -> BotView {
    let is_foreman = node.kind == Kind::Foreman;
    let item_views = foreman
        .as_ref()
        .map(|view| view.items.as_slice())
        .unwrap_or(&[]);
    let (items, parked) = if is_foreman {
        split_children(&node.children, item_views)
    } else {
        (Vec::new(), Vec::new())
    };
    let (orchestrator_count, worker_count, max_items) =
        node.foreman.as_ref().map_or((0, 0, None), |fv| {
            (fv.orchestrator_count, fv.worker_count, fv.max_orchestrators)
        });
    let (asks, agents, rows) = if node.chat.is_some() {
        let agents = (!node.children.is_empty()).then(|| agents_line(node));
        (
            chat_asks(node, &found.questions, now),
            agents,
            work_rows(&node.children, false),
        )
    } else {
        let agents = is_foreman.then(|| agents_line(node));
        (first_asks(node, &found.questions), agents, Vec::new())
    };
    let (actions, main_action) = match node.foreman.as_ref() {
        Some(fv) => buttons_for(&fv.state),
        None => loaded.map_or((Vec::new(), None), |entry| chat_buttons(&entry.bot)),
    };
    BotView {
        id: node.id.clone(),
        name: node.name.clone(),
        kind: node.kind.word(),
        state: state_view(&node.state),
        needs_you: node.needs_you(),
        note: web_note(node, loaded, now),
        asks,
        agents,
        rows,
        items,
        max_items,
        parked,
        orchestrator_count,
        worker_count,
        actions,
        main_action,
        foreman,
        chat: loaded.and_then(|entry| {
            let running = node.chat.as_ref().and_then(|chat| chat.running);
            chat_view(&entry.bot, running, &found.codemaxxing_repos)
        }),
    }
}

fn chat_view(
    bot: &AnyBot,
    running: Option<usize>,
    codemaxxing: &HashSet<PathBuf>,
) -> Option<ChatView> {
    let AnyBot::Chat(chat) = bot else {
        return None;
    };
    Some(ChatView {
        is_paused: chat.bot.paused,
        pause_reason: chat.bot.pause_reason.clone(),
        settings: settings_line(&chat.bot, running, codemaxxing),
    })
}

fn settings_line(bot: &Bot, running: Option<usize>, codemaxxing: &HashSet<PathBuf>) -> String {
    let repos = bot
        .repos
        .iter()
        .map(|repo| {
            let name = repo
                .file_name()
                .map_or_else(|| repo.to_string_lossy(), |name| name.to_string_lossy());
            if codemaxxing.contains(repo) {
                format!("{name} (codemaxxing on)")
            } else {
                name.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let starts = if bot.ask_first {
        "asks before it starts work"
    } else {
        "starts work on its own"
    };
    let limit = running.map_or_else(
        || format!("up to {} at once", bot.limit),
        |running| format!("{running} of {} running", bot.limit),
    );
    format!("{limit} · {repos} · {starts}. Change them in the terminal.")
}

fn chat_buttons(bot: &AnyBot) -> (Vec<&'static str>, Option<&'static str>) {
    match bot {
        AnyBot::Chat(chat) if chat.bot.paused => (vec!["resume"], Some("resume")),
        AnyBot::Chat(chat) if matches!(chat.chat, ChatStatus::Running { .. }) => {
            (vec!["pause"], None)
        }
        _ => (Vec::new(), None),
    }
}

fn state_view(word: &Word) -> StateView {
    StateView {
        text: word.text.clone(),
        tone: tone_name(word.tone),
    }
}

fn tone_name(tone: Tone) -> &'static str {
    match tone {
        Tone::Waiting => "waiting",
        Tone::Working => "working",
        Tone::Done => "done",
        Tone::Danger => "error",
        Tone::Paused => "paused",
        Tone::Quiet => "quiet",
        Tone::Dimmed => "muted",
    }
}

fn web_note(node: &BotNode, loaded: Option<&LoadedBot>, now: OffsetDateTime) -> String {
    let Some(fv) = node.foreman.as_ref() else {
        return node.note.clone();
    };
    match &fv.state {
        ForemanState::Dead => {
            if fv.orchestrator_count > 0 || fv.worker_count > 0 {
                "It is not picking up new work, and nobody follows its agents.".to_string()
            } else {
                "It is not picking up new work.".to_string()
            }
        }
        ForemanState::Paused if !fv.paused_by_user => {
            let reason = fv.pause_reason.as_deref().unwrap_or("Paused itself");
            format!("{reason}. Nothing new starts until you resume it.")
        }
        ForemanState::Paused => paused_by_user_note(loaded, now),
        ForemanState::Stopped => "Start it to go on".to_string(),
        _ => node.note.clone(),
    }
}

fn paused_by_user_note(loaded: Option<&LoadedBot>, now: OffsetDateTime) -> String {
    let age = loaded
        .and_then(|entry| entry.foreman.as_ref())
        .and_then(|detail| detail.paused_at.as_deref())
        .and_then(|raw| OffsetDateTime::parse(raw, &Rfc3339).ok())
        .map(|ts| {
            now.unix_timestamp()
                .saturating_sub(ts.unix_timestamp())
                .max(0) as u64
        });
    match age {
        Some(secs) => format!("You paused it {} ago", format_compact_age(secs)),
        None => "You paused it".to_string(),
    }
}

fn buttons_for(state: &ForemanState) -> (Vec<&'static str>, Option<&'static str>) {
    match state {
        ForemanState::Running | ForemanState::OutsideWindow => (vec!["pause", "stop"], None),
        ForemanState::PausedByPolicy { .. } => (vec!["resume", "stop"], None),
        ForemanState::Paused => (vec!["resume", "stop"], Some("resume")),
        ForemanState::Dead => (vec!["start", "stop"], Some("start")),
        ForemanState::Stopped => (vec!["start"], Some("start")),
        ForemanState::Stopping => (Vec::new(), None),
    }
}

/// The pane whose screen a bot's card shows.
pub fn card_pane(node: &BotNode) -> Option<&str> {
    if node.chat.is_some() {
        node.questions
            .first()
            .map(|question| question.pane_id.as_str())
    } else {
        first_waiting_pane(node)
    }
}

fn first_asks(node: &BotNode, questions: &HashMap<String, DialogInfo>) -> Option<Asks> {
    let pane_id = first_waiting_pane(node)?;
    let who = waiting_who(&node.children, pane_id).unwrap_or_else(|| pane_id.to_string());
    let shown = questions.get(pane_id);
    Some(Asks {
        who,
        pane_id: pane_id.to_string(),
        question: shown.and_then(question_text),
        detail: Vec::new(),
        deletes: shown.is_some_and(|dialog| dialog.deletes),
        dialog: None,
        is_own: false,
        age: None,
        total: 1,
    })
}

/// A chat bot's oldest question, the same one the terminal's card shows.
fn chat_asks(
    node: &BotNode,
    questions: &HashMap<String, DialogInfo>,
    now: OffsetDateTime,
) -> Option<Asks> {
    let first = node.questions.first()?;
    let shown = questions.get(&first.pane_id);
    let is_own = first.asker == Asker::Chat;
    let now = now.unix_timestamp().max(0) as u64;
    Some(Asks {
        who: first.asker.who(),
        pane_id: first.pane_id.clone(),
        question: shown.and_then(question_text),
        detail: shown
            .map(|dialog| dialog.detail.clone())
            .unwrap_or_default(),
        deletes: shown.is_some_and(|dialog| dialog.deletes),
        dialog: shown.filter(|_| is_own).cloned(),
        is_own,
        age: first.age(now).map(format_compact_age),
        total: node.questions.len(),
    })
}

fn question_text(dialog: &DialogInfo) -> Option<String> {
    Some(dialog.question.clone()).filter(|question| !question.is_empty())
}

fn work_rows(children: &[Node], is_led: bool) -> Vec<AgentRow> {
    children
        .iter()
        .flat_map(|node| {
            let row = match &node.content {
                NodeContent::Item {
                    window,
                    pane_id,
                    state,
                    ..
                } => Some(agent_row(
                    "orchestrator",
                    window,
                    pane_id.as_deref(),
                    state,
                    is_led,
                )),
                NodeContent::Worker {
                    name,
                    pane_id,
                    state,
                    ..
                } => Some(agent_row("worker", name, Some(pane_id), state, is_led)),
                NodeContent::ParkedItem { .. } => None,
            };
            row.into_iter().chain(work_rows(&node.children, true))
        })
        .collect()
}

/// An ended agent has no window left to open.
fn agent_row(
    role: &'static str,
    name: &str,
    pane_id: Option<&str>,
    state: &Word,
    is_led: bool,
) -> AgentRow {
    let has_window = count_bucket(&state.text) != "ended";
    AgentRow {
        name: name.to_string(),
        pane_id: pane_id.filter(|_| has_window).map(str::to_string),
        state: state_view(state),
        role,
        is_led,
    }
}

fn waiting_who(children: &[Node], pane_id: &str) -> Option<String> {
    children.iter().find_map(|node| match &node.content {
        NodeContent::Item {
            window,
            pane_id: Some(id),
            ..
        } if id == pane_id => Some(format!("orch {window}")),
        NodeContent::Item { .. } => find_worker_who(&node.children, pane_id),
        NodeContent::Worker {
            name, pane_id: id, ..
        } if id == pane_id => Some(format!("worker {name}")),
        _ => None,
    })
}

fn find_worker_who(children: &[Node], pane_id: &str) -> Option<String> {
    children.iter().find_map(|node| match &node.content {
        NodeContent::Worker {
            name, pane_id: id, ..
        } if id == pane_id => Some(format!("worker {name}")),
        _ => None,
    })
}

fn agents_line(node: &BotNode) -> AgentsLine {
    let mut tallies: HashMap<&'static str, usize> = HashMap::new();
    node.children
        .iter()
        .for_each(|child| tally_node(child, &mut tallies));
    let counts = COUNT_ORDER
        .iter()
        .filter_map(|&label| {
            let count = tallies.get(label).copied().unwrap_or(0);
            (count > 0).then(|| (count, label.to_string()))
        })
        .collect();
    let names = node
        .agent_summary()
        .chips
        .into_iter()
        .map(|chip| chip.name)
        .collect();
    AgentsLine { counts, names }
}

fn tally_node(node: &Node, tallies: &mut HashMap<&'static str, usize>) {
    match &node.content {
        NodeContent::ParkedItem { .. } => {
            *tallies.entry("parked").or_default() += 1;
        }
        NodeContent::Item { state, .. } => {
            *tallies.entry(count_bucket(&state.text)).or_default() += 1;
            node.children
                .iter()
                .for_each(|worker| tally_node(worker, tallies));
        }
        NodeContent::Worker { state, .. } => {
            *tallies.entry(count_bucket(&state.text)).or_default() += 1;
        }
    }
}

fn count_bucket(text: &str) -> &'static str {
    let head = text.split_whitespace().next().unwrap_or(text);
    match head {
        "waiting" => "waiting",
        "working" => "working",
        "done" => "done",
        "check" => "check",
        "idle" => "idle",
        "ended" => "ended",
        _ => "can't tell",
    }
}

fn split_children(children: &[Node], item_views: &[ItemView]) -> (Vec<ItemRow>, Vec<ParkedRow>) {
    let mut items = Vec::new();
    let mut parked = Vec::new();
    for node in children {
        match &node.content {
            NodeContent::Item {
                item,
                window,
                pane_id,
                state,
                ..
            } => {
                let meta = item_views.iter().find(|entry| entry.item == *item);
                items.push(ItemRow {
                    item: item.clone(),
                    title: meta.and_then(|entry| entry.title.clone()),
                    url: meta.and_then(|entry| entry.url.clone()),
                    started_at: meta.map(|entry| entry.started_at.clone()),
                    pr: meta.and_then(|entry| entry.pr.clone()),
                    orchestrator: AgentRow {
                        name: window.clone(),
                        pane_id: pane_id.clone(),
                        state: state_view(state),
                        role: "orchestrator",
                        is_led: false,
                    },
                    workers: worker_rows(&node.children),
                });
            }
            NodeContent::ParkedItem { item, reason, .. } => {
                parked.push(ParkedRow {
                    item: item.clone(),
                    reason: reason.clone(),
                });
            }
            NodeContent::Worker { .. } => {}
        }
    }
    (items, parked)
}

fn worker_rows(children: &[Node]) -> Vec<AgentRow> {
    children
        .iter()
        .filter_map(|child| match &child.content {
            NodeContent::Worker {
                name,
                pane_id,
                state,
                ..
            } => Some(AgentRow {
                name: name.clone(),
                pane_id: Some(pane_id.clone()),
                state: state_view(state),
                role: "worker",
                is_led: true,
            }),
            _ => None,
        })
        .collect()
}

pub fn first_waiting_pane(node: &BotNode) -> Option<&str> {
    node.needs_you.iter().find_map(|need| match need {
        Need::AgentWaiting { pane_id } => Some(pane_id.as_str()),
        _ => None,
    })
}

#[cfg(test)]
#[path = "bots_tests.rs"]
mod tests;
