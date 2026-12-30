use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use clap::{Args, Subcommand};

use crate::bot_question::{self, AskedQuestion};
use crate::bot_start::{self, Caller, refuse_bots};
use crate::bot_store::BotStore;
use crate::codemaxxing::{self, ApplyReport, Scope, bot_guard, deny};
use crate::codemaxxing_audit::{self, Guards, Report, Status, System};
use crate::codemaxxing_env;
use crate::command::orchestrator;
use crate::command::set_window_status::{HookInput, read_hook_input, run_for_status_target};
use crate::config::{self, Config};
use crate::costs::ledger::now_unix_secs;
use crate::multiplexer::{Multiplexer, create_backend, detect_backend};
use crate::state::{StateStore, turn_in_pane};

const EXIT_REFUSED: i32 = 2;

#[derive(Args, Debug)]
pub struct CodemaxxingArgs {
    #[command(subcommand)]
    pub action: Option<CodemaxxingAction>,

    /// Target a running orchestrator (optional NAME: window name or --name suffix)
    #[arg(long, global = true, num_args = 0..=1, default_missing_value = "", value_name = "NAME")]
    pub orchestrator: Option<String>,

    /// Target every project (stored in the global config)
    #[arg(long, global = true, conflicts_with = "orchestrator")]
    pub global: bool,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum CodemaxxingAction {
    /// Enable codemaxxing for the current project (or an orchestrator with --orchestrator)
    On,
    /// Disable codemaxxing for the current project (or an orchestrator with --orchestrator)
    Off,
    /// Show whether codemaxxing is enabled for the current project (or an orchestrator)
    Status,
    /// List the credentials and deploy access a codemaxxed worker would inherit.
    /// Fails when something is exposed and not in `codemaxxing.accept`
    Audit {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Check whether the deny rules allow a command without running it.
    /// Exits 0 when allowed, 2 when refused with the rule name on stderr
    Check {
        /// Directory whose repo config and branch are checked (defaults to the current directory)
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,

        /// Command to check (after `--`)
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Claude PreToolUse and PermissionRequest hook: deny hard stops, approve the rest under codemaxxing
    #[command(hide = true)]
    Hook,
}

pub fn run(args: CodemaxxingArgs) -> Result<()> {
    let action = args.action.unwrap_or(CodemaxxingAction::Status);
    if action == CodemaxxingAction::Hook {
        return run_hook();
    }
    if let CodemaxxingAction::Audit { json } = action {
        if args.global || args.orchestrator.is_some() {
            bail!("audit takes neither --global nor --orchestrator");
        }
        return run_audit(json);
    }
    if let CodemaxxingAction::Check { cwd, command } = action {
        if args.global || args.orchestrator.is_some() {
            bail!("check takes neither --global nor --orchestrator");
        }
        return run_check(cwd, &command);
    }
    check_caller(create_backend(detect_backend()).as_ref(), &action)?;
    if args.global {
        return run_global(action);
    }
    if let Some(raw_name) = args.orchestrator {
        let name = (!raw_name.trim().is_empty()).then_some(raw_name.trim());
        return run_orchestrator(action, name);
    }
    let cwd = std::env::current_dir()?;
    match action {
        CodemaxxingAction::On => run_set(&cwd, true),
        CodemaxxingAction::Off => run_set(&cwd, false),
        _ => run_status(&cwd),
    }
}

fn check_caller(mux: &dyn Multiplexer, action: &CodemaxxingAction) -> Result<()> {
    if matches!(action, CodemaxxingAction::On | CodemaxxingAction::Off) {
        refuse_bots(mux, "turn codemaxxing on or off")?;
    }
    Ok(())
}

pub fn exposed_items_in(repo: &Path) -> Result<Vec<String>> {
    let (report, accept) = audit_report_in(repo)?;
    Ok(report
        .items
        .iter()
        .filter(|item| item.status == Status::Exposed && !item.is_accepted(&accept))
        .map(|item| format!("{}:{}", item.kind, item.name))
        .collect())
}

fn audit_report() -> Result<(Report, Vec<String>)> {
    audit_report_in(&std::env::current_dir()?)
}

fn audit_report_in(cwd: &Path) -> Result<(Report, Vec<String>)> {
    let mut system = System::current()?;
    system.cwd = cwd.to_path_buf();
    let (config, _) = Config::load_with_location_from(cwd, None)?;
    let accept = config::codemaxxing_accept(&system.cwd)?;
    system
        .secret_patterns
        .extend(codemaxxing_env::resolve_policy(&config).deny);
    system.live_agents = codemaxxing_audit::switched_live_agents(&system.cwd)?;
    let hook_applies = codemaxxing_audit::hook_applies(&config);
    let probe = crate::codemaxxing_guards::probe(&config);
    let guards = Guards::from_config(config, deny::rules_for(&system.cwd)?, hook_applies, probe);
    let report = system.audit(&guards, &accept)?;
    Ok((report, accept))
}

fn run_check(cwd: Option<PathBuf>, command: &[String]) -> Result<()> {
    let cwd = match cwd {
        Some(dir) => dir,
        None => std::env::current_dir()?,
    };
    let joined = command.join(" ");
    if let Some(reason) = codemaxxing::check_command(&cwd, &joined) {
        eprintln!("{reason}");
        std::process::exit(EXIT_REFUSED);
    }
    Ok(())
}

fn run_audit(json: bool) -> Result<()> {
    let (report, accept) = audit_report()?;
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        print_audit(&report, &accept);
    }
    if report.exposed > 0 {
        bail!(
            "{} exposed item(s) not listed in codemaxxing.accept",
            report.exposed
        );
    }
    Ok(())
}

fn print_audit(report: &Report, accept: &[String]) {
    if report.items.is_empty() {
        println!("Nothing exposed.");
    }
    for item in &report.items {
        let accepted = if item.is_accepted(accept) {
            " (accepted)"
        } else {
            ""
        };
        let mechanism = item
            .mechanism
            .map(|m| format!(" ({m})"))
            .unwrap_or_default();
        println!(
            "{:<16}  {:<7}  {}{mechanism}{accepted}",
            item.status, item.kind, item.name
        );
    }
    for failure in &report.guard_failures {
        eprintln!("guard not in effect: {failure}");
    }
}

fn run_hook() -> Result<()> {
    let hook = read_hook_input();
    let cwd = hook
        .as_ref()
        .and_then(|input| input.cwd())
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let mut answer = None;
    let outcome = run_for_status_target(hook.as_ref(), |mux, pane_id| {
        let gate = codemaxxing::gate_for_pane(mux, pane_id, &cwd);
        answer = codemaxxing::hook_response(gate, hook.as_ref(), &cwd, || deny::rules_for(&cwd));
        Ok(())
    });
    if let Err(error) = outcome {
        tracing::warn!(%error, "codemaxxing hook failed; leaving the prompt to the user");
    }
    let permission_request = hook.as_ref().is_some_and(bot_guard::is_permission_request);
    let answer = bot_guard::guard(hook.as_ref(), &cwd).answer(permission_request, answer);
    if let Some(answer) = answer {
        println!("{}", answer.json);
        if let Some(message) = answer.denial {
            record_denial(&cwd, &message, hook.as_ref());
        }
    } else if permission_request
        && let Some(hook) = &hook
        && let Err(error) = remember_question(hook, &cwd)
    {
        tracing::warn!(%error, "failed to remember the question of a bot's chat");
    }
    Ok(())
}

fn remember_question(hook: &HookInput, cwd: &Path) -> Result<()> {
    let mux = create_backend(detect_backend());
    let store = BotStore::new(&crate::xdg::state_dir()?);
    remember_question_in(&store, mux.as_ref(), hook, cwd, now_unix_secs())
}

fn remember_question_in(
    store: &BotStore,
    mux: &dyn Multiplexer,
    hook: &HookInput,
    cwd: &Path,
    now: u64,
) -> Result<()> {
    let Some((tool, input)) = hook.tool_call() else {
        return Ok(());
    };
    let Caller::Chat { bot_id, pane_id } = bot_start::caller(mux)? else {
        return Ok(());
    };
    let state = StateStore::open_read_only_at(store.state_dir().to_path_buf());
    let question = AskedQuestion {
        session_id: hook.session_id().map(str::to_string),
        asked_at: now,
        tool: tool.to_string(),
        input: input.clone(),
        cwd: cwd.to_path_buf(),
        turn: turn_in_pane(&state, mux, &pane_id).unwrap_or_default(),
        pane_id,
    };
    bot_question::remember(store, &bot_id, question)
}

fn record_denial(cwd: &Path, message: &str, hook: Option<&HookInput>) {
    let tool = hook
        .and_then(HookInput::tool_call)
        .map_or("unknown", |(tool, _)| tool);
    if let Err(error) = deny::log_denial(&deny::log_path_beside_worktree(cwd), message, tool) {
        tracing::warn!(%error, "failed to write the codemaxxing hook log");
    }
}

fn print_apply_report(mux: &dyn Multiplexer, scope: Scope, enabled: bool) {
    if enabled && !codemaxxing::hook_installed() {
        println!("{}", codemaxxing::HOOK_MISSING_HINT);
    }
    match codemaxxing::report(mux, scope) {
        Ok(report) => print_report_lines(&report),
        Err(error) => println!("Could not list running agents: {error}"),
    }
    if !enabled {
        println!("Agents launched with the skip-permissions flag keep bypass until restarted.");
    }
}

fn print_report_lines(report: &ApplyReport) {
    if report.entries.is_empty() {
        println!("No running agents in scope.");
    }
    for line in report.lines() {
        println!("  {line}");
    }
}

fn print_apply_report_if_running(scope: Option<Scope>, enabled: bool) {
    let Some(scope) = scope else { return };
    let mux = create_backend(detect_backend());
    if mux.is_running().unwrap_or(false) {
        print_apply_report(mux.as_ref(), scope, enabled);
    }
}

fn run_global(action: CodemaxxingAction) -> Result<()> {
    match action {
        CodemaxxingAction::On | CodemaxxingAction::Off => {
            let enabled = action == CodemaxxingAction::On;
            let path = config::set_global_codemaxxing(enabled)?;
            if enabled {
                println!(
                    "⚡ Codemaxxing enabled for every project ({})",
                    path.display()
                );
            } else {
                println!("Codemaxxing disabled globally ({})", path.display());
            }
            print_apply_report_if_running(Some(Scope::Global), enabled);
        }
        _ => {
            if config::global_codemaxxing_enabled() {
                println!("⚡ Codemaxxing is ON globally");
            } else {
                println!("Codemaxxing is OFF globally");
            }
        }
    }
    Ok(())
}

fn run_orchestrator(action: CodemaxxingAction, name: Option<&str>) -> Result<()> {
    let config = Config::load(None)?;
    let base = config.orchestrator.window_name();
    let mux = create_backend(detect_backend());
    if !mux.is_running().unwrap_or(false) {
        bail!("No {} server running.", mux.name());
    }
    let session = mux.client_session().or_else(|| mux.current_session());
    let running = orchestrator::find_running_orchestrators(mux.as_ref(), base, session.as_deref())?;
    let own_pane = mux.current_pane_id();
    let target = orchestrator::resolve_running(&running, base, own_pane.as_deref(), name)?;

    match action {
        CodemaxxingAction::On => {
            orchestrator::set_codemaxxing(mux.as_ref(), &target.pane_id, true)?;
            println!(
                "⚡ Codemaxxing enabled for orchestrator '{}'",
                target.window_name
            );
            if let Some(id) = mux.pane_orchestrator_id(&target.pane_id) {
                print_apply_report(mux.as_ref(), Scope::Orchestrator(id), true);
            }
        }
        CodemaxxingAction::Off => {
            orchestrator::set_codemaxxing(mux.as_ref(), &target.pane_id, false)?;
            println!(
                "Codemaxxing disabled for orchestrator '{}'",
                target.window_name
            );
            if let Some(id) = mux.pane_orchestrator_id(&target.pane_id) {
                print_apply_report(mux.as_ref(), Scope::Orchestrator(id), false);
            }
        }
        _ => {
            let enabled = mux
                .pane_orchestrator_id(&target.pane_id)
                .is_some_and(|id| mux.codemaxxing_orchestrator_ids().contains(&id));
            if enabled {
                println!(
                    "⚡ Codemaxxing is ON for orchestrator '{}'",
                    target.window_name
                );
            } else {
                println!(
                    "Codemaxxing is OFF for orchestrator '{}'",
                    target.window_name
                );
            }
        }
    }
    Ok(())
}

fn run_set(cwd: &Path, enabled: bool) -> Result<()> {
    let path = config::set_project_codemaxxing(cwd, enabled)?;
    if enabled {
        println!(
            "⚡ Codemaxxing enabled for this project ({})",
            path.display()
        );
    } else {
        println!("Codemaxxing disabled for this project ({})", path.display());
    }
    print_apply_report_if_running(codemaxxing::main_root_of(cwd).map(Scope::Project), enabled);
    Ok(())
}

fn run_status(cwd: &Path) -> Result<()> {
    if config::global_codemaxxing_enabled() {
        println!("⚡ Codemaxxing is ON globally (applies to this project)");
    }
    let (enabled, config_path) = config::try_project_codemaxxing_enabled(cwd)?;
    let Some(path) = config_path else {
        println!("Codemaxxing is OFF for this project (not set)");
        return Ok(());
    };
    if enabled {
        println!("⚡ Codemaxxing is ON for this project ({})", path.display());
    } else {
        println!("Codemaxxing is OFF for this project ({})", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::create::tests::TestMux;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        args: CodemaxxingArgs,
    }

    #[test]
    fn a_bot_can_only_read_the_switches() {
        let mux = TestMux::default();
        mux.set_pane_bot_chat("%1", "abc123", None).unwrap();
        *mux.current_pane.lock().unwrap() = Some("%1".to_string());

        [CodemaxxingAction::On, CodemaxxingAction::Off]
            .into_iter()
            .for_each(|action| {
                let error = check_caller(&mux, &action).unwrap_err().to_string();
                assert!(error.starts_with("Only a person can turn codemaxxing on or off"));
            });
        check_caller(&mux, &CodemaxxingAction::Status).unwrap();
    }

    fn asked(tool: &str) -> HookInput {
        serde_json::from_value(serde_json::json!({
            "session_id": "s1",
            "hook_event_name": "PermissionRequest",
            "tool_name": tool,
            "tool_input": {"command": "npm publish"},
        }))
        .unwrap()
    }

    #[test]
    fn a_question_is_remembered_only_in_a_bots_own_chat() {
        let root = tempfile::tempdir().unwrap();
        let store = BotStore::new(root.path());
        let mux = TestMux::default();
        std::fs::create_dir_all(store.dir("abc123")).unwrap();
        let questions = store.dir("abc123").join("questions.json");
        let ask = || {
            remember_question_in(&store, &mux, &asked("Bash"), Path::new("/code/app"), 7).unwrap();
            std::fs::read_to_string(&questions).ok()
        };
        *mux.current_pane.lock().unwrap() = Some("%1".to_string());
        assert_eq!(ask(), None);

        mux.set_pane_bot_chat("%1", "abc123", None).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&ask().unwrap()).unwrap();
        let question = &saved["open"][0];
        assert_eq!(question["pane_id"], "%1");
        assert_eq!(question["session_id"], "s1");
        assert_eq!(question["asked_at"], 7);
        assert_eq!(question["tool"], "Bash");
        assert_eq!(question["input"]["command"], "npm publish");
        assert_eq!(question["cwd"], "/code/app");
    }

    #[test]
    fn parses_project_and_orchestrator_flags() {
        let proj = Wrapper::try_parse_from(["codemaxxing", "on"]).unwrap().args;
        assert_eq!(proj.action, Some(CodemaxxingAction::On));
        assert_eq!(proj.orchestrator, None);

        let orch = Wrapper::try_parse_from(["codemaxxing", "on", "--orchestrator"])
            .unwrap()
            .args;
        assert_eq!(orch.action, Some(CodemaxxingAction::On));
        assert_eq!(orch.orchestrator.as_deref(), Some(""));

        let named = Wrapper::try_parse_from(["codemaxxing", "off", "--orchestrator", "docs"])
            .unwrap()
            .args;
        assert_eq!(named.action, Some(CodemaxxingAction::Off));
        assert_eq!(named.orchestrator.as_deref(), Some("docs"));

        let status = Wrapper::try_parse_from(["codemaxxing", "status", "--orchestrator"])
            .unwrap()
            .args;
        assert_eq!(status.action, Some(CodemaxxingAction::Status));
        assert_eq!(status.orchestrator.as_deref(), Some(""));
    }

    #[test]
    fn parses_global_and_hook_and_rejects_global_with_orchestrator() {
        let global = Wrapper::try_parse_from(["codemaxxing", "on", "--global"])
            .unwrap()
            .args;
        assert!(global.global);
        assert_eq!(global.action, Some(CodemaxxingAction::On));

        assert!(
            Wrapper::try_parse_from(["codemaxxing", "on", "--global", "--orchestrator"]).is_err()
        );

        let hook = Wrapper::try_parse_from(["codemaxxing", "hook"])
            .unwrap()
            .args;
        assert_eq!(hook.action, Some(CodemaxxingAction::Hook));
    }

    #[test]
    fn parses_check_and_rejects_missing_command_or_scope_flags() {
        let check = Wrapper::try_parse_from([
            "codemaxxing",
            "check",
            "--cwd",
            "/repo",
            "--",
            "git",
            "push",
            "--force",
        ])
        .unwrap()
        .args;
        assert_eq!(
            check.action,
            Some(CodemaxxingAction::Check {
                cwd: Some(PathBuf::from("/repo")),
                command: vec!["git".into(), "push".into(), "--force".into()],
            })
        );

        let default_cwd = Wrapper::try_parse_from(["codemaxxing", "check", "--", "git status"])
            .unwrap()
            .args;
        assert_eq!(
            default_cwd.action,
            Some(CodemaxxingAction::Check {
                cwd: None,
                command: vec!["git status".into()],
            })
        );

        assert!(Wrapper::try_parse_from(["codemaxxing", "check", "--cwd", "/repo"]).is_err());

        let with_global = Wrapper::try_parse_from(["codemaxxing", "check", "--global", "--", "ls"])
            .unwrap()
            .args;
        assert!(run(with_global).is_err());

        let with_orch =
            Wrapper::try_parse_from(["codemaxxing", "check", "--orchestrator", "--", "ls"])
                .unwrap()
                .args;
        assert!(run(with_orch).is_err());
    }

    #[test]
    fn audit_report_in_uses_target_repo_not_cwd() {
        let tmp = tempfile::TempDir::new().unwrap();
        let target = tmp.path().join("target-repo");
        std::fs::create_dir_all(&target).unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&target)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::write(
            target.join(".workmux.yaml"),
            "codemaxxing:\n  accept:\n    - env:FAKE_TARGET_ACCEPT\n",
        )
        .unwrap();

        let (report, accept) = audit_report_in(&target).unwrap();
        let _ = report;
        assert!(
            accept.contains(&"env:FAKE_TARGET_ACCEPT".to_string()),
            "expected target repo accept entry, got {accept:?}"
        );
    }
}
