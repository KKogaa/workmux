use anyhow::Result;
use clap::ValueEnum;
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{IsTerminal, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use tracing::warn;

use crate::bot_news::{BOT_MESSAGE_OPENING, UPDATE_OPENING};
use crate::bot_question;
use crate::bot_store::BotStore;
use crate::command::bot_chat::BRIEF_OPENINGS;
use crate::config::Config;
use crate::multiplexer::{
    AgentStatus, BackendType, LivePaneInfo, Multiplexer, STATUS_TARGET_BACKEND_ENV,
    STATUS_TARGET_INSTANCE_ENV, STATUS_TARGET_PANE_ENV, create_backend,
    create_backend_for_instance, detect_backend,
};
use crate::state::{AgentState, PromptUpdate, RemoteUpdate, StateStore, TurnStart};

#[derive(ValueEnum, Debug, Clone)]
pub enum SetWindowStatusCommand {
    /// Set status to "working" (agent is processing)
    Working,
    /// Set status to "waiting" (agent needs user input) - auto-clears on window focus
    Waiting,
    /// Set status to "done" (agent finished) - auto-clears on window focus
    Done,
    /// Clear the status
    Clear,
}

#[derive(Debug, PartialEq, Eq)]
struct StatusTarget {
    backend: BackendType,
    instance: String,
    pane_id: String,
}

impl StatusTarget {
    fn from_env() -> Result<Option<Self>> {
        Self::from_values(
            std::env::var(STATUS_TARGET_BACKEND_ENV).ok(),
            std::env::var(STATUS_TARGET_INSTANCE_ENV).ok(),
            std::env::var(STATUS_TARGET_PANE_ENV).ok(),
        )
    }

    fn from_values(
        backend: Option<String>,
        instance: Option<String>,
        pane_id: Option<String>,
    ) -> Result<Option<Self>> {
        if backend.is_none() && instance.is_none() && pane_id.is_none() {
            return Ok(None);
        }

        let backend = backend
            .ok_or_else(|| anyhow::anyhow!("{} is missing", STATUS_TARGET_BACKEND_ENV))?
            .parse::<BackendType>()
            .map_err(anyhow::Error::msg)?;
        if !matches!(backend, BackendType::Tmux | BackendType::Zellij) {
            return Err(anyhow::anyhow!(
                "status targets do not support the {} backend",
                backend
            ));
        }
        let instance = instance
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("{} is missing", STATUS_TARGET_INSTANCE_ENV))?;
        let pane_id = pane_id
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow::anyhow!("{} is missing", STATUS_TARGET_PANE_ENV))?;

        Ok(Some(Self {
            backend,
            instance,
            pane_id,
        }))
    }
}

pub fn run(cmd: SetWindowStatusCommand) -> Result<()> {
    if status_tracking_disabled() {
        return Ok(());
    }

    if crate::sandbox::guest::is_sandbox_guest() {
        return run_via_rpc(cmd);
    }

    let config = Config::load(None)?;
    let hook = read_hook_input();
    run_for_status_target(hook.as_ref(), |mux, pane_id| {
        forget_questions(pane_id, hook.as_ref());
        if skips_unowned_pane(config.workmux_only_agents(), mux, pane_id) {
            return Ok(());
        }
        apply_status_update(
            &cmd,
            &config,
            mux,
            pane_id,
            hook.as_ref().and_then(HookInput::session_id),
            hook.as_ref().and_then(HookInput::prompt),
            hook.as_ref(),
        )
    })
}

pub fn register_agent() -> Result<()> {
    if status_tracking_disabled() {
        return Ok(());
    }

    if crate::sandbox::guest::is_sandbox_guest() {
        return register_via_rpc();
    }

    let hook = read_hook_input();
    let prompt = match hook.as_ref().and_then(HookInput::initial_prompt) {
        Some(raw) => Config::load(None).map_or(PromptUpdate::Clear, |config| {
            prompt_update(&config, AgentStatus::Working, Some(raw))
        }),
        None => PromptUpdate::Clear,
    };
    run_for_status_target(hook.as_ref(), |mux, pane_id| {
        forget_questions(pane_id, hook.as_ref());
        let workmux_only = Config::load(None).is_ok_and(|config| config.workmux_only_agents());
        if skips_unowned_pane(workmux_only, mux, pane_id) {
            return Ok(());
        }
        let _ = mux.clear_status(pane_id);
        crate::state::persist_agent_registration(
            mux,
            pane_id,
            hook.as_ref()
                .and_then(HookInput::session_id)
                .map(str::to_string),
            prompt,
        );
        crate::command::sidebar::request_refresh_for(mux);
        Ok(())
    })
}

fn forget_questions(pane_id: &str, hook: Option<&HookInput>) {
    let forgotten = crate::xdg::state_dir()
        .and_then(|state| forget_questions_in(&BotStore::new(&state), pane_id, hook));
    if let Err(error) = forgotten {
        warn!(%error, pane_id, "failed to forget the questions of a bot's chat");
    }
}

fn forget_questions_in(store: &BotStore, pane_id: &str, hook: Option<&HookInput>) -> Result<()> {
    let call = hook.and_then(HookInput::tool_call);
    match hook.and_then(HookInput::event) {
        Some("PostToolUse" | "PostToolUseFailure") if call.is_some() => {
            bot_question::forget(store, pane_id, call)
        }
        Some("Stop" | "UserPromptSubmit" | "SessionStart") => {
            bot_question::forget(store, pane_id, None)
        }
        _ => Ok(()),
    }
}

/// With `track_agents: workmux-only`, hooks ignore panes whose window workmux did
/// not create. Backends without window ownership are never skipped.
fn skips_unowned_pane(workmux_only: bool, mux: &dyn Multiplexer, pane_id: &str) -> bool {
    should_skip_pane(workmux_only, mux.supports_window_ownership(), || {
        workmux_opened_pane(mux, pane_id)
    })
}

fn workmux_opened_pane(mux: &dyn Multiplexer, pane_id: &str) -> bool {
    mux.pane_window_owned(pane_id) || mux.pane_is_chat(pane_id)
}

fn should_skip_pane(
    workmux_only: bool,
    supports_ownership: bool,
    window_owned: impl FnOnce() -> bool,
) -> bool {
    workmux_only && supports_ownership && !window_owned()
}

fn status_tracking_disabled() -> bool {
    std::env::var_os("WORKMUX_DISABLE_SET_WINDOW_STATUS").is_some()
}

pub(crate) fn run_for_status_target(
    hook: Option<&HookInput>,
    update: impl FnOnce(&dyn Multiplexer, &str) -> Result<()>,
) -> Result<()> {
    match StatusTarget::from_env() {
        Ok(Some(target)) => {
            let mux = create_backend_for_instance(target.backend, &target.instance);
            match mux.get_live_pane_info(&target.pane_id) {
                Ok(Some(_)) => return update(&*mux, &target.pane_id),
                Ok(None) => {
                    warn!(
                        backend = %target.backend,
                        instance = %target.instance,
                        pane_id = %target.pane_id,
                        "status target pane is unavailable"
                    );
                }
                Err(error) => {
                    warn!(
                        backend = %target.backend,
                        instance = %target.instance,
                        pane_id = %target.pane_id,
                        error = %error,
                        "failed to validate status target pane"
                    );
                }
            }
            return Ok(());
        }
        Ok(None) => {}
        Err(error) => {
            warn!(error = %error, "invalid status target environment");
            return Ok(());
        }
    }

    for backend in status_backend_candidates() {
        let mux = create_backend(backend);
        if let Some(pane_id) = resolve_status_pane_id(&*mux, hook) {
            return update(&*mux, &pane_id);
        }
    }

    Ok(())
}

