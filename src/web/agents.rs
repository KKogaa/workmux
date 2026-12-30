use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use crossterm::event::KeyModifiers;
use serde::{Deserialize, Serialize};

use super::bots;
use super::chat::{self as web_chat, ChatStarted, ChatStatus};
use super::conversation::{self, MessagesResponse};
use super::graph::{GraphResponse, GraphSource};
use super::nesting::issue_of_branch;
use super::reflow::join_wrapped;
use crate::agent_display::{extract_project_name, extract_worktree_name, sanitize_pane_title};
use crate::agent_error::{AgentError, AgentErrorKind};
use crate::agent_staleness::is_stale;
use crate::bot_answer::{self, NotAnswered};
use crate::bot_store::BotStore;
use crate::codemaxxing::bot_guard;
use crate::command::agent_scope::retain_workmux_agents;
use crate::command::capture::{capture_output_joined, capture_pane_output_joined};
use crate::command::chat::{self, ChatOutcome};
use crate::command::dashboard::bots as dashboard_bots;
use crate::command::dashboard::keymap::modified_char;
use crate::command::foreman_overview as overview;
use crate::command::foreman_watchdog;
use crate::command::send::send_text_now;
use crate::command::{bot_chat, bot_loop};
use crate::config::Config;
use crate::dialog::{self, Choice, Dialog};
use crate::input_guard::{self, Blocked, is_blocked};
use crate::multiplexer::conversation::ClaudeForker;
use crate::multiplexer::{
    AgentPane, AgentStatus, Multiplexer, create_backend, detect_backend_strict,
};
use crate::remote;
use crate::state::{PaneKey, StateStore};
use crate::web::foreman;
use crate::web::foreman::StartForeman;
use crate::web::settings::WebConfig;
use crate::web::start::{self, StartError, StartOptions, StartRequest, Started};

#[derive(Serialize, Clone)]
pub struct AgentListResponse {
    pub generated_at: u64,
    pub agents: Vec<AgentCard>,
}

#[derive(Serialize, Clone)]
pub struct InputTiming {
    pub refresh_after_ms: u64,
    pub timeout_ms: u64,
}

impl From<&WebConfig> for InputTiming {
    fn from(web: &WebConfig) -> Self {
        Self {
            refresh_after_ms: web.refresh_after_input_ms(),
            timeout_ms: web.input_timeout_ms(),
        }
    }
}

#[derive(Serialize, Clone)]
pub struct AgentCard {
    pub pane_id: String,
    pub project: String,
    pub worktree: String,
    pub session: String,
    pub window_name: String,
    pub agent_kind: Option<String>,
    pub status: &'static str,
    pub stale: bool,
    pub elapsed_secs: Option<u64>,
    pub title: Option<String>,
    pub role: Option<&'static str>,
    pub item: Option<String>,
    pub runtime: Option<String>,
    pub summary: Option<String>,
    pub waiting_reason: Option<String>,
    pub codemaxxing: bool,
    pub remote_name: Option<String>,
    pub can_send_keys: bool,
}

#[derive(Serialize, Clone)]
pub struct AgentOutputResponse {
    pub pane_id: String,
    pub status: &'static str,
    pub waiting_reason: Option<String>,
    pub output: String,
    pub dialog: Option<DialogInfo>,
    pub input: InputTiming,
}

#[derive(Serialize, Clone)]
pub struct DialogInfo {
    pub id: String,
    pub question: String,
    pub detail: Vec<String>,
    pub yes_key: String,
    pub options: Vec<Choice>,
    /// Known to delete something, by the same check the terminal's card uses.
    pub deletes: bool,
}

impl From<Dialog> for DialogInfo {
    fn from(dialog: Dialog) -> Self {
        Self {
            id: dialog.id(),
            deletes: bot_guard::deletes(&dialog.detail.join(" ")),
            question: dialog.question,
            detail: dialog.detail,
            yes_key: dialog.yes_key,
            options: dialog.options,
        }
    }
}

#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum WebKey {
    Yes,
    No,
    Enter,
    Esc,
    CtrlC,
    Tab,
    Bspace,
    Up,
    Down,
    Left,
    Right,
    #[serde(rename = "1")]
    D1,
    #[serde(rename = "2")]
    D2,
    #[serde(rename = "3")]
    D3,
    #[serde(rename = "4")]
    D4,
    #[serde(rename = "5")]
    D5,
    #[serde(rename = "6")]
    D6,
    #[serde(rename = "7")]
    D7,
    #[serde(rename = "8")]
    D8,
    #[serde(rename = "9")]
    D9,
}

pub enum KeyOutcome {
    Sent(Vec<String>),
    NoAgent,
    Detached,
}

impl AgentListResponse {
    pub fn without_clock(&self) -> Self {
        let mut list = self.clone();
        list.generated_at = 0;
        list.agents.iter_mut().for_each(|a| a.elapsed_secs = None);
        list
    }
}

pub trait AgentSource: Send + Sync {
    fn list(&self) -> Result<AgentListResponse>;

    fn output(&self, pane_id: &str, lines: u16) -> Result<Option<AgentOutputResponse>>;

    fn send_prompt(&self, pane_id: &str, text: &str) -> Result<bool>;

