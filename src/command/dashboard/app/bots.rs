use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::bot_answer::{self, CardAnswer, Saved};
use crate::bot_question;
use crate::bot_start::refuse_bots;
use crate::bot_store::BotStore;
use crate::command::bot::{Control, control_chat_bot};
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::{AnyBot, ChatBot};
use crate::command::dashboard::bot_triggers;
use crate::command::dashboard::bots::{
    self, Asker, BotNode, ChatPhase, DamagedBot, DecisionLogs, LoadBots, Loaded, Node, NodeContent,
    NodeId, PrInfo, Question,
};
use crate::command::dashboard::foreman_panel::{
    ForemanJob, ForemanResult, ForemanTarget, Offer, offers_for,
};
use crate::command::foreman_store::Store;
use crate::dialog::{self, Dialog};
use crate::github::{CheckState, CheckSummary, PrSummary};
use crate::multiplexer::{AgentPane, Multiplexer};

use super::App;
use super::bot_card::CardOnScreen;
use super::bot_form::{self, BotPopup, ListRepos, RunFormJob, Select};
use super::bot_page::BotSection;
use super::bot_page::OpenedView;
use super::chat::ChatTab;
use super::memory_job::{MemoryControl, MemoryJob};
use super::trigger_job::{ControlTrigger, TriggerJobs, control_trigger};
use super::types::AppEvent;
use crate::command::dashboard::bot_memory_view::MemoryView;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotsCommand {
    Next,
    Previous,
    PageDown,
    PageUp,
    First,
    Last,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    Open,
    OpenAndType,
    Back,
    Start,
    Pause,
    Resume,
    Stop,
    ConfirmStop,
    CancelStop,
    Unpark,
    New,
    Edit,
    Remove,
    ToggleWork,
    TogglePage,
    Section(BotSection),
    EditMemory,
    UndoNote,
    OpenPr,
    AllowOnce,
    AlwaysAllow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    Bot(String),
    Item { bot_id: String, item: String },
    Agent { bot_id: String, pane_id: String },
    ParkedItem { bot_id: String, item: String },
    Damaged(String),
    MoreBots,
    Trigger(String),
    Note(String),
}