fn apply_status_update(
    cmd: &SetWindowStatusCommand,
    config: &Config,
    mux: &dyn Multiplexer,
    pane_id: &str,
    agent_session_id: Option<&str>,
    prompt: Option<&str>,
    hook: Option<&HookInput>,
) -> Result<()> {
    if ignores_status_update(cmd, hook) {
        return Ok(());
    }
    let change = match cmd {
        SetWindowStatusCommand::Working => Some(AgentStatus::Working),
        SetWindowStatusCommand::Waiting => Some(AgentStatus::Waiting),
        SetWindowStatusCommand::Done => Some(AgentStatus::Done),
        SetWindowStatusCommand::Clear => None,
    };
    let mut limit_hit = None;
    let (change, waiting_reason) = match cmd {
        SetWindowStatusCommand::Done if hook.is_some_and(HookInput::has_background_work) => {
            (Some(AgentStatus::Working), None)
        }
        SetWindowStatusCommand::Done => {
            let limit_reason = limit_reason(config, mux, pane_id, hook);
            limit_hit = limit_reason.clone();
            let approval_reason = limit_reason
                .is_none()
                .then(|| approval_reason(config, mux, pane_id, hook))
                .flatten();
            let (status, detail) = detected_turn_end_status(limit_reason, approval_reason);
            (Some(status), detail)
        }
        _ => (change, None),
    };
    if let (SetWindowStatusCommand::Working, Some(start)) = (cmd, prompt.and_then(turn_start)) {
        crate::state::record_turn_start(mux, pane_id, start);
    }
    apply_status(
        config,
        mux,
        pane_id,
        change,
        agent_session_id,
        prompt,
        None,
        waiting_reason,
    )?;
    start_turn_end_if_due(
        cmd,
        config,
        change,
        hook.is_some_and(HookInput::is_delegated),
        pane_id,
    );
    start_failover_if_due(
        config,
        change,
        limit_hit.as_deref(),
        pane_id,
        || mux.pane_codemaxxing(pane_id),
        || mux.pane_orchestrator_id(pane_id).is_some(),
    );
    Ok(())
}

fn start_turn_end_if_due(
    cmd: &SetWindowStatusCommand,
    config: &Config,
    status: Option<AgentStatus>,
    delegated: bool,
    pane_id: &str,
) {
    if matches!(cmd, SetWindowStatusCommand::Done)
        && !delegated
        && config.on_turn_end.is_active()
        && matches!(
            status,
            Some(AgentStatus::Done | AgentStatus::Waiting | AgentStatus::Check)
        )
    {
        crate::command::turn_end::spawn(pane_id);
    }
}

fn start_failover_if_due(
    config: &Config,
    status: Option<AgentStatus>,
    limit: Option<&str>,
    pane_id: &str,
    codemaxxing: impl FnOnce() -> bool,
    is_orchestrator: impl FnOnce() -> bool,
) {
    if let Some(reason) = limit
        && status == Some(AgentStatus::Check)
        && !(config.on_turn_end.is_active() && !is_orchestrator())
        && config.failover.applies_to(codemaxxing())
    {
        crate::command::failover::spawn(&config.failover, pane_id, reason);
    }
}

fn detected_turn_end_status(
    limit_reason: Option<String>,
    approval_reason: Option<String>,
) -> (AgentStatus, Option<String>) {
    match (limit_reason, approval_reason) {
        (Some(reason), _) => (AgentStatus::Check, Some(reason)),
        (None, Some(reason)) => (AgentStatus::Waiting, Some(reason)),
        (None, None) => (AgentStatus::Done, None),
    }
}

/// The question a finished top-level turn ended with, when it matches
fn approval_reason(
    config: &Config,
    mux: &dyn Multiplexer,
    pane_id: &str,
    hook: Option<&HookInput>,
) -> Option<String> {
    approval_reason_with_capture(config, hook, || mux.capture_pane(pane_id, CAPTURE_LINES))
}

fn approval_reason_with_capture(
    config: &Config,
    hook: Option<&HookInput>,
    capture: impl FnOnce() -> Option<String>,
) -> Option<String> {
    if hook.is_some_and(HookInput::is_delegated) {
        return None;
    }
    let message = hook.and_then(HookInput::final_message);
    crate::turn_end::decide_turn_end(
        config.approval.patterns(),
        &config.turn_end,
        message.as_deref(),
        capture,
    )
    .or_else(|| crate::turn_end::asks_human(message.as_deref()?, &config.turn_end))
}

fn limit_reason(
    config: &Config,
    mux: &dyn Multiplexer,
    pane_id: &str,
    hook: Option<&HookInput>,
) -> Option<String> {
    if !config.limits.enabled() || hook.is_some_and(HookInput::is_delegated) {
        return None;
    }
    let patterns = config.limits.patterns();
    crate::turn_end::decide_limit(
        &patterns,
        &config.turn_end,
        hook.and_then(|hook| hook.last_assistant_message.as_deref()),
        || mux.capture_pane(pane_id, CAPTURE_LINES),
    )
}

/// Pane lines captured when the hook payload has no last message.
const CAPTURE_LINES: u16 = 50;

/// Show `status` on `pane_id` (`None` clears it): the multiplexer's status
/// icon, the state store and the sidebar. Status hooks and panes relaying a
/// remote agent (`remote`) both come through here.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_status(
    config: &Config,
    mux: &dyn Multiplexer,
    pane_id: &str,
    status: Option<AgentStatus>,
    agent_session_id: Option<&str>,
    prompt: Option<&str>,
    remote: Option<RemoteUpdate>,
    waiting_reason: Option<String>,
) -> Result<()> {
    match status {
        None => {
            mux.clear_status(pane_id)?;
            crate::state::clear_agent_status(mux, pane_id, !config.prompt_capture_enabled());
        }
        Some(status) => {
            let (icon, auto_clear) = match status {
                AgentStatus::Working => (config.status_icons.working(), false),
                AgentStatus::Waiting => (config.status_icons.waiting(), true),
                AgentStatus::Check => (config.status_icons.check(), false),
                AgentStatus::Done => (config.status_icons.done(), true),
            };

            if config.status_format.unwrap_or(true) {
                let _ = mux.ensure_status_format(pane_id);
            }

            mux.set_status(pane_id, icon, auto_clear)?;

            let prompt = prompt_update(config, status, prompt);
            match remote {
                Some(update) => {
                    crate::state::persist_remote_update(mux, pane_id, Some(status), update, prompt)
                }
                None => {
                    if let Some(transition) = crate::state::persist_agent_update(
                        mux,
                        pane_id,
                        Some(status),
                        None,
                        agent_session_id.map(str::to_string),
                        prompt,
                        waiting_reason,
                    ) {
                        crate::notifications::schedule_status(&config.notifications, &transition);
                    }
                }
            }
        }
    }

    crate::command::sidebar::request_refresh_for(mux);
    Ok(())
}

#[derive(Debug, Default)]
struct StatusBackendSignals {
    workmux_backend: bool,
    tmux: bool,
    wezterm: bool,
    zellij: bool,
    kitty: bool,
    rex: bool,
}

impl StatusBackendSignals {
    fn from_env() -> Self {
        Self {
            workmux_backend: std::env::var_os("WORKMUX_BACKEND").is_some(),
            tmux: std::env::var_os("TMUX").is_some() || std::env::var_os("TMUX_PANE").is_some(),
            wezterm: std::env::var_os("WEZTERM_PANE").is_some(),
            zellij: std::env::var_os("ZELLIJ").is_some()
                || std::env::var_os("ZELLIJ_PANE_ID").is_some()
                || std::env::var_os("ZELLIJ_SESSION_NAME").is_some(),
            kitty: std::env::var_os("KITTY_WINDOW_ID").is_some(),
            rex: crate::multiplexer::rex::in_rex_terminal(),
        }
    }

    fn has_any_signal(&self) -> bool {
        self.workmux_backend || self.tmux || self.wezterm || self.zellij || self.kitty || self.rex
    }
}

fn status_backend_candidates() -> Vec<BackendType> {
    let signals = StatusBackendSignals::from_env();
    status_backend_candidates_for(detect_backend(), &signals)
}

fn status_backend_candidates_for(
    detected: BackendType,
    signals: &StatusBackendSignals,
) -> Vec<BackendType> {
    let mut backends = vec![detected];

    if !signals.has_any_signal() && detected != BackendType::Zellij {
        backends.push(BackendType::Zellij);
    }

    backends
}