    /// `Yes`, `No` and the digits are refused unless `seen` is the id of the open
    /// dialog, and a digit also unless it is one of that dialog's options.
    fn send_key(&self, pane_id: &str, key: WebKey, seen: Option<&str>) -> Result<KeyOutcome>;

    fn start_options(&self) -> Result<StartOptions>;

    fn start_orchestrator(&self, request: &StartRequest) -> Result<Started, StartError>;

    fn start_foreman(&self, request: &StartForeman) -> Result<String, StartError>;

    fn foreman_rows(&self) -> Result<Vec<overview::Row>> {
        Ok(Vec::new())
    }

    fn messages(&self, _pane_id: &str, _after: &str) -> Result<Option<MessagesResponse>> {
        Ok(None)
    }

    fn chat_status(&self) -> Result<ChatStatus> {
        Ok(ChatStatus::default())
    }

    fn start_chat(&self, _new: bool) -> Result<ChatStarted> {
        anyhow::bail!("this panel cannot start a chat")
    }

    fn bot_chat_status(&self, _id: &str) -> Result<ChatStatus> {
        Ok(ChatStatus::default())
    }

    fn start_bot_chat(&self, _id: &str, _new: bool) -> Result<ChatStarted> {
        anyhow::bail!("this panel cannot start a chat")
    }

    fn pause_bot(&self, _id: &str, _paused: bool) -> Result<()> {
        anyhow::bail!("this panel cannot pause a bot")
    }

    fn graph(&self) -> Result<GraphResponse> {
        anyhow::bail!("this panel cannot read the graph")
    }

    fn bots(&self) -> Result<bots::Found> {
        Ok(bots::Found::default())
    }
}

pub struct LiveAgents {
    config: Config,
    state_dir: PathBuf,
    main_roots: Mutex<HashMap<PathBuf, PathBuf>>,
    chat_typing: Mutex<()>,
    graph: GraphSource,
    decision_logs: Mutex<dashboard_bots::DecisionLogs>,
}

impl LiveAgents {
    pub fn new(config: Config, state_dir: PathBuf) -> Self {
        Self {
            config,
            state_dir,
            main_roots: Mutex::default(),
            chat_typing: Mutex::default(),
            graph: GraphSource::default(),
            decision_logs: Mutex::default(),
        }
    }

    fn chat_agent(&self, mux: &dyn Multiplexer) -> Result<Option<(AgentPane, Option<String>)>> {
        let store = StateStore::open_read_only()?;
        let home = home::home_dir().context("Could not determine home directory")?;
        let found = web_chat::running_agent(mux, &store, &self.config, &home)?;
        Ok(found.map(|(mut agent, session_id)| {
            dialog::overlay(std::slice::from_mut(&mut agent), mux);
            (agent, session_id)
        }))
    }

    fn bots_store(&self) -> BotStore {
        BotStore::new(&self.state_dir)
    }

    fn bot_agent(
        &self,
        mux: &dyn Multiplexer,
        id: &str,
        running: chat::Running,
    ) -> (AgentPane, Option<String>) {
        let mut agent = running.agent(
            &self.config,
            &self.bots_store().dir(id),
            chat::BOT_SESSION,
            &chat::bot_window(id),
        );
        dialog::overlay(std::slice::from_mut(&mut agent), mux);
        (agent, running.session_id)
    }

    fn chat_in_pane(
        &self,
        mux: &dyn Multiplexer,
        pane_id: &str,
    ) -> Result<Option<(AgentPane, Option<String>)>> {
        let main = self
            .chat_agent(mux)?
            .filter(|(agent, _)| agent.pane_id == pane_id);
        if main.is_some() {
            return Ok(main);
        }
        self.bot_chat_in_pane(mux, &StateStore::open_read_only()?, pane_id)
    }

    fn bot_chat_in_pane(
        &self,
        mux: &dyn Multiplexer,
        state: &StateStore,
        pane_id: &str,
    ) -> Result<Option<(AgentPane, Option<String>)>> {
        Ok(bot_chat::running_in_pane(mux, state, pane_id)?
            .map(|(id, running)| self.bot_agent(mux, &id, running)))
    }

    fn started(&self, mux: &dyn Multiplexer, started: chat::Chat) -> Result<ChatStarted> {
        if started.outcome != ChatOutcome::Found {
            chat::wait_until_harness_drawn(mux, &self.config, &started.pane_id)?;
        }
        Ok(ChatStarted {
            pane_id: started.pane_id,
            notice: chat::join_notices([
                started
                    .not_resumed
                    .map(|reason| reason.message().to_string()),
                started.warning,
            ]),
        })
    }

    fn status_of(&self, mux: &dyn Multiplexer, agent: Option<AgentPane>) -> ChatStatus {
        let now = now_secs();
        ChatStatus {
            supported: mux.name() == "tmux",
            harness: chat::harness_display_name(self.config.chat.harness()),
            chat: agent.map(|agent| card(&agent, &self.config, false, now)),
        }
    }

    fn find(&self, mux: &dyn Multiplexer, pane_id: &str) -> Result<Option<AgentPane>> {
        if let Some((chat, _)) = self.chat_in_pane(mux, pane_id)? {
            return Ok(Some(chat));
        }
        let agents = self.load(mux)?;
        Ok(listed(&agents, pane_id).cloned())
    }