impl RowKind {
    pub fn node_id(&self) -> Option<NodeId> {
        match self {
            Self::Bot(id) => Some(NodeId::Bot(id.clone())),
            Self::Item { bot_id, item } => Some(NodeId::Item(bot_id.clone(), item.clone())),
            Self::Agent { bot_id, pane_id } => Some(NodeId::Agent(bot_id.clone(), pane_id.clone())),
            Self::ParkedItem { bot_id, item } => {
                Some(NodeId::ParkedItem(bot_id.clone(), item.clone()))
            }
            Self::Damaged(id) => Some(NodeId::Damaged(id.clone())),
            Self::MoreBots | Self::Trigger(_) | Self::Note(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HitArea {
    pub y: u16,
    pub node: RowKind,
    pub fold_end_x: Option<u16>,
}

pub type ReadMemory = fn(&str) -> Option<MemoryView>;

pub struct BotsState {
    pub loaded: Option<Loaded>,
    pub load_error: Option<String>,
    pub nodes: Vec<BotNode>,
    pub damaged: Vec<DamagedBot>,
    pub agents: Vec<AgentPane>,
    pub prs: HashMap<String, PrInfo>,
    pub selected: Option<NodeId>,
    pub opened: Option<String>,
    pub view: OpenedView,
    pub folds: HashMap<NodeId, bool>,
    pub busy: HashMap<String, &'static str>,
    pub failed: HashMap<String, String>,
    pub failed_verb: HashMap<String, &'static str>,
    pub failed_retry: HashMap<String, (&'static str, &'static str)>,
    /// The chat bots being paused (`true`) or resumed.
    pausing: HashMap<String, bool>,
    pub control_chat: ControlChat,
    pub control_trigger: ControlTrigger,
    pub trigger_jobs: TriggerJobs,
    pub memory_control: MemoryControl,
    pub memory_failed: Option<(MemoryJob, String)>,
    pub read_memory: ReadMemory,
    pub confirm_stop: Option<String>,
    pub hits: Vec<HitArea>,
    pub scroll: usize,
    pub list_height: usize,
    pub dialogs: HashMap<String, Dialog>,
    pub offers: HashMap<String, bot_answer::Offer>,
    pub card: Option<CardOnScreen>,
    pub saved_card: Option<(String, Saved)>,
    pub state_dir: Option<PathBuf>,
    pub card_error: Option<(String, String)>,
    pub chat_phases: HashMap<String, ChatPhase>,
    pub chat_preview: Option<(String, String)>,
    pub load_bots: LoadBots,
    pub popup: Option<BotPopup>,
    pub run_form_job: RunFormJob,
    pub list_repos: ListRepos,
    pub select_when_listed: Option<Select>,
    pub select_on_load: bool,
    loading: bool,
    again: bool,
    logs: Arc<Mutex<DecisionLogs>>,
}

impl Default for BotsState {
    fn default() -> Self {
        Self {
            loaded: None,
            load_error: None,
            nodes: Vec::new(),
            damaged: Vec::new(),
            agents: Vec::new(),
            prs: HashMap::new(),
            selected: None,
            opened: None,
            view: OpenedView::Chat,
            folds: HashMap::new(),
            busy: HashMap::new(),
            failed: HashMap::new(),
            failed_verb: HashMap::new(),
            failed_retry: HashMap::new(),
            pausing: HashMap::new(),
            control_chat,
            control_trigger,
            trigger_jobs: TriggerJobs::default(),
            memory_control: MemoryControl::default(),
            memory_failed: None,
            read_memory: bot_triggers::read_memory,
            confirm_stop: None,
            hits: Vec::new(),
            scroll: 0,
            list_height: 10,
            dialogs: HashMap::new(),
            offers: HashMap::new(),
            card: None,
            saved_card: None,
            state_dir: crate::xdg::state_dir().ok(),
            card_error: None,
            chat_phases: HashMap::new(),
            chat_preview: None,
            load_bots: bot_triggers::load_bots,
            popup: None,
            run_form_job: bot_form::run_form_job,
            list_repos: bot_form::list_repos,
            select_when_listed: None,
            select_on_load: false,
            loading: false,
            again: false,
            logs: Arc::new(Mutex::new(DecisionLogs::default())),
        }
    }
}

impl BotsState {
    pub(super) fn go_to_target(&self, project: Option<&std::path::Path>) -> Option<String> {
        if let Some(project) = project
            && let Some(bot) = self.nodes.iter().find(|node| {
                node.foreman
                    .as_ref()
                    .is_some_and(|foreman| foreman.repo == project)
            })
        {
            return Some(bot.id.clone());
        }
        self.nodes
            .iter()
            .find(|node| node.needs_you())
            .map(|node| node.id.clone())
    }

    pub fn in_work(&self) -> bool {
        self.view == OpenedView::Work
    }

    pub fn is_open(&self, id: &NodeId) -> bool {
        if let NodeId::Bot(bot_id) = id
            && self.opened.as_deref() == Some(bot_id.as_str())
        {
            return self.in_work() || self.opened_chat_bot().is_none();
        }
        let default = matches!(id, NodeId::Item(_, _));
        self.folds.get(id).copied().unwrap_or(default)
    }

    #[cfg(test)]
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn tab_label(&self) -> String {
        bots::tab_label(&self.nodes)
    }

    pub fn rebuild(&mut self) {
        let Some(loaded) = &self.loaded else {
            return;
        };
        let prev_parents = self.parent_map();
        let prev_opened = self.opened.clone();
        let page_place = self.page_place();
        self.nodes = bots::build_at(
            loaded,
            &self.agents,
            &self.prs,
            &self.busy,
            &self.failed,
            bots::now_secs(),
        );
        bots::attach_dialogs(&mut self.nodes, &self.dialogs);
        self.damaged = bots::damaged_bots(&loaded.damaged);

        if let Some(opened_id) = &self.opened
            && !self.nodes.iter().any(|node| node.id == *opened_id)
        {
            self.opened = None;
        }
        if self.in_work() && !self.opened_bot_has_work() {
            self.view = OpenedView::Chat;
        }
        self.keep_page(page_place);
        bots::apply_chat_phases(
            &mut self.nodes,
            &self.chat_phases,
            self.opened.as_deref(),
            bots::now_secs(),
        );

        let selectable = self.selectable_ids();
        self.selected = match self.selected.take() {
            Some(sel) if selectable.contains(&sel) => Some(sel),
            Some(sel) => fallback_selection(&sel, &prev_parents, &selectable),
            None => selectable.first().cloned(),
        };
        if prev_opened.is_some() && self.opened.is_none() {
            self.scroll = 0;
        }
    }

    fn parent_map(&self) -> HashMap<NodeId, NodeId> {
        let mut parents = HashMap::new();
        for bot in &self.nodes {
            let bot_id = NodeId::Bot(bot.id.clone());
            record_child_parents(&bot.children, &bot_id, &mut parents);
        }
        parents
    }

    pub fn selectable_rows(&self) -> Vec<RowKind> {
        let mut rows = Vec::new();
        if let Some(opened_id) = &self.opened
            && let Some(bot) = self.nodes.iter().find(|n| n.id == *opened_id)
        {
            rows.push(RowKind::Bot(bot.id.clone()));
            if bot.chat.is_none() || self.in_work() {
                push_children_rows(&bot.children, &self.folds, true, &mut rows);
            }
            if self.nodes.len() > 1 || !self.damaged.is_empty() {
                rows.push(RowKind::MoreBots);
            }
            return rows;
        }
        for bot in &self.nodes {
            let bot_id = NodeId::Bot(bot.id.clone());
            rows.push(RowKind::Bot(bot.id.clone()));
            if self.is_open(&bot_id) {
                push_children_rows(&bot.children, &self.folds, false, &mut rows);
            }
        }
        for dmg in &self.damaged {
            rows.push(RowKind::Damaged(dmg.id.clone()));
        }
        rows
    }

    pub fn selectable_ids(&self) -> Vec<NodeId> {
        self.selectable_rows()
            .into_iter()
            .filter(|row| !(self.in_work() && matches!(row, RowKind::Bot(_))))
            .filter_map(|row| row.node_id())
            .collect()
    }

    pub fn selected_bot(&self) -> Option<&BotNode> {
        let bot_id = self.selected.as_ref()?.bot_id()?;
        self.nodes.iter().find(|node| node.id == bot_id)
    }

    pub fn selected_damaged(&self) -> Option<&DamagedBot> {
        match self.selected.as_ref()? {
            NodeId::Damaged(id) => self.damaged.iter().find(|d| d.id == *id),
            _ => None,
        }
    }

    pub fn selected_agent_pane_id(&self) -> Option<&str> {
        self.agent_pane_id(self.selected.as_ref()?)
    }

    fn agent_pane_id<'a>(&'a self, id: &'a NodeId) -> Option<&'a str> {
        match id {
            NodeId::Agent(_, pane_id) => Some(pane_id.as_str()),
            NodeId::Item(bot_id, item) => {
                let bot = self.nodes.iter().find(|n| n.id == *bot_id)?;
                bot.children.iter().find_map(|child| match &child.content {
                    NodeContent::Item {
                        item: child_item,
                        pane_id: Some(pane_id),
                        ..
                    } if child_item == item => Some(pane_id.as_str()),
                    _ => None,
                })
            }
            _ => None,
        }
    }

    /// The question the card shows. An unreadable question of a chat has no card: the chat has it.
    pub fn card_question(&self) -> Option<&Question> {
        let bot = self.selected_bot()?;
        let on_row = self
            .selected_agent_pane_id()
            .and_then(|pane_id| bot.questions.iter().find(|q| q.pane_id == pane_id));
        let is_opened_foreman = self.opened.is_some() && bot.foreman.is_some();
        let shows_oldest = is_opened_foreman || matches!(self.selected, Some(NodeId::Bot(_)));
        on_row
            .or_else(|| bot.questions.first().filter(|_| shows_oldest))
            .filter(|question| {
                question.asker != Asker::Chat || question.dialog.is_some() || question.trust
            })
    }

    pub fn selected_parked_item(&self) -> Option<(String, String)> {
        match self.selected.as_ref()? {
            NodeId::ParkedItem(bot_id, item) => Some((bot_id.clone(), item.clone())),
            _ => None,
        }
    }

    pub fn bot_by_id(&self, id: &str) -> Option<&BotNode> {
        self.nodes.iter().find(|node| node.id == id)
    }

    pub fn opened_chat_bot(&self) -> Option<String> {
        let bot = self.bot_by_id(self.opened.as_deref()?)?;
        bot.chat.is_some().then(|| bot.id.clone())
    }

    pub fn opened_bot_has_work(&self) -> bool {
        self.opened_chat_bot()
            .and_then(|id| self.bot_by_id(&id))
            .is_some_and(BotNode::has_children)
    }

    pub fn selected_has_pr(&self) -> bool {
        let Some(bot) = self.selected_bot() else {
            return false;
        };
        let nested = bot.children.iter().flat_map(|child| &child.children);
        let mut nodes = bot.children.iter().chain(nested);
        nodes.any(|node| Some(&node.id) == self.selected.as_ref() && node.has_pr())
    }

    pub fn selected_chat_pane(&self) -> Option<(String, String)> {
        let Some(NodeId::Bot(id)) = &self.selected else {
            return None;
        };
        if self.opened.is_some() {
            return None;
        }
        let pane_id = self.bot_by_id(id)?.chat.as_ref()?.pane_id.clone()?;
        Some((id.clone(), pane_id))
    }

    fn loaded_chat(&mut self, id: &str) -> Option<&mut ChatBot> {
        let mut loaded = self.loaded.iter_mut().flat_map(|loaded| &mut loaded.bots);
        loaded.find_map(|loaded| match &mut loaded.bot {
            AnyBot::Chat(chat) if chat.bot.id == id => Some(chat),
            _ => None,
        })
    }

    fn mark_chat_paused(&mut self, id: &str, paused: bool) {
        if let Some(chat) = self.loaded_chat(id) {
            chat.bot.paused = paused;
            chat.bot.pause_reason = None;
        }
    }

    pub fn mark_chat_running(&mut self, id: &str, pane_id: String) {
        if let Some(chat) = self.loaded_chat(id) {
            chat.chat = ChatStatus::Running {
                pane_id,
                old: Vec::new(),
            };
            self.rebuild();
        }
    }

    pub fn fold_parent_of(&self, id: &NodeId) -> Option<NodeId> {
        match id {
            NodeId::Agent(bot_id, pane_id) => {
                let bot = self.bot_by_id(bot_id)?;
                for child in &bot.children {
                    if child
                        .children
                        .iter()
                        .any(|w| matches!(&w.id, NodeId::Agent(_, p) if p == pane_id))
                    {
                        return Some(child.id.clone());
                    }
                }
                Some(NodeId::Bot(bot_id.clone()))
            }
            NodeId::Item(bot_id, _) | NodeId::ParkedItem(bot_id, _) => {
                Some(NodeId::Bot(bot_id.clone()))
            }
            NodeId::Bot(_) | NodeId::Damaged(_) => None,
        }
    }

    pub fn selected_node_has_children(&self) -> bool {
        let Some(sel) = &self.selected else {
            return false;
        };
        match sel {
            NodeId::Bot(id) => self.bot_by_id(id).is_some_and(BotNode::has_children),
            NodeId::Item(bot_id, item) => self
                .bot_by_id(bot_id)
                .and_then(|bot| {
                    bot.children.iter().find(|child| {
                        matches!(&child.content, NodeContent::Item { item: i, .. } if i == item)
                    })
                })
                .is_some_and(|node| !node.children.is_empty()),
            _ => false,
        }
    }

    pub fn apply_loaded(&mut self, result: Result<Loaded, String>) -> Option<String> {
        let prev_opened_name = self
            .opened
            .as_deref()
            .and_then(|id| self.bot_by_id(id))
            .map(|bot| bot.name.clone());
        match result {
            Ok(loaded) => {
                self.loaded = Some(loaded);
                self.load_error = None;
                self.rebuild();
            }
            Err(error) => {
                self.load_error = Some(error);
            }
        }
        if let Some(name) = prev_opened_name
            && self.opened.is_none()
        {
            return Some(format!("{name} is gone"));
        }
        None
    }

    pub fn begin_load(&mut self) -> bool {
        if self.loading {
            self.again = true;
            return false;
        }
        self.loading = true;
        true
    }

    pub fn finish_load(&mut self) -> bool {
        self.loading = false;
        if self.again {
            self.again = false;
            true
        } else {
            false
        }
    }
}

fn record_child_parents(children: &[Node], parent: &NodeId, map: &mut HashMap<NodeId, NodeId>) {
    for child in children {
        map.insert(child.id.clone(), parent.clone());
        record_child_parents(&child.children, &child.id, map);
    }
}

fn push_children_rows(
    children: &[Node],
    folds: &HashMap<NodeId, bool>,
    opened_bot: bool,
    rows: &mut Vec<RowKind>,
) {
    for node in children {
        match &node.content {
            NodeContent::Item { item, .. } => {
                let bot_id = node.id.bot_id().unwrap_or_default().to_string();
                rows.push(RowKind::Item {
                    bot_id,
                    item: item.clone(),
                });
                let show_workers = opened_bot || folds.get(&node.id).copied().unwrap_or(true);
                if show_workers {
                    push_worker_rows(&node.children, rows);
                }
            }
            NodeContent::ParkedItem { item, .. } => {
                let bot_id = node.id.bot_id().unwrap_or_default().to_string();
                rows.push(RowKind::ParkedItem {
                    bot_id,
                    item: item.clone(),
                });
            }
            NodeContent::Worker { .. } => push_worker_rows(std::slice::from_ref(node), rows),
        }
    }
}

fn push_worker_rows(children: &[Node], rows: &mut Vec<RowKind>) {
    for worker in children {
        if let NodeContent::Worker { pane_id, .. } = &worker.content {
            let bot_id = worker.id.bot_id().unwrap_or_default().to_string();
            rows.push(RowKind::Agent {
                bot_id,
                pane_id: pane_id.clone(),
            });
        }
    }
}

fn fallback_selection(
    prev: &NodeId,
    parents: &HashMap<NodeId, NodeId>,
    selectable: &[NodeId],
) -> Option<NodeId> {
    if let Some(parent) = parents.get(prev)
        && selectable.contains(parent)
    {
        return Some(parent.clone());
    }
    if let Some(bot_id) = prev.bot_id() {
        let bot = NodeId::Bot(bot_id.to_string());
        if selectable.contains(&bot) {
            return Some(bot);
        }
    }
    selectable.first().cloned()
}

fn bot_busy_note(job: &ForemanJob) -> &'static str {
    match job {
        ForemanJob::Start { .. } => "starting...",
        ForemanJob::Pause => "pausing...",
        ForemanJob::Resume => "resuming...",
        ForemanJob::Stop => "stopping...",
        ForemanJob::Unpark(_) => "unparking...",
    }
}

fn job_verb(job: &ForemanJob) -> &'static str {
    match job {
        ForemanJob::Start { .. } => "start",
        ForemanJob::Pause => "pause",
        ForemanJob::Resume => "resume",
        ForemanJob::Stop => "stop",
        ForemanJob::Unpark(_) => "unpark",
    }
}

fn job_retry(job: &ForemanJob) -> (&'static str, &'static str) {
    match job {
        ForemanJob::Start { .. } => ("s", "tries again"),
        ForemanJob::Pause => ("p", "tries again"),
        ForemanJob::Resume => ("r", "tries again"),
        ForemanJob::Stop => ("X", "tries again"),
        ForemanJob::Unpark(_) => ("u", "tries again"),
    }
}

pub fn build_pr_map(
    agents: &[AgentPane],
    get_pr: impl Fn(&AgentPane) -> Option<PrSummary>,
    get_checks: impl Fn(&AgentPane) -> Option<CheckSummary>,
) -> HashMap<String, PrInfo> {
    let mut map = HashMap::new();
    for agent in agents {
        let Some(pr) = get_pr(agent) else {
            continue;
        };
        let checks = pr.checks.or_else(|| get_checks(agent).map(|c| c.state));
        let failing_checks = match checks {
            Some(CheckState::Failure { passed, total }) => {
                total.saturating_sub(passed).max(1) as usize
            }
            _ => 0,
        };
        map.insert(
            agent.pane_id.clone(),
            PrInfo {
                number: pr.number,
                title: pr.title,
                is_draft: pr.is_draft,
                merged: pr.state == "MERGED",
                closed: pr.state == "CLOSED",
                failing_checks,
            },
        );
    }
    map
}

pub(super) fn agents_phrase(orchestrators: usize, workers: usize) -> Option<String> {
    let led = match orchestrators {
        0 => None,
        1 => Some("orchestrator".to_string()),
        many => Some(format!("{many} orchestrators")),
    };
    let work = match workers {
        0 => None,
        1 if led.is_none() => Some("worker".to_string()),
        1 => Some("1 worker".to_string()),
        many => Some(format!("{many} workers")),
    };
    match (led, work) {
        (Some(led), Some(work)) => Some(format!("{led} and {work}")),
        (led, work) => led.or(work),
    }
}

pub fn stop_agents_sentence(orchestrator_count: usize, worker_count: usize) -> Option<String> {
    let agents = agents_phrase(orchestrator_count, worker_count)?;
    let keep = if orchestrator_count + worker_count == 1 {
        "keeps"
    } else {
        "keep"
    };
    Some(format!("Its {agents} {keep} running."))
}

/// Pauses or resumes a chat bot by id. The name is for the message it answers with.
type ControlChat = fn(&dyn Multiplexer, &str, &str, bool) -> anyhow::Result<String>;

fn control_chat(
    mux: &dyn Multiplexer,
    id: &str,
    name: &str,
    pause: bool,
) -> anyhow::Result<String> {
    refuse_bots(mux, "change bots")?;
    let store = BotStore::new(&crate::xdg::state_dir()?);
    let action = if pause {
        Control::Pause
    } else {
        Control::Resume
    };
    control_chat_bot(&store, id, name, action)
}

pub fn bot_offers(bot: &BotNode) -> Vec<Offer> {
    match (&bot.foreman, &bot.chat) {
        (Some(foreman), _) => offers_for(&foreman.state),
        (None, Some(chat)) if chat.paused => vec![Offer::Resume],
        (None, Some(_)) => vec![Offer::Pause],
        (None, None) => Vec::new(),
    }
}

fn unavailable_reason(bot: &BotNode, offer: Offer) -> String {
    let name = &bot.name;
    let state = &bot.state.text;
    let action = match offer {
        Offer::Start => "start",
        Offer::Pause => "pause",
        Offer::Resume => "resume",
        Offer::Stop => "stop",
    };
    if bot.foreman.is_none() {
        return match offer {
            Offer::Pause => format!("{name} is paused, r resumes it"),
            Offer::Resume => format!("{name} is not paused"),
            Offer::Start | Offer::Stop => format!("{name} is a chat bot"),
        };
    }
    let available = bot_offers(bot);
    if let Some(hint) = available.first() {
        let (key, verb) = match hint {
            Offer::Start => ("s", "starts it"),
            Offer::Pause => ("p", "pauses it"),
            Offer::Resume => ("r", "resumes it"),
            Offer::Stop => ("X", "stops it"),
        };
        format!("{name} is {state}, {key} {verb}")
    } else {
        format!("{name} is {state}, cannot {action} it")
    }
}

impl App {
    pub fn request_bots(&mut self) {
        if !self.bots.begin_load() {
            return;
        }
        let loader = self.bots.load_bots;
        let mux = self.mux.clone();
        let logs = self.bots.logs.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = loader(mux, &logs);
            let _ = tx.send(AppEvent::Bots(result));
        });
    }

