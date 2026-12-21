use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, Subcommand};

use crate::command::foreman_policy::{self, Host, Launched, MuxHost, OrchestratorSpec, Policy};
use crate::command::foreman_store::{Action, PolicyPause, Record, Store};
use crate::command::orchestrator;
use crate::config::{Config, FailoverConfig};
use crate::failover::{
    self, Env, Handoff, HandoffContext, LedgerStore, Outcome, RouteAnswer, RouteRequest, Started,
    Subject,
};
use crate::multiplexer::{AgentStatus, Multiplexer, create_backend, detect_backend};
use crate::state::{AgentState, StateStore};
use crate::web::conversation;

#[derive(Args, Debug)]
pub struct FailoverArgs {
    #[command(subcommand)]
    pub action: FailoverAction,
}

#[derive(Subcommand, Debug)]
pub enum FailoverAction {
    /// Fail a pane over to another harness after its usage limit (run by the status hook)
    Run {
        /// Pane that ended its turn on a usage limit
        #[arg(long)]
        pane: String,
        /// The usage-limit message the turn ended on
        #[arg(long)]
        reason: String,
    },
}

pub fn run(args: FailoverArgs) -> Result<()> {
    match args.action {
        FailoverAction::Run { pane, reason } => {
            let config = Config::load(None)?;
            let state_dir = crate::xdg::state_dir()?;
            let env = RealEnv {
                mux: create_backend(detect_backend()),
                config: config.clone(),
                state_dir: state_dir.clone(),
            };
            let outcome = failover::run(
                &env,
                &LedgerStore::at(&state_dir),
                &config.failover,
                &pane,
                &reason,
            )?;
            println!(
                "{} {pane}: {}",
                failover::now().unwrap_or_default(),
                failover::describe(&outcome)
            );
            if let Outcome::Failed(why) = outcome {
                bail!(why);
            }
            Ok(())
        }
    }
}

pub fn spawn(config: &FailoverConfig, pane_id: &str, reason: &str) {
    let reason: String = reason.chars().take(config.reason_chars()).collect();
    #[cfg(test)]
    {
        SPAWNED.with(|spawned| spawned.borrow_mut().push((pane_id.to_string(), reason)));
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
                tracing::warn!(pane_id, %error, "failover log unavailable; the run's output is dropped");
                (Stdio::null(), Stdio::null())
            }
        };
        let spawned = Command::new(exe)
            .args(["failover", "run", "--pane", pane_id, "--reason", &reason])
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .spawn();
        if let Err(error) = spawned {
            tracing::warn!(pane_id, %error, "failed to start the failover");
        }
    }
}

fn free_branch(repo: &Path, proposed: &str) -> Result<String> {
    for n in 1..100 {
        let name = if n == 1 {
            proposed.to_string()
        } else {
            format!("{proposed}-{n}")
        };
        if !branch_exists(repo, &name)? {
            return Ok(name);
        }
    }
    bail!("no free branch name for {proposed}")
}

fn branch_exists(repo: &Path, name: &str) -> Result<bool> {
    let status = crate::git::unattended_git(Some(repo))?
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/heads/{name}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("Failed to run git rev-parse")?;
    Ok(status.success())
}

pub fn open_log(state_dir: &Path) -> Result<fs::File> {
    let dir = state_dir.join("failover");
    fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    let path = dir.join("failover.log");
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("Failed to open {}", path.display()))
}

