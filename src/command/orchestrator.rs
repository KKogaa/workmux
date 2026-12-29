use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};

use crate::bot_start::{self, BotOwner};
use crate::bot_store::BotStore;
use crate::command::chat::is_chat_window;
use crate::command::orchestrator_lifecycle;
use crate::config::{Config, OrchestratorConfig, OrchestratorHarnessConfig};
use crate::multiplexer::{
    CreateWindowInSessionParams, CreateWindowParams, LivePaneInfo, Multiplexer, OrchestratorRef,
    RUN_ID_ENV, create_backend, detect_backend,
};
use crate::prompt::Prompt;
use crate::state::{OrchestratorStateMeta, StateStore};
use crate::workflow::write_prompt_file;

pub const ORCHESTRATOR_LABEL: &str = "orchestrator";
pub const ORCHESTRATOR_TOKEN: &str = "orchestrator";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorSelection {
    pub harness: String,
    pub model: String,
    pub effort: Option<String>,
    pub codemaxxing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningOrchestrator {
    pub pane_id: String,
    pub window_name: String,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorRequest {
    Any,
    New,
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorDecision {
    FocusExisting {
        pane_id: String,
        window_name: String,
        others: Vec<String>,
    },
    CreateNew {
        window_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorLaunchOutcome {
    Started {
        pane_id: String,
        window_name: String,
        command: String,
    },
}

pub fn is_command_on_path(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    which::which(trimmed).is_ok()
}

pub fn is_shell_command(cmd: Option<&str>) -> bool {
    let Some(raw) = cmd else {
        return true;
    };
    let normalized = raw.trim().trim_start_matches('-');
    matches!(
        normalized,
        "" | "zsh"
            | "bash"
            | "sh"
            | "fish"
            | "dash"
            | "ksh"
            | "csh"
            | "tcsh"
            | "nu"
            | "xonsh"
            | "elvish"
            | "pwsh"
            | "powershell"
            | "cmd"
    )
}

pub fn is_orchestrator_window(window: &str, base: &str) -> bool {
    window
        .strip_prefix(base)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

pub fn pane_number(pane_id: &str) -> Option<u64> {
    pane_id.trim_start_matches('%').parse().ok()
}

pub fn running_orchestrators(
    live_panes: &HashMap<String, LivePaneInfo>,
    base: &str,
    current_session: Option<&str>,
) -> Vec<RunningOrchestrator> {
    let mut panes: Vec<(&String, &LivePaneInfo)> = live_panes
        .iter()
        .filter(|(_, info)| {
            info.window
                .as_deref()
                .is_some_and(|window| is_orchestrator_window(window, base))
        })
        .filter(|(_, info)| {
            current_session.is_none_or(|session| info.session.as_deref() == Some(session))
        })
        .filter(|(_, info)| !is_shell_command(info.current_command.as_deref()))
        .filter(|(_, info)| !is_chat_window(info.session.as_deref(), info.window.as_deref()))
        .collect();
    panes.sort_by_key(|(pane_id, _)| (pane_number(pane_id), pane_id.as_str()));

    let mut windows = HashSet::new();
    panes
        .into_iter()
        .filter(|(_, info)| {
            let window = info.window_id.as_ref().or(info.window.as_ref());
            windows.insert((info.session.as_ref(), window))
        })
        .map(|(pane_id, info)| RunningOrchestrator {
            pane_id: pane_id.clone(),
            window_name: info.window.clone().unwrap_or_default(),
            dir: info.working_dir.clone(),
        })
        .collect()
}

pub fn next_window_name(running: &[RunningOrchestrator], base: &str) -> String {
    let taken: HashSet<&str> = running.iter().map(|o| o.window_name.as_str()).collect();
    std::iter::once(base.to_string())
        .chain((2..).map(|n| format!("{base}-{n}")))
        .find(|name| !taken.contains(name.as_str()))
        .unwrap_or_else(|| base.to_string())
}

pub fn named_window(base: &str, name: &str) -> Result<String> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        bail!("Invalid orchestrator name {name:?}: use letters, digits, '-' and '_'");
    }
    Ok(format!("{base}-{name}"))
}

pub fn decide_focus_or_create(
    running: &[RunningOrchestrator],
    base: &str,
    request: &OrchestratorRequest,
) -> OrchestratorDecision {
    let target = match request {
        OrchestratorRequest::Any => running.last(),
        OrchestratorRequest::New => None,
        OrchestratorRequest::Named(window) => {
            running.iter().rev().find(|o| &o.window_name == window)
        }
    };

    match (target, request) {
        (Some(target), _) => OrchestratorDecision::FocusExisting {
            pane_id: target.pane_id.clone(),
            window_name: target.window_name.clone(),
            others: running
                .iter()
                .filter(|o| o.pane_id != target.pane_id)
                .map(|o| o.window_name.clone())
                .collect(),
        },
        (None, OrchestratorRequest::Named(window)) => OrchestratorDecision::CreateNew {
            window_name: window.clone(),
        },
        (None, _) => OrchestratorDecision::CreateNew {
            window_name: next_window_name(running, base),
        },
    }
}

const LABEL_SEPARATOR: &str = " · ";

fn orchestrator_label(base: &str, window_name: &str, selection: &OrchestratorSelection) -> String {
    let name = if window_name == base {
        ORCHESTRATOR_LABEL
    } else {
        window_name
    };
    format!(
        "{name}{LABEL_SEPARATOR}{}/{}",
        selection.harness, selection.model
    )
}

pub fn label_selection(label: &str) -> Option<&str> {
    label
        .split_once(LABEL_SEPARATOR)
        .map(|(_, selection)| selection)
}

pub fn parse_orchestrator_label(label: &str) -> Option<(&str, &str)> {
    label_selection(label)?.split_once('/')
}

fn new_orchestrator_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    format!("{nanos:032x}-{}", std::process::id())
}

fn resolve_parent(
    own_id: Option<String>,
    inherited: Option<OrchestratorRef>,
    window: &str,
    base: &str,
    new_id: impl FnOnce() -> String,
) -> Option<(OrchestratorRef, bool)> {
    let own = |id| OrchestratorRef {
        id,
        name: window.to_string(),
    };
    if let Some(id) = own_id {
        return Some((own(id), false));
    }
    if let Some(parent) = inherited {
        return Some((parent, false));
    }
    is_orchestrator_window(window, base).then(|| (own(new_id()), true))
}

pub fn caller_orchestrator(mux: &dyn Multiplexer, config: &Config) -> Option<OrchestratorRef> {
    let pane_id = mux.current_pane_id()?;
    let window = mux.get_live_pane_info(&pane_id).ok().flatten()?.window?;
    let (parent, assign) = resolve_parent(
        mux.pane_orchestrator_id(&pane_id),
        mux.pane_parent(&pane_id),
        &window,
        config.orchestrator.window_name(),
        new_orchestrator_id,
    )?;
    if assign {
        mux.set_window_orchestrator_id(&pane_id, &parent.id)
            .inspect_err(|error| tracing::warn!(%error, "failed to mark orchestrator window"))
            .ok()?;
    }
    Some(parent)
}

pub fn tag_foreman_loop(mux: &dyn Multiplexer, pane_id: &str, loop_id: &str) -> Result<()> {
    mux.set_window_foreman_loop(pane_id, loop_id)?;
    let Some(meta) = mux.pane_orchestrator_meta(pane_id) else {
        return Ok(());
    };
    let meta = OrchestratorStateMeta {
        foreman_loop: Some(loop_id.to_string()),
        ..meta
    };
    mux.set_window_orchestrator_meta(pane_id, &meta)?;
    crate::state::persist_orchestrator_registration(mux, pane_id);
    Ok(())
}

pub fn set_codemaxxing(mux: &dyn Multiplexer, pane_id: &str, enabled: bool) -> Result<()> {
    if mux.pane_orchestrator_id(pane_id).is_none() {
        mux.set_window_orchestrator_id(pane_id, &new_orchestrator_id())
            .context("Failed to mark orchestrator window")?;
    }
    mux.set_orchestrator_codemaxxing(pane_id, enabled)?;
    let Some(meta) = mux.pane_orchestrator_meta(pane_id) else {
        return Ok(());
    };
    let meta = OrchestratorStateMeta {
        codemaxxing: enabled,
        ..meta
    };
    mux.set_window_orchestrator_meta(pane_id, &meta)?;
    crate::state::persist_orchestrator_registration(mux, pane_id);
    Ok(())
}

pub fn inherits_codemaxxing(mux: &dyn Multiplexer, parent: Option<&OrchestratorRef>) -> bool {
    parent.is_some_and(|parent| mux.codemaxxing_orchestrator_ids().contains(&parent.id))
}

pub fn harness_skip_flag(harness: &OrchestratorHarnessConfig) -> Option<&'static str> {
    crate::multiplexer::agent::resolve_profile(Some(&harness.command)).skip_permissions_flag()
}

pub fn resolve_running<'a>(
    running: &'a [RunningOrchestrator],
    base: &str,
    own_pane: Option<&str>,
    name: Option<&str>,
) -> Result<&'a RunningOrchestrator> {
    if running.is_empty() {
        bail!("No running orchestrator found");
    }
    if let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(found) = running.iter().rev().find(|o| o.window_name == name) {
            return Ok(found);
        }
        let suffixed = format!("{base}-{name}");
        if let Some(found) = running.iter().rev().find(|o| o.window_name == suffixed) {
            return Ok(found);
        }
        let available: Vec<&str> = running.iter().map(|o| o.window_name.as_str()).collect();
        bail!(
            "No running orchestrator named '{name}' (running: {})",
            available.join(", ")
        );
    }
    if let Some(own) = own_pane
        && let Some(found) = running.iter().find(|o| o.pane_id == own)
    {
        return Ok(found);
    }
    running
        .last()
        .ok_or_else(|| anyhow!("No running orchestrator found"))
}