    pub fn go_to_bots(&mut self) {
        if self.bots.loaded.is_some() {
            self.bots.select_on_load = false;
            self.select_go_to_target();
        } else {
            self.bots.select_on_load = true;
        }
        self.select_tab(super::DashboardTab::Bots);
    }

    fn select_go_to_target(&mut self) {
        let Some(target) = self.bots.go_to_target(self.default_foreman_repo.as_deref()) else {
            return;
        };
        if self.bots.opened.as_deref() == Some(target.as_str()) {
            return;
        }
        let closed = self.bots.opened.take();
        if let Some(opened) = &closed {
            self.leave_bot_chat(opened);
        }
        self.bots.selected = Some(NodeId::Bot(target));
        if closed.is_some() {
            self.bots.scroll = 0;
        }
        self.bot_selection_changed();
    }

    pub fn apply_bots_loaded(&mut self, result: Result<Loaded, String>) {
        let loaded_ok = result.is_ok();
        if let Some(msg) = self.bots.apply_loaded(result) {
            self.status_message = Some((msg, Instant::now()));
        }
        self.settle_bot_chats();
        if loaded_ok && std::mem::take(&mut self.bots.select_on_load) {
            self.select_go_to_target();
        } else if self.select_saved_bot() {
            self.bot_selection_changed();
        } else {
            self.read_bot_dialogs();
        }
        if self.bots.finish_load() {
            self.request_bots();
        }
    }