    fn pane_output(
        &self,
        mux: &dyn Multiplexer,
        agent: &AgentPane,
        lines: u16,
    ) -> Result<AgentOutputResponse> {
        let capture = if agent.remote.is_some() {
            capture_output_joined
        } else {
            capture_pane_output_joined
        };
        let output = capture(mux, &agent.pane_id, lines)?;
        Ok(AgentOutputResponse {
            pane_id: agent.pane_id.clone(),
            status: status_name(agent.status),
            waiting_reason: agent.waiting_reason.clone(),
            output: collapse_blank_runs(&join_wrapped(&output), self.config.web.max_blank_lines()),
            dialog: dialog::read(mux, agent).map(DialogInfo::from),
            input: InputTiming::from(&self.config.web),
        })
    }

    fn type_into_chat(&self, mux: &dyn Multiplexer, agent: &AgentPane, text: &str) -> Result<()> {
        let _typing = self
            .chat_typing
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        input_guard::check_free(mux, agent)
            .map_err(|blocked| chat_refusal(blocked, &agent.pane_id))?;
        mux.send_prompt_to_agent(&agent.pane_id, text, agent.agent_kind.as_deref())
    }

    fn places(&self, mux: &dyn Multiplexer) -> Result<Vec<start::Place>> {
        let agents = self.load(mux)?;
        let foremen = foreman::places(&self.state_dir)?;
        start::collect_places(mux, &self.config, &agents, &foremen)
    }

    fn load(&self, mux: &dyn Multiplexer) -> Result<Vec<AgentPane>> {
        let mut report = StateStore::open_read_only()?.load_reconciled_agent_report(mux)?;
        let mut agents = std::mem::take(&mut report.agents);
        retain_workmux_agents(&self.config, mux, &mut agents);
        dialog::overlay(&mut agents, mux);

        let mut records = remote::cache::all();
        records.retain(|record| !record.cleanup_pending());
        let observations = remote::agents::observations(&self.config, &records, true);
        agents.extend(remote::agents::rows(
            &records,
            &report.remote_agents,
            &observations,
            &remote::agents::hosts(&self.config),
            now_secs(),
        ));
        Ok(agents)
    }
}

impl AgentSource for LiveAgents {
    fn foreman_rows(&self) -> Result<Vec<overview::Row>> {
        let mux = create_backend(detect_backend_strict()?);
        let repos = {
            let mut roots = self
                .main_roots
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            overview::agent_repos(mux.as_ref(), &mut roots)?
        };
        overview::rows(&self.state_dir, &repos, &|record| {
            foreman_watchdog::window_live(mux.as_ref(), record)
        })
    }

    fn list(&self) -> Result<AgentListResponse> {
        let mux = create_backend(detect_backend_strict()?);
        let agents = self.load(mux.as_ref())?;
        let now = now_secs();
        Ok(AgentListResponse {
            generated_at: now,
            agents: cards(&agents, &self.config, now),
        })
    }

    fn graph(&self) -> Result<GraphResponse> {
        let mux = create_backend(detect_backend_strict()?);
        let agents = self.load(mux.as_ref())?;
        let now = now_secs();
        let list = cards(&agents, &self.config, now);
        self.graph
            .read(mux.as_ref(), agents, &list, &self.config, now)
    }

    fn bots(&self) -> Result<bots::Found> {
        let mux: Arc<dyn Multiplexer> = create_backend(detect_backend_strict()?);
        let agents = self.load(mux.as_ref())?;
        let agents = self
            .graph
            .with_parents(mux.as_ref(), agents, &self.config)?;
        let loaded = dashboard_bots::load_bots(mux.clone(), &self.decision_logs)
            .map_err(anyhow::Error::msg)?;
        let nodes = dashboard_bots::build_at(
            &loaded,
            &agents,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            now_secs(),
        );
        let known: Vec<&AgentPane> = agents.iter().chain(&loaded.chat_agents).collect();
        let questions = waiting_questions(mux.as_ref(), &nodes, &known);
        let codemaxxing_repos = codemaxxing_repos(mux.as_ref(), &nodes);
        Ok(bots::Found {
            loaded,
            nodes,
            questions,
            codemaxxing_repos,
        })
    }

    fn output(&self, pane_id: &str, lines: u16) -> Result<Option<AgentOutputResponse>> {
        let mux = create_backend(detect_backend_strict()?);
        let Some(agent) = self.find(mux.as_ref(), pane_id)? else {
            return Ok(None);
        };
        Ok(Some(self.pane_output(mux.as_ref(), &agent, lines)?))
    }

    fn messages(&self, pane_id: &str, after: &str) -> Result<Option<MessagesResponse>> {
        let mux = create_backend(detect_backend_strict()?);
        let chat = self.chat_in_pane(mux.as_ref(), pane_id)?;
        let (agent, chat_session) = match chat {
            Some((agent, session_id)) => (agent, Some(session_id)),
            None => match listed(&self.load(mux.as_ref())?, pane_id) {
                Some(agent) => (agent.clone(), None),
                None => return Ok(None),
            },
        };
        let local_claude = agent.agent_kind.as_deref() == Some("claude") && agent.remote.is_none();
        if !local_claude {
            return Ok(Some(MessagesResponse::pane()));
        }
        let session_id = match chat_session {
            Some(session_id) => session_id,
            None => recorded_session_id(mux.as_ref(), pane_id)?,
        };
        Ok(Some(conversation::session_messages(
            &ClaudeForker::new(),
            &agent.path,
            session_id.as_deref(),
            after,
        )))
    }