fn has_flag_in_args(extra_args: &[String], flag: &str, aliases: &[&str]) -> bool {
    let tokens: Vec<&str> = flag.split_whitespace().collect();
    if tokens.len() == 1 {
        return extra_args
            .iter()
            .any(|arg| arg == flag || aliases.contains(&arg.as_str()));
    }
    let has_tokens = extra_args
        .windows(tokens.len())
        .any(|window| window.iter().map(String::as_str).eq(tokens.iter().copied()));
    has_tokens || extra_args.iter().any(|arg| aliases.contains(&arg.as_str()))
}

fn quote_arg(arg: &str) -> Result<String> {
    shlex::try_quote(arg)
        .map(|cow| cow.into_owned())
        .map_err(|_| anyhow!("Argument contains NUL byte: {arg:?}"))
}

fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn build_command(
    harness: &OrchestratorHarnessConfig,
    harness_name: &str,
    model: &str,
    effort: Option<&str>,
    codemaxxing: bool,
    resume: bool,
) -> Result<String> {
    let command = harness.command.trim();
    if command.is_empty() {
        bail!("Orchestrator harness command cannot be empty");
    }
    let model = model.trim();
    if model.is_empty() {
        bail!("Orchestrator model cannot be empty");
    }

    let mut parts = Vec::new();
    for (key, value) in &harness.env {
        if !is_valid_env_key(key) {
            bail!("Invalid environment variable name in orchestrator config: {key:?}");
        }
        parts.push(format!("{key}={}", quote_arg(value)?));
    }

    parts.push(quote_arg(command)?);

    if codemaxxing {
        let profile = crate::multiplexer::agent::resolve_profile(Some(command));
        if let Some(flag) = profile.skip_permissions_flag()
            && !has_flag_in_args(&harness.extra_args, flag, profile.flag_aliases(flag))
        {
            for token in flag.split_whitespace() {
                parts.push(quote_arg(token)?);
            }
        }
    }

    for arg in &harness.extra_args {
        parts.push(quote_arg(arg)?);
    }

    let model_flag = harness.model_flag.trim();
    if model_flag.is_empty() {
        bail!("Orchestrator harness model_flag cannot be empty");
    }
    parts.push(quote_arg(model_flag)?);
    parts.push(quote_arg(model)?);

    if let (Some(flag), Some(eff)) = (harness.effort_flag.as_deref(), effort) {
        let flag = flag.trim();
        let eff = eff.trim();
        if !flag.is_empty() && !eff.is_empty() {
            parts.push(quote_arg(flag)?);
            parts.push(quote_arg(eff)?);
        }
    }

    if resume {
        append_continue_flag(&mut parts, harness, harness_name)?;
    }

    Ok(parts.join(" "))
}

pub(crate) fn with_prompt(command: String, harness: &str, prompt_file: &Path) -> Result<String> {
    let file = prompt_file
        .to_str()
        .context("Prompt file path contains non-UTF8 characters")?;
    let profile = crate::multiplexer::agent::resolve_profile(Some(harness.trim()));
    Ok(format!(
        "{command} {}",
        profile.prompt_argument(&quote_arg(file)?)
    ))
}

fn append_continue_flag(
    parts: &mut Vec<String>,
    harness: &OrchestratorHarnessConfig,
    harness_name: &str,
) -> Result<()> {
    let profile = crate::multiplexer::agent::resolve_profile_with_type(
        Some(&harness.command),
        Some(harness_name),
    );
    let Some(flag) = profile.continue_flag() else {
        tracing::warn!(
            harness_name,
            "harness has no continue flag, starting a new session"
        );
        return Ok(());
    };
    if has_flag_in_args(&harness.extra_args, flag, &[]) {
        return Ok(());
    }
    for token in flag.split_whitespace() {
        parts.push(quote_arg(token)?);
    }
    Ok(())
}

pub fn resolve_selection(
    config: &OrchestratorConfig,
    harness_override: Option<&str>,
    model_override: Option<&str>,
    effort_override: Option<&str>,
) -> Result<(OrchestratorSelection, OrchestratorHarnessConfig)> {
    let harness_name = harness_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| config.default_harness())
        .to_string();

    let Some(harness_cfg) = config.harness(&harness_name) else {
        let available: Vec<String> = config
            .resolved_harnesses()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        bail!(
            "Unknown orchestrator harness '{}'. Available harnesses: {}",
            harness_name,
            available.join(", ")
        );
    };

    let model = match model_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(explicit) => explicit.to_string(),
        None if harness_name == config.default_harness() => config
            .explicit_default_model()
            .map(str::to_string)
            .or_else(|| harness_cfg.models.first().cloned())
            .ok_or_else(|| {
                anyhow!(
                    "Harness '{}' has no default models configured; pass --model",
                    harness_name
                )
            })?,
        None => harness_cfg.models.first().cloned().ok_or_else(|| {
            anyhow!(
                "Harness '{}' has no default models configured; pass --model",
                harness_name
            )
        })?,
    };

    let effort = if harness_cfg.effort_flag.is_some() {
        Some(
            effort_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| config.default_effort())
                .to_string(),
        )
    } else {
        None
    };

    Ok((
        OrchestratorSelection {
            harness: harness_name,
            model,
            effort,
            codemaxxing: false,
        },
        harness_cfg,
    ))
}

pub fn find_running_orchestrators(
    mux: &dyn Multiplexer,
    base: &str,
    current_session: Option<&str>,
) -> Result<Vec<RunningOrchestrator>> {
    let live_panes = mux.get_all_live_pane_info()?;
    Ok(running_orchestrators(&live_panes, base, current_session))
}