    pub(super) fn refresh_bots_prs(&mut self) {
        self.bots.prs = build_pr_map(
            &self.bots.agents,
            |a| self.get_pr_for_agent(a).cloned(),
            |a| self.get_checks_for_agent(a).cloned(),
        );
        self.bots.rebuild();
    }

    pub(super) fn sync_bots_agents(&mut self, all_agents: &[AgentPane]) {
        let mut agents = all_agents.to_vec();
        crate::command::dashboard::graph::attach_open_parents(
            &mut agents,
            &self.orchestrator_windows,
            self.runs_cache.index(),
            self.runs_cache.history(),
        );
        self.bots.agents = agents;
        self.refresh_bots_prs();
        self.read_bot_dialogs();
    }

    pub(super) fn read_bot_dialogs(&mut self) {
        let Some(loaded) = &self.bots.loaded else {
            return;
        };
        let mux = self.mux.as_ref();
        let store = self.bots.store();
        let bot_of = self.bots.asking_chats();
        let mut offers = HashMap::new();
        self.bots.dialogs = bots::waiting_agents(&self.bots.nodes, loaded, &self.bots.agents)
            .into_iter()
            .filter(|agent| dialog::supports(agent))
            .filter_map(|agent| {
                let pane_id = &agent.pane_id;
                let dialog = dialog::read(mux, agent)?;
                if let (Some(store), Some(bot_id)) = (&store, bot_of.get(pane_id)) {
                    if bot_question::is_answered(store, bot_id, &dialog, bots::now_secs()) {
                        return None;
                    }
                    let offer = bot_answer::offer(mux, store, bot_id, agent, &dialog);
                    offers.extend(offer.map(|offer| (pane_id.clone(), offer)));
                }
                Some((pane_id.clone(), dialog))
            })
            .collect();
        self.bots.offers = offers;
        bots::attach_dialogs(&mut self.bots.nodes, &self.bots.dialogs);
        self.bots.forget_older_saved_card();
        self.notice_answered_card();
    }