    fn send_prompt(&self, pane_id: &str, text: &str) -> Result<bool> {
        let mux = create_backend(detect_backend_strict()?);
        let chat = self.chat_in_pane(mux.as_ref(), pane_id)?;
        if let Some((agent, _)) = chat {
            self.type_into_chat(mux.as_ref(), &agent, text)?;
            return Ok(true);
        }
        let agents = self.load(mux.as_ref())?;
        let Some(agent) = listed(&agents, pane_id) else {
            return Ok(false);
        };
        if dialog::read(mux.as_ref(), agent).is_some() {
            return Err(waiting_on_dialog(pane_id));
        }
        send_text_now(&self.config, mux.as_ref(), agent.clone(), text)?;
        Ok(true)
    }

    fn chat_status(&self) -> Result<ChatStatus> {
        let mux = create_backend(detect_backend_strict()?);
        let found = self.chat_agent(mux.as_ref())?;
        Ok(self.status_of(mux.as_ref(), found.map(|(agent, _)| agent)))
    }

    fn start_chat(&self, new: bool) -> Result<ChatStarted> {
        let mux = create_backend(detect_backend_strict()?);
        let started = if new {
            chat::start_new(mux.as_ref(), &self.config)?
        } else {
            chat::ensure(mux.as_ref(), &self.config)?
        };
        self.started(mux.as_ref(), started)
    }

    fn bot_chat_status(&self, id: &str) -> Result<ChatStatus> {
        let mux = create_backend(detect_backend_strict()?);
        let found = bot_chat::running(mux.as_ref(), &StateStore::open_read_only()?, id)?
            .map(|running| self.bot_agent(mux.as_ref(), id, running).0);
        Ok(self.status_of(mux.as_ref(), found))
    }

    fn start_bot_chat(&self, id: &str, new: bool) -> Result<ChatStarted> {
        let mux = create_backend(detect_backend_strict()?);
        let store = self.bots_store();
        let open = if new {
            bot_chat::start_new
        } else {
            bot_chat::ensure
        };
        let started = open(mux.as_ref(), &self.config, &store, id)?;
        let updates_notice = bot_loop::ensure_or_notice(mux.as_ref(), &store, id);
        let reply = self.started(mux.as_ref(), started)?;
        Ok(ChatStarted {
            notice: chat::join_notices([reply.notice, updates_notice.map(str::to_string)]),
            ..reply
        })
    }

    fn pause_bot(&self, id: &str, paused: bool) -> Result<()> {
        self.bots_store().set_paused(id, paused)
    }

    fn send_key(&self, pane_id: &str, key: WebKey, seen: Option<&str>) -> Result<KeyOutcome> {
        let mux = create_backend(detect_backend_strict()?);
        let Some(agent) = self.find(mux.as_ref(), pane_id)? else {
            return Ok(KeyOutcome::NoAgent);
        };
        if remote::agents::is_detached(&agent) {
            return Ok(KeyOutcome::Detached);
        }
        let checked = answers_dialog(key);
        let dialog = checked
            .then(|| dialog::read(mux.as_ref(), &agent))
            .flatten();
        let changed = || {
            AgentError::error(
                AgentErrorKind::Waiting,
                format!("the dialog in pane {pane_id} changed; check it and answer again"),
            )
        };
        if checked && !may_press(key, dialog.as_ref(), seen) {
            return Err(changed());
        }
        let keys = key_sequence(key, dialog.as_ref(), is_blocked(&agent));
        if mux.requires_focus_for_input() {
            mux.switch_to_pane(&agent.pane_id, Some(&agent.window_name))?;
        }
        let press = || {
            keys.iter()
                .try_for_each(|name| mux.send_key(&agent.pane_id, name))
        };
        let store = self.bots_store();
        let sent =
            bot_answer::press_once_in_chat(mux.as_ref(), &store, pane_id, dialog.as_ref(), press);
        sent.map_err(|error| match error {
            NotAnswered::Changed => changed(),
            other => anyhow!("{other}"),
        })?;
        Ok(KeyOutcome::Sent(keys))
    }

    fn start_options(&self) -> Result<StartOptions> {
        let mux = create_backend(detect_backend_strict()?);
        Ok(start::options(&self.config, self.places(mux.as_ref())?))
    }

    fn start_orchestrator(&self, request: &StartRequest) -> Result<Started, StartError> {
        let mux = create_backend(detect_backend_strict().map_err(StartError::Failed)?);
        let places = self.places(mux.as_ref()).map_err(StartError::Failed)?;
        start::start(mux.as_ref(), &self.config, &places, request)
    }

    fn start_foreman(&self, request: &StartForeman) -> Result<String, StartError> {
        let mux = create_backend(detect_backend_strict().map_err(StartError::Failed)?);
        let places = self.places(mux.as_ref()).map_err(StartError::Failed)?;
        foreman::start(mux.as_ref(), &self.state_dir, &places, request)
    }
}