#[derive(Deserialize)]
pub(crate) struct HookInput {
    #[serde(default, deserialize_with = "lenient_string")]
    hook_event_name: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    tool_name: Option<String>,
    #[serde(default)]
    tool_input: Option<serde_json::Value>,
    session_id: Option<String>,
    /// Working directory Claude Code reports for the hook.
    #[serde(default, deserialize_with = "lenient_string")]
    cwd: Option<String>,
    transcript_path: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    prompt: Option<String>,
    /// Set by Codex for subagent turns.
    #[serde(default, deserialize_with = "lenient_string")]
    agent_id: Option<String>,
    /// Set by Grok inside subagent sessions.
    #[serde(default, rename = "subagentType", deserialize_with = "lenient_string")]
    subagent_type: Option<String>,
    /// Sent by Copilot's `sessionStart`, which can fire after the prompt's
    /// `userPromptSubmitted` event. Copilot uses the snake_case name for
    /// hooks in Claude Code's format.
    #[serde(
        default,
        rename = "initialPrompt",
        alias = "initial_prompt",
        deserialize_with = "lenient_string"
    )]
    initial_prompt: Option<String>,
    /// The agent's final message of the turn, sent with Stop hooks by Claude
    /// Code and Codex (`prompt_response` in Codex's older payloads).
    #[serde(
        default,
        alias = "prompt_response",
        deserialize_with = "lenient_string"
    )]
    last_assistant_message: Option<String>,
    #[serde(
        default,
        rename = "conversationId",
        deserialize_with = "lenient_string"
    )]
    conversation_id: Option<String>,
    #[serde(
        default,
        rename = "rootConversationId",
        deserialize_with = "lenient_string"
    )]
    root_conversation_id: Option<String>,
    /// Sent by Antigravity on Stop hooks (`false` while non-daemon background
    /// tasks or subagents are still running).
    #[serde(default, rename = "fullyIdle")]
    fully_idle: Option<bool>,
    /// Sent by Antigravity on Stop hooks (e.g. `NO_TOOL_CALL`, `ERROR`,
    /// `USER_CANCELED`).
    #[serde(
        default,
        rename = "terminationReason",
        deserialize_with = "lenient_string"
    )]
    termination_reason: Option<String>,
    /// Sent by Claude Code on Stop hooks for background tasks scoped to the
    /// session.
    #[serde(default)]
    background_tasks: Option<Vec<BackgroundTask>>,
}

#[derive(Deserialize)]
struct BackgroundTask {
    #[serde(default, deserialize_with = "lenient_string")]
    status: Option<String>,
}

impl BackgroundTask {
    fn is_active(&self) -> bool {
        matches!(self.status.as_deref(), None | Some("running" | "pending"))
    }
}

fn lenient_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(value) => Some(value),
        _ => None,
    })
}

impl HookInput {
    pub(crate) fn event(&self) -> Option<&str> {
        self.hook_event_name.as_deref()
    }

    pub(crate) fn tool_call(&self) -> Option<(&str, &serde_json::Value)> {
        Some((self.tool_name.as_deref()?, self.tool_input.as_ref()?))
    }

    pub(crate) fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref().filter(|value| !value.is_empty())
    }

    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref().filter(|value| !value.is_empty())
    }

    /// Prompt text submitted by the user to the top-level agent. Delegated
    /// subagent turns carry the delegating agent's instructions instead.
    fn prompt(&self) -> Option<&str> {
        self.top_level(&self.prompt)
    }

    /// Prompt that started the session, reported at registration.
    fn initial_prompt(&self) -> Option<&str> {
        self.top_level(&self.initial_prompt)
    }

    fn is_delegated(&self) -> bool {
        [&self.agent_id, &self.subagent_type]
            .iter()
            .any(|value| value.as_deref().is_some_and(|value| !value.is_empty()))
    }

    fn top_level<'a>(&self, value: &'a Option<String>) -> Option<&'a str> {
        if self.is_delegated() {
            return None;
        }
        value.as_deref()
    }

    /// The agent's last message of the turn: from the payload, else from the
    /// transcript it names.
    fn final_message(&self) -> Option<Cow<'_, str>> {
        self.last_assistant_message
            .as_deref()
            .filter(|message| !message.trim().is_empty())
            .map(Cow::Borrowed)
            .or_else(|| last_transcript_message(self.transcript_path()?).map(Cow::Owned))
    }

    fn transcript_path(&self) -> Option<&Path> {
        self.transcript_path
            .as_deref()
            .filter(|value| !value.is_empty())
            .map(Path::new)
    }

    fn is_agy_subagent(&self) -> bool {
        let Some(conversation) = self.conversation_id.as_deref().filter(|id| !id.is_empty()) else {
            return false;
        };
        let Some(root) = self
            .root_conversation_id
            .as_deref()
            .filter(|id| !id.is_empty())
        else {
            return false;
        };
        conversation != root
    }

    /// Whether the Stop hook payload reports active non-daemon background work
    /// that will resume the agent when it finishes.
    pub(crate) fn has_background_work(&self) -> bool {
        let agy_busy = self.fully_idle == Some(false)
            && matches!(
                self.termination_reason.as_deref(),
                None | Some("NO_TOOL_CALL")
            );
        let claude_busy = self
            .background_tasks
            .as_deref()
            .is_some_and(|tasks| tasks.iter().any(BackgroundTask::is_active));
        agy_busy || claude_busy
    }
}

/// Longest stored prompt, in characters, including the trailing ellipsis.
const MAX_PROMPT_CHARS: usize = 500;

/// Reduce prompt text to a single display line, or `None` when nothing
/// readable remains or the text is an agent-injected turn.
pub(crate) fn normalize_prompt(raw: &str) -> Option<String> {
    let mut text = String::new();
    for word in raw.split_whitespace() {
        let word: String = word.chars().filter(|c| !c.is_control()).collect();
        if word.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&word);
    }
    if text.is_empty() || is_injected_turn(&text) {
        return None;
    }
    if text.chars().count() > MAX_PROMPT_CHARS {
        text = text.chars().take(MAX_PROMPT_CHARS - 1).collect::<String>();
        text.truncate(text.trim_end().len());
        text.push('…');
    }
    Some(text)
}

/// Agents deliver their own turns (reminders, background task results,
/// teammate messages) through the prompt hook wrapped in XML-style elements,
/// such as `<task-notification>...</task-notification>`.
fn is_injected_turn(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('<') else {
        return false;
    };
    let name_len = rest
        .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
        .unwrap_or(rest.len());
    let name = &rest[..name_len];
    !name.is_empty()
        && rest[name_len..].starts_with(['>', ' '])
        && text.ends_with(&format!("</{name}>"))
}

fn turn_start(prompt: &str) -> Option<TurnStart> {
    let text = prompt.trim();
    if text.is_empty() || is_injected_turn(text) {
        return None;
    }
    if text.starts_with(UPDATE_OPENING) {
        return Some(TurnStart::Update);
    }
    if text.starts_with(BOT_MESSAGE_OPENING) {
        return Some(TurnStart::Bot);
    }
    if BRIEF_OPENINGS
        .iter()
        .any(|opening| text.starts_with(opening))
    {
        return Some(TurnStart::Brief);
    }
    Some(TurnStart::Person)
}

/// Decide how a status write changes the stored prompt. Capture follows the
/// display configuration, so a disabled configuration clears retained text.
pub(crate) fn prompt_update(
    config: &Config,
    status: AgentStatus,
    raw_prompt: Option<&str>,
) -> PromptUpdate {
    if !config.prompt_capture_enabled() {
        return PromptUpdate::Clear;
    }
    match (status, raw_prompt.and_then(normalize_prompt)) {
        (AgentStatus::Working, Some(prompt)) => PromptUpdate::Set(prompt),
        _ => PromptUpdate::Keep,
    }
}

pub(crate) fn read_hook_input() -> Option<HookInput> {
    if std::io::stdin().is_terminal() {
        return None;
    }

    parse_hook_input(&read_within(std::io::stdin(), STDIN_TIMEOUT)?)
}

/// Longest a hook waits for its payload, so a caller that never closes stdin
/// cannot hang it.
const STDIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Everything `reader` yields, or `None` if it has not ended within `timeout`.
fn read_within(mut reader: impl Read + Send + 'static, timeout: Duration) -> Option<String> {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut input = String::new();
        if reader.read_to_string(&mut input).is_ok() {
            let _ = sender.send(input);
        }
    });
    receiver.recv_timeout(timeout).ok()
}

fn parse_hook_input(input: &str) -> Option<HookInput> {
    serde_json::from_str(input).ok()
}