    pub(super) fn bot_selection_changed(&mut self) {
        self.bots.card = None;
        self.read_bot_dialogs();
        self.refresh_bot_preview();
    }

    pub fn bots_command(&mut self, command: BotsCommand) {
        match command {
            BotsCommand::Section(section) => self.show_bot_section(section),
            BotsCommand::EditMemory => self.ask_edit_memory(),
            BotsCommand::UndoNote => self.undo_selected_note(),
            BotsCommand::Pause if self.bots.page().is_some() => self.pause_selected_trigger(),
            BotsCommand::Resume if self.bots.page().is_some() => self.resume_selected_trigger(),
            BotsCommand::Remove if self.bots.page().is_some() => self.ask_remove_trigger(),
            BotsCommand::Next => self.move_bot_selection(1),
            BotsCommand::Previous => self.move_bot_selection(-1),
            BotsCommand::PageDown => {
                let step = self.bots.list_height.saturating_sub(1).max(1) as isize;
                self.move_bot_selection(step);
            }
            BotsCommand::PageUp => {
                let step = self.bots.list_height.saturating_sub(1).max(1) as isize;
                self.move_bot_selection(-step);
            }
            BotsCommand::First if self.bots.page().is_some() => {
                self.move_page_selection(isize::MIN);
            }
            BotsCommand::Last if self.bots.page().is_some() => {
                self.move_page_selection(isize::MAX);
            }
            BotsCommand::First => {
                self.bots.select_on_load = false;
                let ids = self.bots.selectable_ids();
                self.bots.selected = ids.first().cloned();
                self.bot_selection_changed();
            }
            BotsCommand::Last => {
                self.bots.select_on_load = false;
                let ids = self.bots.selectable_ids();
                self.bots.selected = ids.last().cloned();
                self.bot_selection_changed();
            }
            BotsCommand::Fold => self.fold_selected_bot(false),
            BotsCommand::Unfold => self.fold_selected_bot(true),
            BotsCommand::FoldAll => {
                self.bots.folds.clear();
                self.bots.selected = self
                    .bots
                    .selected
                    .as_ref()
                    .and_then(|sel| sel.bot_id().map(|id| NodeId::Bot(id.to_string())))
                    .or_else(|| self.bots.selected.take());
                self.bot_selection_changed();
            }
            BotsCommand::UnfoldAll => {
                let ids: Vec<NodeId> = self
                    .bots
                    .nodes
                    .iter()
                    .filter(|bot| bot.has_children())
                    .map(|bot| NodeId::Bot(bot.id.clone()))
                    .collect();
                for id in ids {
                    self.bots.folds.insert(id, true);
                }
            }
            BotsCommand::Open => self.open_selected_bot(),
            BotsCommand::OpenAndType => self.type_to_selected_bot(),
            BotsCommand::Back if self.bots.page().is_some() => self.close_bot_page(),
            BotsCommand::Back if self.bots.in_work() => self.leave_bot_work(),
            BotsCommand::Back => {
                self.bots.select_on_load = false;
                if let Some(opened) = self.bots.opened.take() {
                    self.leave_bot_chat(&opened);
                    self.bots.selected = Some(NodeId::Bot(opened));
                    self.bots.scroll = 0;
                    self.bot_selection_changed();
                }
            }
            BotsCommand::Start => {
                self.request_bot_offer(Offer::Start, ForemanJob::Start { objective: None })
            }
            BotsCommand::Pause => self.request_bot_offer(Offer::Pause, ForemanJob::Pause),
            BotsCommand::Resume if self.focused_chat_tab().is_some_and(ChatTab::can_retry) => {
                self.start_chat(false);
            }
            BotsCommand::Resume => self.request_bot_offer(Offer::Resume, ForemanJob::Resume),
            BotsCommand::Stop => self.ask_stop_bot(),
            BotsCommand::ConfirmStop => {
                if let Some(bot_id) = self.bots.confirm_stop.take() {
                    self.spawn_bot_job(&bot_id, ForemanJob::Stop);
                }
            }
            BotsCommand::CancelStop => {
                self.bots.confirm_stop = None;
            }
            BotsCommand::Unpark => self.unpark_selected_bot(),
            BotsCommand::New => self.open_new_bot(),
            BotsCommand::Edit => self.edit_selected_bot(),
            BotsCommand::Remove => self.ask_remove_bot(),
            BotsCommand::ToggleWork if self.bots.in_work() => self.leave_bot_work(),
            BotsCommand::ToggleWork => self.enter_bot_work(),
            BotsCommand::TogglePage => self.toggle_bot_page(),
            BotsCommand::OpenPr => self.open_pr_for_selected(),
            BotsCommand::AllowOnce => self.answer_card(CardAnswer::AllowOnce),
            BotsCommand::AlwaysAllow => self.always_allow_card(),
            BotsCommand::Deny => self.answer_card(CardAnswer::Deny),
        }
    }