fn waiting_questions(
    mux: &dyn Multiplexer,
    nodes: &[dashboard_bots::BotNode],
    agents: &[&AgentPane],
) -> HashMap<String, DialogInfo> {
    nodes
        .iter()
        .filter_map(|node| {
            let pane_id = bots::card_pane(node)?;
            let agent = agents.iter().find(|agent| agent.pane_id == pane_id)?;
            let shown = dialog::read(mux, agent)?;
            Some((pane_id.to_string(), DialogInfo::from(shown)))
        })
        .collect()
}

fn codemaxxing_repos(mux: &dyn Multiplexer, nodes: &[dashboard_bots::BotNode]) -> HashSet<PathBuf> {
    nodes
        .iter()
        .filter_map(|node| node.chat.as_ref())
        .flat_map(|chat| &chat.repos)
        .filter(|repo| crate::codemaxxing::orchestrator_default(mux, repo))
        .cloned()
        .collect()
}

fn recorded_session_id(mux: &dyn Multiplexer, pane_id: &str) -> Result<Option<String>> {
    let key = PaneKey {
        backend: mux.name().to_string(),
        instance: mux.resolve_instance_id()?,
        pane_id: pane_id.to_string(),
    };
    let state = StateStore::open_read_only()?.get_agent(&key)?;
    Ok(state.and_then(|state| state.agent_session_id))
}

fn waiting_on_dialog(pane_id: &str) -> anyhow::Error {
    AgentError::error(
        AgentErrorKind::Waiting,
        format!("the agent in pane {pane_id} is waiting on a dialog; nothing sent"),
    )
}

fn chat_refusal(blocked: Blocked, pane_id: &str) -> anyhow::Error {
    let refusal = match blocked {
        Blocked::Dialog => return waiting_on_dialog(pane_id),
        Blocked::UnsentText => web_chat::UNSENT,
        Blocked::UnreadableBox => web_chat::UNREADABLE,
    };
    AgentError::error(AgentErrorKind::Waiting, refusal)
}

fn answers_dialog(key: WebKey) -> bool {
    matches!(key, WebKey::Yes | WebKey::No) || digit(key).is_some()
}

fn digit(key: WebKey) -> Option<&'static str> {
    let digits = [
        (WebKey::D1, "1"),
        (WebKey::D2, "2"),
        (WebKey::D3, "3"),
        (WebKey::D4, "4"),
        (WebKey::D5, "5"),
        (WebKey::D6, "6"),
        (WebKey::D7, "7"),
        (WebKey::D8, "8"),
        (WebKey::D9, "9"),
    ];
    digits.iter().find(|(k, _)| *k == key).map(|(_, d)| *d)
}

/// A digit is an option of the open dialog; `Yes` and `No` may also answer a
/// prompt with no dialog. Either way the caller must have seen this dialog.
fn may_press(key: WebKey, open: Option<&Dialog>, seen: Option<&str>) -> bool {
    if open.map(Dialog::id).as_deref() != seen {
        return false;
    }
    match (digit(key), open) {
        (Some(pressed), Some(dialog)) => dialog.options.iter().any(|o| o.key == pressed),
        (Some(_), None) => false,
        (None, _) => true,
    }
}

fn key_sequence(key: WebKey, dialog: Option<&Dialog>, blocked: bool) -> Vec<String> {
    if let (WebKey::Yes, Some(dialog)) = (key, dialog) {
        return vec![dialog.yes_key.clone()];
    }
    let names: &[&str] = match key {
        WebKey::Yes => &["y", "Enter"],
        WebKey::No if dialog.is_some() || blocked => &["Escape"],
        WebKey::No => &["n", "Enter"],
        WebKey::CtrlC => return vec![modified_char('c', KeyModifiers::CONTROL)],
        WebKey::Enter => &["Enter"],
        WebKey::Esc => &["Escape"],
        WebKey::Tab => &["Tab"],
        WebKey::Bspace => &["BSpace"],
        WebKey::Up => &["Up"],
        WebKey::Down => &["Down"],
        WebKey::Left => &["Left"],
        WebKey::Right => &["Right"],
        WebKey::D1 => &["1"],
        WebKey::D2 => &["2"],
        WebKey::D3 => &["3"],
        WebKey::D4 => &["4"],
        WebKey::D5 => &["5"],
        WebKey::D6 => &["6"],
        WebKey::D7 => &["7"],
        WebKey::D8 => &["8"],
        WebKey::D9 => &["9"],
    };
    names.iter().map(|name| name.to_string()).collect()
}

fn listed<'a>(agents: &'a [AgentPane], pane_id: &str) -> Option<&'a AgentPane> {
    agents.iter().find(|agent| agent.pane_id == pane_id)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn status_name(status: Option<AgentStatus>) -> &'static str {
    match status {
        Some(AgentStatus::Working) => "working",
        Some(AgentStatus::Waiting) => "waiting",
        Some(AgentStatus::Check) => "check",
        Some(AgentStatus::Done) => "done",
        None => "unknown",
    }
}