fn resolve_status_pane_id(mux: &dyn Multiplexer, hook: Option<&HookInput>) -> Option<String> {
    if let Some(pane_id) = mux.current_pane_id().filter(|pane_id| !pane_id.is_empty()) {
        return Some(pane_id);
    }

    if mux.name() != "tmux" {
        return None;
    }

    let live_panes = mux.get_all_live_pane_info().ok()?;
    let agents = StateStore::new().ok()?.list_all_agents().ok()?;
    let server_boot_id = mux.server_boot_id().ok().flatten();
    let instance = mux.instance_id();

    if let Some(agent_session_id) = hook.and_then(HookInput::session_id)
        && let Some(pane_id) = select_pane_for_agent_session(
            &agents,
            &live_panes,
            mux.name(),
            &instance,
            agent_session_id,
            server_boot_id.as_deref(),
        )
    {
        return Some(pane_id);
    }

    let parents = process_parent_snapshot().ok()?;
    let pane_id = select_pane_for_process_ancestry(&live_panes, &parents, std::process::id())?;
    if !claude_background_hook() {
        return Some(pane_id);
    }

    let hook = hook?;
    continuation_owns_ancestry_pane(
        &agents,
        &live_panes,
        mux.name(),
        &instance,
        &pane_id,
        hook,
        server_boot_id.as_deref(),
    )
    .then_some(pane_id)
}

fn claude_background_hook() -> bool {
    std::env::var_os("CLAUDE_JOB_DIR").is_some_and(|value| !value.is_empty())
}

fn continuation_owns_ancestry_pane(
    agents: &[AgentState],
    live_panes: &HashMap<String, LivePaneInfo>,
    backend: &str,
    instance: &str,
    pane_id: &str,
    hook: &HookInput,
    server_boot_id: Option<&str>,
) -> bool {
    let Some(new_session_id) = hook.session_id() else {
        return false;
    };
    let Some(transcript_path) = hook.transcript_path() else {
        return false;
    };
    let Some(agent) = agents.iter().find(|agent| {
        agent.pane_key.backend == backend
            && agent.pane_key.instance == instance
            && agent.pane_key.pane_id == pane_id
            && server_boot_id.is_some_and(|live| agent.boot_id.as_deref() == Some(live))
            && live_panes.get(pane_id).is_some_and(|pane| {
                agent.pane_pid != 0
                    && pane.pid == Some(agent.pane_pid)
                    && pane.current_command.as_deref() == Some(agent.command.as_str())
            })
    }) else {
        return false;
    };
    let Some(previous_session_id) = agent.agent_session_id.as_deref() else {
        return false;
    };

    transcript_records_continuation(transcript_path, previous_session_id, new_session_id)
}

fn read_tail(path: &Path, max_bytes: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(max_bytes)))
        .ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    Some(String::from_utf8_lossy(&tail).into_owned())
}

/// The last text the agent wrote since the latest prompt, in a Claude Code
/// transcript.
fn last_transcript_message(path: &Path) -> Option<String> {
    const MAX_TAIL_BYTES: u64 = 256 * 1024;

    let tail = read_tail(path, MAX_TAIL_BYTES)?;
    tail.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|record| record["isSidechain"] != true)
        .take_while(|record| !is_prompt_record(record))
        .filter(|record| record["type"] == "assistant")
        .find_map(|record| message_text(&record["message"]["content"]))
}

/// A user record that starts a turn, unlike the tool results within one.
fn is_prompt_record(record: &serde_json::Value) -> bool {
    let content = &record["message"]["content"];
    record["type"] == "user"
        && record["isMeta"] != true
        && (content.is_string() || message_text(content).is_some())
}

fn message_text(content: &serde_json::Value) -> Option<String> {
    let text = content
        .as_array()?
        .iter()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some(text)
}

fn transcript_records_continuation(
    current_transcript: &Path,
    previous_session_id: &str,
    new_session_id: &str,
) -> bool {
    const MAX_TAIL_BYTES: u64 = 64 * 1024;

    if previous_session_id == new_session_id
        || !valid_session_id(previous_session_id)
        || !valid_session_id(new_session_id)
        || current_transcript.file_name() != Some(OsStr::new(&format!("{new_session_id}.jsonl")))
    {
        return false;
    }

    let Some(parent) = current_transcript.parent() else {
        return false;
    };
    let previous_transcript = parent.join(format!("{previous_session_id}.jsonl"));
    let Some(tail) = read_tail(&previous_transcript, MAX_TAIL_BYTES) else {
        return false;
    };

    tail.lines().any(|line| {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            return false;
        };
        record.get("type").and_then(|value| value.as_str()) == Some("continued-in")
            && record.get("sessionId").and_then(|value| value.as_str()) == Some(previous_session_id)
            && record
                .get("continuedInSessionId")
                .and_then(|value| value.as_str())
                == Some(new_session_id)
    })
}

fn valid_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

pub(crate) fn pane_of_this_process(mux: &dyn Multiplexer) -> Result<Option<String>> {
    let live_panes = mux.get_all_live_pane_info_strict()?;
    let parents = process_parent_snapshot()?;
    Ok(select_pane_for_process_ancestry(
        &live_panes,
        &parents,
        std::process::id(),
    ))
}

fn process_parent_snapshot() -> Result<HashMap<u32, u32>> {
    let output = crate::cmd::Cmd::new("ps")
        .args(&["-axo", "pid=,ppid="])
        .run_and_capture_stdout()?;
    Ok(parse_process_parents(&output))
}

fn parse_process_parents(output: &str) -> HashMap<u32, u32> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            Some((pid, parent))
        })
        .collect()
}

fn select_pane_for_process_ancestry(
    live_panes: &HashMap<String, LivePaneInfo>,
    parents: &HashMap<u32, u32>,
    start_pid: u32,
) -> Option<String> {
    let panes_by_pid = live_panes.iter().fold(
        HashMap::<u32, Vec<&String>>::new(),
        |mut panes_by_pid, (pane_id, pane)| {
            if let Some(pid) = pane.pid {
                panes_by_pid.entry(pid).or_default().push(pane_id);
            }
            panes_by_pid
        },
    );

    let mut seen = HashSet::new();
    let mut pid = start_pid;
    for _ in 0..64 {
        if pid <= 1 || !seen.insert(pid) {
            break;
        }
        if let Some(panes) = panes_by_pid.get(&pid) {
            return (panes.len() == 1).then(|| panes[0].to_string());
        }
        pid = *parents.get(&pid)?;
    }
    None
}

fn select_pane_for_agent_session(
    agents: &[AgentState],
    live_panes: &HashMap<String, LivePaneInfo>,
    backend: &str,
    instance: &str,
    agent_session_id: &str,
    server_boot_id: Option<&str>,
) -> Option<String> {
    let mut candidates = agents.iter().filter(|agent| {
        agent.pane_key.backend == backend
            && agent.pane_key.instance == instance
            && agent.agent_session_id.as_deref() == Some(agent_session_id)
            && server_boot_id.is_some_and(|live| agent.boot_id.as_deref() == Some(live))
            && live_panes.get(&agent.pane_key.pane_id).is_some_and(|pane| {
                agent.pane_pid != 0
                    && pane.pid == Some(agent.pane_pid)
                    && pane.current_command.as_deref() == Some(agent.command.as_str())
            })
    });
    let pane_id = candidates.next()?.pane_key.pane_id.clone();
    candidates.next().is_none().then_some(pane_id)
}

fn register_via_rpc() -> Result<()> {
    let prompt = read_hook_input()
        .as_ref()
        .and_then(HookInput::initial_prompt)
        .and_then(normalize_prompt);
    run_status_via_rpc("register", prompt)
}

fn ignores_status_update(cmd: &SetWindowStatusCommand, hook: Option<&HookInput>) -> bool {
    matches!(cmd, SetWindowStatusCommand::Done) && hook.is_some_and(HookInput::is_agy_subagent)
}

fn run_via_rpc(cmd: SetWindowStatusCommand) -> Result<()> {
    let hook = read_hook_input();
    if ignores_status_update(&cmd, hook.as_ref()) {
        return Ok(());
    }
    let status = match cmd {
        SetWindowStatusCommand::Working => "working",
        SetWindowStatusCommand::Waiting => "waiting",
        SetWindowStatusCommand::Done
            if hook.as_ref().is_some_and(HookInput::has_background_work) =>
        {
            "working"
        }
        SetWindowStatusCommand::Done => "done",
        SetWindowStatusCommand::Clear => "clear",
    };

    let prompt = hook
        .as_ref()
        .and_then(HookInput::prompt)
        .and_then(normalize_prompt);
    run_status_via_rpc(status, prompt)
}

