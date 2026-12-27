use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use nix::fcntl::{Flock, FlockArg};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::Serialize;
use wait_timeout::ChildExt;

use crate::codemaxxing;
use crate::config::{Config, OnTurnEndConfig};
use crate::multiplexer::{AgentStatus, Multiplexer, create_backend, detect_backend};
use crate::state::{PaneKey, StateStore};
use crate::util::write_atomic_durable;

#[derive(Args, Debug)]
pub struct TurnEndArgs {
    #[command(subcommand)]
    pub action: TurnEndAction,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum TurnEndAction {
    /// Run the configured on_turn_end command for a pane whose turn ended
    Run {
        /// Pane whose turn ended
        #[arg(long)]
        pane: String,
    },
    /// Show whether on_turn_end is configured and enabled
    Status {
        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusReport {
    pub command: Option<String>,
    pub enabled: bool,
    pub orchestrators: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnContext {
    pub pane_key: String,
    pub pane_id: String,
    pub worktree: PathBuf,
    pub status: AgentStatus,
    pub status_ts: u64,
    pub orchestrator_id: Option<String>,
    pub codemaxxing: bool,
}

impl TurnContext {
    pub fn turn_id(&self) -> String {
        format!("{}:{}", self.pane_key, self.status_ts)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnInvocation {
    pub pane_id: String,
    pub worktree: PathBuf,
    pub status: AgentStatus,
    pub turn: String,
    pub orchestrator_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Skipped(&'static str),
    AlreadyClaimed,
    Ran,
    Failed(String),
}

pub fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Skipped(why) => format!("skipped: {why}"),
        Outcome::AlreadyClaimed => "skipped: turn already claimed".to_string(),
        Outcome::Ran => "ran".to_string(),
        Outcome::Failed(why) => format!("failed: {why}"),
    }
}

pub fn status_report(config: &OnTurnEndConfig) -> StatusReport {
    StatusReport {
        command: config.command().map(str::to_string),
        enabled: config.is_active(),
        orchestrators: config.runs_for_orchestrators(),
    }
}

pub fn run(args: TurnEndArgs) -> Result<()> {
    let config = Config::load_global()?.unwrap_or_default();
    match args.action {
        TurnEndAction::Status { json } => run_status(&config.on_turn_end, json),
        TurnEndAction::Run { pane } => run_for_pane(&config.on_turn_end, &pane),
    }
}

fn run_status(config: &OnTurnEndConfig, json: bool) -> Result<()> {
    let report = status_report(config);
    if json {
        println!("{}", serde_json::to_string(&report)?);
        return Ok(());
    }
    if report.enabled {
        println!(
            "on_turn_end: enabled ({})",
            report.command.as_deref().unwrap_or_default()
        );
    } else if let Some(command) = &report.command {
        println!("on_turn_end: disabled ({command})");
    } else {
        println!("on_turn_end: not configured");
    }
    Ok(())
}

fn run_for_pane(config: &OnTurnEndConfig, pane_id: &str) -> Result<()> {
    let state_dir = crate::xdg::state_dir()?;
    let env = RealEnv {
        mux: create_backend(detect_backend()),
        state_dir: state_dir.clone(),
    };
    let outcome = execute(&env, &ClaimStore::at(&state_dir), config, pane_id)?;
    println!(
        "{} {pane_id}: {}",
        crate::failover::now().unwrap_or_default(),
        describe(&outcome)
    );
    if let Outcome::Failed(why) = outcome {
        bail!(why);
    }
    Ok(())
}

pub fn spawn(pane_id: &str) {
    #[cfg(test)]
    {
        SPAWNED.with(|spawned| spawned.borrow_mut().push(pane_id.to_string()));
    }
    #[cfg(not(test))]
    {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let log = crate::xdg::state_dir().and_then(|dir| open_log(&dir));
        let (stdout, stderr) = match log.and_then(|file| Ok((file.try_clone()?, file))) {
            Ok((out, err)) => (Stdio::from(out), Stdio::from(err)),
            Err(error) => {
                tracing::warn!(pane_id, %error, "turn-end log unavailable; output is dropped");
                (Stdio::null(), Stdio::null())
            }
        };
        let mut command = Command::new(exe);
        command
            .args(["turn-end", "run", "--pane", pane_id])
            .current_dir("/")
            .env_remove("TMPDIR")
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr);
        // SAFETY: setsid is async-signal-safe and detaches the child so removing
        // the worker's window and worktree cannot kill it.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        if let Err(error) = command.spawn() {
            tracing::warn!(pane_id, %error, "failed to start turn-end command");
        }
    }
}

#[cfg(test)]
thread_local! {
    pub static SPAWNED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub fn open_log(state_dir: &Path) -> Result<File> {
    let dir = state_dir.join("turn-end");
    fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    let path = dir.join("turn-end.log");
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("Failed to open {}", path.display()))
}

pub struct ClaimStore {
    dir: PathBuf,
}

impl ClaimStore {
    pub fn at(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("turn-end"),
        }
    }

    fn claims_path(&self) -> PathBuf {
        self.dir.join("claims.json")
    }

    fn read_claims(&self) -> Result<BTreeMap<String, String>> {
        let path = self.claims_path();
        if !path.exists() {
            return Ok(BTreeMap::new());
        }
        let bytes =
            fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Invalid {}", path.display()))
    }

    pub fn claim(&self, pane_key: &str, turn: &str) -> Result<bool> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("Failed to create {}", self.dir.display()))?;
        let lock_path = self.dir.join("claims.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("Failed to open {}", lock_path.display()))?;
        let _lock = Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_file, errno)| errno)
            .context("Failed to lock turn-end claims")?;
        let mut claims = self.read_claims()?;
        if claims.get(pane_key).map(String::as_str) == Some(turn) {
            return Ok(false);
        }
        claims.insert(pane_key.to_string(), turn.to_string());
        write_atomic_durable(&self.claims_path(), &serde_json::to_vec_pretty(&claims)?)?;
        Ok(true)
    }
}