    /// Gives the keys to the opened chat bot's agents, starting at the one that waits longest.
    fn enter_bot_work(&mut self) {
        if !self.bots.opened_bot_has_work() {
            return;
        }
        let waiting = self.bots.selected_bot().and_then(|bot| {
            let mut questions = bot.questions.iter();
            questions.find(|question| question.asker != Asker::Chat)
        });
        let waiting = waiting.map(|question| question.pane_id.clone());
        self.input_mode = false;
        self.bots.view = OpenedView::Work;
        let ids = self.bots.selectable_ids();
        self.bots.selected = ids.first().cloned();
        if let Some(pane_id) = waiting {
            let asks = |id: &&NodeId| self.bots.agent_pane_id(id) == Some(pane_id.as_str());
            let asking = ids.iter().find(asks).cloned();
            self.bots.selected = asking.or(self.bots.selected.take());
        }
        self.bots.scroll = 0;
        self.bot_selection_changed();
    }

    fn leave_bot_work(&mut self) {
        self.bots.view = OpenedView::Chat;
        self.bots.selected = self.bots.opened.clone().map(NodeId::Bot);
        self.bots.scroll = 0;
        self.bot_selection_changed();
    }

    pub fn bots_click(&mut self, y: u16, x: u16, is_double: bool) {
        let Some(hit) = self.bots.hits.iter().find(|hit| hit.y == y).cloned() else {
            return;
        };
        if hit.node == RowKind::MoreBots {
            self.bots.view = OpenedView::Chat;
            self.bots_command(BotsCommand::Back);
            return;
        }
        if let RowKind::Trigger(trigger) = hit.node {
            self.open_bot_page(Some(trigger));
            return;
        }
        if let RowKind::Note(note) = hit.node {
            self.select_page_row(note);
            return;
        }
        let Some(id) = hit.node.node_id() else {
            return;
        };
        self.bots.select_on_load = false;
        if self.bots.page().is_some() {
            self.close_bot_page();
        }
        let on_fold = hit.fold_end_x.is_some_and(|fold_end| x <= fold_end);
        let is_opened_chat =
            matches!(&id, NodeId::Bot(id) if self.bots.opened_chat_bot().as_ref() == Some(id));
        if is_opened_chat && (on_fold || self.bots.in_work()) {
            self.bots_command(BotsCommand::ToggleWork);
            return;
        }
        self.bots.selected = Some(id.clone());
        self.bot_selection_changed();
        if on_fold {
            let next = !self.bots.is_open(&id);
            self.bots.folds.insert(id, next);
            return;
        }
        if is_double {
            self.open_selected_bot();
        }
    }

