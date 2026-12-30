use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::bot_store::Bot;
use crate::command::bot_chat::Brief;
use crate::command::orchestrator::{build_command, is_command_on_path, resolve_selection};
use crate::config::{Config, OrchestratorHarnessConfig};
use crate::multiplexer::agent::{AgentProfile, PROFILES, resolve_profile_with_type, shell_quote};
use crate::multiplexer::conversation::{ClaudeForker, ConversationForker};
use crate::multiplexer::{
    AgentPane, AgentStatus, ChatPane, CreateSessionParams, CreateWindowInSessionParams,
    Multiplexer, create_backend, detect_backend,
};
use crate::state::{AgentState, PaneKey, StateStore};
use crate::util::write_atomic;

pub const CHAT_SESSION: &str = "workmux-chat";
pub const CHAT_WINDOW: &str = "chat";
pub const BOT_SESSION: &str = "workmux-bots";
const BOT_WINDOW_PREFIX: &str = "bot-";
// lint-allow(hardcoded-limit): length of the ids that BotStore generates
const BOT_ID_LENGTH: usize = 12;
pub(super) const CHAT_STATE_FILE: &str = "chat.json";
const BRIEF_FILE: &str = "brief.md";
// lint-allow(hardcoded-limit): how long a first message waits for the harness to come up
const READY_TIMEOUT: Duration = Duration::from_secs(5);
// lint-allow(hardcoded-limit): how often the starting pane is looked at
const READY_POLL: Duration = Duration::from_millis(100);
const SHELLS: [&str; 8] = ["sh", "bash", "zsh", "fish", "dash", "ksh", "nu", "env"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatOutcome {
    Started,
    Found,
    Resumed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotResumed {
    ConversationMissing,
    UnsupportedHarness,
    HarnessChanged,
    RecordUnreadable,
}

impl NotResumed {
    pub fn message(self) -> &'static str {
        match self {
            Self::ConversationMissing => "Previous chat not found; started a new chat",
            Self::UnsupportedHarness => "Harness cannot resume by id; started a new chat",
            Self::HarnessChanged => "Chat harness changed; started a new chat",
            Self::RecordUnreadable => "Chat record could not be read; started a new chat",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    pub pane_id: String,
    pub session_id: Option<String>,
    pub outcome: ChatOutcome,
    pub not_resumed: Option<NotResumed>,
    pub warning: Option<String>,
}

pub(crate) fn join_notices(parts: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(". "))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct ChatRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    harness: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct SavedChat {
    #[serde(flatten)]
    record: ChatRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brief: Option<Brief>,
}

enum Saved {
    Missing,
    Unreadable,
    Read(SavedChat),
}

pub(super) enum Target<'a> {
    Main,
    Bot(&'a Bot),
}

impl Target<'_> {
    fn session(&self) -> &'static str {
        match self {
            Self::Main => CHAT_SESSION,
            Self::Bot(_) => BOT_SESSION,
        }
    }

    fn window(&self) -> String {
        match self {
            Self::Main => CHAT_WINDOW.to_string(),
            Self::Bot(bot) => bot_window(&bot.id),
        }
    }

    fn record_dir<'a>(&'a self, store: &'a StateStore) -> &'a Path {
        match self {
            Self::Main => store.base_path(),
            Self::Bot(bot) => &bot.dir,
        }
    }

    fn pane(&self, mux: &dyn Multiplexer) -> Result<Option<ChatPane>> {
        match self {
            Self::Main => mux.chat_pane(),
            Self::Bot(bot) => Ok(mux.bot_chat_panes()?.remove(&bot.id)),
        }
    }

    fn mark_pane(
        &self,
        mux: &dyn Multiplexer,
        pane_id: &str,
        session_id: Option<&str>,
    ) -> Result<()> {
        match self {
            Self::Main => mux.set_pane_chat(pane_id, session_id),
            Self::Bot(bot) => mux.set_pane_bot_chat(pane_id, &bot.id, session_id),
        }
    }

    fn brief(&self) -> Option<Brief> {
        match self {
            Self::Main => None,
            Self::Bot(bot) => Some(Brief::of(bot)),
        }
    }

    fn unreadable_record(&self) -> Option<NotResumed> {
        match self {
            Self::Main => None,
            Self::Bot(_) => Some(NotResumed::RecordUnreadable),
        }
    }
}

enum ResumePlan {
    Fresh(Option<NotResumed>),
    Resume(String),
}

pub(crate) fn bot_window(id: &str) -> String {
    format!("{BOT_WINDOW_PREFIX}{id}")
}

pub fn is_chat_window(session: Option<&str>, window: Option<&str>) -> bool {
    match (session, window) {
        (Some(CHAT_SESSION), Some(window)) => window == CHAT_WINDOW,
        (Some(BOT_SESSION), Some(window)) => window
            .strip_prefix(BOT_WINDOW_PREFIX)
            .is_some_and(is_bot_id),
        _ => false,
    }
}

fn is_bot_id(text: &str) -> bool {
    let is_lower_hex = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    text.len() == BOT_ID_LENGTH && text.bytes().all(is_lower_hex)
}

struct Launch {
    command: String,
    session_id: Option<String>,
    harness: String,
    profile: &'static dyn AgentProfile,
    brief: Option<Brief>,
}

impl Launch {
    fn with_brief(self, dir: &Path, brief: Option<Brief>, message: Option<String>) -> Result<Self> {
        let command = match message {
            Some(message) => {
                let path = dir.join(BRIEF_FILE);
                write_atomic(&path, message.as_bytes())?;
                let file = path
                    .to_str()
                    .context("Bot folder path contains non-UTF8 characters")?;
                let argument = self.profile.prompt_argument(&shell_quote(file));
                format!("{} {argument}", self.command)
            }
            None => self.command,
        };
        Ok(Self {
            command,
            brief,
            ..self
        })
    }
}

pub fn run(new: bool) -> Result<()> {
    let config = Config::load(None)?;
    let mux = create_backend(detect_backend());
    let chat = if new {
        if is_working(mux.as_ref())? && !confirm_replace("The chat", &config)? {
            println!("Kept the running chat.");
            return Ok(());
        }
        start_new(mux.as_ref(), &config)?
    } else {
        ensure(mux.as_ref(), &config)?
    };
    report(&chat, "", CHAT_SESSION);
    Ok(())
}

pub(super) fn report(chat: &Chat, with: &str, session: &str) {
    if let Some(reason) = chat.not_resumed {
        eprintln!("Warning: {}", reason.message());
    }
    if let Some(warning) = &chat.warning {
        eprintln!("Warning: {warning}");
    }
    println!("{}", summary(chat, with, session));
}

fn summary(chat: &Chat, with: &str, session: &str) -> String {
    let verb = match chat.outcome {
        ChatOutcome::Started => format!("Started the chat{with}"),
        ChatOutcome::Found => format!("The chat{with} is already running"),
        ChatOutcome::Resumed => format!("Resumed the chat{with}"),
    };
    format!(
        "{verb} in tmux session {session} (pane {}, session id {})",
        chat.pane_id,
        chat.session_id.as_deref().unwrap_or("not known yet")
    )
}

pub fn ensure(mux: &dyn Multiplexer, config: &Config) -> Result<Chat> {
    check_tmux(mux, "workmux chat")?;
    let home = home::home_dir().context("Could not determine home directory")?;
    ensure_in(mux, config, &StateStore::new()?, &home)
}

pub fn start_new(mux: &dyn Multiplexer, config: &Config) -> Result<Chat> {
    check_tmux(mux, "workmux chat")?;
    let home = home::home_dir().context("Could not determine home directory")?;
    start_new_in(mux, config, &StateStore::new()?, &home)
}

pub struct Running {
    pub pane_id: String,
    pub session_id: Option<String>,
    pub state: Option<AgentState>,
}

impl Running {
    pub(super) fn is_working(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.status == Some(AgentStatus::Working))
    }

    pub fn agent(&self, config: &Config, home: &Path, session: &str, window: &str) -> AgentPane {
        let state = self.state.as_ref();
        AgentPane {
            name: None,
            session: session.to_string(),
            window_name: window.to_string(),
            pane_id: self.pane_id.clone(),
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
        }
    }
}