fn focus_orchestrator_pane(mux: &dyn Multiplexer, pane_id: &str, window_name: &str) -> Result<()> {
    if mux.switch_to_pane(pane_id, Some(window_name)).is_ok() {
        return Ok(());
    }
    mux.select_pane(pane_id)
        .or_else(|_| mux.select_window("", window_name))
        .context("Failed to focus orchestrator window")
}

#[allow(clippy::too_many_arguments)]
pub fn start_orchestrator(
    mux: &dyn Multiplexer,
    config: &Config,
    selection: &OrchestratorSelection,
    window_name: &str,
    dir: &Path,
    session: Option<&str>,
    focus: bool,
    resume: bool,
) -> Result<OrchestratorLaunchOutcome> {
    start_orchestrator_with_prompt(
        mux,
        config,
        selection,
        window_name,
        dir,
        session,
        focus,
        resume,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn start_orchestrator_with_prompt(
    mux: &dyn Multiplexer,
    config: &Config,
    selection: &OrchestratorSelection,
    window_name: &str,
    dir: &Path,
    session: Option<&str>,
    focus: bool,
    resume: bool,
    prompt_file: Option<&Path>,
    run_id: Option<&str>,
) -> Result<OrchestratorLaunchOutcome> {
    launch(
        mux,
        config,
        selection,
        window_name,
        Placement {
            dir,
            session,
            strict: false,
        },
        LaunchOptions {
            focus,
            resume,
            prompt_file,
            run_id,
            bot: None,
        },
    )
}

pub fn start_orchestrator_in_session(
    mux: &dyn Multiplexer,
    config: &Config,
    selection: &OrchestratorSelection,
    window_name: &str,
    dir: &Path,
    session: &str,
) -> Result<OrchestratorLaunchOutcome> {
    launch(
        mux,
        config,
        selection,
        window_name,
        Placement {
            dir,
            session: Some(session),
            strict: true,
        },
        LaunchOptions::default(),
    )
}

pub(crate) struct Placement<'a> {
    pub(crate) dir: &'a Path,
    pub(crate) session: Option<&'a str>,
    pub(crate) strict: bool,
}

#[derive(Default)]
pub(crate) struct LaunchOptions<'a> {
    pub(crate) focus: bool,
    pub(crate) resume: bool,
    pub(crate) prompt_file: Option<&'a Path>,
    pub(crate) run_id: Option<&'a str>,
    pub(crate) bot: Option<&'a BotOwner>,
}

fn create_pane(mux: &dyn Multiplexer, window_name: &str, place: &Placement) -> Result<String> {
    let in_cwd = || {
        mux.create_window(CreateWindowParams {
            prefix: "",
            name: window_name,
            cwd: place.dir,
            after_window: None,
        })
    };
    let Some(session_name) = place.session else {
        return in_cwd().context("Failed to create orchestrator window");
    };
    let created = mux.create_window_in_session(CreateWindowInSessionParams {
        session_name,
        name: Some(window_name),
        cwd: place.dir,
    });
    let pane_id = if place.strict {
        created
    } else {
        created.or_else(|_| in_cwd())
    };
    pane_id.context("Failed to create orchestrator window")
}

pub(crate) fn launch(
    mux: &dyn Multiplexer,
    config: &Config,
    selection: &OrchestratorSelection,
    window_name: &str,
    place: Placement,
    options: LaunchOptions,
) -> Result<OrchestratorLaunchOutcome> {
    let harness_cfg = config
        .orchestrator
        .harness(&selection.harness)
        .ok_or_else(|| anyhow!("Unknown orchestrator harness '{}'", selection.harness))?;

    if !is_command_on_path(&harness_cfg.command) {
        bail!(
            "Orchestrator harness '{}' command '{}' is not installed (not found on PATH)",
            selection.harness,
            harness_cfg.command
        );
    }

    let command = build_command(
        &harness_cfg,
        &selection.harness,
        &selection.model,
        selection.effort.as_deref(),
        selection.codemaxxing,
        options.resume,
    )?;
    let command = match options.prompt_file {
        Some(file) => with_prompt(command, &harness_cfg.command, file)?,
        None => command,
    };
    let command = match options.run_id {
        Some(id) => format!("{RUN_ID_ENV}={} {command}", quote_arg(id)?),
        None => command,
    };
    let gh_token = crate::github_identity::resolve_gh_token(config, place.dir);
    let keep_env: &[&str] = if gh_token.is_some() {
        &[crate::github_identity::GH_TOKEN_ENV]
    } else {
        &[]
    };
    let shell = mux
        .get_default_shell()
        .unwrap_or_else(|_| "/bin/sh".to_string());
    let command = if selection.codemaxxing {
        crate::codemaxxing_env::wrap_command_keeping(&command, config, &shell, keep_env)?
    } else {
        command
    };
    let pane_id = create_pane(mux, window_name, &place)?;
    let start_result = (|| -> Result<()> {
        if let Some(owner) = options.bot {
            mux.set_window_bot_owner(&pane_id, owner)
                .context("Failed to record the bot on the window")?;
        }
        if let Some(token) = gh_token.as_deref() {
            let handshake = mux.create_handshake()?;
            let script = handshake.script_content(&shell);
            mux.respawn_pane_with_env(
                &pane_id,
                place.dir,
                Some(&script),
                &[(crate::github_identity::GH_TOKEN_ENV, token)],
            )?;
            handshake.wait()?;
        }

        configure_and_send(
            mux,
            config,
            selection,
            &harness_cfg,
            window_name,
            &pane_id,
            &command,
        )
    })();

    if let Err(err) = start_result {
        if let Err(kill) = mux.kill_pane(&pane_id) {
            tracing::warn!(pane_id, %kill, "failed to remove the orchestrator window after a failed start");
        }
        return Err(err);
    }

    if options.focus {
        focus_orchestrator_pane(mux, &pane_id, window_name)?;
    }

    Ok(OrchestratorLaunchOutcome::Started {
        pane_id,
        window_name: window_name.to_string(),
        command,
    })
}

fn configure_and_send(
    mux: &dyn Multiplexer,
    config: &Config,
    selection: &OrchestratorSelection,
    harness_cfg: &OrchestratorHarnessConfig,
    window_name: &str,
    pane_id: &str,
    command: &str,
) -> Result<()> {
    if mux.supports_window_ownership() {
        mux.set_window_ownership(pane_id, ORCHESTRATOR_TOKEN, true)
            .context("Failed to mark orchestrator window as workmux-owned")?;
    }

    let label = orchestrator_label(config.orchestrator.window_name(), window_name, selection);
    mux.set_window_label(pane_id, &label)
        .context("Failed to label orchestrator window")?;
    if let Err(err) = mux.set_window_role(pane_id, "orchestrator") {
        tracing::warn!(pane_id, %err, "failed to set orchestrator role");
    }
    if !selection.model.trim().is_empty()
        && let Err(err) = mux.set_window_model(pane_id, &selection.model)
    {
        tracing::warn!(pane_id, %err, "failed to set orchestrator model");
    }

    mux.set_window_orchestrator_id(pane_id, &new_orchestrator_id())
        .context("Failed to mark orchestrator window")?;

    mux.set_window_orchestrator_meta(
        pane_id,
        &OrchestratorStateMeta {
            harness: selection.harness.clone(),
            model: selection.model.clone(),
            effort: selection.effort.clone(),
            window_name: window_name.to_string(),
            codemaxxing: selection.codemaxxing,
            foreman_loop: None,
        },
    )
    .context("Failed to record orchestrator settings")?;

    if selection.codemaxxing {
        mux.set_orchestrator_codemaxxing(pane_id, true)
            .context("Failed to enable orchestrator codemaxxing")?;
        if harness_skip_flag(harness_cfg).is_some()
            && let Err(err) = mux.set_pane_codemaxxing(pane_id, true)
        {
            tracing::warn!(pane_id, %err, "failed to record codemaxxing pane option");
        }
    }

    mux.send_keys(pane_id, command)
        .context("Failed to launch orchestrator command")?;
    let title = crate::agent_display::format_pane_title(
        Some("orchestrator"),
        window_name,
        window_name,
        true,
    );
    if let Err(err) = mux.set_pane_title(pane_id, &title) {
        tracing::warn!(pane_id, %err, "failed to set orchestrator pane title");
    }
    crate::state::persist_orchestrator_registration(mux, pane_id);
    Ok(())
}