pub trait Env {
    fn turn(&self, pane_id: &str) -> Result<Option<TurnContext>>;
    fn run_command(
        &self,
        command: &str,
        timeout: Duration,
        invocation: &TurnInvocation,
    ) -> Result<()>;
}

pub fn execute(
    env: &dyn Env,
    claims: &ClaimStore,
    config: &OnTurnEndConfig,
    pane_id: &str,
) -> Result<Outcome> {
    let Some(command) = config.active_command() else {
        return Ok(Outcome::Skipped("on_turn_end is disabled or empty"));
    };
    let Some(turn) = env.turn(pane_id)? else {
        return Ok(Outcome::Skipped("pane state unavailable"));
    };
    if !matches!(
        turn.status,
        AgentStatus::Done | AgentStatus::Waiting | AgentStatus::Check
    ) {
        return Ok(Outcome::Skipped("status is not a turn end"));
    }
    match turn.orchestrator_id {
        Some(_) if !config.runs_for_orchestrators() => {
            return Ok(Outcome::Skipped("orchestrator pane"));
        }
        None if !turn.codemaxxing => return Ok(Outcome::Skipped("codemaxxing is off")),
        Some(_) | None => {}
    }
    let turn_id = turn.turn_id();
    if !claims.claim(&turn.pane_key, &turn_id)? {
        return Ok(Outcome::AlreadyClaimed);
    }
    let invocation = TurnInvocation {
        pane_id: turn.pane_id,
        worktree: turn.worktree,
        status: turn.status,
        turn: turn_id,
        orchestrator_id: turn.orchestrator_id,
    };
    match env.run_command(command, config.timeout(), &invocation) {
        Ok(()) => Ok(Outcome::Ran),
        Err(error) => Ok(Outcome::Failed(format!("{error:#}"))),
    }
}

fn stdio_from_log(log_file: Option<&File>) -> (Stdio, Stdio) {
    let Some(file) = log_file else {
        return (Stdio::null(), Stdio::null());
    };
    match (file.try_clone(), file.try_clone()) {
        (Ok(out), Ok(err)) => (Stdio::from(out), Stdio::from(err)),
        _ => (Stdio::null(), Stdio::null()),
    }
}

fn build_shell_command(
    command: &str,
    invocation: &TurnInvocation,
    log_file: Option<&File>,
) -> Command {
    let (stdout, stderr) = stdio_from_log(log_file);
    let mut cmd = Command::new("sh");
    cmd.args(["-c", command])
        .current_dir("/")
        .env_remove("TMPDIR")
        .env_remove("WORKMUX_ORCHESTRATOR")
        .env("WORKMUX_PANE_ID", &invocation.pane_id)
        .env("WORKMUX_WORKTREE", &invocation.worktree)
        .env("WORKMUX_STATUS", invocation.status.name())
        .env("WORKMUX_TURN", &invocation.turn)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    if let Some(id) = &invocation.orchestrator_id {
        cmd.env("WORKMUX_ORCHESTRATOR", id);
    }
    cmd
}