pub fn running(mux: &dyn Multiplexer, store: &StateStore) -> Result<Option<Running>> {
    if mux.name() != "tmux" || !mux.is_running()? {
        return Ok(None);
    }
    let pane = mux.chat_pane()?;
    pane.map(|pane| running_in(mux, store, pane)).transpose()
}

pub(super) fn running_in(
    mux: &dyn Multiplexer,
    store: &StateStore,
    pane: ChatPane,
) -> Result<Running> {
    let boot_id = mux.server_boot_id()?;
    let state = store
        .get_agent(&pane_key(mux, &pane.pane_id))?
        .filter(|state| state.boot_id == boot_id);
    let session_id = state
        .as_ref()
        .and_then(|state| state.agent_session_id.clone())
        .or(pane.session_id);
    Ok(Running {
        pane_id: pane.pane_id,
        session_id,
        state,
    })
}

pub fn wait_until_harness_drawn(
    mux: &dyn Multiplexer,
    config: &Config,
    pane_id: &str,
) -> Result<()> {
    let deadline = Instant::now() + READY_TIMEOUT;
    // lint-allow(unbounded-loop): ends at the deadline
    loop {
        let Some(info) = mux.get_live_pane_info(pane_id)? else {
            bail!(
                "{} exited while starting.",
                harness_display_name(config.chat.harness())
            );
        };
        let drawn = !is_shell(info.current_command.as_deref())
            && mux
                .capture_pane_joined(pane_id, 0)
                .is_some_and(|screen| harness_has_drawn(&screen));
        if drawn || Instant::now() >= deadline {
            return Ok(());
        }
        thread::sleep(READY_POLL);
    }
}