fn priority(status: Option<AgentStatus>, stale: bool) -> u8 {
    if stale {
        return 4;
    }
    match status {
        Some(AgentStatus::Waiting | AgentStatus::Check) => 0,
        Some(AgentStatus::Done) => 1,
        Some(AgentStatus::Working) => 2,
        None => 3,
    }
}

fn numeric_pane_order(pane_id: &str) -> (u64, &str) {
    let number = pane_id.strip_prefix('%').unwrap_or(pane_id).parse();
    (number.unwrap_or(u64::MAX), pane_id)
}

fn cards(agents: &[AgentPane], config: &Config, now: u64) -> Vec<AgentCard> {
    let stale_after = config.stale_after_secs();
    let mut keyed: Vec<_> = agents
        .iter()
        .map(|agent| {
            let stale = is_stale(
                agent.activity_ts(),
                agent.status,
                now,
                stale_after,
                false,
                false,
            );
            let age = agent
                .activity_ts()
                .map_or(u64::MAX, |ts| now.saturating_sub(ts));
            let key = (
                priority(agent.status, stale),
                age,
                numeric_pane_order(&agent.pane_id),
            );
            (key, card(agent, config, stale, now))
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|(_, card)| card).collect()
}

fn card(agent: &AgentPane, config: &Config, stale: bool, now: u64) -> AgentCard {
    let (project, worktree) = match &agent.remote {
        Some(remote) => (
            remote
                .project_root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            remote.handle.clone(),
        ),
        None => (
            extract_project_name(&agent.path),
            extract_worktree_name(
                &agent.session,
                &agent.window_name,
                config.window_prefix(),
                &agent.path,
            )
            .0,
        ),
    };
    let role = role_of(agent, config.orchestrator.window_name());
    let item = issue_of_branch(&worktree).map(|issue| format!("#{issue}"));
    let summary = summary_line(
        agent
            .waiting_reason
            .as_deref()
            .or(agent.pane_title.as_deref()),
        &worktree,
        &project,
        config.post_create.as_deref().unwrap_or_default(),
    );
    AgentCard {
        pane_id: agent.pane_id.clone(),
        project,
        worktree,
        session: agent.session.clone(),
        window_name: agent.window_name.clone(),
        agent_kind: agent.agent_kind.clone(),
        status: status_name(agent.status),
        stale,
        elapsed_secs: agent.status_ts.map(|ts| now.saturating_sub(ts)),
        title: agent.pane_title.clone(),
        role,
        item,
        runtime: agent.label.clone().or_else(|| agent.agent_kind.clone()),
        summary,
        waiting_reason: agent.waiting_reason.clone(),
        codemaxxing: agent.codemaxxing,
        remote_name: agent.remote.as_ref().map(|r| r.at.remote.clone()),
        can_send_keys: agent.remote.as_ref().is_none_or(|r| r.attached),
    }
}

fn role_of(agent: &AgentPane, orchestrator_window: &str) -> Option<&'static str> {
    if agent.window_name.starts_with(orchestrator_window) {
        Some("orchestrator")
    } else if agent.window_name.contains("review") {
        Some("reviewer")
    } else if agent.parent.is_some() {
        Some("worker")
    } else {
        None
    }
}

fn injected_by_workmux(line: &str, post_create: &[String]) -> bool {
    crate::agent_display::is_injected_pane_title(line, post_create)
}

fn summary_line(
    raw: Option<&str>,
    worktree: &str,
    project: &str,
    post_create: &[String],
) -> Option<String> {
    let title = sanitize_pane_title(raw, worktree, project)?;
    if injected_by_workmux(title, post_create) {
        return None;
    }
    let text = title.lines().take(2).collect::<Vec<_>>().join("\n");
    Some(text)
}