fn run_shell_command(
    command: &str,
    timeout: Duration,
    invocation: &TurnInvocation,
    log_file: Option<&File>,
) -> Result<()> {
    let mut child = build_shell_command(command, invocation, log_file)
        .spawn()
        .with_context(|| format!("could not run '{command}'"))?;
    let group = Pid::from_raw(child.id().try_into()?);
    let Some(status) = child
        .wait_timeout(timeout)
        .with_context(|| format!("failed waiting for '{command}'"))?
    else {
        let _ = killpg(group, Signal::SIGKILL);
        let _ = child.wait();
        bail!("timed out after {}s", timeout.as_secs());
    };
    if !status.success() {
        bail!("{status}");
    }
    Ok(())
}

struct RealEnv {
    mux: Arc<dyn Multiplexer>,
    state_dir: PathBuf,
}

impl Env for RealEnv {
    fn turn(&self, pane_id: &str) -> Result<Option<TurnContext>> {
        let key = PaneKey {
            backend: self.mux.name().to_string(),
            instance: self.mux.instance_id(),
            pane_id: pane_id.to_string(),
        };
        let Some(agent) = StateStore::new()?.get_agent(&key)? else {
            return Ok(None);
        };
        let Some(status) = agent.status else {
            return Ok(None);
        };
        let status_ts = agent.status_ts.unwrap_or(agent.updated_ts);
        let pane_key = format!("{}:{}:{}", key.backend, key.instance, key.pane_id);
        let orchestrator_id = self.mux.pane_orchestrator_id(pane_id);
        let codemaxxing = codemaxxing::enabled_for_pane(self.mux.as_ref(), pane_id, &agent.workdir);
        Ok(Some(TurnContext {
            pane_key,
            pane_id: pane_id.to_string(),
            worktree: agent.workdir,
            status,
            status_ts,
            orchestrator_id,
            codemaxxing,
        }))
    }

    fn run_command(
        &self,
        command: &str,
        timeout: Duration,
        invocation: &TurnInvocation,
    ) -> Result<()> {
        let log = open_log(&self.state_dir).ok();
        run_shell_command(command, timeout, invocation, log.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::cell::RefCell;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        args: TurnEndArgs,
    }

    struct FakeEnv {
        turn: Option<TurnContext>,
        calls: RefCell<Vec<(String, Duration, TurnInvocation)>>,
        result: RefCell<Option<Result<()>>>,
    }

    impl FakeEnv {
        fn with_turn(turn: TurnContext) -> Self {
            Self {
                turn: Some(turn),
                calls: RefCell::new(Vec::new()),
                result: RefCell::new(None),
            }
        }

        fn failing(turn: TurnContext, message: &str) -> Self {
            Self {
                turn: Some(turn),
                calls: RefCell::new(Vec::new()),
                result: RefCell::new(Some(Err(anyhow::anyhow!("{message}")))),
            }
        }
    }

    impl Env for FakeEnv {
        fn turn(&self, _pane_id: &str) -> Result<Option<TurnContext>> {
            Ok(self.turn.clone())
        }

        fn run_command(
            &self,
            command: &str,
            timeout: Duration,
            invocation: &TurnInvocation,
        ) -> Result<()> {
            self.calls
                .borrow_mut()
                .push((command.to_string(), timeout, invocation.clone()));
            self.result.borrow_mut().take().unwrap_or(Ok(()))
        }
    }

    fn worker_turn(status: AgentStatus, status_ts: u64) -> TurnContext {
        TurnContext {
            pane_key: "tmux:default:%7".to_string(),
            pane_id: "%7".to_string(),
            worktree: PathBuf::from("/tmp/fake-wt"),
            status,
            status_ts,
            orchestrator_id: None,
            codemaxxing: true,
        }
    }

    fn active_config(command: &str) -> OnTurnEndConfig {
        OnTurnEndConfig {
            command: Some(command.to_string()),
            timeout_secs: Some(30),
            ..Default::default()
        }
    }

    #[test]
    fn parses_run_and_status_subcommands() {
        let run = Wrapper::try_parse_from(["turn-end", "run", "--pane", "%9"])
            .unwrap()
            .args;
        assert_eq!(
            run.action,
            TurnEndAction::Run {
                pane: "%9".to_string()
            }
        );

        let status = Wrapper::try_parse_from(["turn-end", "status", "--json"])
            .unwrap()
            .args;
        assert_eq!(status.action, TurnEndAction::Status { json: true });
    }

    #[test]
    fn status_report_reflects_command_and_enabled_flag() {
        let empty = status_report(&OnTurnEndConfig::default());
        assert_eq!(
            serde_json::to_value(empty).unwrap(),
            serde_json::json!({ "command": null, "enabled": false, "orchestrators": false })
        );

        let active = status_report(&active_config(" echo hi "));
        assert_eq!(
            serde_json::to_value(active).unwrap(),
            serde_json::json!({ "command": "echo hi", "enabled": true, "orchestrators": false })
        );

        let disabled = status_report(&OnTurnEndConfig {
            command: Some("echo hi".to_string()),
            enabled: Some(false),
            orchestrators: Some(true),
            ..Default::default()
        });
        assert_eq!(
            serde_json::to_value(disabled).unwrap(),
            serde_json::json!({ "command": "echo hi", "enabled": false, "orchestrators": true })
        );
    }

    #[test]
    fn claims_same_turn_once_and_allows_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let claims = ClaimStore::at(dir.path());
        let env = FakeEnv::with_turn(worker_turn(AgentStatus::Done, 100));
        let config = active_config("finish --hook");

        assert_eq!(execute(&env, &claims, &config, "%7").unwrap(), Outcome::Ran);
        assert_eq!(
            execute(&env, &claims, &config, "%7").unwrap(),
            Outcome::AlreadyClaimed
        );
        assert_eq!(env.calls.borrow().len(), 1);

        let next = FakeEnv::with_turn(worker_turn(AgentStatus::Waiting, 101));
        assert_eq!(
            execute(&next, &claims, &config, "%7").unwrap(),
            Outcome::Ran
        );
        let calls = next.calls.borrow();
        assert_eq!(calls[0].0, "finish --hook");
        assert_eq!(calls[0].1, Duration::from_secs(30));
        assert_eq!(calls[0].2.status, AgentStatus::Waiting);
        assert_eq!(calls[0].2.turn, "tmux:default:%7:101");
    }