fn is_shell(command: Option<&str>) -> bool {
    command.is_none_or(|command| SHELLS.contains(&command))
}

fn harness_has_drawn(screen: &str) -> bool {
    let plain = console::strip_ansi_codes(screen);
    plain
        .lines()
        .rev()
        .take_while(|line| !line.contains("exec env "))
        .any(|line| !line.trim().is_empty())
}

pub fn is_working(mux: &dyn Multiplexer) -> Result<bool> {
    if mux.name() != "tmux" || !mux.is_running()? {
        return Ok(false);
    }
    is_working_in(mux, &StateStore::new()?)
}

pub(super) fn check_tmux(mux: &dyn Multiplexer, subject: &str) -> Result<()> {
    if mux.name() != "tmux" {
        bail!("{subject} needs tmux, but this is {}", mux.name());
    }
    if !is_command_on_path("tmux") {
        bail!("{subject} needs tmux, which is not installed (not found on PATH)");
    }
    Ok(())
}

pub(super) fn confirm_replace(subject: &str, config: &Config) -> Result<bool> {
    if !io::stdin().is_terminal() {
        bail!("{subject} is working on a reply; re-run interactively to confirm replacing it.");
    }
    let harness = config.chat.harness();
    let label = harness_display_name(harness);
    eprint!(
        "{subject} is working on a reply. Stop it and start a new chat? (The old chat stays in {label}'s own history.) [y/N] "
    );
    io::stderr().flush().ok();
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .context("Failed to read confirmation")?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

pub fn harness_display_name(harness: &str) -> String {
    let mut chars = harness.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => harness.to_string(),
    }
}

fn is_working_in(mux: &dyn Multiplexer, store: &StateStore) -> Result<bool> {
    let Some(pane) = mux.chat_pane()? else {
        return Ok(false);
    };
    Ok(running_in(mux, store, pane)?.is_working())
}

fn ensure_in(
    mux: &dyn Multiplexer,
    config: &Config,
    store: &StateStore,
    home: &Path,
) -> Result<Chat> {
    let _lock = lock_start(store.base_path())?;
    ensure_locked(mux, config, store, home, &Target::Main)
}

pub(super) fn ensure_locked(
    mux: &dyn Multiplexer,
    config: &Config,
    store: &StateStore,
    home: &Path,
    target: &Target,
) -> Result<Chat> {
    let record_dir = target.record_dir(store);
    if mux.is_running()?
        && let Some(pane) = target.pane(mux)?
    {
        let session_id = running_in(mux, store, pane.clone())?.session_id;
        sync_record_session_id(record_dir, session_id.as_deref())?;
        return Ok(Chat {
            session_id,
            pane_id: pane.pane_id,
            outcome: ChatOutcome::Found,
            not_resumed: None,
            warning: None,
        });
    }
    let (told, plan) = match read_saved(record_dir)? {
        Saved::Missing => (None, ResumePlan::Fresh(None)),
        Saved::Unreadable => (None, ResumePlan::Fresh(target.unreadable_record())),
        Saved::Read(saved) => (saved.brief, plan_resume(config, home, &saved.record)?),
    };
    let brief = target.brief();
    match plan {
        ResumePlan::Resume(session_id) => {
            let message = brief
                .as_ref()
                .filter(|now| told.as_ref() != Some(*now))
                .map(|now| now.message(true))
                .transpose()?;
            let launch = prepare_launch(config, home, Some(&session_id))?
                .with_brief(record_dir, brief, message)?;
            launch_and_save(mux, store, home, target, launch, ChatOutcome::Resumed, None)
        }
        ResumePlan::Fresh(not_resumed) => {
            let launch = prepare_new(config, home, record_dir, brief)?;
            launch_and_save(
                mux,
                store,
                home,
                target,
                launch,
                ChatOutcome::Started,
                not_resumed,
            )
        }
    }
}

fn prepare_new(
    config: &Config,
    home: &Path,
    record_dir: &Path,
    brief: Option<Brief>,
) -> Result<Launch> {
    let message = brief
        .as_ref()
        .map(|brief| brief.message(false))
        .transpose()?;
    prepare_launch(config, home, None)?.with_brief(record_dir, brief, message)
}

fn start_new_in(
    mux: &dyn Multiplexer,
    config: &Config,
    store: &StateStore,
    home: &Path,
) -> Result<Chat> {
    let _lock = lock_start(store.base_path())?;
    start_new_locked(mux, config, store, home, &Target::Main)
}

pub(super) fn start_new_locked(
    mux: &dyn Multiplexer,
    config: &Config,
    store: &StateStore,
    home: &Path,
    target: &Target,
) -> Result<Chat> {
    let launch = prepare_new(config, home, target.record_dir(store), target.brief())?;
    if mux.is_running()?
        && let Some(pane) = target.pane(mux)?
    {
        mux.kill_pane(&pane.pane_id)
            .context("Failed to stop the running chat")?;
    }
    launch_and_save(mux, store, home, target, launch, ChatOutcome::Started, None)
}