#[cfg(test)]
thread_local! {
    pub static SPAWNED: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub struct RealEnv {
    pub mux: Arc<dyn Multiplexer>,
    pub config: Config,
    pub state_dir: PathBuf,
}

struct Owner {
    store: Store,
    repo: PathBuf,
}

impl RealEnv {
    fn owner_of(&self, pane_id: &str) -> Result<Option<(Owner, String)>> {
        for store in Store::all(&self.state_dir)? {
            let Some(record) = store.load()? else {
                continue;
            };
            if let Some(flight) = record.in_flight.iter().find(|f| f.pane_id == pane_id) {
                return Ok(Some((
                    Owner {
                        repo: record.repo.clone(),
                        store,
                    },
                    flight.item.clone(),
                )));
            }
        }
        Ok(None)
    }

    fn agent(&self, pane_id: &str) -> Result<Option<AgentState>> {
        Ok(StateStore::new()?
            .list_all_agents()?
            .into_iter()
            .find(|agent| agent.pane_key.pane_id == pane_id))
    }

    fn pane_tail(&self, pane_id: &str) -> Option<String> {
        self.mux
            .capture_pane(pane_id, self.config.failover.pane_tail_lines())
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty())
    }

    fn start_worker(&self, handoff: &Handoff) -> Result<Started> {
        let subject = handoff.subject;
        let old_branch = subject
            .branch
            .as_deref()
            .context("the old worker has no branch")?;
        let proposed = handoff
            .branch
            .as_deref()
            .context("no branch for the new worker")?;
        let branch = &free_branch(&subject.path, proposed)?;
        let exe = std::env::current_exe().context("Failed to locate the workmux binary")?;
        let added = Command::new(exe)
            .args([
                "add",
                branch,
                "--base",
                old_branch,
                "--background",
                "--no-pane-cmds",
            ])
            .current_dir(&subject.path)
            .stdin(Stdio::null())
            .output()
            .context("Failed to run workmux add")?;
        if !added.status.success() {
            bail!(
                "workmux add failed: {}",
                String::from_utf8_lossy(&added.stderr).trim()
            );
        }
        let path = crate::git::get_worktree_path_in(branch, Some(&subject.path))?;
        carry_changes(&subject.path, &path)?;
        let (pane_id, window) = self.find_pane(&path)?;
        let prompt_file = write_prompt(&self.state_dir, &window, &handoff.prompt)?;
        let command = self.agent_command(handoff, &prompt_file)?;
        if subject.codemaxxing {
            self.mux.set_pane_codemaxxing(&pane_id, true)?;
        }
        self.mux.send_keys(&pane_id, &command)?;
        Ok(Started {
            pane_id,
            handle: window,
            branch: Some(branch.to_string()),
        })
    }

    fn find_pane(&self, path: &Path) -> Result<(String, String)> {
        let panes = self.mux.get_all_live_pane_info()?;
        panes
            .into_iter()
            .find(|(_, pane)| pane.working_dir == path)
            .and_then(|(id, pane)| Some((id, pane.window?)))
            .ok_or_else(|| anyhow!("no pane opened in {}", path.display()))
    }

    fn agent_command(&self, handoff: &Handoff, prompt_file: &Path) -> Result<String> {
        let candidate = handoff.candidate;
        let (selection, harness) = orchestrator::resolve_selection(
            &self.config.orchestrator,
            Some(&candidate.harness),
            Some(&candidate.model),
            candidate.effort.as_deref(),
        )?;
        let command = orchestrator::build_command(
            &harness,
            &selection.harness,
            &selection.model,
            selection.effort.as_deref(),
            handoff.subject.codemaxxing,
            false,
        )?;
        let command = orchestrator::with_prompt(command, &harness.command, prompt_file)?;
        if handoff.subject.codemaxxing {
            let shell = self
                .mux
                .get_default_shell()
                .unwrap_or_else(|_| "/bin/sh".to_string());
            crate::codemaxxing_env::wrap_command_keeping(&command, &self.config, &shell, &[])
        } else {
            Ok(command)
        }
    }

    fn start_orchestrator(&self, handoff: &Handoff) -> Result<Started> {
        let subject = handoff.subject;
        let (owner, item) = self
            .owner_of(&subject.pane_id)?
            .context("the orchestrator is not in a foreman's flight")?;
        let _lock = owner.store.lock_record()?;
        let mut record = owner.store.load()?.context("the foreman record is gone")?;
        let position = record
            .in_flight
            .iter()
            .position(|flight| flight.pane_id == subject.pane_id)
            .context("the orchestrator left the foreman's flight")?;
        let prompt_file = write_prompt(&self.state_dir, &subject.handle, &handoff.prompt)?;
        let spec = OrchestratorSpec {
            harness: Some(handoff.candidate.harness.clone()),
            model: Some(handoff.candidate.model.clone()),
            effort: handoff.candidate.effort.clone(),
        };
        let launched = MuxHost {
            repo: owner.repo.clone(),
        }
        .dispatch(
            record.cycle,
            &owner.repo,
            &record.loop_id,
            &prompt_file,
            record.in_flight[position].orchestrator_id.as_deref(),
            &spec,
        )?;
        move_in_flight(
            &owner.store,
            &mut record,
            position,
            &launched,
            prompt_file,
            item,
        )?;
        Ok(Started {
            pane_id: launched.pane_id,
            handle: launched.window,
            branch: None,
        })
    }
}