    #[test]
    fn skips_orchestrator_disabled_codemaxxing_and_working_turns() {
        let dir = tempfile::tempdir().unwrap();
        let claims = ClaimStore::at(dir.path());
        let config = active_config("finish --hook");

        let mut orch = worker_turn(AgentStatus::Done, 200);
        orch.orchestrator_id = Some("@3".to_string());
        let env_orch = FakeEnv::with_turn(orch);
        assert_eq!(
            execute(&env_orch, &claims, &config, "%7").unwrap(),
            Outcome::Skipped("orchestrator pane")
        );

        let mut off = worker_turn(AgentStatus::Done, 201);
        off.codemaxxing = false;
        let env_off = FakeEnv::with_turn(off);
        assert_eq!(
            execute(&env_off, &claims, &config, "%7").unwrap(),
            Outcome::Skipped("codemaxxing is off")
        );

        let working = FakeEnv::with_turn(worker_turn(AgentStatus::Working, 202));
        assert_eq!(
            execute(&working, &claims, &config, "%7").unwrap(),
            Outcome::Skipped("status is not a turn end")
        );

        let disabled = OnTurnEndConfig {
            command: Some("finish --hook".to_string()),
            enabled: Some(false),
            ..Default::default()
        };
        let active = FakeEnv::with_turn(worker_turn(AgentStatus::Done, 203));
        assert_eq!(
            execute(&active, &claims, &disabled, "%7").unwrap(),
            Outcome::Skipped("on_turn_end is disabled or empty")
        );

        assert!(env_orch.calls.borrow().is_empty());
        assert!(env_off.calls.borrow().is_empty());
        assert!(working.calls.borrow().is_empty());
        assert!(active.calls.borrow().is_empty());
    }