pub struct OrchestratorRunOptions {
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub dir: Option<PathBuf>,
    pub new: bool,
    pub name: Option<String>,
    pub codemaxxing: Option<bool>,
    pub dry_run: bool,
    pub focus: bool,
    pub prompt: Option<Prompt>,
}

fn codemaxxing_choice(
    explicit: Option<bool>,
    creating: bool,
    project_default: impl FnOnce() -> bool,
) -> Option<bool> {
    explicit.or_else(|| creating.then(project_default))
}

fn codemaxxing_summary(
    explicit: Option<bool>,
    choice: Option<bool>,
    supported: bool,
) -> &'static str {
    match (explicit, choice) {
        (Some(true), _) => "on (--codemaxxing)",
        (Some(false), _) => "off (--no-codemaxxing)",
        (None, Some(true)) => "on (project setting)",
        (None, Some(false)) if !supported => "off (needs tmux)",
        (None, Some(false)) => "off (project setting)",
        (None, None) => "unchanged (already running)",
    }
}

pub fn kill_command(name: Option<&str>) -> Result<()> {
    let config = Config::load(None)?;
    let base = config.orchestrator.window_name();
    let mux = create_backend(detect_backend());
    if !mux.is_running().unwrap_or(false) {
        bail!("No {} server running.", mux.name());
    }
    let session = mux.client_session().or_else(|| mux.current_session());
    let running = find_running_orchestrators(mux.as_ref(), base, session.as_deref())?;
    let target = orchestrator_lifecycle::resolve_kill_target(&running, base, name)?;
    let window = orchestrator_lifecycle::kill(mux.as_ref(), &StateStore::new()?, &target.pane_id)?;
    println!("Killed {window}");
    Ok(())
}

pub fn run(opts: OrchestratorRunOptions) -> Result<()> {
    let OrchestratorRunOptions {
        harness,
        model,
        effort,
        dir,
        new,
        name,
        codemaxxing,
        dry_run,
        focus,
        prompt,
    } = opts;
    let mux = create_backend(detect_backend());
    let caller = bot_start::caller(mux.as_ref())?;
    bot_start::refuse_options(
        &caller,
        &[
            (codemaxxing == Some(true), "--codemaxxing"),
            (codemaxxing == Some(false), "--no-codemaxxing"),
        ],
    )?;
    let by_bot = caller.bot_id().is_some();
    let prompt = prompt.map(resolved_prompt).transpose()?;
    let target_dir = match dir {
        Some(path) => path,
        None => std::env::current_dir().context("Failed to determine current directory")?,
    };
    if by_bot {
        std::env::set_current_dir(&target_dir)
            .with_context(|| format!("Failed to open {}", target_dir.display()))?;
    }
    let target_dir = if by_bot {
        std::env::current_dir().context("Failed to determine current directory")?
    } else {
        target_dir
    };
    let config = Config::load(None)?;

    let (mut selection, harness_cfg) = resolve_selection(
        &config.orchestrator,
        harness.as_deref(),
        model.as_deref(),
        effort.as_deref(),
    )?;
    let base = config.orchestrator.window_name();
    let request = match name {
        Some(name) => OrchestratorRequest::Named(named_window(base, &name)?),
        None if new || by_bot => OrchestratorRequest::New,
        None => OrchestratorRequest::Any,
    };

    let server_running = mux.is_running().unwrap_or(false);
    if !server_running && !dry_run {
        bail!("No {} server running.", mux.name());
    }

    let mut session = None;
    let mut running = Vec::new();
    if server_running {
        session = if by_bot {
            mux.current_session()
        } else {
            mux.client_session().or_else(|| mux.current_session())
        };
        running = find_running_orchestrators(mux.as_ref(), base, session.as_deref())?;
    }
    let decision = decide_focus_or_create(&running, base, &request);
    if by_bot || prompt.is_some() {
        refuse_running(&decision)?;
    }
    let creating = matches!(decision, OrchestratorDecision::CreateNew { .. });
    let choice = codemaxxing_choice(codemaxxing, creating, || {
        crate::codemaxxing::orchestrator_default(mux.as_ref(), &target_dir)
    });
    let supported = crate::codemaxxing::supported_on(mux.as_ref());
    let codemaxxing_summary = codemaxxing_summary(codemaxxing, choice, supported);
    selection.codemaxxing = choice.unwrap_or(false);
    let command = build_command(
        &harness_cfg,
        &selection.harness,
        &selection.model,
        selection.effort.as_deref(),
        selection.codemaxxing,
        false,
    )?;
    let command = if selection.codemaxxing {
        let shell = mux
            .get_default_shell()
            .unwrap_or_else(|_| "/bin/sh".to_string());
        crate::codemaxxing_env::wrap_command(&command, &config, &shell)?
    } else {
        command
    };

    if dry_run {
        let installed = is_command_on_path(&harness_cfg.command);
        let window_name = match &decision {
            OrchestratorDecision::FocusExisting { window_name, .. }
            | OrchestratorDecision::CreateNew { window_name } => window_name,
        };
        println!("window: {window_name}");
        println!("dir: {}", target_dir.display());
        println!("harness: {} (installed: {installed})", selection.harness);
        println!("codemaxxing: {codemaxxing_summary}");
        println!("command: {command}");
        if let Some(prompt) = &prompt {
            println!("prompt: {}", prompt.read_content()?);
        }
        return Ok(());
    }

    let request = bot_start::Request {
        dir: &target_dir,
        kind: bot_start::Kind::Orchestrator,
        count: 1,
    };
    let store = BotStore::new(&crate::xdg::state_dir()?);
    let grant = bot_start::begin(mux.as_ref(), &store, &caller, &request)?;
    let owner = grant.next_owner()?;
    let prompt_file = prompt
        .map(|prompt| {
            let name = format!("orchestrator-{}", new_orchestrator_id());
            write_prompt_file(None, &name, &prompt)
        })
        .transpose()?;

    crate::command::daemon::ensure_if_configured(&config);

    apply_decision(
        mux.as_ref(),
        &config,
        &selection,
        &harness_cfg,
        decision,
        choice,
        &target_dir,
        session.as_deref(),
        LaunchOptions {
            focus: focus && !by_bot,
            prompt_file: prompt_file.as_deref(),
            bot: owner.as_ref(),
            ..LaunchOptions::default()
        },
    )?;
    if creating {
        println!("Codemaxxing: {codemaxxing_summary}");
    }
    Ok(())
}

fn resolved_prompt(prompt: Prompt) -> Result<Prompt> {
    match prompt {
        Prompt::Inline(_) => Ok(prompt),
        Prompt::FromFile(path) => std::path::absolute(&path)
            .map(Prompt::FromFile)
            .with_context(|| format!("Failed to resolve {}", path.display())),
    }
}

fn refuse_running(decision: &OrchestratorDecision) -> Result<()> {
    match decision {
        OrchestratorDecision::CreateNew { .. } => Ok(()),
        OrchestratorDecision::FocusExisting { window_name, .. } => bail!(
            "Orchestrator window '{window_name}' is already running, so the task was not given to it. Start another one with --new or another --name."
        ),
    }
}