fn move_in_flight(
    store: &Store,
    record: &mut Record,
    position: usize,
    launched: &Launched,
    prompt_file: PathBuf,
    item: String,
) -> Result<()> {
    let flight = &mut record.in_flight[position];
    let reason = format!(
        "{} {} -> {} {} (usage limit)",
        flight.harness.as_deref().unwrap_or("?"),
        flight.model.as_deref().unwrap_or("?"),
        launched.harness.as_deref().unwrap_or("?"),
        launched.model.as_deref().unwrap_or("?"),
    );
    flight.window = launched.window.clone();
    flight.pane_id = launched.pane_id.clone();
    flight.prompt_file = Some(prompt_file);
    flight.orchestrator_id = launched
        .orchestrator_id
        .clone()
        .or_else(|| flight.orchestrator_id.take());
    flight.harness = launched.harness.clone();
    flight.model = launched.model.clone();
    flight.effort = launched.effort.clone();
    flight.death_counted = false;
    flight.started_at = crate::command::foreman_store::now()?;
    flight.restored_at = None;
    flight.launched_cycle = record.cycle;
    foreman_policy::log(store, record, Action::Failover, Some(item), &reason)
}

fn hold_until(
    store: &Store,
    record: &mut Record,
    item: String,
    until: &str,
    reason: &str,
) -> Result<()> {
    record.paused_until = Some(PolicyPause {
        until: until.to_string(),
        reason: reason.to_string(),
    });
    foreman_policy::log(
        store,
        record,
        Action::PauseUntil,
        Some(item),
        &format!("until {until}: {reason}"),
    )
}

fn write_prompt(state_dir: &Path, name: &str, prompt: &str) -> Result<PathBuf> {
    let dir = state_dir.join("failover").join("prompts");
    fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.join(format!("{safe}-{}.md", failover::now()?.replace(':', "")));
    fs::write(&path, prompt).with_context(|| format!("Failed to write {}", path.display()))?;
    Ok(path)
}

