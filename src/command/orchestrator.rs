use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::config::{Config, OrchestratorConfig, OrchestratorHarnessConfig};
use crate::multiplexer::{
    CreateWindowInSessionParams, CreateWindowParams, LivePaneInfo, Multiplexer, create_backend,
    detect_backend,
};

pub const ORCHESTRATOR_LABEL: &str = "orchestrator";
pub const ORCHESTRATOR_TOKEN: &str = "orchestrator";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorSelection {
    pub harness: String,
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorDecision {
    FocusExisting {
        pane_id: String,
        window_name: String,
    },
    CreateNew,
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

pub fn decide_focus_or_create(
    live_panes: &HashMap<String, LivePaneInfo>,
    window_name: &str,
    current_session: Option<&str>,
) -> OrchestratorDecision {
    let mut matching_running: Vec<&str> = live_panes
        .iter()
        .filter(|(_, info)| info.window.as_deref() == Some(window_name))
        .filter(|(_, info)| {
            current_session.is_none_or(|session| info.session.as_deref() == Some(session))
        })
        .filter(|(_, info)| !is_shell_command(info.current_command.as_deref()))
        .map(|(pane_id, _)| pane_id.as_str())
        .collect();

    matching_running.sort_unstable();

    match matching_running.first() {
        Some(pane_id) => OrchestratorDecision::FocusExisting {
            pane_id: (*pane_id).to_string(),
            window_name: window_name.to_string(),
        },
        None => OrchestratorDecision::CreateNew,
    }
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
    model: &str,
    effort: Option<&str>,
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

    Ok(parts.join(" "))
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
        },
        harness_cfg,
    ))
}

pub fn find_running_orchestrator(
    mux: &dyn Multiplexer,
    window_name: &str,
    current_session: Option<&str>,
) -> Result<OrchestratorDecision> {
    let live_panes = mux.get_all_live_pane_info()?;
    Ok(decide_focus_or_create(
        &live_panes,
        window_name,
        current_session,
    ))
}

fn focus_orchestrator_pane(mux: &dyn Multiplexer, pane_id: &str, window_name: &str) -> Result<()> {
    if mux.switch_to_pane(pane_id, Some(window_name)).is_ok() {
        return Ok(());
    }
    mux.select_pane(pane_id)
        .or_else(|_| mux.select_window("", window_name))
        .context("Failed to focus orchestrator window")
}

pub fn start_orchestrator(
    mux: &dyn Multiplexer,
    config: &OrchestratorConfig,
    selection: &OrchestratorSelection,
    dir: &Path,
    session: Option<&str>,
    focus: bool,
) -> Result<OrchestratorLaunchOutcome> {
    let harness_cfg = config
        .harness(&selection.harness)
        .ok_or_else(|| anyhow!("Unknown orchestrator harness '{}'", selection.harness))?;

    if !is_command_on_path(&harness_cfg.command) {
        bail!(
            "Orchestrator harness '{}' command '{}' is not installed (not found on PATH)",
            selection.harness,
            harness_cfg.command
        );
    }

    let command = build_command(&harness_cfg, &selection.model, selection.effort.as_deref())?;
    let window_name = config.window_name();

    let pane_id = match session {
        Some(session_name) => mux
            .create_window_in_session(CreateWindowInSessionParams {
                session_name,
                name: Some(window_name),
                cwd: dir,
            })
            .or_else(|_| {
                mux.create_window(CreateWindowParams {
                    prefix: "",
                    name: window_name,
                    cwd: dir,
                    after_window: None,
                })
            })
            .context("Failed to create orchestrator window")?,
        None => mux
            .create_window(CreateWindowParams {
                prefix: "",
                name: window_name,
                cwd: dir,
                after_window: None,
            })
            .context("Failed to create orchestrator window")?,
    };

    if mux.supports_window_ownership() {
        mux.set_window_ownership(&pane_id, ORCHESTRATOR_TOKEN, true)
            .context("Failed to mark orchestrator window as workmux-owned")?;
    }

    mux.set_window_label(&pane_id, ORCHESTRATOR_LABEL)
        .context("Failed to label orchestrator window")?;

    mux.send_keys(&pane_id, &command)
        .context("Failed to launch orchestrator command")?;

    if focus {
        focus_orchestrator_pane(mux, &pane_id, window_name)?;
    }

    Ok(OrchestratorLaunchOutcome::Started {
        pane_id,
        window_name: window_name.to_string(),
        command,
    })
}