    #[test]
    fn an_enabled_orchestrator_turn_runs_once_without_codemaxxing() {
        let dir = tempfile::tempdir().unwrap();
        let claims = ClaimStore::at(dir.path());
        let mut config = active_config("finish --hook");
        config.orchestrators = Some(true);
        let mut turn = worker_turn(AgentStatus::Done, 250);
        turn.orchestrator_id = Some("@3".to_string());
        turn.codemaxxing = false;
        let env = FakeEnv::with_turn(turn);

        let runs = [(); 2].map(|()| execute(&env, &claims, &config, "%7").unwrap());

        assert_eq!(runs, [Outcome::Ran, Outcome::AlreadyClaimed]);
        let calls = env.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].2.orchestrator_id.as_deref(), Some("@3"));
    }

    #[test]
    fn enabling_orchestrators_changes_nothing_for_workers() {
        let dir = tempfile::tempdir().unwrap();
        let claims = ClaimStore::at(dir.path());
        let mut config = active_config("finish --hook");
        config.orchestrators = Some(true);
        let mut attended = worker_turn(AgentStatus::Done, 260);
        attended.codemaxxing = false;

        let skipped = execute(&FakeEnv::with_turn(attended), &claims, &config, "%7").unwrap();
        assert_eq!(skipped, Outcome::Skipped("codemaxxing is off"));

        let worker = FakeEnv::with_turn(worker_turn(AgentStatus::Done, 261));
        assert_eq!(
            execute(&worker, &claims, &config, "%7").unwrap(),
            Outcome::Ran
        );
        assert_eq!(worker.calls.borrow()[0].2.orchestrator_id, None);
    }

    #[test]
    fn only_an_orchestrators_command_gets_its_id() {
        let variable = |orchestrator_id: Option<&str>| {
            let invocation = TurnInvocation {
                pane_id: "%42".to_string(),
                worktree: PathBuf::from("/tmp/wt-42"),
                status: AgentStatus::Done,
                turn: "tmux:default:%42:555".to_string(),
                orchestrator_id: orchestrator_id.map(str::to_string),
            };
            let command = build_shell_command("true", &invocation, None);
            command
                .get_envs()
                .find(|(key, _)| *key == "WORKMUX_ORCHESTRATOR")
                .map(|(_, value)| value.map(|id| id.to_string_lossy().into_owned()))
        };

        assert_eq!(variable(Some("@3")), Some(Some("@3".to_string())));
        assert_eq!(variable(None), Some(None));
    }

    #[test]
    fn runs_for_check_status_and_reports_command_failure() {
        let dir = tempfile::tempdir().unwrap();
        let claims = ClaimStore::at(dir.path());
        let env = FakeEnv::failing(worker_turn(AgentStatus::Check, 300), "exit status: 1");
        let outcome = execute(&env, &claims, &active_config("finish --hook"), "%7").unwrap();
        assert_eq!(outcome, Outcome::Failed("exit status: 1".to_string()));
        assert_eq!(env.calls.borrow()[0].2.status, AgentStatus::Check);
    }

    #[test]
    fn shell_command_sets_env_cwd_and_clears_tmpdir() {
        let dir = tempfile::tempdir().unwrap();
        let out_path = dir.path().join("out.txt");
        let invocation = TurnInvocation {
            pane_id: "%42".to_string(),
            worktree: PathBuf::from("/tmp/wt-42"),
            status: AgentStatus::Done,
            turn: "tmux:default:%42:555".to_string(),
            orchestrator_id: None,
        };
        let built = build_shell_command("true", &invocation, None);
        assert_eq!(built.get_current_dir(), Some(Path::new("/")));
        assert!(
            built.get_envs().any(|(k, v)| k == "TMPDIR" && v.is_none()),
            "expected TMPDIR to be explicitly removed"
        );
        let cmd = format!(
            "printf '%s|%s|%s|%s|%s|%s' \"$WORKMUX_PANE_ID\" \"$WORKMUX_WORKTREE\" \"$WORKMUX_STATUS\" \"$WORKMUX_TURN\" \"$(pwd)\" \"${{TMPDIR-UNSET}}\" > '{}'",
            out_path.display()
        );
        run_shell_command(&cmd, Duration::from_secs(5), &invocation, None).unwrap();
        let recorded = fs::read_to_string(&out_path).unwrap();
        assert_eq!(recorded, "%42|/tmp/wt-42|done|tmux:default:%42:555|/|UNSET");
    }

    #[test]
    fn shell_command_fails_on_missing_command_and_timeout() {
        let invocation = TurnInvocation {
            pane_id: "%42".to_string(),
            worktree: PathBuf::from("/tmp/wt-42"),
            status: AgentStatus::Done,
            turn: "tmux:default:%42:556".to_string(),
            orchestrator_id: None,
        };
        let missing = run_shell_command(
            "workmux_nonexistent_turn_end_cmd_xyz",
            Duration::from_secs(5),
            &invocation,
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(missing.contains("127"), "unexpected error: {missing}");

        let timed_out =
            run_shell_command("sleep 10", Duration::from_millis(100), &invocation, None)
                .unwrap_err()
                .to_string();
        assert!(
            timed_out.contains("timed out"),
            "unexpected error: {timed_out}"
        );
    }
}