pub fn carry_changes(from: &Path, to: &Path) -> Result<()> {
    let diff = crate::git::unattended_git(Some(from))?
        .args(["diff", "HEAD", "--binary", "--no-ext-diff", "--no-textconv"])
        .output()
        .context("Failed to run git diff")?;
    if !diff.status.success() {
        bail!(
            "git diff failed: {}",
            String::from_utf8_lossy(&diff.stderr).trim()
        );
    }
    if !diff.stdout.is_empty() {
        let mut apply = crate::git::unattended_git(Some(to))?
            .args(["apply", "--binary", "--whitespace=nowarn", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("Failed to run git apply")?;
        apply
            .stdin
            .take()
            .context("git apply has no stdin")?
            .write_all(&diff.stdout)?;
        let applied = apply.wait_with_output()?;
        if !applied.status.success() {
            bail!(
                "git apply failed: {}",
                String::from_utf8_lossy(&applied.stderr).trim()
            );
        }
    }
    let listed = crate::git::unattended_git(Some(from))?
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .output()
        .context("Failed to run git ls-files")?;
    for name in listed
        .stdout
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
    {
        let relative = Path::new(std::str::from_utf8(name)?);
        let target = to.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(from.join(relative), &target)
            .with_context(|| format!("Failed to copy {}", relative.display()))?;
    }
    Ok(())
}

impl Env for RealEnv {
    fn subject(&self, pane_id: &str) -> Result<Option<Subject>> {
        let Some(agent) = self.agent(pane_id)? else {
            return Ok(None);
        };
        if agent.status != Some(AgentStatus::Check) {
            return Ok(None);
        }
        let orchestrator = agent.orchestrator.clone();
        let item = match &orchestrator {
            Some(_) => match self.owner_of(pane_id)? {
                Some((_, item)) => Some(item),
                None => return Ok(None),
            },
            None => None,
        };
        let branch = crate::git::get_current_branch_in(&agent.workdir).ok();
        let handle = agent
            .window_name
            .clone()
            .unwrap_or_else(|| pane_id.to_string());
        Ok(Some(Subject {
            pane_id: pane_id.to_string(),
            handle,
            path: agent.workdir.clone(),
            branch,
            harness: orchestrator
                .as_ref()
                .map(|meta| meta.harness.clone())
                .or_else(|| agent.agent_kind.clone()),
            model: orchestrator.as_ref().map(|meta| meta.model.clone()),
            codemaxxing: agent.codemaxxing || self.mux.pane_codemaxxing(pane_id),
            orchestrator: orchestrator.is_some(),
            item,
            boot: self.mux.server_boot_id().ok().flatten(),
        }))
    }

    fn route(&self, request: &RouteRequest) -> Result<RouteAnswer> {
        let config = &self.config.failover;
        let command = failover::require_route_command(config)?;
        let policy = Policy::with(command.to_string(), config.route_timeout());
        let cwd = std::env::current_dir().unwrap_or_else(|_| self.state_dir.clone());
        let input = serde_json::to_vec(request)?;
        let (stdout, mut stderr) = policy
            .run(&cwd, &input, config.route_poll(), || false)?
            .context("the route command was cancelled")?;
        failover::parse_route_answer(&stdout).map_err(|error| {
            anyhow!(
                "{error:#}{}",
                foreman_policy::tail(&mut stderr).unwrap_or_default()
            )
        })
    }

    fn context(&self, subject: &Subject) -> HandoffContext {
        let mut context = HandoffContext::default();
        if subject.orchestrator {
            if let Ok(Some((owner, _))) = self.owner_of(&subject.pane_id)
                && let Ok(Some(record)) = owner.store.load()
            {
                context.task = record
                    .in_flight
                    .iter()
                    .find(|flight| flight.pane_id == subject.pane_id)
                    .and_then(|flight| flight.prompt_file.as_ref())
                    .and_then(|file| fs::read_to_string(file).ok());
            }
        } else if let Ok(Some(agent)) = self.agent(&subject.pane_id) {
            context.task = agent.prompt.clone();
        }
        let forker = crate::multiplexer::conversation::ClaudeForker::new();
        let transcript = conversation::transcript_path(&forker, &subject.path);
        if transcript.is_some() {
            let response = conversation::messages(&forker, &subject.path, "0");
            let texts: Vec<(String, String)> = response
                .messages
                .iter()
                .filter(|m| m.kind == conversation::Kind::Text)
                .map(|m| {
                    let role = match m.role {
                        conversation::Role::User => "user",
                        conversation::Role::Assistant => "assistant",
                    };
                    (role.to_string(), m.text.clone())
                })
                .collect();
            if context.task.is_none() {
                context.task = texts
                    .iter()
                    .find(|(role, _)| role == "user")
                    .map(|(_, text)| text.clone());
            }
            context.last_report = texts
                .iter()
                .rev()
                .find(|(role, _)| role == "assistant")
                .map(|(_, text)| text.clone());
            context.transcript_tail = failover::bounded_tail(
                &texts,
                self.config.failover.transcript_messages(),
                self.config.failover.transcript_chars(),
            );
        }
        context.transcript_path = transcript;
        if context.last_report.is_none() {
            context.last_report = self.pane_tail(&subject.pane_id);
        }
        context
    }

    fn start(&self, handoff: &Handoff) -> Result<Started> {
        if handoff.subject.orchestrator {
            self.start_orchestrator(handoff)
        } else {
            self.start_worker(handoff)
        }
    }

    fn pause_foreman(&self, subject: &Subject, until: &str, reason: &str) -> Result<()> {
        let Some((owner, item)) = self.owner_of(&subject.pane_id)? else {
            return Ok(());
        };
        let _lock = owner.store.lock_record()?;
        let Some(mut record) = owner.store.load()? else {
            return Ok(());
        };
        hold_until(&owner.store, &mut record, item, until, reason)
    }

    fn notify(&self, title: &str, message: &str) {
        crate::notifications::foreman::notify_watchdog(
            self.config.notifications.ntfy.as_ref(),
            title,
            message,
        );
    }
}

#[cfg(test)]
#[path = "failover_tests.rs"]
mod tests;