pub fn run(
    harness: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    dir: Option<PathBuf>,
    dry_run: bool,
) -> Result<()> {
    let config = Config::load(None)?;
    let target_dir = match dir {
        Some(path) => path,
        None => std::env::current_dir().context("Failed to determine current directory")?,
    };

    let (selection, harness_cfg) = resolve_selection(
        &config.orchestrator,
        harness.as_deref(),
        model.as_deref(),
        effort.as_deref(),
    )?;
    let command = build_command(&harness_cfg, &selection.model, selection.effort.as_deref())?;
    let window_name = config.orchestrator.window_name();

    if dry_run {
        let installed = is_command_on_path(&harness_cfg.command);
        println!("window: {window_name}");
        println!("dir: {}", target_dir.display());
        println!("harness: {} (installed: {installed})", selection.harness);
        println!("command: {command}");
        return Ok(());
    }

    let mux = create_backend(detect_backend());
    if !mux.is_running().unwrap_or(false) {
        bail!("No {} server running.", mux.name());
    }

    let session = mux.client_session().or_else(|| mux.current_session());

    match find_running_orchestrator(mux.as_ref(), window_name, session.as_deref())? {
        OrchestratorDecision::FocusExisting {
            pane_id,
            window_name,
        } => {
            focus_orchestrator_pane(mux.as_ref(), &pane_id, &window_name)?;
            println!("Focused running orchestrator window '{window_name}' ({pane_id})");
            Ok(())
        }
        OrchestratorDecision::CreateNew => {
            let OrchestratorLaunchOutcome::Started {
                pane_id,
                window_name,
                ..
            } = start_orchestrator(
                mux.as_ref(),
                &config.orchestrator,
                &selection,
                &target_dir,
                session.as_deref(),
                true,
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
        let mut config = OrchestratorConfig::default();
        config.default.harness = Some("shell".to_string());
        config.harnesses.insert(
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
        let (selection, _) = resolve_selection(&config, None, None, None).unwrap();

        for (focus, expected_focus_calls) in [(false, 0), (true, 1)] {
            let mux = TestMux::default();
            start_orchestrator(
                &mux,
                &config,
                &selection,
                Path::new("/tmp/repo"),
                Some("main"),
                focus,
            )
            .unwrap();
            assert_eq!(mux.focus_calls.load(Ordering::SeqCst), expected_focus_calls);
        }
    }

    #[test]
    fn build_command_for_builtin_harnesses() {
        let cfg = OrchestratorConfig::default();

        let claude = cfg.harness("claude").unwrap();
        assert_eq!(
            build_command(&claude, "sonnet", Some("high")).unwrap(),
            "claude --autocompact 120k --model sonnet --effort high"
        );

        let agy = cfg.harness("agy").unwrap();
        assert_eq!(
            build_command(&agy, "gemini-4-neon-high", Some("medium")).unwrap(),
            "agy --model gemini-4-neon-high --effort medium"
        );

        let copilot = cfg.harness("copilot").unwrap();
        assert_eq!(
            build_command(&copilot, "auto", Some("high")).unwrap(),
            "copilot-fleet --model auto --reasoning-effort high"
        );

        let opencode = cfg.harness("opencode").unwrap();
        assert_eq!(
            build_command(&opencode, "zai-coding-plan/glm-5.4", Some("high")).unwrap(),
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
            build_command(&harness, "m1", Some("low")).unwrap(),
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
        assert!(build_command(&harness, "sonnet", None).is_err());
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
        assert!(build_command(&harness, "sonnet", None).is_err());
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

    #[test]
    fn decide_focus_when_running_agent_exists_in_current_session() {
        let mut panes = HashMap::new();
        panes.insert(
            "%5".to_string(),
            make_pane("main", "orchestrator", Some("claude")),
        );
        panes.insert(
            "%2".to_string(),
            make_pane("other", "orchestrator", Some("claude")),
        );

        assert_eq!(
            decide_focus_or_create(&panes, "orchestrator", Some("main")),
            OrchestratorDecision::FocusExisting {
                pane_id: "%5".to_string(),
                window_name: "orchestrator".to_string(),
            }
        );
    }

    #[test]
    fn decide_create_when_window_exists_but_agent_exited_to_shell() {
        let mut panes = HashMap::new();
        panes.insert(
            "%5".to_string(),
            make_pane("main", "orchestrator", Some("zsh")),
        );
        panes.insert(
            "%6".to_string(),
            make_pane("main", "orchestrator", Some("-bash")),
        );

        assert_eq!(
            decide_focus_or_create(&panes, "orchestrator", Some("main")),
            OrchestratorDecision::CreateNew
        );
    }

    #[test]
    fn decide_create_when_running_orchestrator_is_in_different_session() {
        let mut panes = HashMap::new();
        panes.insert(
            "%2".to_string(),
            make_pane("other", "orchestrator", Some("claude")),
        );

        assert_eq!(
            decide_focus_or_create(&panes, "orchestrator", Some("main")),
            OrchestratorDecision::CreateNew
        );
    }

    #[test]
    fn decide_create_when_no_orchestrator_window_exists() {
        let mut panes = HashMap::new();
        panes.insert(
            "%1".to_string(),
            make_pane("main", "wm-feat", Some("claude")),
        );

        assert_eq!(
            decide_focus_or_create(&panes, "orchestrator", Some("main")),
            OrchestratorDecision::CreateNew
        );
    }
}