fn plan_resume(config: &Config, home: &Path, record: &ChatRecord) -> Result<ResumePlan> {
    let (selection, harness) = resolve_selection(
        &config.orchestrator,
        Some(config.chat.harness()),
        config.chat.model(),
        None,
    )
    .context("Cannot start the chat; check chat.harness and chat.model in the global config")?;
    let profile = resolve_profile_with_type(Some(&harness.command), Some(&selection.harness));
    if record
        .harness
        .as_deref()
        .is_some_and(|saved| saved != selection.harness)
    {
        return Ok(ResumePlan::Fresh(Some(NotResumed::HarnessChanged)));
    }
    if profile.name() != "claude" {
        return Ok(ResumePlan::Fresh(Some(NotResumed::UnsupportedHarness)));
    }
    let Some(session_id) = record.session_id.as_deref() else {
        return Ok(ResumePlan::Fresh(Some(NotResumed::ConversationMissing)));
    };
    let forker = claude_forker(&harness, home);
    match forker.find_conversation(home, session_id)? {
        Some(info) if info.id == session_id => Ok(ResumePlan::Resume(session_id.to_string())),
        _ => Ok(ResumePlan::Fresh(Some(NotResumed::ConversationMissing))),
    }
}

fn claude_forker(harness: &OrchestratorHarnessConfig, home: &Path) -> ClaudeForker {
    let config_dir = harness
        .env
        .get("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from))
        .unwrap_or_else(|| home.join(".claude"));
    ClaudeForker::with_config_dir(config_dir)
}

fn lock_start(state_dir: &Path) -> Result<Flock<fs::File>> {
    lock_file(&state_dir.join("chat.lock"))
}

pub(super) fn lock_file(path: &Path) -> Result<Flock<fs::File>> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    Flock::lock(file, FlockArg::LockExclusive)
        .map_err(|(_file, errno)| errno)
        .with_context(|| format!("Failed to lock {}", path.display()))
}

fn record_path(state_dir: &Path) -> PathBuf {
    state_dir.join(CHAT_STATE_FILE)
}

fn load_record(state_dir: &Path) -> Result<Option<ChatRecord>> {
    Ok(match read_saved(state_dir)? {
        Saved::Read(saved) => Some(saved.record),
        Saved::Missing | Saved::Unreadable => None,
    })
}

pub(super) fn saved_brief(record_dir: &Path) -> Result<Option<Brief>> {
    Ok(match read_saved(record_dir)? {
        Saved::Read(saved) => saved.brief,
        Saved::Missing | Saved::Unreadable => None,
    })
}

fn read_saved(state_dir: &Path) -> Result<Saved> {
    let path = record_path(state_dir);
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::Missing),
        Err(error) => {
            return Err(error).with_context(|| format!("Failed to read {}", path.display()));
        }
    };
    match serde_json::from_str(&content) {
        Ok(saved) => Ok(Saved::Read(saved)),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "ignoring unreadable chat state file");
            Ok(Saved::Unreadable)
        }
    }
}

fn save_record(state_dir: &Path, record: &impl Serialize) -> Result<()> {
    let path = record_path(state_dir);
    let json = serde_json::to_string_pretty(record).context("Failed to serialize chat state")?;
    let mut temp = NamedTempFile::new_in(state_dir)
        .with_context(|| format!("Failed to create temp file in {}", state_dir.display()))?;
    temp.write_all(json.as_bytes())
        .context("Failed to write chat state")?;
    temp.persist(&path)
        .map_err(|error| error.error)
        .with_context(|| format!("Failed to save {}", path.display()))?;
    Ok(())
}

fn sync_record_session_id(state_dir: &Path, session_id: Option<&str>) -> Result<()> {
    let Some(session_id) = session_id else {
        return Ok(());
    };
    let mut record = load_record(state_dir)?.unwrap_or_default();
    if record.session_id.as_deref() == Some(session_id) {
        return Ok(());
    }
    let brief = match record.session_id.replace(session_id.to_string()) {
        Some(_) => None,
        None => saved_brief(state_dir)?,
    };
    save_record(state_dir, &SavedChat { record, brief })
}

pub(super) fn pane_key(mux: &dyn Multiplexer, pane_id: &str) -> PaneKey {
    PaneKey {
        backend: mux.name().to_string(),
        instance: mux.instance_id(),
        pane_id: pane_id.to_string(),
    }
}