    fn move_bot_selection(&mut self, delta: isize) {
        self.bots.select_on_load = false;
        if self.bots.page().is_some() {
            self.move_page_selection(delta);
            return;
        }
        let ids = self.bots.selectable_ids();
        if ids.is_empty() {
            return;
        }
        let current = self
            .bots
            .selected
            .as_ref()
            .and_then(|sel| ids.iter().position(|id| id == sel))
            .unwrap_or(0) as isize;
        let next = (current + delta).clamp(0, ids.len().saturating_sub(1) as isize) as usize;
        self.bots.selected = Some(ids[next].clone());
        self.bot_selection_changed();
    }

    fn fold_selected_bot(&mut self, open: bool) {
        let Some(selected) = self.bots.selected.clone() else {
            return;
        };
        if open {
            if self.bots.selected_node_has_children() {
                self.bots.folds.insert(selected, true);
            }
            return;
        }
        if self.bots.selected_node_has_children() && self.bots.is_open(&selected) {
            if let NodeId::Bot(id) = &selected
                && self.bots.opened.as_deref() == Some(id.as_str())
            {
                return;
            }
            self.bots.folds.insert(selected, false);
            return;
        }
        if let Some(parent) = self.bots.fold_parent_of(&selected) {
            self.bots.select_on_load = false;
            self.bots.selected = Some(parent);
            self.bot_selection_changed();
        }
    }

    fn open_selected_bot(&mut self) {
        self.bots.select_on_load = false;
        let Some(selected) = self.bots.selected.clone() else {
            return;
        };
        match selected {
            NodeId::Bot(id) => {
                let Some(bot) = self.bots.bot_by_id(&id) else {
                    return;
                };
                if self.bots.opened.as_deref() == Some(id.as_str()) {
                    let agent_asks = self
                        .bots
                        .card_question()
                        .is_some_and(|question| question.asker != Asker::Chat);
                    if bot.chat.is_some() && !agent_asks {
                        self.type_to_chat();
                    } else {
                        self.open_dialog_agent();
                    }
                    return;
                }
                if bot.foreman.is_some() {
                    self.bots.opened = Some(id);
                    self.bots.scroll = 0;
                    self.read_bot_dialogs();
                } else {
                    self.open_bot_chat(id, false);
                }
            }
            NodeId::Agent(_, pane_id) => {
                if !self.open_agent_pane(&pane_id) {
                    self.status_message =
                        Some(("That agent is no longer open".to_string(), Instant::now()));
                }
            }
            NodeId::Item(bot_id, item) => {
                let pane_id = self.bots.bot_by_id(&bot_id).and_then(|bot| {
                    bot.children.iter().find_map(|child| match &child.content {
                        NodeContent::Item {
                            item: i,
                            pane_id: Some(pane),
                            ..
                        } if *i == item => Some(pane.clone()),
                        _ => None,
                    })
                });
                if let Some(pane_id) = pane_id {
                    if !self.open_agent_pane(&pane_id) {
                        self.status_message =
                            Some(("That agent is no longer open".to_string(), Instant::now()));
                    }
                } else {
                    self.status_message = Some((
                        format!("{} has no live pane to open", bots::short_item(&item)),
                        Instant::now(),
                    ));
                }
            }
            NodeId::ParkedItem(_, _) => {
                if self.bots.opened.is_some() {
                    self.open_dialog_agent();
                }
            }
            NodeId::Damaged(_) => {}
        }
    }

    fn type_to_selected_bot(&mut self) {
        self.bots.select_on_load = false;
        let Some(NodeId::Bot(id)) = self.bots.selected.clone() else {
            return;
        };
        let Some(bot) = self.bots.bot_by_id(&id) else {
            return;
        };
        if bot.chat.is_some() {
            self.open_bot_chat(id, true);
            return;
        }
        let message = format!("{} is a foreman bot, so it has no chat", bot.name);
        self.status_message = Some((message, Instant::now()));
    }

    fn open_dialog_agent(&mut self) {
        let Some(question) = self.bots.card_question() else {
            return;
        };
        let pane_id = question.pane_id.clone();
        if !self.open_agent_pane(&pane_id) {
            self.status_message =
                Some(("That agent is no longer open".to_string(), Instant::now()));
        }
    }