fn run_status_via_rpc(status: &str, prompt: Option<String>) -> Result<()> {
    use crate::sandbox::rpc::{RpcClient, RpcRequest, RpcResponse};

    let mut client = RpcClient::from_env()?;
    let response = client.call(&RpcRequest::SetStatus {
        status: status.to_string(),
        prompt,
    })?;

    match response {
        RpcResponse::Ok => Ok(()),
        RpcResponse::Error { message } => {
            warn!(error = %message, "RPC SetStatus failed");
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(payload: serde_json::Value) -> HookInput {
        parse_hook_input(&payload.to_string()).unwrap()
    }

    #[test]
    fn a_question_is_forgotten_when_the_chat_goes_on() {
        let cases = [
            ("PostToolUse", "ls", false),
            ("PostToolUse", "pwd", true),
            ("PostToolUseFailure", "ls", false),
            ("PostToolUseFailure", "pwd", true),
            ("UserPromptSubmit", "", false),
            ("Stop", "", false),
            ("SessionStart", "", false),
            ("Notification", "", true),
        ];
        for (event, command, stays) in cases {
            let root = tempfile::tempdir().unwrap();
            let store = BotStore::new(root.path());
            let dir = store.dir("abc123");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("bot.json"), "{}").unwrap();
            let question = bot_question::AskedQuestion {
                pane_id: "%1".to_string(),
                session_id: None,
                asked_at: 1,
                tool: "Bash".to_string(),
                input: serde_json::json!({"command": "ls"}),
                cwd: "/code/app".into(),
                turn: None,
            };
            bot_question::remember(&store, "abc123", question).unwrap();
            let mut payload = serde_json::json!({"hook_event_name": event});
            if !command.is_empty() {
                payload["tool_name"] = "Bash".into();
                payload["tool_input"] = serde_json::json!({"command": command});
            }
            forget_questions_in(&store, "%1", Some(&hook(payload))).unwrap();
            assert_eq!(dir.join("questions.json").exists(), stays, "{event}");
        }
    }

    fn assistant(text: &str) -> serde_json::Value {
        serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
    }

    fn final_message_of(records: &[serde_json::Value]) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let lines: Vec<String> = records.iter().map(ToString::to_string).collect();
        std::fs::write(&path, lines.join("\n")).unwrap();
        hook(serde_json::json!({"transcript_path": path}))
            .final_message()
            .map(Cow::into_owned)
    }

    #[test]
    fn the_final_message_comes_from_the_payload() {
        let hook = hook(serde_json::json!({"last_assistant_message": "May I?"}));
        assert_eq!(hook.final_message().as_deref(), Some("May I?"));
    }

    #[test]
    fn the_final_message_falls_back_to_the_transcript() {
        let records = [
            assistant("Earlier."),
            assistant("May I push?"),
            serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result"}]}}),
            serde_json::json!({"type": "assistant", "isSidechain": true,
                "message": {"content": [{"type": "text", "text": "Subagent?"}]}}),
            serde_json::json!({"type": "system"}),
        ];
        assert_eq!(final_message_of(&records).as_deref(), Some("May I push?"));
    }

    #[test]
    fn the_transcript_of_an_earlier_turn_is_not_the_final_message() {
        let records = [
            assistant("May I push?"),
            serde_json::json!({"type": "user", "message": {"content": "yes"}}),
        ];
        assert_eq!(final_message_of(&records), None);
    }

    #[test]
    fn a_missing_transcript_and_bad_payloads_give_no_message() {
        let missing = hook(serde_json::json!({"transcript_path": "/nonexistent/t.jsonl"}));
        assert_eq!(missing.final_message(), None);
        assert!(parse_hook_input("not json").is_none());
        assert!(parse_hook_input("").is_none());
    }

    #[test]
    fn a_payload_that_never_ends_is_given_up_on() {
        let (reader, _writer) = std::io::pipe().unwrap();
        assert_eq!(read_within(reader, Duration::from_millis(20)), None);
        assert_eq!(
            read_within(std::io::Cursor::new("{}"), STDIN_TIMEOUT).as_deref(),
            Some("{}")
        );
    }

    fn live_pane(pid: u32, command: &str) -> LivePaneInfo {
        LivePaneInfo {
            pid: Some(pid),
            current_command: Some(command.to_string()),
            working_dir: std::path::PathBuf::from("/repo"),
            title: None,
            session: Some("test".to_string()),
            window: Some("wm-test".to_string()),
            session_id: Some("$1".to_string()),
            window_id: Some("@1".to_string()),
            window_index: Some(1),
        }
    }

    fn agent_state(pane_id: &str, pane_pid: u32, agent_session_id: &str) -> AgentState {
        AgentState {
            name: None,
            orchestrator: None,
            parent: None,
            bot: None,
            waiting_reason: None,
            label: None,
            codemaxxing: false,
            pane_key: crate::state::PaneKey {
                backend: "tmux".to_string(),
                instance: "default".to_string(),
                pane_id: pane_id.to_string(),
            },
            workdir: std::path::PathBuf::from("/repo"),
            status: Some(AgentStatus::Working),
            status_ts: Some(1),
            activity_ts: Some(1),
            pane_title: None,
            pane_pid,
            command: "claude".to_string(),
            updated_ts: 1,
            window_name: Some("wm-test".to_string()),
            session_name: Some("test".to_string()),
            boot_id: Some("boot-1".to_string()),
            agent_kind: Some("claude".to_string()),
            agent_session_id: Some(agent_session_id.to_string()),
            prompt: None,
            turn_from: None,
            remote: None,
            status_token: None,
        }
    }

    fn no_backend_signals() -> StatusBackendSignals {
        StatusBackendSignals::default()
    }

    fn spawned_failovers() -> Vec<(String, String)> {
        crate::command::failover::SPAWNED.with(|spawned| spawned.take())
    }

    fn spawned_turn_ends() -> Vec<String> {
        crate::command::turn_end::SPAWNED.with(|spawned| spawned.take())
    }

    #[test]
    fn turn_end_fires_for_done_waiting_and_check_only_on_done_hook() {
        spawned_turn_ends();
        let mut config = Config::default();
        config.on_turn_end.command = Some("finish --hook".to_string());

        start_turn_end_if_due(
            &SetWindowStatusCommand::Done,
            &config,
            Some(AgentStatus::Done),
            false,
            "%1",
        );
        start_turn_end_if_due(
            &SetWindowStatusCommand::Done,
            &config,
            Some(AgentStatus::Waiting),
            false,
            "%2",
        );
        start_turn_end_if_due(
            &SetWindowStatusCommand::Done,
            &config,
            Some(AgentStatus::Check),
            false,
            "%3",
        );
        start_turn_end_if_due(
            &SetWindowStatusCommand::Done,
            &config,
            Some(AgentStatus::Done),
            true,
            "%4",
        );
        start_turn_end_if_due(
            &SetWindowStatusCommand::Waiting,
            &config,
            Some(AgentStatus::Waiting),
            false,
            "%5",
        );
        start_turn_end_if_due(
            &SetWindowStatusCommand::Done,
            &config,
            Some(AgentStatus::Working),
            false,
            "%6",
        );

        let mut disabled = config;
        disabled.on_turn_end.enabled = Some(false);
        start_turn_end_if_due(
            &SetWindowStatusCommand::Done,
            &disabled,
            Some(AgentStatus::Done),
            false,
            "%7",
        );

        assert_eq!(
            spawned_turn_ends(),
            vec!["%1".to_string(), "%2".to_string(), "%3".to_string()]
        );
    }

    #[test]
    fn a_usage_limit_in_a_codemaxxing_pane_starts_a_failover() {
        spawned_failovers();
        let config = Config::default();
        start_failover_if_due(
            &config,
            Some(AgentStatus::Check),
            Some("Usage limit"),
            "%3",
            || true,
            || false,
        );
        assert_eq!(
            spawned_failovers(),
            vec![("%3".to_string(), "Usage limit".to_string())]
        );
    }

    #[test]
    fn on_turn_end_skips_failover_for_workers_only() {
        spawned_failovers();
        let mut config = Config::default();
        config.on_turn_end.command = Some("finish --hook".to_string());

        start_failover_if_due(
            &config,
            Some(AgentStatus::Check),
            Some("Usage limit"),
            "%3",
            || true,
            || false,
        );
        assert!(spawned_failovers().is_empty());

        start_failover_if_due(
            &config,
            Some(AgentStatus::Check),
            Some("Usage limit"),
            "%4",
            || true,
            || true,
        );
        assert_eq!(
            spawned_failovers(),
            vec![("%4".to_string(), "Usage limit".to_string())]
        );
    }

    #[test]
    fn no_failover_without_a_limit_or_when_disabled() {
        spawned_failovers();
        let config = Config::default();
        start_failover_if_due(
            &config,
            Some(AgentStatus::Done),
            None,
            "%3",
            || true,
            || false,
        );
        start_failover_if_due(
            &config,
            Some(AgentStatus::Waiting),
            None,
            "%3",
            || true,
            || false,
        );
        start_failover_if_due(
            &config,
            Some(AgentStatus::Check),
            Some("limit"),
            "%3",
            || false,
            || false,
        );
        let mut off = Config::default();
        off.failover.enabled = Some(false);
        start_failover_if_due(
            &off,
            Some(AgentStatus::Check),
            Some("limit"),
            "%3",
            || true,
            || false,
        );
        assert!(spawned_failovers().is_empty());
        let mut on = Config::default();
        on.failover.enabled = Some(true);
        start_failover_if_due(
            &on,
            Some(AgentStatus::Check),
            Some("limit"),
            "%3",
            || false,
            || false,
        );
        assert_eq!(spawned_failovers().len(), 1);
    }

    #[test]
    fn detected_limit_takes_precedence_over_approval_and_normal_end() {
        assert_eq!(
            detected_turn_end_status(
                Some("Rate limit reached for requests".to_string()),
                Some("⏸ Approval needed: proceed?".to_string())
            ),
            (
                AgentStatus::Check,
                Some("Rate limit reached for requests".to_string())
            )
        );
        assert_eq!(
            detected_turn_end_status(None, Some("⏸ Approval needed: proceed?".to_string())),
            (
                AgentStatus::Waiting,
                Some("⏸ Approval needed: proceed?".to_string())
            )
        );
        assert_eq!(
            detected_turn_end_status(None, None),
            (AgentStatus::Done, None)
        );
    }

    #[test]
    fn status_target_accepts_complete_identity() {
        assert_eq!(
            StatusTarget::from_values(
                Some("zellij".to_string()),
                Some("dev session".to_string()),
                Some("terminal_7".to_string()),
            )
            .unwrap(),
            Some(StatusTarget {
                backend: BackendType::Zellij,
                instance: "dev session".to_string(),
                pane_id: "terminal_7".to_string(),
            })
        );
    }

    #[test]
    fn status_target_accepts_tmux_identity() {
        assert_eq!(
            StatusTarget::from_values(
                Some("tmux".to_string()),
                Some("/tmp/tmux.sock".to_string()),
                Some("%7".to_string()),
            )
            .unwrap(),
            Some(StatusTarget {
                backend: BackendType::Tmux,
                instance: "/tmp/tmux.sock".to_string(),
                pane_id: "%7".to_string(),
            })
        );
    }

    #[test]
    fn status_target_rejects_partial_identity() {
        assert!(
            StatusTarget::from_values(Some("zellij".to_string()), Some("dev".to_string()), None,)
                .is_err()
        );
    }

    #[test]
    fn status_target_is_absent_without_identity_variables() {
        assert_eq!(StatusTarget::from_values(None, None, None).unwrap(), None);
    }

    #[test]
    fn parses_hook_identity_and_transcript() {
        let hook = parse_hook_input(
            r#"{"session_id":"session-1","transcript_path":"/repo/session-1.jsonl"}"#,
        )
        .unwrap();
        assert_eq!(hook.session_id(), Some("session-1"));
        assert_eq!(
            hook.transcript_path(),
            Some(Path::new("/repo/session-1.jsonl"))
        );

        let empty = parse_hook_input(r#"{"session_id":"","transcript_path":""}"#).unwrap();
        assert_eq!(empty.session_id(), None);
        assert_eq!(empty.transcript_path(), None);
        assert!(parse_hook_input("not json").is_none());
    }

    #[test]
    fn hook_prompt_is_read_from_top_level_turns() {
        let claude = parse_hook_input(r#"{"session_id":"s","prompt":"fix the bug"}"#).unwrap();
        assert_eq!(claude.prompt(), Some("fix the bug"));

        let copilot =
            parse_hook_input(r#"{"sessionId":"s","timestamp":1,"cwd":"/repo","prompt":"hi"}"#)
                .unwrap();
        assert_eq!(copilot.prompt(), Some("hi"));

        let codex_subagent = parse_hook_input(
            r#"{"session_id":"s","prompt":"delegated","agent_id":"a1","agent_type":"worker"}"#,
        )
        .unwrap();
        assert_eq!(codex_subagent.prompt(), None);

        let grok_subagent = parse_hook_input(
            r#"{"session_id":"s","sessionId":"s","prompt":"delegated","subagentType":"explore"}"#,
        )
        .unwrap();
        assert_eq!(grok_subagent.session_id(), Some("s"));
        assert_eq!(grok_subagent.prompt(), None);

        let empty_markers =
            parse_hook_input(r#"{"prompt":"top","agent_id":"","subagentType":null}"#).unwrap();
        assert_eq!(empty_markers.prompt(), Some("top"));
    }

    #[test]
    fn malformed_prompt_fields_do_not_break_session_binding() {
        let hook =
            parse_hook_input(r#"{"session_id":"s","prompt":["text"],"agent_id":7}"#).unwrap();
        assert_eq!(hook.session_id(), Some("s"));
        assert_eq!(hook.prompt(), None);
    }

    #[test]
    fn prompts_normalize_to_one_line() {
        assert_eq!(
            normalize_prompt("  fix\nthe\t\tbug\u{1b}[31m  "),
            Some("fix the bug[31m".to_string())
        );
        assert_eq!(normalize_prompt(" \n\t "), None);
        assert_eq!(normalize_prompt("\u{7}"), None);
        assert_eq!(
            normalize_prompt("<system-reminder>task finished</system-reminder>"),
            None
        );
        assert_eq!(
            normalize_prompt("\n <system-reminder>wake</system-reminder>"),
            None
        );
        assert_eq!(
            normalize_prompt(
                "<task-notification>\n<status>completed</status>\n</task-notification>"
            ),
            None
        );
        assert_eq!(
            normalize_prompt("<teammate-message teammate_id=\"a\">hi</teammate-message>"),
            None
        );
        assert_eq!(
            normalize_prompt("<div> is misaligned"),
            Some("<div> is misaligned".to_string())
        );
        assert_eq!(
            normalize_prompt("<b>bold</b> renders wrong"),
            Some("<b>bold</b> renders wrong".to_string())
        );

        let long = normalize_prompt(&"word ".repeat(200)).unwrap();
        assert_eq!(long.chars().count(), MAX_PROMPT_CHARS);
        assert!(long.ends_with("word…"));
        let exact = "x".repeat(MAX_PROMPT_CHARS);
        assert_eq!(normalize_prompt(&exact), Some(exact));
    }

    #[test]
    fn a_prompt_tells_what_started_the_turn() {
        [
            ("fix the login", Some(TurnStart::Person)),
            ("what is a workmux update?", Some(TurnStart::Person)),
            (
                "workmux update, sent by workmux and not by a person:\n- fix-login",
                Some(TurnStart::Update),
            ),
            (
                "workmux message from another bot:\nmerge it",
                Some(TurnStart::Bot),
            ),
            (
                "You are the bot \"triage\". This is a chat",
                Some(TurnStart::Brief),
            ),
            (
                "Your details changed. This replaces the name",
                Some(TurnStart::Brief),
            ),
            ("<task-notification>done</task-notification>", None),
            ("  \n", None),
        ]
        .into_iter()
        .for_each(|(prompt, expected)| assert_eq!(turn_start(prompt), expected, "{prompt}"));
    }

    #[test]
    fn prompt_updates_follow_capture_setting_and_status() {
        let disabled = Config::default();
        assert_eq!(
            prompt_update(&disabled, AgentStatus::Working, Some("fix")),
            PromptUpdate::Clear
        );
        assert_eq!(
            prompt_update(&disabled, AgentStatus::Done, None),
            PromptUpdate::Clear
        );

        let enabled: Config =
            serde_yaml::from_str("dashboard:\n  agent_columns: [prompt]\n").unwrap();
        assert_eq!(
            prompt_update(&enabled, AgentStatus::Working, Some("fix")),
            PromptUpdate::Set("fix".to_string())
        );
        assert_eq!(
            prompt_update(&enabled, AgentStatus::Working, None),
            PromptUpdate::Keep
        );
        assert_eq!(
            prompt_update(&enabled, AgentStatus::Working, Some("  ")),
            PromptUpdate::Keep
        );
        assert_eq!(
            prompt_update(&enabled, AgentStatus::Done, Some("fix")),
            PromptUpdate::Keep
        );
    }

    #[test]
    fn copilot_session_start_carries_the_initial_prompt() {
        let copilot =
            parse_hook_input(r#"{"sessionId":"s","source":"new","initialPrompt":"fix the bug"}"#)
                .unwrap();
        assert_eq!(copilot.initial_prompt(), Some("fix the bug"));

        let claude_format = parse_hook_input(
            r#"{"hook_event_name":"SessionStart","session_id":"s","initial_prompt":"fix it"}"#,
        )
        .unwrap();
        assert_eq!(claude_format.initial_prompt(), Some("fix it"));
    }

    #[test]
    fn transcript_continuation_requires_exact_lineage() {
        let dir = tempfile::tempdir().unwrap();
        let old_transcript = dir.path().join("session-old.jsonl");
        let new_transcript = dir.path().join("session-new.jsonl");
        std::fs::write(
            &old_transcript,
            concat!(
                "{\"type\":\"user\"}\n",
                "{\"type\":\"continued-in\",\"sessionId\":\"session-old\",",
                "\"continuedInSessionId\":\"session-new\"}\n"
            ),
        )
        .unwrap();
        std::fs::write(&new_transcript, "").unwrap();

        assert!(transcript_records_continuation(
            &new_transcript,
            "session-old",
            "session-new"
        ));
        assert!(!transcript_records_continuation(
            &new_transcript,
            "another-session",
            "session-new"
        ));
        assert!(!transcript_records_continuation(
            &new_transcript,
            "session-old",
            "another-session"
        ));
    }

    #[test]
    fn transcript_continuation_rejects_untrusted_session_paths() {
        let dir = tempfile::tempdir().unwrap();
        let transcript = dir.path().join("session-new.jsonl");
        std::fs::write(dir.path().join("session-old.jsonl"), "").unwrap();

        assert!(!transcript_records_continuation(
            &transcript,
            "../session-old",
            "session-new"
        ));
        assert!(!transcript_records_continuation(
            &dir.path().join("wrong-name.jsonl"),
            "session-old",
            "session-new"
        ));
    }

    #[test]
    fn parse_process_snapshot_ignores_malformed_rows() {
        assert_eq!(
            parse_process_parents("  10  7\nmalformed\n  7  1\n"),
            HashMap::from([(10, 7), (7, 1)])
        );
    }

    #[test]
    fn process_ancestry_resolves_exact_pane() {
        let panes = HashMap::from([
            ("%1".to_string(), live_pane(100, "claude")),
            ("%2".to_string(), live_pane(200, "zsh")),
        ]);
        let parents = HashMap::from([(900, 800), (800, 700), (700, 100), (100, 1)]);

        assert_eq!(
            select_pane_for_process_ancestry(&panes, &parents, 900),
            Some("%1".to_string())
        );
    }

    #[test]
    fn workmux_only_skips_hook_in_unowned_window() {
        assert!(should_skip_pane(true, true, || false));
    }

    #[test]
    fn workmux_only_runs_hook_in_owned_window() {
        assert!(!should_skip_pane(true, true, || true));
    }

    #[test]
    fn the_chat_pane_counts_as_opened_by_workmux() {
        let mux = crate::workflow::create::tests::TestMux::default();
        assert!(!workmux_opened_pane(&mux, "%1"));
        mux.set_pane_chat("%1", None).unwrap();
        assert!(workmux_opened_pane(&mux, "%1"));
        assert!(!workmux_opened_pane(&mux, "%2"));
        mux.set_pane_bot_chat("%2", "0123456789ab", None).unwrap();
        assert!(workmux_opened_pane(&mux, "%2"));
    }

    #[test]
    fn default_scope_never_skips_or_queries_the_window() {
        assert!(!should_skip_pane(false, true, || panic!("queried window")));
    }

    #[test]
    fn workmux_only_is_ignored_without_window_ownership() {
        assert!(!should_skip_pane(true, false, || false));
    }

    #[test]
    fn process_ancestry_prefers_nearest_pane_root() {
        let panes = HashMap::from([
            ("%1".to_string(), live_pane(100, "claude")),
            ("%2".to_string(), live_pane(700, "claude")),
        ]);
        let parents = HashMap::from([(900, 700), (700, 100), (100, 1)]);

        assert_eq!(
            select_pane_for_process_ancestry(&panes, &parents, 900),
            Some("%2".to_string())
        );
    }

    #[test]
    fn process_ancestry_refuses_unrelated_process() {
        let panes = HashMap::from([("%1".to_string(), live_pane(100, "claude"))]);
        let parents = HashMap::from([(900, 800), (800, 1)]);

        assert_eq!(
            select_pane_for_process_ancestry(&panes, &parents, 900),
            None
        );
    }

    #[test]
    fn agent_session_resolves_same_live_process() {
        let agents = vec![agent_state("%1", 100, "session-1")];
        let panes = HashMap::from([("%1".to_string(), live_pane(100, "claude"))]);

        assert_eq!(
            select_pane_for_agent_session(
                &agents,
                &panes,
                "tmux",
                "default",
                "session-1",
                Some("boot-1"),
            ),
            Some("%1".to_string())
        );
    }

    #[test]
    fn agent_session_refuses_reused_or_ambiguous_pane() {
        let agents = vec![
            agent_state("%1", 100, "session-1"),
            agent_state("%2", 200, "session-1"),
        ];
        let panes = HashMap::from([
            ("%1".to_string(), live_pane(100, "claude")),
            ("%2".to_string(), live_pane(200, "claude")),
        ]);

        assert_eq!(
            select_pane_for_agent_session(
                &agents,
                &panes,
                "tmux",
                "default",
                "session-1",
                Some("boot-1"),
            ),
            None
        );

        let changed_pid = HashMap::from([("%1".to_string(), live_pane(999, "claude"))]);
        assert_eq!(
            select_pane_for_agent_session(
                &agents[..1],
                &changed_pid,
                "tmux",
                "default",
                "session-1",
                Some("boot-1"),
            ),
            None
        );

        let changed_command = HashMap::from([("%1".to_string(), live_pane(100, "zsh"))]);
        assert_eq!(
            select_pane_for_agent_session(
                &agents[..1],
                &changed_command,
                "tmux",
                "default",
                "session-1",
                Some("boot-1"),
            ),
            None
        );

        assert_eq!(
            select_pane_for_agent_session(
                &agents[..1],
                &panes,
                "tmux",
                "default",
                "session-1",
                None,
            ),
            None
        );
    }

    #[test]
    fn last_assistant_message_parses_from_claude_and_codex_payloads() {
        let claude = parse_hook_input(
            r#"{"session_id":"s","last_assistant_message":"⏸ Approval needed: ok?"}"#,
        )
        .unwrap();
        assert_eq!(
            claude.last_assistant_message.as_deref(),
            Some("⏸ Approval needed: ok?")
        );
        let codex = parse_hook_input(r#"{"prompt_response":"done"}"#).unwrap();
        assert_eq!(codex.last_assistant_message.as_deref(), Some("done"));
        let odd = parse_hook_input(r#"{"last_assistant_message":{"x":1}}"#).unwrap();
        assert_eq!(odd.last_assistant_message, None);
    }

    #[test]
    fn delegated_turns_are_not_top_level() {
        let sub = parse_hook_input(r#"{"agent_id":"a1","last_assistant_message":"x"}"#).unwrap();
        assert!(sub.is_delegated());
        let top = parse_hook_input(r#"{"last_assistant_message":"x"}"#).unwrap();
        assert!(!top.is_delegated());
    }

    #[test]
    fn ancestry_candidate_requires_continuation_for_background_hook() {
        let dir = tempfile::tempdir().unwrap();
        let old_transcript = dir.path().join("session-old.jsonl");
        let new_transcript = dir.path().join("session-new.jsonl");
        std::fs::write(
            old_transcript,
            concat!(
                "{\"type\":\"continued-in\",\"sessionId\":\"session-old\",",
                "\"continuedInSessionId\":\"session-new\"}\n"
            ),
        )
        .unwrap();
        std::fs::write(&new_transcript, "").unwrap();

        let agents = vec![agent_state("%1", 100, "session-old")];
        let panes = HashMap::from([("%1".to_string(), live_pane(100, "claude"))]);
        let hook = HookInput {
            hook_event_name: None,
            tool_name: None,
            tool_input: None,
            cwd: None,
            last_assistant_message: None,
            session_id: Some("session-new".to_string()),
            transcript_path: Some(new_transcript.display().to_string()),
            prompt: None,
            agent_id: None,
            subagent_type: None,
            initial_prompt: None,
            conversation_id: None,
            root_conversation_id: None,
            fully_idle: None,
            termination_reason: None,
            background_tasks: None,
        };

        assert!(continuation_owns_ancestry_pane(
            &agents,
            &panes,
            "tmux",
            "default",
            "%1",
            &hook,
            Some("boot-1"),
        ));

        let unrelated = HookInput {
            hook_event_name: None,
            tool_name: None,
            tool_input: None,
            cwd: None,
            last_assistant_message: None,
            session_id: Some("unrelated-session".to_string()),
            transcript_path: Some(
                dir.path()
                    .join("unrelated-session.jsonl")
                    .display()
                    .to_string(),
            ),
            prompt: None,
            agent_id: None,
            subagent_type: None,
            initial_prompt: None,
            conversation_id: None,
            root_conversation_id: None,
            fully_idle: None,
            termination_reason: None,
            background_tasks: None,
        };
        assert!(!continuation_owns_ancestry_pane(
            &agents,
            &panes,
            "tmux",
            "default",
            "%1",
            &unrelated,
            Some("boot-1"),
        ));
    }

    #[test]
    fn status_backend_candidates_preserve_detected_backend_when_signaled() {
        let signals = StatusBackendSignals {
            tmux: true,
            ..Default::default()
        };

        assert_eq!(
            status_backend_candidates_for(BackendType::Tmux, &signals),
            vec![BackendType::Tmux]
        );
    }

    #[test]
    fn status_backend_candidates_use_zellij_when_zellij_env_is_detected() {
        let signals = StatusBackendSignals {
            zellij: true,
            ..Default::default()
        };

        assert_eq!(
            status_backend_candidates_for(BackendType::Zellij, &signals),
            vec![BackendType::Zellij]
        );
    }

    #[test]
    fn status_backend_candidates_try_zellij_after_default_tmux_without_env() {
        assert_eq!(
            status_backend_candidates_for(BackendType::Tmux, &no_backend_signals()),
            vec![BackendType::Tmux, BackendType::Zellij]
        );
    }

    #[test]
    fn agy_stop_reports_background_work_only_on_normal_turn_end_when_not_idle() {
        let busy = hook(serde_json::json!({
            "fullyIdle": false,
            "terminationReason": "NO_TOOL_CALL"
        }));
        assert!(busy.has_background_work());

        let busy_no_reason = hook(serde_json::json!({"fullyIdle": false}));
        assert!(busy_no_reason.has_background_work());

        let idle = hook(serde_json::json!({
            "fullyIdle": true,
            "terminationReason": "NO_TOOL_CALL"
        }));
        assert!(!idle.has_background_work());

        for reason in ["USER_CANCELED", "ERROR", "MAX_INVOCATIONS"] {
            let aborted = hook(serde_json::json!({
                "fullyIdle": false,
                "terminationReason": reason
            }));
            assert!(!aborted.has_background_work(), "reason={reason}");
        }
    }

    #[test]
    fn claude_stop_reports_active_background_tasks_and_ignores_crons() {
        let running = hook(serde_json::json!({
            "background_tasks": [{
                "id": "x9j35t5a4",
                "type": "shell",
                "status": "running",
                "description": "sleep 20"
            }],
            "session_crons": []
        }));
        assert!(running.has_background_work());

        let pending = hook(serde_json::json!({
            "background_tasks": [{"id": "t1", "status": "pending"}]
        }));
        assert!(pending.has_background_work());

        let no_status = hook(serde_json::json!({
            "background_tasks": [{"id": "t1", "type": "shell"}]
        }));
        assert!(no_status.has_background_work());

        let finished = hook(serde_json::json!({
            "background_tasks": [
                {"id": "t1", "status": "completed"},
                {"id": "t2", "status": "failed"},
                {"id": "t3", "status": "killed"}
            ]
        }));
        assert!(!finished.has_background_work());

        let cron_only = hook(serde_json::json!({
            "background_tasks": [],
            "session_crons": [{"id": "c1", "cron": "*/5 * * * *"}]
        }));
        assert!(!cron_only.has_background_work());

        assert!(!hook(serde_json::json!({})).has_background_work());
    }

    #[test]
    fn agy_subagent_stop_is_ignored_regardless_of_idle_state() {
        let sub_idle = hook(serde_json::json!({
            "conversationId": "sub-1",
            "rootConversationId": "root-1",
            "fullyIdle": true,
            "terminationReason": "NO_TOOL_CALL"
        }));
        let sub_busy = hook(serde_json::json!({
            "conversationId": "sub-1",
            "rootConversationId": "root-1",
            "fullyIdle": false,
            "terminationReason": "NO_TOOL_CALL"
        }));
        assert!(ignores_status_update(
            &SetWindowStatusCommand::Done,
            Some(&sub_idle)
        ));
        assert!(ignores_status_update(
            &SetWindowStatusCommand::Done,
            Some(&sub_busy)
        ));
        assert!(!ignores_status_update(
            &SetWindowStatusCommand::Working,
            Some(&sub_idle)
        ));
        assert!(!ignores_status_update(
            &SetWindowStatusCommand::Waiting,
            Some(&sub_idle)
        ));
        assert!(!ignores_status_update(
            &SetWindowStatusCommand::Clear,
            Some(&sub_idle)
        ));

        let root_busy = hook(serde_json::json!({
            "conversationId": "root-1",
            "rootConversationId": "root-1",
            "fullyIdle": false,
            "terminationReason": "NO_TOOL_CALL"
        }));
        let root_idle = hook(serde_json::json!({
            "conversationId": "root-1",
            "rootConversationId": "root-1",
            "fullyIdle": true,
            "terminationReason": "NO_TOOL_CALL"
        }));
        assert!(!ignores_status_update(
            &SetWindowStatusCommand::Done,
            Some(&root_busy)
        ));
        assert!(root_busy.has_background_work());
        assert!(!ignores_status_update(
            &SetWindowStatusCommand::Done,
            Some(&root_idle)
        ));
        assert!(!root_idle.has_background_work());

        for payload in [
            serde_json::json!({"conversationId": "sub-1"}),
            serde_json::json!({"rootConversationId": "root-1"}),
            serde_json::json!({"conversationId": "", "rootConversationId": "root-1"}),
            serde_json::json!({"conversationId": "sub-1", "rootConversationId": ""}),
            serde_json::json!({"conversationId": 1, "rootConversationId": 2}),
            serde_json::json!({"session_id": "s1", "background_tasks": [{"status": "running"}]}),
        ] {
            let parsed = hook(payload);
            assert!(!ignores_status_update(
                &SetWindowStatusCommand::Done,
                Some(&parsed)
            ));
        }
        assert!(!ignores_status_update(&SetWindowStatusCommand::Done, None));
    }

    #[test]
    fn apply_status_update_skips_turn_end_and_failover_for_agy_subagent_stop() {
        spawned_turn_ends();
        spawned_failovers();
        let mux = crate::workflow::create::tests::TestMux::default();
        let mut config = Config::default();
        config.on_turn_end.command = Some("finish --hook".to_string());
        let sub_stop = hook(serde_json::json!({
            "conversationId": "sub-1",
            "rootConversationId": "root-1",
            "fullyIdle": true,
            "terminationReason": "NO_TOOL_CALL"
        }));

        apply_status_update(
            &SetWindowStatusCommand::Done,
            &config,
            &mux,
            "%1",
            None,
            None,
            Some(&sub_stop),
        )
        .unwrap();

        assert!(spawned_turn_ends().is_empty());
        assert!(spawned_failovers().is_empty());
    }

    #[test]
    fn approval_reason_uses_transcript_final_message_instead_of_pane_capture() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let report = "## Does it do what it says?\nYes. All done.";
        std::fs::write(&path, assistant(report).to_string()).unwrap();

        let mut config = Config::default();
        config.approval.patterns = Some(vec![r"\?\s*$".to_string()]);
        let hook_input = hook(serde_json::json!({"transcript_path": path}));

        assert_eq!(
            approval_reason_with_capture(&config, Some(&hook_input), || {
                Some("Does it do what it says?\nYes. All done.".to_string())
            }),
            None
        );
    }
}