fn switched_message(window_name: &str, enabled: bool) -> String {
    if enabled {
        return format!(
            "⚡ Codemaxxing enabled for orchestrator '{window_name}': only new agents it creates will skip permissions; the orchestrator and running agents are not restarted."
        );
    }
    format!(
        "Codemaxxing disabled for orchestrator '{window_name}': new agents it creates follow the project setting; the orchestrator and running agents are not restarted."
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_decision(
    mux: &dyn Multiplexer,
    config: &Config,
    selection: &OrchestratorSelection,
    harness_cfg: &OrchestratorHarnessConfig,
    decision: OrchestratorDecision,
    codemaxxing: Option<bool>,
    dir: &Path,
    session: Option<&str>,
    options: LaunchOptions,
) -> Result<()> {
    match decision {
        OrchestratorDecision::FocusExisting {
            pane_id,
            window_name,
            others,
        } => {
            if options.focus {
                focus_orchestrator_pane(mux, &pane_id, &window_name)?;
                println!("Focused running orchestrator window '{window_name}' ({pane_id})");
            } else {
                println!(
                    "Orchestrator window '{window_name}' ({pane_id}) is already running; use --focus to go there"
                );
            }
            if let Some(enabled) = codemaxxing {
                set_codemaxxing(mux, &pane_id, enabled)?;
                println!("{}", switched_message(&window_name, enabled));
            }
            if !others.is_empty() {
                println!("Also running: {}", others.join(", "));
            }
            Ok(())
        }
        OrchestratorDecision::CreateNew { window_name } => {
            if selection.codemaxxing && harness_skip_flag(harness_cfg).is_none() {
                eprintln!(
                    "Warning: codemaxxing is enabled, but agent '{}' has no skip-permissions flag; launching unchanged (agents it creates will still inherit codemaxxing)",
                    selection.harness
                );
            }
            let OrchestratorLaunchOutcome::Started { pane_id, .. } = launch(
                mux,
                config,
                selection,
                &window_name,
                Placement {
                    dir,
                    session,
                    strict: false,
                },
                options,
            )?;
            println!(
                "Started orchestrator ({} / {}) in window '{}' ({})",
                selection.harness, selection.model, window_name, pane_id
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::create::tests::TestMux;
    use std::collections::BTreeMap;
    use std::sync::atomic::Ordering;

    fn make_pane(session: &str, window: &str, current_command: Option<&str>) -> LivePaneInfo {
        LivePaneInfo {
            pid: Some(1234),
            current_command: current_command.map(str::to_string),
            working_dir: PathBuf::from("/tmp/repo"),
            title: None,
            session: Some(session.to_string()),
            window: Some(window.to_string()),
            session_id: Some("$1".to_string()),
            window_id: Some("@1".to_string()),
            window_index: Some(1),
        }
    }

    #[test]
    fn start_orchestrator_moves_focus_only_when_asked() {
        let mut config = Config::default();
        config.orchestrator.default.harness = Some("shell".to_string());
        config.orchestrator.harnesses.insert(
            "shell".to_string(),
            OrchestratorHarnessConfig {
                command: "sh".to_string(),
                model_flag: "--model".to_string(),
                effort_flag: None,
                extra_args: Vec::new(),
                env: BTreeMap::new(),
                models: vec!["m1".to_string()],
            },
        );
        let (selection, _) = resolve_selection(&config.orchestrator, None, None, None).unwrap();

        for (focus, expected_focus_calls) in [(false, 0), (true, 1)] {
            let mux = TestMux::default();
            start_orchestrator(
                &mux,
                &config,
                &selection,
                "orchestrator",
                Path::new("/tmp/repo"),
                Some("main"),
                focus,
                false,
            )
            .unwrap();
            assert_eq!(mux.focus_calls.load(Ordering::SeqCst), expected_focus_calls);
        }
    }

    fn apply_on_test_mux(
        decision: OrchestratorDecision,
        codemaxxing: Option<bool>,
        focus: bool,
    ) -> TestMux {
        apply_on(TestMux::default(), decision, codemaxxing, focus)
    }

    fn apply_on(
        mux: TestMux,
        decision: OrchestratorDecision,
        codemaxxing: Option<bool>,
        focus: bool,
    ) -> TestMux {
        let mut config = Config::default();
        config.orchestrator.default.harness = Some("shell".to_string());
        config.orchestrator.harnesses.insert(
            "shell".to_string(),
            OrchestratorHarnessConfig {
                command: "sh".to_string(),
                model_flag: "--model".to_string(),
                effort_flag: None,
                extra_args: Vec::new(),
                env: BTreeMap::new(),
                models: vec!["m1".to_string()],
            },
        );
        let (mut selection, harness_cfg) =
            resolve_selection(&config.orchestrator, None, None, None).unwrap();
        selection.codemaxxing = codemaxxing.unwrap_or(false);
        apply_decision(
            &mux,
            &config,
            &selection,
            &harness_cfg,
            decision,
            codemaxxing,
            Path::new("/tmp/repo"),
            Some("main"),
            LaunchOptions {
                focus,
                ..LaunchOptions::default()
            },
        )
        .unwrap();
        mux
    }

    #[test]
    fn new_orchestrator_takes_focus_only_with_the_focus_flag() {
        for (focus, expected_focus_calls) in [(false, 0), (true, 1)] {
            let decision = OrchestratorDecision::CreateNew {
                window_name: "orchestrator".to_string(),
            };
            let mux = apply_on_test_mux(decision, Some(false), focus);
            assert_eq!(mux.focus_calls.load(Ordering::SeqCst), expected_focus_calls);
            assert_eq!(mux.orchestrator_ids.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn running_orchestrator_takes_focus_only_with_the_focus_flag() {
        for (focus, expected_focus_calls) in [(false, 0), (true, 1)] {
            let decision = OrchestratorDecision::FocusExisting {
                pane_id: "%5".to_string(),
                window_name: "orchestrator".to_string(),
                others: Vec::new(),
            };
            let mux = apply_on_test_mux(decision, Some(true), focus);
            assert_eq!(mux.focus_calls.load(Ordering::SeqCst), expected_focus_calls);
            let id = mux.pane_orchestrator_id("%5").unwrap();
            assert!(mux.codemaxxing_orchestrator_ids().contains(&id));
        }
    }

    #[test]
    fn a_running_orchestrator_changes_only_when_told_to() {
        for (choice, expected) in [(None, true), (Some(true), true), (Some(false), false)] {
            let mux = TestMux::default();
            set_codemaxxing(&mux, "%5", true).unwrap();
            let decision = OrchestratorDecision::FocusExisting {
                pane_id: "%5".to_string(),
                window_name: "orchestrator".to_string(),
                others: Vec::new(),
            };
            let mux = apply_on(mux, decision, choice, false);
            let id = mux.pane_orchestrator_id("%5").unwrap();
            assert_eq!(
                mux.codemaxxing_orchestrator_ids().contains(&id),
                expected,
                "{choice:?}"
            );
        }
    }

    #[test]
    fn a_new_orchestrator_follows_the_project_unless_told_otherwise() {
        for project in [true, false] {
            let choice = |explicit| codemaxxing_choice(explicit, true, || project);
            assert_eq!(choice(None), Some(project));
            assert_eq!(choice(Some(true)), Some(true));
            assert_eq!(choice(Some(false)), Some(false));
        }
    }

    #[test]
    fn a_running_orchestrator_never_reads_the_project_setting() {
        let project = || panic!("the project setting was read");
        assert_eq!(codemaxxing_choice(None, false, project), None);
        assert_eq!(codemaxxing_choice(Some(false), false, project), Some(false));
    }

    #[test]
    fn the_codemaxxing_summary_names_where_the_value_came_from() {
        let summary = |explicit, choice| codemaxxing_summary(explicit, choice, true);
        assert_eq!(summary(Some(true), Some(true)), "on (--codemaxxing)");
        assert_eq!(summary(Some(false), Some(false)), "off (--no-codemaxxing)");
        assert_eq!(summary(None, Some(true)), "on (project setting)");
        assert_eq!(summary(None, Some(false)), "off (project setting)");
        assert_eq!(summary(None, None), "unchanged (already running)");
        assert_eq!(
            codemaxxing_summary(None, Some(false), false),
            "off (needs tmux)"
        );
    }

    #[test]
    fn build_command_resume_adds_each_harness_continue_flag() {
        let cfg = OrchestratorConfig::default();
        let resumed = |name: &str, model: &str| {
            build_command(&cfg.harness(name).unwrap(), name, model, None, false, true).unwrap()
        };

        assert!(resumed("claude", "sonnet").ends_with(" --continue"));
        assert!(resumed("agy", "m").ends_with(" --continue"));
        assert!(resumed("copilot", "auto").ends_with(" --continue"));
        assert!(resumed("opencode", "a/b").ends_with(" --continue"));

        let mut codex = OrchestratorHarnessConfig {
            command: "codex".to_string(),
            model_flag: "--model".to_string(),
            effort_flag: None,
            extra_args: Vec::new(),
            env: BTreeMap::new(),
            models: vec!["gpt-5".to_string()],
        };
        let command = build_command(&codex, "codex", "gpt-5", None, false, true).unwrap();
        assert!(command.ends_with(" resume --last"), "{command}");

        codex.command = "my-agent".to_string();
        assert_eq!(
            build_command(&codex, "custom", "gpt-5", None, false, true).unwrap(),
            "my-agent --model gpt-5"
        );

        let mut claude = cfg.harness("claude").unwrap();
        claude.extra_args = vec!["--continue".to_string()];
        let command = build_command(&claude, "claude", "sonnet", None, false, true).unwrap();
        assert_eq!(command.matches("--continue").count(), 1);
    }

    #[test]
    fn parse_orchestrator_label_keeps_slashes_in_the_model() {
        let cfg = OrchestratorConfig::default();
        let (mut selection, _) = resolve_selection(&cfg, Some("opencode"), None, None).unwrap();
        selection.model = "zai-coding-plan/glm-5.4".to_string();
        let label = orchestrator_label("orchestrator", "orchestrator-2", &selection);

        assert_eq!(
            parse_orchestrator_label(&label),
            Some(("opencode", "zai-coding-plan/glm-5.4"))
        );
    }

    #[test]
    fn build_command_for_builtin_harnesses() {
        let cfg = OrchestratorConfig::default();

        let claude = cfg.harness("claude").unwrap();
        assert_eq!(
            build_command(&claude, "claude", "sonnet", Some("high"), false, false).unwrap(),
            "claude --autocompact 120k --model sonnet --effort high"
        );

        let agy = cfg.harness("agy").unwrap();
        assert_eq!(
            build_command(
                &agy,
                "agy",
                "gemini-4-neon-high",
                Some("medium"),
                false,
                false
            )
            .unwrap(),
            "agy --model gemini-4-neon-high --effort medium"
        );

        let copilot = cfg.harness("copilot").unwrap();
        assert_eq!(
            build_command(&copilot, "copilot", "auto", Some("high"), false, false).unwrap(),
            "copilot-fleet --model auto --reasoning-effort high"
        );

        let opencode = cfg.harness("opencode").unwrap();
        assert_eq!(
            build_command(
                &opencode,
                "opencode",
                "zai-coding-plan/glm-5.4",
                Some("high"),
                false,
                false
            )
            .unwrap(),
            "opencode --model zai-coding-plan/glm-5.4"
        );
    }

    #[test]
    fn build_command_with_codemaxxing_injects_and_dedupes_skip_flag() {
        let cfg = OrchestratorConfig::default();

        let claude = cfg.harness("claude").unwrap();
        assert_eq!(
            build_command(&claude, "claude", "sonnet", Some("high"), true, false).unwrap(),
            "claude --dangerously-skip-permissions --autocompact 120k --model sonnet --effort high"
        );

        let mut claude_already = claude.clone();
        claude_already
            .extra_args
            .push("--dangerously-skip-permissions".to_string());
        assert_eq!(
            build_command(&claude_already, "claude", "sonnet", None, true, false).unwrap(),
            "claude --autocompact 120k --dangerously-skip-permissions --model sonnet"
        );

        let codex = OrchestratorHarnessConfig {
            command: "codex".to_string(),
            model_flag: "--model".to_string(),
            effort_flag: None,
            extra_args: Vec::new(),
            env: BTreeMap::new(),
            models: vec!["gpt-5".to_string()],
        };
        assert_eq!(
            build_command(&codex, "codex", "gpt-5", None, true, false).unwrap(),
            "codex --yolo --model gpt-5"
        );

        let mut codex_alias = codex.clone();
        codex_alias
            .extra_args
            .push("--dangerously-bypass-approvals-and-sandbox".to_string());
        assert_eq!(
            build_command(&codex_alias, "codex", "gpt-5", None, true, false).unwrap(),
            "codex --dangerously-bypass-approvals-and-sandbox --model gpt-5"
        );

        let opencode = cfg.harness("opencode").unwrap();
        assert_eq!(
            build_command(
                &opencode,
                "opencode",
                "zai-coding-plan/glm-5.4",
                None,
                true,
                false
            )
            .unwrap(),
            "opencode --model zai-coding-plan/glm-5.4"
        );
    }

    #[test]
    fn build_command_includes_quoted_env_and_args() {
        let mut env = BTreeMap::new();
        env.insert("API_TIER".to_string(), "pro".to_string());
        env.insert("GREETING".to_string(), "hello world".to_string());
        let harness = OrchestratorHarnessConfig {
            command: "my-agent".to_string(),
            model_flag: "--model".to_string(),
            effort_flag: Some("--effort".to_string()),
            extra_args: vec!["--tag".to_string(), "my tag".to_string()],
            env,
            models: vec!["m1".to_string()],
        };

        assert_eq!(
            build_command(&harness, "harness", "m1", Some("low"), false, false).unwrap(),
            "API_TIER=pro GREETING='hello world' my-agent --tag 'my tag' --model m1 --effort low"
        );
    }

    #[test]
    fn build_command_rejects_invalid_env_key() {
        let mut env = BTreeMap::new();
        env.insert("BAD;KEY".to_string(), "val".to_string());
        let harness = OrchestratorHarnessConfig {
            command: "claude".to_string(),
            model_flag: "--model".to_string(),
            effort_flag: None,
            extra_args: Vec::new(),
            env,
            models: vec!["sonnet".to_string()],
        };
        assert!(build_command(&harness, "harness", "sonnet", None, false, false).is_err());
    }

    #[test]
    fn build_command_rejects_empty_model_flag() {
        let harness = OrchestratorHarnessConfig {
            command: "claude".to_string(),
            model_flag: "   ".to_string(),
            effort_flag: None,
            extra_args: Vec::new(),
            env: BTreeMap::new(),
            models: vec!["sonnet".to_string()],
        };
        assert!(build_command(&harness, "harness", "sonnet", None, false, false).is_err());
    }

    #[test]
    fn resolve_selection_falls_back_to_harness_first_model_when_default_model_unset() {
        let mut cfg = OrchestratorConfig::default();
        cfg.default.harness = Some("agy".to_string());

        let (sel, _) = resolve_selection(&cfg, None, None, None).unwrap();
        assert_eq!(sel.harness, "agy");
        assert_eq!(sel.model, "gemini-4-neon-high");
        assert_eq!(sel.effort.as_deref(), Some("high"));
    }

    #[test]
    fn resolve_selection_uses_defaults_and_overrides() {
        let cfg = OrchestratorConfig::default();

        let (sel, _) = resolve_selection(&cfg, None, None, None).unwrap();
        assert_eq!(sel.harness, "claude");
        assert_eq!(sel.model, "sonnet");
        assert_eq!(sel.effort.as_deref(), Some("high"));

        let (sel, _) = resolve_selection(&cfg, Some("opencode"), None, Some("low")).unwrap();
        assert_eq!(sel.harness, "opencode");
        assert_eq!(sel.model, "zai-coding-plan/glm-5.4");
        assert_eq!(sel.effort, None);

        let (sel, _) =
            resolve_selection(&cfg, Some("agy"), Some("custom-model"), Some("low")).unwrap();
        assert_eq!(sel.harness, "agy");
        assert_eq!(sel.model, "custom-model");
        assert_eq!(sel.effort.as_deref(), Some("low"));
    }

    fn panes(entries: &[(&str, &str, &str, &str)]) -> HashMap<String, LivePaneInfo> {
        entries
            .iter()
            .map(|(pane_id, session, window, command)| {
                let mut pane = make_pane(session, window, Some(command));
                pane.window_id = Some(format!("@{window}"));
                (pane_id.to_string(), pane)
            })
            .collect()
    }

    fn running(entries: &[(&str, &str, &str, &str)]) -> Vec<RunningOrchestrator> {
        running_orchestrators(&panes(entries), "orchestrator", Some("main"))
    }

    fn window_names(running: &[RunningOrchestrator]) -> Vec<&str> {
        running.iter().map(|o| o.window_name.as_str()).collect()
    }

    #[test]
    fn the_chat_is_not_counted_but_orchestrators_beside_it_are() {
        let live = panes(&[
            ("%1", "workmux-chat", "chat", "claude"),
            ("%2", "workmux-chat", "chat-2", "claude"),
            ("%3", "workmux-bots", "bot-0123456789ab", "claude"),
        ]);
        let found = running_orchestrators(&live, "chat", None);
        assert_eq!(window_names(&found), ["chat-2"]);
        assert!(running_orchestrators(&live, "bot", None).is_empty());
    }

    fn focus(pane_id: &str, window_name: &str, others: &[&str]) -> OrchestratorDecision {
        OrchestratorDecision::FocusExisting {
            pane_id: pane_id.to_string(),
            window_name: window_name.to_string(),
            others: others.iter().map(|o| o.to_string()).collect(),
        }
    }

    fn create(window_name: &str) -> OrchestratorDecision {
        OrchestratorDecision::CreateNew {
            window_name: window_name.to_string(),
        }
    }

    fn decide(
        running: &[RunningOrchestrator],
        request: OrchestratorRequest,
    ) -> OrchestratorDecision {
        decide_focus_or_create(running, "orchestrator", &request)
    }

    #[test]
    fn running_lists_each_window_of_this_session_once_oldest_first() {
        let found = running(&[
            ("%10", "main", "orchestrator-2", "claude"),
            ("%9", "main", "orchestrator", "claude"),
            ("%11", "main", "orchestrator", "workmux"),
            ("%12", "other", "orchestrator-3", "claude"),
            ("%13", "main", "orchestratorx", "claude"),
            ("%14", "main", "wm-feat", "claude"),
        ]);

        assert_eq!(window_names(&found), ["orchestrator", "orchestrator-2"]);
        assert_eq!(found[0].pane_id, "%9");
    }

    #[test]
    fn running_ignores_windows_whose_agent_exited_to_a_shell() {
        let found = running(&[
            ("%5", "main", "orchestrator", "zsh"),
            ("%6", "main", "orchestrator-2", "-bash"),
        ]);

        assert!(found.is_empty());
        assert_eq!(
            decide(&found, OrchestratorRequest::Any),
            create("orchestrator")
        );
    }

    #[test]
    fn a_custom_base_name_matches_only_its_own_windows() {
        let live = panes(&[
            ("%1", "main", "fleet", "claude"),
            ("%2", "main", "orchestrator", "claude"),
        ]);
        let found = running_orchestrators(&live, "fleet", Some("main"));

        assert_eq!(window_names(&found), ["fleet"]);
        assert_eq!(next_window_name(&found, "fleet"), "fleet-2");
    }

    #[test]
    fn next_name_fills_the_lowest_free_slot() {
        let found = running(&[
            ("%1", "main", "orchestrator-2", "claude"),
            ("%2", "main", "orchestrator-docs", "claude"),
        ]);
        assert_eq!(next_window_name(&found, "orchestrator"), "orchestrator");

        let found = running(&[
            ("%1", "main", "orchestrator", "claude"),
            ("%2", "main", "orchestrator-3", "claude"),
        ]);
        assert_eq!(next_window_name(&found, "orchestrator"), "orchestrator-2");
    }

    #[test]
    fn named_window_rejects_tmux_target_separators() {
        assert_eq!(
            named_window("orchestrator", "docs_v-2").unwrap(),
            "orchestrator-docs_v-2"
        );
        for name in ["", "a:b", "a.b", "a b"] {
            assert!(named_window("orchestrator", name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn any_focuses_the_newest_and_reports_the_others() {
        let one = running(&[("%5", "main", "orchestrator", "claude")]);
        assert_eq!(
            decide(&one, OrchestratorRequest::Any),
            focus("%5", "orchestrator", &[])
        );

        let two = running(&[
            ("%5", "main", "orchestrator", "claude"),
            ("%8", "main", "orchestrator-2", "claude"),
        ]);
        assert_eq!(
            decide(&two, OrchestratorRequest::Any),
            focus("%8", "orchestrator-2", &["orchestrator"])
        );
    }

    #[test]
    fn new_and_named_requests_start_or_focus_their_window() {
        let found = running(&[
            ("%5", "main", "orchestrator", "claude"),
            ("%8", "main", "orchestrator-docs", "claude"),
        ]);

        assert_eq!(
            decide(&found, OrchestratorRequest::New),
            create("orchestrator-2")
        );
        assert_eq!(
            decide(
                &found,
                OrchestratorRequest::Named("orchestrator-docs".to_string())
            ),
            focus("%8", "orchestrator-docs", &["orchestrator"])
        );
        assert_eq!(
            decide(
                &found,
                OrchestratorRequest::Named("orchestrator-api".to_string())
            ),
            create("orchestrator-api")
        );
    }

    #[test]
    fn label_names_later_windows_and_carries_the_selection() {
        let (selection, _) =
            resolve_selection(&OrchestratorConfig::default(), None, None, None).unwrap();

        let first = orchestrator_label("fleet", "fleet", &selection);
        assert_eq!(first, "orchestrator · claude/sonnet");
        assert_eq!(label_selection(&first), Some("claude/sonnet"));
        assert_eq!(
            orchestrator_label("fleet", "fleet-2", &selection),
            "fleet-2 · claude/sonnet"
        );
        assert_eq!(label_selection("orchestrator"), None);
    }

    #[test]
    fn an_orchestrator_window_is_the_parent_of_what_it_creates() {
        let inherited = OrchestratorRef {
            id: "old".into(),
            name: "orchestrator".into(),
        };
        let resolved = resolve_parent(
            Some("own".into()),
            Some(inherited),
            "orchestrator-2",
            "orchestrator",
            || unreachable!(),
        );
        assert_eq!(
            resolved,
            Some((
                OrchestratorRef {
                    id: "own".into(),
                    name: "orchestrator-2".into()
                },
                false
            ))
        );
    }

    #[test]
    fn a_worker_passes_its_parent_on() {
        let inherited = OrchestratorRef {
            id: "a".into(),
            name: "orchestrator".into(),
        };
        let resolved = resolve_parent(
            None,
            Some(inherited.clone()),
            "wm-feature",
            "orchestrator",
            || unreachable!(),
        );
        assert_eq!(resolved, Some((inherited, false)));
    }

    #[test]
    fn an_orchestrator_without_an_id_gets_one() {
        let resolved = resolve_parent(None, None, "orchestrator-docs", "orchestrator", || {
            "new".into()
        });
        assert_eq!(
            resolved,
            Some((
                OrchestratorRef {
                    id: "new".into(),
                    name: "orchestrator-docs".into()
                },
                true
            ))
        );
    }

    #[test]
    fn other_windows_record_no_parent() {
        let resolved = resolve_parent(None, None, "zsh", "orchestrator", || unreachable!());
        assert_eq!(resolved, None);
    }

    #[test]
    fn parent_option_value_round_trips_names_with_spaces() {
        let parent = OrchestratorRef {
            id: "abc-1".into(),
            name: "my fleet".into(),
        };
        assert_eq!(OrchestratorRef::decode(&parent.encode()), Some(parent));
        assert_eq!(OrchestratorRef::decode(""), None);
    }

    #[test]
    fn start_orchestrator_records_codemaxxing_marks_only_when_asked() {
        let mut config = Config::default();
        config.orchestrator.default.harness = Some("shell".to_string());
        config.orchestrator.harnesses.insert(
            "shell".to_string(),
            OrchestratorHarnessConfig {
                command: "sh".to_string(),
                model_flag: "--model".to_string(),
                effort_flag: None,
                extra_args: Vec::new(),
                env: BTreeMap::new(),
                models: vec!["m1".to_string()],
            },
        );
        let (mut sel, _) = resolve_selection(&config.orchestrator, None, None, None).unwrap();

        let mux_off = TestMux::default();
        start_orchestrator(
            &mux_off,
            &config,
            &sel,
            "orchestrator",
            Path::new("/tmp/repo"),
            Some("main"),
            false,
            false,
        )
        .unwrap();
        assert!(mux_off.codemaxxing_orchestrator_ids().is_empty());
        assert!(!mux_off.pane_codemaxxing("pane-1"));

        sel.codemaxxing = true;
        let mux_on = TestMux::default();
        start_orchestrator(
            &mux_on,
            &config,
            &sel,
            "orchestrator",
            Path::new("/tmp/repo"),
            Some("main"),
            false,
            false,
        )
        .unwrap();
        let orch_id = mux_on.pane_orchestrator_id("pane-1").unwrap();
        assert!(mux_on.codemaxxing_orchestrator_ids().contains(&orch_id));
        assert!(!mux_on.pane_codemaxxing("pane-1"));
    }

    #[test]
    fn set_and_inherit_codemaxxing_assigns_id_and_stops_on_off() {
        let mux = TestMux::default();
        assert!(mux.pane_orchestrator_id("%9").is_none());

        set_codemaxxing(&mux, "%9", true).unwrap();
        let id = mux.pane_orchestrator_id("%9").unwrap();
        let parent = OrchestratorRef {
            id: id.clone(),
            name: "orchestrator".into(),
        };
        assert!(inherits_codemaxxing(&mux, Some(&parent)));
        assert!(!inherits_codemaxxing(&mux, None));

        set_codemaxxing(&mux, "%9", false).unwrap();
        assert!(!inherits_codemaxxing(&mux, Some(&parent)));
    }

    #[test]
    fn resolve_running_matches_window_suffix_own_newest_and_errors_on_unknown() {
        let running = vec![
            RunningOrchestrator {
                pane_id: "%1".into(),
                window_name: "orchestrator".into(),
                dir: PathBuf::from("/tmp/a"),
            },
            RunningOrchestrator {
                pane_id: "%2".into(),
                window_name: "orchestrator-docs".into(),
                dir: PathBuf::from("/tmp/b"),
            },
        ];

        assert_eq!(
            resolve_running(&running, "orchestrator", None, Some("orchestrator-docs"))
                .unwrap()
                .pane_id,
            "%2"
        );
        assert_eq!(
            resolve_running(&running, "orchestrator", None, Some("docs"))
                .unwrap()
                .pane_id,
            "%2"
        );
        assert_eq!(
            resolve_running(&running, "orchestrator", Some("%1"), None)
                .unwrap()
                .pane_id,
            "%1"
        );
        assert_eq!(
            resolve_running(&running, "orchestrator", Some("%99"), None)
                .unwrap()
                .pane_id,
            "%2"
        );
        assert!(resolve_running(&running, "orchestrator", None, Some("missing")).is_err());
        assert!(resolve_running(&[], "orchestrator", None, None).is_err());
    }

    #[test]
    fn start_orchestrator_scrubs_env_only_when_codemaxxing_is_on() {
        let mut config = Config::default();
        config.orchestrator.default.harness = Some("shell".to_string());
        config.orchestrator.harnesses.insert(
            "shell".to_string(),
            OrchestratorHarnessConfig {
                command: "sh".to_string(),
                model_flag: "--model".to_string(),
                effort_flag: None,
                extra_args: Vec::new(),
                env: BTreeMap::new(),
                models: vec!["m1".to_string()],
            },
        );
        let (mut selection, _) = resolve_selection(&config.orchestrator, None, None, None).unwrap();

        let mux = TestMux::default();
        let OrchestratorLaunchOutcome::Started { command: plain, .. } = start_orchestrator(
            &mux,
            &config,
            &selection,
            "orchestrator",
            Path::new("/tmp/repo"),
            Some("main"),
            false,
            false,
        )
        .unwrap();
        assert_eq!(plain, "sh --model m1");

        selection.codemaxxing = true;
        let OrchestratorLaunchOutcome::Started {
            command: scrubbed, ..
        } = start_orchestrator(
            &mux,
            &config,
            &selection,
            "orchestrator-2",
            Path::new("/tmp/repo"),
            Some("main"),
            false,
            false,
        )
        .unwrap();
        assert!(scrubbed.contains("unset"));
        assert!(scrubbed.ends_with("; sh --model m1"));
    }

    fn launch_for_a_bot(mux: &TestMux, prompt_file: &Path) -> Result<OrchestratorLaunchOutcome> {
        let mut config = Config::default();
        config.orchestrator.default.harness = Some("claude".to_string());
        let (selection, _) = resolve_selection(&config.orchestrator, None, None, None)?;
        let owner = BotOwner {
            bot_id: "abc123".to_string(),
            link: bot_start::Link::Direct,
            work_id: "w1".to_string(),
        };
        launch(
            mux,
            &config,
            &selection,
            "orchestrator",
            Placement {
                dir: Path::new("/tmp/repo"),
                session: Some("main"),
                strict: false,
            },
            LaunchOptions {
                prompt_file: Some(prompt_file),
                bot: Some(&owner),
                ..LaunchOptions::default()
            },
        )
    }

    #[test]
    fn an_orchestrator_of_a_bot_is_listed_only_when_it_starts() {
        let prompt_file = Path::new("/tmp/prompt.md");
        let mux = TestMux::default();
        let OrchestratorLaunchOutcome::Started { command, .. } =
            launch_for_a_bot(&mux, prompt_file).unwrap();
        assert!(command.contains("/tmp/prompt.md"), "{command}");
        let owned = bot_start::owned_panes(&mux).unwrap();
        assert_eq!(owned.len(), 1);
        assert_eq!(owned[0].kind(), bot_start::Kind::Orchestrator);

        let failing = TestMux::default();
        failing
            .fail_send_keys
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(launch_for_a_bot(&failing, prompt_file).is_err());
        assert!(bot_start::owned_panes(&failing).unwrap().is_empty());
    }

    #[test]
    fn a_task_is_not_given_to_an_orchestrator_that_already_runs() {
        let running = OrchestratorDecision::FocusExisting {
            pane_id: "%1".into(),
            window_name: "orchestrator".into(),
            others: Vec::new(),
        };
        let error = refuse_running(&running).unwrap_err().to_string();
        assert!(error.contains("already running"), "{error}");
        let new = OrchestratorDecision::CreateNew {
            window_name: "orchestrator-2".into(),
        };
        assert!(refuse_running(&new).is_ok());
    }
}