    fn request_bot_offer(&mut self, offer: Offer, job: ForemanJob) {
        let Some(bot) = self.bots.selected_bot().cloned() else {
            if self.bots.selected_damaged().is_some() {
                self.status_message = Some((
                    "This bot's saved state cannot be read".to_string(),
                    Instant::now(),
                ));
            }
            return;
        };
        if let Some(busy) = self.bots.busy.get(&bot.id) {
            self.status_message = Some((format!("{} is {busy}", bot.name), Instant::now()));
            return;
        }
        if !bot_offers(&bot).contains(&offer) {
            self.status_message = Some((unavailable_reason(&bot, offer), Instant::now()));
            return;
        }
        if bot.chat.is_some() {
            self.spawn_chat_control(&bot, offer == Offer::Pause);
        } else {
            self.spawn_bot_job(&bot.id, job);
        }
    }

    fn ask_stop_bot(&mut self) {
        let Some(bot) = self.bots.selected_bot().cloned() else {
            return;
        };
        if let Some(busy) = self.bots.busy.get(&bot.id) {
            self.status_message = Some((format!("{} is {busy}", bot.name), Instant::now()));
            return;
        }
        let Some(foreman) = &bot.foreman else {
            self.status_message = Some((format!("{} is a chat bot", bot.name), Instant::now()));
            return;
        };
        if !offers_for(&foreman.state).contains(&Offer::Stop) {
            self.status_message = Some((unavailable_reason(&bot, Offer::Stop), Instant::now()));
            return;
        }
        self.bots.confirm_stop = Some(bot.id);
    }

    fn unpark_selected_bot(&mut self) {
        let Some((bot_id, item)) = self.bots.selected_parked_item() else {
            if let Some(bot) = self.bots.selected_bot() {
                let msg = if bot.foreman.is_none() {
                    format!("{} is a chat bot", bot.name)
                } else {
                    "Select a parked item to unpark it".to_string()
                };
                self.status_message = Some((msg, Instant::now()));
            }
            return;
        };
        if let Some(busy) = self.bots.busy.get(&bot_id) {
            let name = self
                .bots
                .bot_by_id(&bot_id)
                .map(|b| b.name.as_str())
                .unwrap_or(&bot_id);
            self.status_message = Some((format!("{name} is {busy}"), Instant::now()));
            return;
        }
        self.spawn_bot_job(&bot_id, ForemanJob::Unpark(item));
    }

    fn spawn_bot_job(&mut self, bot_id: &str, job: ForemanJob) {
        let Some(bot) = self.bots.bot_by_id(bot_id) else {
            return;
        };
        let Some(foreman) = &bot.foreman else {
            return;
        };
        let target = ForemanTarget {
            repo: foreman.repo.clone(),
            name: bot.name.clone(),
            store: Store::at(foreman.dir.clone()),
        };
        let id = bot.id.clone();
        self.bots.failed.remove(&id);
        self.bots.failed_verb.insert(id.clone(), job_verb(&job));
        self.bots.failed_retry.insert(id.clone(), job_retry(&job));
        self.bots.busy.insert(id.clone(), bot_busy_note(&job));
        self.bots.rebuild();

        let perform = self.foreman_perform;
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = perform(&job, &target).map_err(|error| format!("{error:#}"));
            let _ = tx.send(AppEvent::BotJob(id, result));
        });
    }

    fn spawn_chat_control(&mut self, bot: &BotNode, pause: bool) {
        let (job, note) = if pause {
            (ForemanJob::Pause, "being paused...")
        } else {
            (ForemanJob::Resume, "being resumed...")
        };
        let (id, name) = (bot.id.clone(), bot.name.clone());
        self.bots.failed.remove(&id);
        self.bots.failed_verb.insert(id.clone(), job_verb(&job));
        self.bots.failed_retry.insert(id.clone(), job_retry(&job));
        self.bots.busy.insert(id.clone(), note);
        self.bots.pausing.insert(id.clone(), pause);
        self.bots.rebuild();

        let control = self.bots.control_chat;
        let mux = self.mux.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = control(mux.as_ref(), &id, &name, pause);
            let result = result.map_err(|error| format!("{error:#}"));
            let _ = tx.send(AppEvent::BotJob(id, result));
        });
    }

    pub fn apply_bot_job_result(&mut self, bot_id: String, result: ForemanResult) {
        self.bots.busy.remove(&bot_id);
        let pausing = self.bots.pausing.remove(&bot_id);
        match result {
            Ok(message) => {
                if let Some(paused) = pausing {
                    self.bots.mark_chat_paused(&bot_id, paused);
                }
                self.bots.failed.remove(&bot_id);
                self.bots.failed_verb.remove(&bot_id);
                self.bots.failed_retry.remove(&bot_id);
                self.status_message = Some((message, Instant::now()));
            }
            Err(reason) => {
                let verb = self
                    .bots
                    .failed_verb
                    .get(&bot_id)
                    .copied()
                    .unwrap_or("update");
                self.status_message =
                    Some((format!("Could not {verb} it: {reason}"), Instant::now()));
                self.bots.failed.insert(bot_id, reason);
            }
        }
        self.bots.rebuild();
        self.request_bots();
    }
}

#[cfg(test)]
#[path = "bots_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "bot_work_tests.rs"]
mod work_tests;

#[cfg(test)]
#[path = "bot_page_tests.rs"]
mod page_tests;

#[cfg(test)]
#[path = "memory_page_tests.rs"]
mod memory_page_tests;