fn launch_and_save(
    mux: &dyn Multiplexer,
    store: &StateStore,
    home: &Path,
    target: &Target,
    launch: Launch,
    outcome: ChatOutcome,
    not_resumed: Option<NotResumed>,
) -> Result<Chat> {
    let pane_id = open_window(mux, home, target.session(), &target.window())?;
    let sent = target
        .mark_pane(mux, &pane_id, launch.session_id.as_deref())
        .context("Failed to mark the chat pane")
        .and_then(|()| {
            mux.send_keys(&pane_id, &launch.command)
                .context("Failed to launch the chat command")
        });
    if let Err(error) = sent {
        if let Err(kill) = mux.kill_pane(&pane_id) {
            tracing::warn!(pane_id, %kill, "failed to remove the chat window after a failed start");
        }
        return Err(error);
    }
    save_record(
        target.record_dir(store),
        &SavedChat {
            record: ChatRecord {
                session_id: launch.session_id.clone(),
                harness: Some(launch.harness),
            },
            brief: launch.brief,
        },
    )?;
    Ok(Chat {
        pane_id,
        session_id: launch.session_id,
        outcome,
        not_resumed,
        warning: None,
    })
}

pub(super) fn open_window(
    mux: &dyn Multiplexer,
    home: &Path,
    session: &str,
    window: &str,
) -> Result<String> {
    if mux.session_exists(session)? {
        return mux.create_window_in_session(CreateWindowInSessionParams {
            session_name: session,
            name: Some(window),
            cwd: home,
        });
    }
    mux.create_session(CreateSessionParams {
        prefix: "",
        name: session,
        cwd: home,
        initial_window_name: Some(window),
    })
}

fn prepare_launch(config: &Config, home: &Path, resume_id: Option<&str>) -> Result<Launch> {
    let (selection, harness) = resolve_selection(
        &config.orchestrator,
        Some(config.chat.harness()),
        config.chat.model(),
        None,
    )
    .context("Cannot start the chat; check chat.harness and chat.model in the global config")?;
    if !is_command_on_path(&harness.command) {
        bail!(
            "Chat harness '{}' command '{}' is not installed (not found on PATH)",
            selection.harness,
            harness.command
        );
    }
    let profile = resolve_profile_with_type(Some(&harness.command), Some(&selection.harness));
    let mut extra_args = asking_args(profile, &harness.extra_args);
    let session_id = match (resume_id, profile.session_id_flag()) {
        (Some(id), _) => {
            let forker = claude_forker(&harness, home);
            extra_args.extend(forker.resume_args(id, home));
            Some(id.to_string())
        }
        (None, Some(flag)) => {
            let id = new_session_id()?;
            extra_args.extend([flag.to_string(), id.clone()]);
            Some(id)
        }
        (None, None) => None,
    };
    let command = build_command(
        &OrchestratorHarnessConfig {
            extra_args,
            ..harness
        },
        &selection.harness,
        &selection.model,
        None,
        false,
        false,
    )?;
    Ok(Launch {
        command: format!("exec env {command}"),
        session_id,
        harness: selection.harness,
        profile,
        brief: None,
    })
}

fn asking_args(profile: &'static dyn AgentProfile, args: &[String]) -> Vec<String> {
    let profiles = if profile.name() == "default" {
        PROFILES
    } else {
        &[profile]
    };
    profiles.iter().fold(args.to_vec(), |args, known| {
        without_approval_flags(*known, &args)
    })
}

fn without_approval_flags(profile: &dyn AgentProfile, args: &[String]) -> Vec<String> {
    let skip = profile.skip_permissions_flag();
    let aliases = skip.map_or(&[][..], |flag| profile.flag_aliases(flag));
    let args = skip
        .into_iter()
        .chain(aliases.iter().copied())
        .fold(args.to_vec(), without_flag);
    profile
        .approval_options()
        .iter()
        .fold(args, |args, (name, takes_value)| {
            without_option(args, name, *takes_value)
        })
}

fn without_flag(args: Vec<String>, flag: &str) -> Vec<String> {
    let words: Vec<&str> = flag.split_whitespace().collect();
    match args.windows(words.len()).position(|window| window == words) {
        Some(at) => without_flag([&args[..at], &args[at + words.len()..]].concat(), flag),
        None => without_option(args, &words.join("="), false),
    }
}

fn without_option(args: Vec<String>, name: &str, takes_value: bool) -> Vec<String> {
    let with_value = format!("{name}=");
    let mut value_next = false;
    args.into_iter()
        .filter(|arg| {
            let is_value = std::mem::take(&mut value_next);
            let is_name = !is_value && arg == name;
            value_next = is_name && takes_value;
            !(is_value || is_name || takes_value && arg.starts_with(&with_value))
        })
        .collect()
}

