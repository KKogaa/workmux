use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, PrimitiveDateTime};
use wait_timeout::ChildExt;

use crate::command::foreman_breaker::{self, same_item};
use crate::command::foreman_store::{
    Action, InFlight, PolicyPause, Record, SCHEMA_VERSION, State, Store, now,
};
use crate::command::foreman_tend::Tend;
use crate::command::foreman_window::RunWindow;
use crate::command::{capture, orchestrator, orchestrator_lifecycle};
use crate::config::{BreakerConfig, Config, ForemanConfig, ThrashConfig};
use crate::costs;
use crate::multiplexer::{AgentStatus, LivePaneInfo, Multiplexer, create_backend, detect_backend};
use crate::state::StateStore;

const STDERR_LINES: usize = 5;
const STDERR_BYTES: u64 = 2000;
const MAX_POLICY_ERRORS: u32 = 3;
const THRASH_CAPTURE_LINES: u16 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OrchestratorState {
    Running,
    Done,
    Gone,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrchestratorSpec {
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub struct Launched {
    pub window: String,
    pub pane_id: String,
    pub orchestrator_id: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Running {
    pub window: String,
    pub pane_id: String,
    pub loop_id: Option<String>,
    pub state: OrchestratorState,
}

#[derive(Debug, Clone)]
pub struct Idle {
    pub window: String,
    pub pane_id: String,
    pub loop_id: Option<String>,
}

pub trait Host {
    fn state(&self, orchestrator: &InFlight) -> Result<OrchestratorState>;
    fn release(&self, orchestrator: &InFlight);
    fn server_started_at(&self) -> Result<i64>;
    fn running(&self) -> Result<Vec<Running>>;
    fn max_orchestrators(&self) -> Result<usize>;
    fn idle(&self, secs: u64) -> Result<Vec<Idle>>;
    fn prune_after(&self) -> Option<u64>;
    fn relink(&self, pane_id: &str, orchestrator_id: &str) -> Result<()>;
    fn claim(&self, loop_id: &str, item: &str) -> Result<crate::issue_owner::Claim>;
    fn dispatch(
        &self,
        cycle: u64,
        repo: &Path,
        loop_id: &str,
        prompt_file: &Path,
        orchestrator_id: Option<&str>,
        spec: &OrchestratorSpec,
    ) -> Result<Launched>;
    fn close(&self, orchestrator: &InFlight, loop_id: &str) -> Result<()>;
    fn capture(&self, orchestrator: &InFlight) -> Result<Option<String>>;
}

pub struct MuxHost {
    pub repo: PathBuf,
}

impl Host for MuxHost {
    fn release(&self, orchestrator: &InFlight) {
        costs::record_loop_orchestrator_end_best_effort(&self.repo, &orchestrator.window);
    }

    fn state(&self, orchestrator: &InFlight) -> Result<OrchestratorState> {
        let mux = create_backend(detect_backend());
        let panes = mux.get_all_live_pane_info()?;
        if !pane_runs(orchestrator, &panes) {
            costs::record_loop_orchestrator_end_best_effort(&self.repo, &orchestrator.window);
            return Ok(OrchestratorState::Gone);
        }
        let done = done_panes(mux.as_ref())?.contains(&orchestrator.pane_id);
        if done {
            costs::record_loop_orchestrator_end_best_effort(&self.repo, &orchestrator.window);
        }
        Ok(live_state(done))
    }

    fn server_started_at(&self) -> Result<i64> {
        let mux = create_backend(detect_backend());
        let boot_id = mux
            .server_boot_id()?
            .context("the multiplexer reports no server start time")?;
        boot_start_time(&boot_id)
    }

    fn running(&self) -> Result<Vec<Running>> {
        let config = Config::load_with_location_from(&self.repo, None)?.0;
        let mux = create_backend(detect_backend());
        let base = config.orchestrator.window_name();
        let live = orchestrator::find_running_orchestrators(mux.as_ref(), base, None)?;
        let done = done_panes(mux.as_ref())?;
        Ok(live
            .into_iter()
            .map(|live| Running {
                loop_id: mux.pane_foreman_loop(&live.pane_id),
                state: live_state(done.contains(&live.pane_id)),
                window: live.window_name,
                pane_id: live.pane_id,
            })
            .collect())
    }

    fn idle(&self, secs: u64) -> Result<Vec<Idle>> {
        let config = Config::load_with_location_from(&self.repo, None)?.0;
        let mux = create_backend(detect_backend());
        let worker_links = mux.orchestrator_window_ids();
        if worker_links.is_empty() {
            return Ok(Vec::new());
        }
        let agents = StateStore::new()?.load_reconciled_agents(mux.as_ref())?;
        let now = OffsetDateTime::now_utc().unix_timestamp().try_into()?;
        let active_pane = mux.active_pane_id();
        Ok(orchestrator_lifecycle::prune_candidates(
            &agents,
            &worker_links,
            config.orchestrator.window_name(),
            now,
            secs,
            active_pane.as_deref(),
        )
        .into_iter()
        .map(|agent| Idle {
            window: agent.window_name.clone(),
            pane_id: agent.pane_id.clone(),
            loop_id: mux.pane_foreman_loop(&agent.pane_id),
        })
        .collect())
    }

    fn relink(&self, pane_id: &str, orchestrator_id: &str) -> Result<()> {
        create_backend(detect_backend()).set_window_orchestrator_id(pane_id, orchestrator_id)
    }

    fn claim(&self, loop_id: &str, item: &str) -> Result<crate::issue_owner::Claim> {
        let state_dir = crate::xdg::state_dir()?;
        let store = crate::bot_store::BotStore::new(&state_dir);
        let mux = create_backend(detect_backend());
        crate::issue_owner::claim_for_foreman(mux.as_ref(), &store, loop_id, item)
    }

    fn prune_after(&self) -> Option<u64> {
        Config::load_with_location_from(&self.repo, None)
            .map(|(config, _)| config)
            .inspect_err(|error| tracing::warn!(%error, "failed to load the prune age"))
            .ok()?
            .orchestrator
            .prune_after()
    }

    fn close(&self, orchestrator: &InFlight, loop_id: &str) -> Result<()> {
        let mux = create_backend(detect_backend());
        let panes = mux.get_all_live_pane_info()?;
        let pane_id = &orchestrator.pane_id;
        let same_window = panes
            .get(pane_id)
            .is_some_and(|pane| pane.window.as_deref() == Some(orchestrator.window.as_str()));
        if same_window && mux.pane_foreman_loop(pane_id).as_deref() == Some(loop_id) {
            orchestrator_lifecycle::kill(mux.as_ref(), &StateStore::new()?, pane_id)?;
        }
        Ok(())
    }

    fn capture(&self, orchestrator: &InFlight) -> Result<Option<String>> {
        let mux = create_backend(detect_backend());
        let target = capture_target(orchestrator);
        capture::capture_output(mux.as_ref(), target, THRASH_CAPTURE_LINES).map(Some)
    }

    fn max_orchestrators(&self) -> Result<usize> {
        Ok(Config::load_with_location_from(&self.repo, None)?
            .0
            .foreman
            .max_orchestrators())
    }

    fn dispatch(
        &self,
        cycle: u64,
        repo: &Path,
        loop_id: &str,
        prompt_file: &Path,
        orchestrator_id: Option<&str>,
        spec: &OrchestratorSpec,
    ) -> Result<Launched> {
        let config = Config::load_with_location_from(&self.repo, None)?.0;
        let mux = create_backend(detect_backend());
        let (mut selection, _) = match spec.harness.as_deref() {
            Some(harness) => orchestrator::resolve_selection(
                &config.orchestrator,
                Some(workmux_harness_name(harness)),
                spec.model.as_deref(),
                spec.effort.as_deref(),
            )?,
            None => orchestrator::resolve_selection(&config.orchestrator, None, None, None)?,
        };
        if spec.harness.is_some() && spec.effort.is_none() {
            selection.effort = None;
        }
        selection.codemaxxing = true;
        let wanted = format!("{}-foreman-{cycle}", config.orchestrator.window_name());
        let taken: Vec<_> = mux
            .get_all_live_pane_info()?
            .into_iter()
            .filter_map(|(pane_id, pane)| {
                let window_name = pane
                    .window
                    .filter(|w| orchestrator::is_orchestrator_window(w, &wanted))?;
                Some(orchestrator::RunningOrchestrator {
                    pane_id,
                    window_name,
                    dir: pane.working_dir,
                })
            })
            .collect();
        let window = orchestrator::next_window_name(&taken, &wanted);
        let run_id = costs::new_run_id();
        let orchestrator::OrchestratorLaunchOutcome::Started {
            pane_id,
            window_name,
            ..
        } = orchestrator::start_orchestrator_with_prompt(
            mux.as_ref(),
            &config,
            &selection,
            &window,
            repo,
            mux.current_session().as_deref(),
            false,
            false,
            Some(prompt_file),
            Some(&run_id),
        )?;
        costs::record_run_start_best_effort(costs::RunStartInput::loop_orchestrator(
            costs::RunMetaOverrides {
                agent: Some(orchestrator::ORCHESTRATOR_LABEL.to_string()),
                harness: Some(selection.harness.clone()),
                model: Some(selection.model.clone()),
                effort: selection.effort.clone(),
                run_id: Some(run_id),
                parent_run_id: Some(loop_id.to_string()),
            },
            repo,
            &window_name,
        ));
        if let Err(error) = orchestrator::tag_foreman_loop(mux.as_ref(), &pane_id, loop_id) {
            tracing::warn!(pane_id, %error, "failed to tag the foreman orchestrator");
        }
        if let Some(id) = orchestrator_id
            && let Err(error) = mux.set_window_orchestrator_id(&pane_id, id)
        {
            tracing::warn!(pane_id, %error, "failed to relink the workers");
        }
        Ok(Launched {
            window: window_name,
            orchestrator_id: mux.pane_orchestrator_id(&pane_id),
            pane_id,
            harness: Some(selection.harness),
            model: Some(selection.model),
            effort: selection.effort,
        })
    }
}

fn workmux_harness_name(name: &str) -> &str {
    match name {
        "claude-code" => "claude",
        other => other,
    }
}

pub(super) fn format_launch_tag(
    harness: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
) -> Option<String> {
    let harness = harness.filter(|s| !s.is_empty())?;
    let mut tag = harness.to_string();
    if let Some(model) = model.filter(|s| !s.is_empty()) {
        tag.push(' ');
        tag.push_str(model);
    }
    if let Some(effort) = effort.filter(|s| !s.is_empty()) {
        tag.push('/');
        tag.push_str(effort);
    }
    Some(tag)
}

fn done_panes(mux: &dyn Multiplexer) -> Result<HashSet<String>> {
    Ok(StateStore::new()?
        .load_reconciled_agents(mux)?
        .into_iter()
        .filter(|agent| agent.status == Some(AgentStatus::Done))
        .map(|agent| agent.pane_id)
        .collect())
}

fn boot_start_time(boot_id: &str) -> Result<i64> {
    let start = boot_id.split_once(':').map_or(boot_id, |(start, _)| start);
    start
        .parse()
        .with_context(|| format!("Unknown server start time {boot_id:?}"))
}

pub(crate) fn pane_runs(flight: &InFlight, panes: &HashMap<String, LivePaneInfo>) -> bool {
    panes.get(&flight.pane_id).is_some_and(|pane| {
        pane.window.as_deref() == Some(flight.window.as_str())
            && !orchestrator::is_shell_command(pane.current_command.as_deref())
    })
}

fn live_state(done: bool) -> OrchestratorState {
    if done {
        OrchestratorState::Done
    } else {
        OrchestratorState::Running
    }
}

#[derive(Serialize)]
struct Input<'a> {
    v: u32,
    loop_id: &'a str,
    objective: &'a str,
    repo: &'a Path,
    cycle: u64,
    orchestrators: Vec<LiveOrchestrator<'a>>,
    in_flight: Vec<&'a str>,
    parked: &'a [String],
    attempts: &'a BTreeMap<String, u32>,
    policy_state: &'a Map<String, Value>,
}

#[derive(Serialize)]
struct LiveOrchestrator<'a> {
    window: &'a str,
    item: &'a str,
    started_at: &'a str,
    state: OrchestratorState,
    #[serde(skip_serializing_if = "Option::is_none")]
    harness: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct Answer {
    v: u32,
    #[serde(flatten)]
    verdict: Verdict,
    reason: String,
    #[serde(default)]
    harness: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    outcomes: Vec<Outcome>,
    #[serde(default)]
    unpark: Vec<String>,
    policy_state: Option<Map<String, Value>>,
}

impl Answer {
    fn orchestrator_spec(&self) -> OrchestratorSpec {
        let non_empty = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        OrchestratorSpec {
            harness: non_empty(&self.harness),
            model: non_empty(&self.model),
            effort: non_empty(&self.effort),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Verdict {
    Dispatch { item: String, prompt: String },
    Idle,
    PauseUntil { until: String },
}

#[derive(Debug, Deserialize)]
struct Outcome {
    item: String,
    result: OutcomeResult,
    #[serde(default)]
    detail: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum OutcomeResult {
    Merged,
    Failed,
    Gated,
}

fn is_item(item: &str) -> bool {
    is_issue(item) || is_workflow(item) || is_alert(item)
}

fn is_workflow(item: &str) -> bool {
    item.strip_prefix("ci:")
        .is_some_and(|name| !name.is_empty() && name.trim() == name && !name.contains(['\n', '\r']))
}

fn is_alert(item: &str) -> bool {
    item.strip_prefix("alert:").is_some_and(|number| {
        !number.is_empty() && !number.starts_with('0') && number.chars().all(|c| c.is_ascii_digit())
    })
}

fn is_issue(item: &str) -> bool {
    item.split_once('#').is_some_and(|(slug, number)| {
        slug.split('/').count() == 2
            && slug.split('/').all(|part| !part.is_empty())
            && !number.is_empty()
            && number.chars().all(|c| c.is_ascii_digit())
            && !item.contains(char::is_whitespace)
    })
}

fn parse_answer(stdout: &[u8]) -> Result<Answer> {
    let answer: Answer = serde_json::from_slice(stdout).context("invalid JSON answer")?;
    ensure!(
        answer.v == SCHEMA_VERSION,
        "unknown contract version {}",
        answer.v
    );
    if let Verdict::Dispatch { item, prompt } = &answer.verdict {
        ensure!(
            is_item(item),
            "item {item:?} is not owner/repo#n, ci:<workflow> or alert:<n>"
        );
        ensure!(!prompt.trim().is_empty(), "dispatch without a prompt");
    }
    if let Verdict::PauseUntil { until } = &answer.verdict {
        OffsetDateTime::parse(until, &Rfc3339)
            .with_context(|| format!("until {until:?} is not an ISO 8601 time"))?;
    }
    Ok(answer)
}

pub struct Policy {
    command: String,
    timeout: Duration,
}

impl Policy {
    pub fn new(config: &ForemanConfig) -> Self {
        Self {
            command: config.policy_command().to_string(),
            timeout: config.policy_timeout(),
        }
    }

    pub fn with(command: String, timeout: Duration) -> Self {
        Self { command, timeout }
    }

    fn ask(
        &self,
        repo: &Path,
        input: &[u8],
        poll: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<Answer>> {
        let Some((answer, mut stderr)) = self.run(repo, input, poll, cancelled)? else {
            return Ok(None);
        };
        parse_answer(&answer)
            .map_err(|error| anyhow!("{error:#}{}", tail(&mut stderr).unwrap_or_default()))
            .map(Some)
    }

    pub fn run(
        &self,
        repo: &Path,
        input: &[u8],
        poll: Duration,
        cancelled: impl Fn() -> bool,
    ) -> Result<Option<(Vec<u8>, File)>> {
        let mut stdin = tempfile::tempfile()?;
        stdin.write_all(input)?;
        stdin.rewind()?;
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        let mut child = Command::new("sh")
            .args(["-c", &self.command])
            .current_dir(repo)
            .process_group(0)
            .stdin(Stdio::from(stdin))
            .stdout(Stdio::from(stdout.try_clone()?))
            .stderr(Stdio::from(stderr.try_clone()?))
            .spawn()
            .with_context(|| format!("could not run '{}'", self.command))?;
        let group = Pid::from_raw(child.id().try_into()?);
        let deadline = Instant::now() + self.timeout;
        let ended = std::iter::repeat_with(|| -> Result<Option<Option<ExitStatus>>> {
            if let Some(status) = child.wait_timeout(poll.min(self.timeout))? {
                return Ok(Some(Some(status)));
            }
            Ok((cancelled() || Instant::now() >= deadline).then_some(None))
        })
        .find_map(Result::transpose)
        .context("the policy wait ended early")??;
        let Some(status) = ended else {
            let _ = killpg(group, Signal::SIGKILL);
            child.wait()?;
            if cancelled() {
                return Ok(None);
            }
            bail!(
                "timed out after {}s{}",
                self.timeout.as_secs(),
                tail(&mut stderr)?
            );
        };
        if !status.success() {
            bail!("{status}{}", tail(&mut stderr)?);
        }
        let mut answer = Vec::new();
        stdout.rewind()?;
        stdout.read_to_end(&mut answer)?;
        Ok(Some((answer, stderr)))
    }
}

pub(crate) fn tail(stderr: &mut File) -> Result<String> {
    let length = stderr.metadata()?.len();
    stderr.seek(std::io::SeekFrom::Start(
        length.saturating_sub(STDERR_BYTES),
    ))?;
    let mut bytes = Vec::new();
    stderr.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.trim().lines().collect();
    let last = &lines[lines.len().saturating_sub(STDERR_LINES)..];
    Ok(if last.is_empty() {
        String::new()
    } else {
        format!(": {}", last.join(" | "))
    })
}

pub struct Cycle<'a> {
    pub policy: Policy,
    pub breaker: BreakerConfig,
    pub thrash: ThrashConfig,
    pub host: &'a dyn Host,
    pub poll: Duration,
    pub window: RunWindow,
    pub clock: &'a dyn Fn() -> PrimitiveDateTime,
    pub idle_after: Duration,
    pub codemaxxing_on: bool,
}

impl Cycle<'_> {
    pub fn run(&self, store: &Store, record: &Record) -> Result<Duration> {
        let interval = Duration::from_secs(record.config.cycle_interval_secs);
        let (input, captures) = match self.input(record) {
            Ok(data) => data,
            Err(error) => {
                let reason = format!("could not check the orchestrators: {error:#}");
                return self
                    .enforce(store, |record| {
                        log(store, record, Action::Idle, None, &reason)
                    })
                    .map(|_| interval);
            }
        };
        let stopped = || matches!(store.load(), Ok(Some(record)) if record.state == State::Stopped);
        match self.policy.ask(&record.repo, &input, self.poll, stopped) {
            Ok(None) => Ok(interval),
            Ok(Some(answer)) => self
                .enforce(store, |record| self.apply(store, record, answer, &captures))
                .map(|_| interval),
            Err(error) => self
                .enforce(store, |record| {
                    let errors = policy_error(store, record, &error, self.codemaxxing_on)?;
                    self.tend(
                        store,
                        record,
                        Tend::Unanswered,
                        &OrchestratorSpec::default(),
                    )?;
                    Ok(errors)
                })
                .map(|errors| interval.saturating_mul(1 << errors.unwrap_or_default())),
        }
    }

    pub fn observe(&self, record: &Record) {
        for flight in &record.in_flight {
            if let Err(error) = self.host.state(flight) {
                tracing::warn!(item = flight.item, %error, "failed to check the foreman orchestrator");
            }
        }
    }

    fn enforce<T>(
        &self,
        store: &Store,
        change: impl FnOnce(&mut Record) -> Result<T>,
    ) -> Result<Option<T>> {
        let _record = store.lock_record()?;
        let mut record = store.load()?.context("the foreman record is gone")?;
        if record.state == State::Stopped {
            return Ok(None);
        }
        change(&mut record).map(Some)
    }

    fn input(&self, record: &Record) -> Result<(Vec<u8>, BTreeMap<String, String>)> {
        let mut captures = BTreeMap::new();
        let mut orchestrators = record
            .in_flight
            .iter()
            .map(|flight| {
                let state = self.host.state(flight)?;
                if state == OrchestratorState::Running
                    && !foreman_breaker::is_parked(record, &flight.item)
                {
                    match self.host.capture(flight) {
                        Ok(Some(output)) => {
                            captures.insert(flight.item.clone(), output);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!(
                                item = flight.item,
                                %error,
                                "failed to capture orchestrator output for thrash detection"
                            );
                        }
                    }
                }
                Ok(LiveOrchestrator {
                    window: &flight.window,
                    item: &flight.item,
                    started_at: &flight.started_at,
                    state,
                    harness: flight.harness.as_deref(),
                    model: flight.model.as_deref(),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let running = self.host.running()?;
        let others = running
            .iter()
            .filter(|live| !is_in_flight(record, &live.window, live.loop_id.as_deref()));
        orchestrators.extend(others.map(|live| LiveOrchestrator {
            window: &live.window,
            item: "",
            started_at: "",
            state: live.state,
            harness: None,
            model: None,
        }));
        let bytes = serde_json::to_vec(&Input {
            v: SCHEMA_VERSION,
            loop_id: &record.loop_id,
            objective: &record.objective,
            repo: &record.repo,
            cycle: record.cycle,
            orchestrators,
            in_flight: record.in_flight.iter().map(|f| f.item.as_str()).collect(),
            parked: &record.parked,
            attempts: &record.attempts,
            policy_state: &record.policy_state,
        })?;
        Ok((bytes, captures))
    }

    fn apply(
        &self,
        store: &Store,
        record: &mut Record,
        answer: Answer,
        captures: &BTreeMap<String, String>,
    ) -> Result<()> {
        record.policy_errors = 0;
        let spec = answer.orchestrator_spec();
        self.close_ended(store, record, &answer.outcomes)?;
        let tracked = record.in_flight.clone();
        let applied: Vec<(&Outcome, Action)> = answer
            .outcomes
            .iter()
            .filter_map(|outcome| Some((outcome, record_outcome(record, outcome)?)))
            .collect();
        let merged_this_cycle = applied.iter().any(|(_, action)| *action == Action::Merged);
        self.park_gated(store, record, &answer.outcomes)?;
        for item in &answer.unpark {
            foreman_breaker::unpark_and_release(record, item);
        }
        tracked
            .iter()
            .filter(|flight| !record.in_flight.contains(flight))
            .for_each(|flight| self.host.release(flight));
        if let Some(policy_state) = answer.policy_state {
            record.policy_state = policy_state;
        }
        self.check_same_output(store, record, captures)?;
        foreman_breaker::trip(store, record, &self.breaker, self.codemaxxing_on)?;
        foreman_breaker::check_stalled(
            store,
            record,
            &self.thrash,
            merged_this_cycle,
            self.codemaxxing_on,
        )?;
        foreman_breaker::check_quota_per_merge(store, record, &self.thrash, self.codemaxxing_on)?;
        let mut reason = answer.reason;
        let summary = log_outcomes(store, record, applied)?;
        if !summary.is_empty() {
            reason = format!("{reason}; outcomes: {}", summary.join(", "));
        }
        let tend = match answer.verdict {
            Verdict::PauseUntil { .. } => Tend::KillIdle,
            _ => Tend::KillIdleAndRevive,
        };
        self.tend(store, record, tend, &spec)?;
        match answer.verdict {
            Verdict::Idle => log(store, record, Action::Idle, None, &reason),
            Verdict::PauseUntil { until } => {
                let logged = format!("until {until}: {reason}");
                let pause = PolicyPause { until, reason };
                record.paused_until = Some(pause).filter(sleeping);
                log(store, record, Action::PauseUntil, None, &logged)
            }
            Verdict::Dispatch { item, prompt } => {
                self.dispatch_unless_refused(store, record, item, &prompt, &reason, &spec)
            }
        }
    }

    fn check_same_output(
        &self,
        store: &Store,
        record: &mut Record,
        captures: &BTreeMap<String, String>,
    ) -> Result<()> {
        let threshold = self.thrash.same_output();
        for flight in record.in_flight.clone() {
            if foreman_breaker::is_parked(record, &flight.item) {
                continue;
            }
            let Some(output) = captures.get(&flight.item) else {
                continue;
            };
            if foreman_breaker::observe_output(record, &flight.item, output, threshold) {
                log(
                    store,
                    record,
                    Action::Failed,
                    Some(flight.item),
                    "same-output",
                )?;
            }
        }
        Ok(())
    }

    fn close_ended(&self, store: &Store, record: &mut Record, outcomes: &[Outcome]) -> Result<()> {
        for outcome in outcomes {
            let Some(flight) = record
                .in_flight
                .iter()
                .find(|f| same_item(&f.item, &outcome.item))
                .cloned()
            else {
                continue;
            };
            let closed = match outcome.result {
                OutcomeResult::Merged => self.host.close(&flight, &record.loop_id),
                OutcomeResult::Failed => self.close_unless_running(&flight, &record.loop_id),
                OutcomeResult::Gated => Ok(()),
            };
            if let Err(error) = closed {
                let logged = format!("could not close the orchestrator: {error:#}");
                log(store, record, Action::Idle, Some(flight.item), &logged)?;
            }
        }
        Ok(())
    }

    fn close_unless_running(&self, flight: &InFlight, loop_id: &str) -> Result<()> {
        match self.host.state(flight)? {
            OrchestratorState::Running => Ok(()),
            _ => self.host.close(flight, loop_id),
        }
    }

    fn park_gated(&self, store: &Store, record: &mut Record, outcomes: &[Outcome]) -> Result<()> {
        for outcome in outcomes {
            if !matches!(outcome.result, OutcomeResult::Gated) {
                continue;
            }
            let Some(flight) = record
                .in_flight
                .iter()
                .find(|f| same_item(&f.item, &outcome.item))
                .cloned()
            else {
                continue;
            };
            if self.codemaxxing_on {
                let reason = format!(
                    "codemaxxing auto-decision: continue without parking ({})",
                    outcome.detail
                );
                log(
                    store,
                    record,
                    Action::Gated,
                    Some(outcome.item.clone()),
                    &reason,
                )?;
                continue;
            }
            foreman_breaker::park_gated(store, record, &outcome.item, &outcome.detail)?;
            let closed = self.close_unless_running(&flight, &record.loop_id);
            if let Err(error) = closed {
                let logged = format!("could not close the parked orchestrator: {error:#}");
                let item = Some(outcome.item.clone());
                log(store, record, Action::Idle, item, &logged)?;
            }
        }
        Ok(())
    }

    fn dispatch_unless_refused(
        &self,
        store: &Store,
        record: &mut Record,
        item: String,
        prompt: &str,
        reason: &str,
        spec: &OrchestratorSpec,
    ) -> Result<()> {
        if let Some(why) = refusal(record, &item) {
            let logged = format!("refused: {why} ({reason})");
            return log(store, record, Action::Idle, Some(item), &logged);
        }
        if foreman_breaker::parks_instead_of_dispatch(store, record, &self.breaker, &item)? {
            return Ok(());
        }
        match self.held_by_cap(record) {
            Ok(None) => {}
            Ok(Some((action, why))) => {
                let logged = format!("{why}{reason}");
                return log(store, record, action, Some(item), &logged);
            }
            Err(error) => {
                let logged = format!("could not check the cap: {error:#}");
                return log(store, record, Action::Idle, Some(item), &logged);
            }
        }
        let _claim = match self.host.claim(&record.loop_id, &item) {
            Ok(claim) => claim,
            Err(error) => {
                let logged = format!("refused: {error:#} ({reason})");
                return log(store, record, Action::Idle, Some(item), &logged);
            }
        };
        self.dispatch(store, record, item, prompt, reason, spec)
    }

    pub(super) fn held_by_cap(&self, record: &Record) -> Result<Option<(Action, String)>> {
        let cap = self.host.max_orchestrators()?;
        if cap == 0 {
            return Ok(Some((Action::WouldDispatch, String::new())));
        }
        let running = self.host.running()?;
        let starting = record
            .in_flight
            .iter()
            .filter(|flight| flight.launched_cycle == record.cycle && !flight.window.is_empty())
            .filter(|flight| !running.iter().any(|live| live.window == flight.window))
            .count();
        let owned = starting
            + running
                .iter()
                .filter(|live| is_owned(record, &live.window, live.loop_id.as_deref()))
                .count();
        Ok((owned >= cap).then(|| (Action::AtCap, format!("{owned} of {cap} running: "))))
    }

    fn dispatch(
        &self,
        store: &Store,
        record: &mut Record,
        item: String,
        prompt: &str,
        reason: &str,
        spec: &OrchestratorSpec,
    ) -> Result<()> {
        let prompt_file = write_prompt(store, record.cycle, prompt);
        record.in_flight.push(InFlight {
            item: item.clone(),
            started_at: now()?,
            prompt_file: prompt_file.as_ref().ok().cloned(),
            ..InFlight::default()
        });
        store.save(record)?;
        let launched = prompt_file.and_then(|file| {
            self.host.dispatch(
                record.cycle,
                &record.repo,
                &record.loop_id,
                &file,
                None,
                spec,
            )
        });
        match launched {
            Ok(launched) => {
                if let Some(flight) = record.in_flight.last_mut() {
                    flight.window = launched.window;
                    flight.pane_id = launched.pane_id;
                    flight.orchestrator_id = launched.orchestrator_id;
                    flight.harness = launched.harness;
                    flight.model = launched.model;
                    flight.effort = launched.effort;
                    flight.launched_cycle = record.cycle;
                }
                foreman_breaker::record_dispatch(record);
                log(store, record, Action::Dispatch, Some(item), reason)
            }
            Err(error) => {
                record.in_flight.pop();
                let logged = format!("dispatch failed: {error:#}");
                log(store, record, Action::Idle, Some(item), &logged)
            }
        }
    }
}

fn write_prompt(store: &Store, cycle: u64, prompt: &str) -> Result<PathBuf> {
    let file = store.dir().join(format!("prompt-{cycle}.md"));
    std::fs::write(&file, prompt).with_context(|| format!("Failed to write {}", file.display()))?;
    Ok(file)
}

fn is_in_flight(record: &Record, window: &str, loop_id: Option<&str>) -> bool {
    loop_id.is_none_or(|id| id == record.loop_id)
        && record.in_flight.iter().any(|f| f.window == window)
}

pub fn is_owned(record: &Record, window: &str, loop_id: Option<&str>) -> bool {
    loop_id == Some(record.loop_id.as_str()) || is_in_flight(record, window, loop_id)
}

fn refusal(record: &Record, item: &str) -> Option<String> {
    if record.state != State::Running {
        return Some("foreman was paused during the cycle".to_string());
    }
    if foreman_breaker::is_parked(record, item) {
        return Some(format!("{item} is parked"));
    }
    record
        .in_flight
        .iter()
        .any(|f| same_item(&f.item, item))
        .then(|| format!("{item} is already in flight"))
}

fn record_outcome(record: &mut Record, outcome: &Outcome) -> Option<Action> {
    let position = record
        .in_flight
        .iter()
        .position(|f| same_item(&f.item, &outcome.item))?;
    Some(match outcome.result {
        OutcomeResult::Merged => {
            let flight = record.in_flight.remove(position);
            foreman_breaker::merged(record, &flight.item);
            Action::Merged
        }
        OutcomeResult::Failed => {
            let flight = record.in_flight.remove(position);
            foreman_breaker::failed(record, &flight.item, &outcome.detail);
            Action::Failed
        }
        OutcomeResult::Gated => Action::Gated,
    })
}

fn log_outcomes(
    store: &Store,
    record: &mut Record,
    applied: Vec<(&Outcome, Action)>,
) -> Result<Vec<String>> {
    applied
        .into_iter()
        .map(|(Outcome { item, detail, .. }, action)| {
            log(store, record, action, Some(item.clone()), detail)?;
            Ok(format!("{item} {action} ({detail})"))
        })
        .collect()
}

fn policy_error(
    store: &Store,
    record: &mut Record,
    error: &anyhow::Error,
    codemaxxing_on: bool,
) -> Result<u32> {
    record.policy_errors += 1;
    let errors = record.policy_errors;
    log(
        store,
        record,
        Action::PolicyError,
        None,
        &format!("{error:#}"),
    )?;
    if errors < MAX_POLICY_ERRORS {
        return Ok(errors);
    }
    if record.state == State::Running {
        if codemaxxing_on {
            record.policy_errors = 0;
            log(
                store,
                record,
                Action::Idle,
                None,
                "codemaxxing auto-decision: reset policy error streak and retry",
            )?;
            return Ok(0);
        }
        record.state = State::Paused;
        record.paused_at = Some(now()?);
        let reason = format!("{errors} policy errors in a row");
        log(store, record, Action::Paused, None, &reason)?;
    }
    Ok(0)
}

pub(crate) fn log(
    store: &Store,
    record: &mut Record,
    action: Action,
    item: Option<String>,
    reason: &str,
) -> Result<()> {
    let reason = reason.lines().collect::<Vec<_>>().join(" ");
    store.record_item_decision(record, action, item, &reason)
}

pub fn log_outside_window_once(
    store: &Store,
    record: &mut Record,
    window: RunWindow,
    opens: PrimitiveDateTime,
) -> Result<()> {
    let opens = format!("{} {:02}:{:02}", opens.date(), opens.hour(), opens.minute());
    if record.logged_window_opening.as_ref() == Some(&opens) {
        return Ok(());
    }
    let reason = format!("window {window}; opens {opens}");
    record.logged_window_opening = Some(opens);
    log(store, record, Action::OutsideWindow, None, &reason)
}

fn capture_target(orchestrator: &InFlight) -> &str {
    &orchestrator.pane_id
}

pub fn sleeping(pause: &PolicyPause) -> bool {
    OffsetDateTime::parse(&pause.until, &Rfc3339)
        .is_ok_and(|until| OffsetDateTime::now_utc() < until)
}

#[cfg(test)]
#[path = "foreman_policy_tests.rs"]
mod tests;