fn collapse_blank_runs(text: &str, max_run: usize) -> String {
    let mut blanks = 0;
    let mut kept = String::with_capacity(text.len());
    for line in text.lines() {
        blanks = if line.trim().is_empty() {
            blanks + 1
        } else {
            0
        };
        if blanks <= max_run {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::create::tests::TestMux;

    fn agent(pane_id: &str, status: Option<&str>, ts: u64) -> AgentPane {
        serde_json::from_value(serde_json::json!({
            "session": "main",
            "window_name": "wm-feature",
            "pane_id": pane_id,
            "path": "/code/app__worktrees/feature",
            "status": status,
            "status_ts": ts,
        }))
        .unwrap()
    }

    fn summary(raw: &str) -> Option<String> {
        summary_line(Some(raw), "feature", "app", &["bun install".to_string()])
    }

    #[test]
    fn a_chat_pane_the_agent_list_leaves_out_still_shows_its_output() {
        let home = tempfile::tempdir().unwrap();
        let live = LiveAgents::new(Config::default(), home.path().to_path_buf());
        let chat = AgentPane {
            session: chat::CHAT_SESSION.to_string(),
            window_name: chat::CHAT_WINDOW.to_string(),
            ..agent("%1", Some("done"), 0)
        };
        let mux = TestMux::default();
        *mux.screen.lock().unwrap() = Some("hello from the chat\n\n".to_string());

        let shown = live.pane_output(&mux, &chat, 20).unwrap();

        assert_eq!(shown.pane_id, "%1");
        assert_eq!(shown.status, status_name(chat.status));
        assert_eq!(shown.output.trim_end(), "hello from the chat");
    }

    #[test]
    fn a_message_is_not_typed_into_a_chat_that_shows_a_dialog() {
        let home = tempfile::tempdir().unwrap();
        let live = LiveAgents::new(Config::default(), home.path().to_path_buf());
        let chat = agent("%1", Some("waiting"), 0);

        let error = live
            .type_into_chat(&TestMux::default(), &chat, "merge it")
            .unwrap_err();

        assert_eq!(error.to_string(), waiting_on_dialog("%1").to_string());
    }

    #[test]
    fn a_chat_with_unsent_text_or_no_input_box_refuses_a_message() {
        let home = tempfile::tempdir().unwrap();
        let live = LiveAgents::new(Config::default(), home.path().to_path_buf());
        let chat = agent("%1", Some("done"), 0);
        for (screen, text) in [
            ("────────\n❯ Merge the\n────────", web_chat::UNSENT),
            ("no box here", web_chat::UNREADABLE),
        ] {
            let mux = TestMux::default();
            *mux.screen.lock().unwrap() = Some(screen.to_string());

            let error = live.type_into_chat(&mux, &chat, "merge it").unwrap_err();

            assert_eq!(error.to_string(), text);
            assert!(mux.sent_keys.lock().unwrap().is_empty());
        }
    }

    fn with_bot_chat(mux: &TestMux, id: &str) {
        mux.bot_chats.lock().unwrap().insert(
            id.to_string(),
            crate::multiplexer::ChatPane {
                pane_id: "%7".to_string(),
                session_id: Some("session-7".to_string()),
            },
        );
    }

    #[test]
    fn a_bot_chat_takes_messages_by_its_pane_under_the_unsent_text_rule() {
        let home = tempfile::tempdir().unwrap();
        let live = LiveAgents::new(Config::default(), home.path().to_path_buf());
        let state = StateStore::with_path(home.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        with_bot_chat(&mux, "abc");
        *mux.screen.lock().unwrap() = Some("────────\n❯ Merge the\n────────".to_string());

        let (chat, session) = live.bot_chat_in_pane(&mux, &state, "%7").unwrap().unwrap();
        let error = live.type_into_chat(&mux, &chat, "merge it").unwrap_err();

        assert_eq!(chat.pane_id, "%7");
        assert_eq!(session.as_deref(), Some("session-7"));
        assert_eq!(error.to_string(), web_chat::UNSENT);
        assert!(mux.sent_keys.lock().unwrap().is_empty());
        assert!(live.bot_chat_in_pane(&mux, &state, "%8").unwrap().is_none());
    }

    #[test]
    fn pausing_writes_the_record_and_resuming_clears_the_reason() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::test_support::init_repo(&repo);
        let store = BotStore::new(home.path());
        let id = store
            .create(
                "helper",
                "Watch the repository",
                &[repo.to_str().unwrap().to_string()],
                crate::bot_store::StartRules::default(),
            )
            .unwrap()
            .id;
        let live = LiveAgents::new(Config::default(), home.path().to_path_buf());

        live.pause_bot(&id, true).unwrap();
        let paused = store.load(&id).unwrap();
        store.pause_because(&id, "it failed three times").unwrap();
        live.pause_bot(&id, false).unwrap();
        let resumed = store.load(&id).unwrap();

        assert!(paused.paused);
        assert!(!resumed.paused);
        assert_eq!(resumed.pause_reason, None);
    }

    #[test]
    fn a_status_text_is_the_summary_cut_to_two_lines() {
        assert_eq!(
            summary("Fixing the cache\nstep 2\nstep 3").as_deref(),
            Some("Fixing the cache\nstep 2")
        );
    }

    #[test]
    fn commands_workmux_injected_are_never_the_summary() {
        let scrub = "for _wm_v in $(awk 'BEGIN{}'); do unset \"$_wm_v\"; done; unset _wm_v";
        assert_eq!(summary(scrub), None);
        assert_eq!(summary(" bun install "), None);
        assert_eq!(summary("zsh"), None);
        assert_eq!(summary_line(None, "feature", "app", &[]), None);
    }

    #[test]
    fn a_card_names_role_item_and_runtime() {
        let mut worker = agent("%1", Some("working"), 90);
        worker.label = Some("claude · sonnet/high".to_string());
        worker.pane_title = Some("bun install".to_string());
        worker.parent = Some(crate::multiplexer::types::OrchestratorRef {
            id: "@1".to_string(),
            name: "orchestrator".to_string(),
        });
        let config = Config {
            post_create: Some(vec!["bun install".to_string()]),
            ..Config::default()
        };
        let mut feature = worker.clone();
        feature.path = "/code/app__worktrees/feat-128-cards".into();
        feature.window_name = "wm-feat-128-cards".to_string();
        let shown = card(&feature, &config, false, 100);
        assert_eq!(shown.role, Some("worker"));
        assert_eq!(shown.item.as_deref(), Some("#128"));
        assert_eq!(shown.runtime.as_deref(), Some("claude · sonnet/high"));
        assert_eq!(shown.summary, None);
        let mut lead = agent("%2", None, 90);
        lead.window_name = "orchestrator-2".to_string();
        assert_eq!(card(&lead, &config, false, 100).role, Some("orchestrator"));
    }

    #[test]
    fn sorts_waiting_first_then_recency_then_pane_id() {
        let now = 100_000;
        let agents = [
            agent("%1", None, 0),
            agent("%2", None, now),
            agent("%3", Some("working"), now),
            agent("%4", Some("done"), now),
            agent("%5", Some("waiting"), now - 50),
            agent("%10", Some("check"), now - 5),
            agent("%9", Some("waiting"), now - 5),
        ];

        let ids: Vec<_> = cards(&agents, &Config::default(), now)
            .into_iter()
            .map(|c| c.pane_id)
            .collect();

        assert_eq!(ids, ["%9", "%10", "%5", "%4", "%3", "%2", "%1"]);
    }

    #[test]
    fn only_listed_panes_are_readable() {
        let agents = [agent("%1", Some("working"), 0)];

        assert!(listed(&agents, "%1").is_some());
        assert!(listed(&agents, "%2").is_none());
    }

    #[test]
    fn clock_alone_does_not_change_the_list_version() {
        let version = |now| {
            let list = AgentListResponse {
                generated_at: now,
                agents: cards(&[agent("%1", Some("working"), 90)], &Config::default(), now),
            };
            serde_json::to_string(&list.without_clock()).unwrap()
        };

        assert_eq!(version(100), version(160));
    }

    #[test]
    fn card_names_the_project_and_worktree() {
        let card = &cards(&[agent("%1", Some("working"), 90)], &Config::default(), 100)[0];

        assert_eq!(
            (card.project.as_str(), card.worktree.as_str()),
            ("app", "feature")
        );
        assert_eq!((card.status, card.elapsed_secs), ("working", Some(10)));
        assert!(card.can_send_keys);
    }

    #[test]
    fn keys_have_tmux_names() {
        let cases = [
            ("ctrl-c", "C-c"),
            ("enter", "Enter"),
            ("esc", "Escape"),
            ("tab", "Tab"),
            ("bspace", "BSpace"),
            ("up", "Up"),
            ("left", "Left"),
            ("1", "1"),
            ("9", "9"),
        ];
        for (request, name) in cases {
            let key: WebKey = serde_json::from_value(request.into()).unwrap();

            assert_eq!(key_sequence(key, None, false), [name], "{request}");
        }
        for unknown in ["0", "10", "C-d", "kill-server", ""] {
            assert!(serde_json::from_value::<WebKey>(unknown.into()).is_err());
        }
    }

    #[test]
    fn yes_and_no_answer_an_open_dialog() {
        let dialog = dialog::parse(dialog::tests::CLAUDE_DIALOG).unwrap();

        assert_eq!(key_sequence(WebKey::Yes, Some(&dialog), true), ["1"]);
        assert_eq!(key_sequence(WebKey::No, Some(&dialog), true), ["Escape"]);
        assert_eq!(key_sequence(WebKey::Yes, None, false), ["y", "Enter"]);
        assert_eq!(key_sequence(WebKey::No, None, false), ["n", "Enter"]);
    }

    #[test]
    fn no_never_presses_enter_on_an_unread_dialog() {
        let blocked = agent("%1", Some("waiting"), 0);

        assert!(is_blocked(&blocked));
        assert_eq!(key_sequence(WebKey::No, None, true), ["Escape"]);
    }

    #[test]
    fn only_the_dialog_on_screen_can_be_answered() {
        let open = dialog::parse(dialog::tests::CLAUDE_DIALOG).unwrap();
        let shown = open.id();
        let other = dialog::parse(
            &dialog::tests::CLAUDE_DIALOG.replace("touch probe-file.txt", "rm -rf build"),
        )
        .unwrap()
        .id();

        for key in [WebKey::Yes, WebKey::No, WebKey::D1] {
            assert!(may_press(key, Some(&open), Some(&shown)));
            assert!(!may_press(key, Some(&open), Some(&other)));
            assert!(!may_press(key, Some(&open), None));
            assert!(!may_press(key, None, Some(&shown)));
        }
        assert!(may_press(WebKey::Yes, None, None));
        assert!(may_press(WebKey::No, None, None));
    }

    #[test]
    fn a_digit_must_be_an_option_of_the_open_dialog() {
        let open = dialog::parse(dialog::tests::CLAUDE_DIALOG).unwrap();
        let shown = open.id();

        for key in [WebKey::D1, WebKey::D2, WebKey::D3, WebKey::D4] {
            assert!(may_press(key, Some(&open), Some(&shown)));
        }
        for key in [WebKey::D5, WebKey::D9] {
            assert!(!may_press(key, Some(&open), Some(&shown)));
        }
        assert!(!may_press(WebKey::D1, None, None));
    }

    #[test]
    fn other_keys_need_no_dialog() {
        assert!(!answers_dialog(WebKey::Enter));
        assert!(!answers_dialog(WebKey::CtrlC));
    }

    #[test]
    fn collapses_long_blank_runs() {
        assert_eq!(collapse_blank_runs("a\n\n\n\n\n  \nb\n", 2), "a\n\n\nb\n");
    }
}