fn new_session_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| anyhow!("Failed to generate a session id: {error}"))?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiplexer::BackendType;
    use crate::state::AgentState;
    use crate::workflow::create::tests::TestMux;
    use std::collections::BTreeMap;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;

    fn config_with(command: &str, extra_args: &[&str]) -> Config {
        let mut config = Config::default();
        config.chat.harness = Some("test".to_string());
        config.orchestrator.harnesses.insert(
            "test".to_string(),
            OrchestratorHarnessConfig {
                command: command.to_string(),
                model_flag: "--model".to_string(),
                extra_args: extra_args.iter().map(|arg| arg.to_string()).collect(),
                models: vec!["m1".to_string()],
                ..Default::default()
            },
        );
        config
    }

    fn claude_config(home: &Path, extra_args: &[&str]) -> Config {
        let mut config = Config::default();
        config.chat.harness = Some("claude".to_string());
        let mut env = BTreeMap::new();
        env.insert(
            "CLAUDE_CONFIG_DIR".to_string(),
            home.join(".claude").to_string_lossy().into_owned(),
        );
        config.orchestrator.harnesses.insert(
            "claude".to_string(),
            OrchestratorHarnessConfig {
                command: "sh".to_string(),
                model_flag: "--model".to_string(),
                extra_args: extra_args.iter().map(|arg| arg.to_string()).collect(),
                env,
                models: vec!["sonnet".to_string()],
                ..Default::default()
            },
        );
        config
    }

    fn write_claude_session(home: &Path, session_id: &str) -> PathBuf {
        let encoded = home
            .to_string_lossy()
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect::<String>();
        let dir = home.join(".claude").join("projects").join(encoded);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{session_id}.jsonl"));
        fs::write(&path, "{}\n").unwrap();
        path
    }

    fn asking(harness: &str, args: &[&str]) -> Vec<String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        asking_args(resolve_profile_with_type(None, Some(harness)), &args)
    }

    fn write_agent_state(
        mux: &dyn Multiplexer,
        store: &StateStore,
        pane_id: &str,
        status: Option<AgentStatus>,
        session_id: Option<&str>,
    ) {
        let state = AgentState {
            name: None,
            boot_id: mux.server_boot_id().unwrap(),
            codemaxxing: false,
            pane_key: pane_key(mux, pane_id),
            workdir: PathBuf::from("/home/user"),
            status,
            status_ts: Some(100),
            activity_ts: Some(100),
            pane_title: None,
            pane_pid: 1,
            command: "claude".to_string(),
            agent_kind: Some("claude".to_string()),
            orchestrator: None,
            updated_ts: 100,
            window_name: Some(CHAT_WINDOW.to_string()),
            session_name: Some(CHAT_SESSION.to_string()),
            label: None,
            parent: None,
            bot: None,
            agent_session_id: session_id.map(str::to_string),
            prompt: None,
            turn_from: None,
            waiting_reason: None,
            status_token: None,
            remote: None,
        };
        store.upsert_agent(&state).unwrap();
    }

    #[test]
    fn waiting_for_a_chat_whose_pane_is_gone_says_it_exited() {
        let error =
            wait_until_harness_drawn(&TestMux::default(), &Config::default(), "%1").unwrap_err();

        assert!(
            error.to_string().ends_with("exited while starting."),
            "{error}"
        );
    }

    #[test]
    fn looking_for_a_running_chat_never_starts_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();

        assert!(running(&mux, &store).unwrap().is_none());
        assert!(mux.sent_keys.lock().unwrap().is_empty());

        let chat = ensure_in(&mux, &config_with("sh", &[]), &store, dir.path()).unwrap();
        write_agent_state(
            &mux,
            &store,
            &chat.pane_id,
            Some(AgentStatus::Working),
            Some("s1"),
        );
        let found = running(&mux, &store).unwrap().unwrap();

        assert_eq!(found.pane_id, chat.pane_id);
        assert_eq!(found.session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn a_harness_has_drawn_once_text_follows_the_launch_command() {
        assert!(!harness_has_drawn("$ exec env claude --model opus\n\n"));
        assert!(harness_has_drawn(
            "$ exec env claude\n\x1b[2mWelcome\x1b[0m"
        ));
        assert!(is_shell(Some("zsh")) && is_shell(None));
        assert!(!is_shell(Some("claude")));
    }

    #[test]
    fn second_ensure_finds_the_first_chat() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        let config = config_with("sh", &[]);

        let first = ensure_in(&mux, &config, &store, dir.path()).unwrap();
        let second = ensure_in(&mux, &config, &store, dir.path()).unwrap();

        assert_eq!(first.outcome, ChatOutcome::Started);
        assert_eq!(first.not_resumed, None);
        assert_eq!(
            second,
            Chat {
                outcome: ChatOutcome::Found,
                ..first
            }
        );
    }

    #[test]
    fn claude_chat_resumes_exact_session_id_after_restart() {
        let state_dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        let config = claude_config(home.path(), &["--dangerously-skip-permissions"]);

        let first_mux = TestMux::default();
        let first = ensure_in(&first_mux, &config, &store, home.path()).unwrap();
        let first_id = first.session_id.clone().unwrap();
        assert_eq!(first.outcome, ChatOutcome::Started);
        assert_eq!(first.not_resumed, None);
        let first_cmd = first_mux.sent_keys.lock().unwrap()[0].clone();
        assert!(first_cmd.contains(&format!("--session-id {first_id}")));
        assert!(!first_cmd.contains("--dangerously-skip-permissions"));

        write_claude_session(home.path(), &first_id);
        std::thread::sleep(Duration::from_millis(10));
        write_claude_session(home.path(), "newer-unrelated-session");

        let restarted_mux = TestMux::default();
        let resumed = ensure_in(&restarted_mux, &config, &store, home.path()).unwrap();
        assert_eq!(resumed.outcome, ChatOutcome::Resumed);
        assert_eq!(resumed.not_resumed, None);
        assert_eq!(resumed.session_id.as_deref(), Some(first_id.as_str()));

        let resume_cmd = restarted_mux.sent_keys.lock().unwrap()[0].clone();
        assert!(resume_cmd.contains(&format!("--resume {first_id}")));
        assert!(!resume_cmd.contains("--session-id"));
        assert!(!resume_cmd.contains("--continue"));
        assert!(!resume_cmd.contains("--dangerously-skip-permissions"));
        assert!(!resume_cmd.contains("newer-unrelated-session"));
    }

    #[test]
    fn missing_claude_conversation_starts_new_and_reports_reason() {
        let state_dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        let config = claude_config(home.path(), &[]);

        let first = ensure_in(&TestMux::default(), &config, &store, home.path()).unwrap();
        let restarted = ensure_in(&TestMux::default(), &config, &store, home.path()).unwrap();

        assert_eq!(restarted.outcome, ChatOutcome::Started);
        assert_eq!(restarted.not_resumed, Some(NotResumed::ConversationMissing));
        assert_ne!(restarted.session_id, first.session_id);
    }

    #[test]
    fn unsupported_harness_starts_new_and_reports_reason() {
        let state_dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        let config = config_with("sh", &[]);

        let first = ensure_in(&TestMux::default(), &config, &store, home.path()).unwrap();
        assert_eq!(first.outcome, ChatOutcome::Started);
        assert_eq!(first.not_resumed, None);

        let restarted = ensure_in(&TestMux::default(), &config, &store, home.path()).unwrap();
        assert_eq!(restarted.outcome, ChatOutcome::Started);
        assert_eq!(restarted.not_resumed, Some(NotResumed::UnsupportedHarness));
    }

    #[test]
    fn changed_harness_starts_new_and_reports_reason() {
        let state_dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        let claude = claude_config(home.path(), &[]);
        save_record(
            store.base_path(),
            &ChatRecord {
                session_id: Some("old-id".to_string()),
                harness: Some("claude-other".to_string()),
            },
        )
        .unwrap();

        let chat = ensure_in(&TestMux::default(), &claude, &store, home.path()).unwrap();
        assert_eq!(chat.outcome, ChatOutcome::Started);
        assert_eq!(chat.not_resumed, Some(NotResumed::HarnessChanged));

        let non_claude = config_with("sh", &[]);
        save_record(
            store.base_path(),
            &ChatRecord {
                session_id: Some("old-id".to_string()),
                harness: Some("claude".to_string()),
            },
        )
        .unwrap();
        let switched = ensure_in(&TestMux::default(), &non_claude, &store, home.path()).unwrap();
        assert_eq!(switched.not_resumed, Some(NotResumed::HarnessChanged));

        save_record(
            store.base_path(),
            &ChatRecord {
                session_id: None,
                harness: Some("claude".to_string()),
            },
        )
        .unwrap();
        let no_id = ensure_in(&TestMux::default(), &claude, &store, home.path()).unwrap();
        assert_eq!(no_id.not_resumed, Some(NotResumed::ConversationMissing));
    }

    #[test]
    fn start_new_replaces_running_chat_and_keeps_old_history() {
        let state_dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        let config = claude_config(home.path(), &[]);
        let mux = TestMux::default();

        let first = ensure_in(&mux, &config, &store, home.path()).unwrap();
        let first_id = first.session_id.unwrap();
        let history_file = write_claude_session(home.path(), &first_id);

        let second = start_new_in(&mux, &config, &store, home.path()).unwrap();
        let second_id = second.session_id.unwrap();

        assert_eq!(second.outcome, ChatOutcome::Started);
        assert_eq!(second.not_resumed, None);
        assert_ne!(second_id, first_id);
        assert!(history_file.exists());
        assert_eq!(*mux.killed_panes.lock().unwrap(), [first.pane_id]);

        let cmds = mux.sent_keys.lock().unwrap();
        assert!(cmds[1].contains(&format!("--session-id {second_id}")));
        assert!(!cmds[1].contains("--resume"));
    }

    #[test]
    fn start_new_keeps_running_chat_when_harness_is_missing() {
        let state_dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        ensure_in(&mux, &config_with("sh", &[]), &store, home.path()).unwrap();

        let error = start_new_in(
            &mux,
            &config_with("no-such-harness-command", &[]),
            &store,
            home.path(),
        )
        .unwrap_err();

        assert!(error.to_string().contains("is not installed"));
        assert!(mux.killed_panes.lock().unwrap().is_empty());
    }

    #[test]
    fn is_working_reflects_live_chat_agent_status() {
        let state_dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        assert!(!is_working_in(&mux, &store).unwrap());

        mux.set_pane_chat("%5", Some("s1")).unwrap();
        assert!(!is_working_in(&mux, &store).unwrap());

        write_agent_state(&mux, &store, "%5", Some(AgentStatus::Waiting), Some("s1"));
        assert!(!is_working_in(&mux, &store).unwrap());

        write_agent_state(&mux, &store, "%5", Some(AgentStatus::Working), Some("s1"));
        assert!(is_working_in(&mux, &store).unwrap());
    }

    #[test]
    fn found_chat_syncs_updated_session_id_after_clear() {
        let state_dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        let config = claude_config(home.path(), &[]);
        let mux = TestMux::default();

        let first = ensure_in(&mux, &config, &store, home.path()).unwrap();
        write_agent_state(
            &mux,
            &store,
            &first.pane_id,
            Some(AgentStatus::Waiting),
            Some("cleared-session-id"),
        );

        let found = ensure_in(&mux, &config, &store, home.path()).unwrap();
        assert_eq!(found.outcome, ChatOutcome::Found);
        assert_eq!(found.session_id.as_deref(), Some("cleared-session-id"));

        let saved = load_record(store.base_path()).unwrap().unwrap();
        assert_eq!(saved.session_id.as_deref(), Some("cleared-session-id"));
    }

    #[test]
    fn corrupt_state_file_is_ignored() {
        let state_dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(state_dir.path().to_path_buf()).unwrap();
        fs::write(record_path(store.base_path()), "{not json").unwrap();

        let chat = ensure_in(
            &TestMux::default(),
            &config_with("sh", &[]),
            &store,
            home.path(),
        )
        .unwrap();
        assert_eq!(chat.outcome, ChatOutcome::Started);
        assert_eq!(chat.not_resumed, None);
    }

    #[test]
    fn arguments_that_skip_approval_are_removed_for_every_harness() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            (
                "claude",
                &["--autocompact", "120k", "--dangerously-skip-permissions"],
                &["--autocompact", "120k"],
            ),
            (
                "claude",
                &["--permission-mode", "bypassPermissions", "--verbose"],
                &["--verbose"],
            ),
            ("claude", &["--permission-mode=dontAsk"], &[]),
            (
                "codex",
                &[
                    "--dangerously-bypass-approvals-and-sandbox",
                    "-a",
                    "never",
                    "--search",
                ],
                &["--search"],
            ),
            ("gemini", &["--yolo", "--approval-mode=yolo"], &[]),
            ("copilot", &["--allow-all-tools", "--banner"], &["--banner"]),
            ("vibe", &["--agent", "auto-approve"], &[]),
            ("vibe", &["--agent=auto-approve"], &[]),
            ("vibe", &["--agent", "docs"], &["--agent", "docs"]),
            (
                "claude-work",
                &["--dangerously-skip-permissions", "--yolo", "--verbose"],
                &["--verbose"],
            ),
        ];
        for (harness, args, expected) in cases {
            assert_eq!(asking(harness, args), *expected, "{harness} {args:?}");
        }
    }

    #[test]
    fn ensure_waits_for_a_start_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        let config = config_with("sh", &[]);
        let lock = lock_start(store.base_path()).unwrap();
        let (done, result) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                done.send(ensure_in(&mux, &config, &store, dir.path()))
                    .unwrap()
            });
            assert!(result.recv_timeout(Duration::from_millis(100)).is_err());
            mux.set_pane_chat("%9", None).unwrap();
            drop(lock);
            let chat = result.recv().unwrap().unwrap();
            assert_eq!(
                (chat.pane_id.as_str(), chat.outcome),
                ("%9", ChatOutcome::Found)
            );
        });
    }

    #[test]
    fn a_failed_launch_removes_the_window_and_keeps_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        mux.fail_send_keys.store(true, Ordering::SeqCst);

        let error = ensure_in(&mux, &config_with("sh", &[]), &store, dir.path()).unwrap_err();

        assert_eq!(error.to_string(), "Failed to launch the chat command");
        assert_eq!(*mux.killed_panes.lock().unwrap(), ["pane-1"]);
        assert_eq!(load_record(store.base_path()).unwrap(), None);
    }

    #[test]
    fn other_backends_are_refused_by_name() {
        let mux = create_backend(BackendType::Kitty);
        let error = ensure(mux.as_ref(), &Config::default()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "workmux chat needs tmux, but this is kitty"
        );
    }

    #[test]
    fn missing_harness_is_named() {
        let home = tempfile::tempdir().unwrap();
        let error = prepare_launch(
            &config_with("no-such-harness-command", &[]),
            home.path(),
            None,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("'no-such-harness-command' is not installed"));
    }

    #[test]
    fn session_ids_are_version_4_uuids() {
        let id = new_session_id().unwrap();
        let lengths: Vec<usize> = id.split('-').map(str::len).collect();
        assert_eq!(lengths, [8, 4, 4, 4, 12]);
        assert_eq!(id.as_bytes()[14], b'4');
        assert_ne!(id, new_session_id().unwrap());
    }
}
