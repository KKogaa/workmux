use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::agent_display::{extract_project_name, is_injected_pane_title, strip_oc_title_prefix};
use crate::bot_start::BotOwner;
use crate::config::Config;
use crate::events::{EventEnvelope, RunEndedPayload, Topic, publish_best_effort};
use crate::git;
use crate::multiplexer::{OrchestratorRef, RUN_ID_ENV};
use crate::state::{AgentState, StateStore};
use crate::util::{normalize_path, write_atomic};
use crate::workflow::find_worktree_root;

use super::aggregate::run_usages;
use super::parse::{
    RunMetaOverrides, normalize_harness, parse_iso8601_secs, parse_label_meta, resolve_run_meta,
};
use super::source::{CostReport, CostWindow, run_cost_command};

// lint-allow(hardcoded-limit): the length is part of the ledger's record format
const MAX_TITLE_CHARS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub price_known: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<PathBuf>,
    pub worktree_path: PathBuf,
    pub branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workmux_version: Option<String>,
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned_by: Option<OrchestratorRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<BotOwner>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_source: Option<EndSource>,
    #[serde(flatten)]
    pub usage: Option<RunUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EndSource {
    Reconciled,
    #[serde(untagged)]
    Other(String),
}

#[derive(Debug, Clone)]
pub struct RunStartInput {
    pub id: Option<String>,
    pub project: String,
    pub repo: Option<PathBuf>,
    pub worktree_path: PathBuf,
    pub branch: String,
    pub handle: Option<String>,
    pub label: Option<String>,
    pub agent_command: Option<String>,
    pub overrides: RunMetaOverrides,
    pub spawned_by: Option<OrchestratorRef>,
    pub bot: Option<BotOwner>,
    pub started_at: u64,
}

impl RunStartInput {
    pub fn loop_orchestrator(meta: RunMetaOverrides, repo: &Path, window: &str) -> Self {
        Self {
            id: meta.run_id.clone(),
            project: extract_project_name(repo),
            repo: Some(repo.to_path_buf()),
            worktree_path: repo.to_path_buf(),
            branch: git::get_current_branch_in(repo).unwrap_or_default(),
            handle: Some(window.to_string()),
            label: None,
            agent_command: None,
            overrides: meta,
            spawned_by: None,
            bot: None,
            started_at: now_unix_secs(),
        }
    }
}

struct LedgerLock {
    _lock: Flock<File>,
}

impl LedgerLock {
    fn acquire(base_path: &Path) -> Result<Self> {
        fs::create_dir_all(base_path)
            .with_context(|| format!("Failed to create state dir {}", base_path.display()))?;
        let path = base_path.join("runs.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("Failed to open run ledger lock {}", path.display()))?;
        let lock = Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_file, errno)| errno)
            .with_context(|| format!("Failed to lock run ledger {}", path.display()))?;
        Ok(Self { _lock: lock })
    }
}

pub struct RunLedger {
    base_path: PathBuf,
    event_instance: Option<String>,
}

impl RunLedger {
    pub fn open_default() -> Result<Self> {
        Ok(Self::at(crate::xdg::state_dir()?))
    }

    pub fn at(base_path: PathBuf) -> Self {
        Self {
            base_path,
            event_instance: None,
        }
    }

    #[cfg(test)]
    fn with_event_instance(mut self, instance_id: impl Into<String>) -> Self {
        self.event_instance = Some(instance_id.into());
        self
    }

    fn event_instance(&self) -> Option<String> {
        if let Some(instance) = &self.event_instance {
            return Some(instance.clone());
        }
        #[cfg(not(test))]
        {
            Some(
                crate::multiplexer::create_backend(crate::multiplexer::detect_backend())
                    .instance_id(),
            )
        }
        #[cfg(test)]
        {
            None
        }
    }

    fn update<T>(&self, change: impl FnOnce(&mut Vec<RunRecord>) -> Result<T>) -> Result<T> {
        let (outcome, ended) = self.change_locked(change)?;
        if !ended.is_empty() {
            self.publish_ended(ended);
        }
        Ok(outcome)
    }

    fn change_locked<T>(
        &self,
        change: impl FnOnce(&mut Vec<RunRecord>) -> Result<T>,
    ) -> Result<(T, Vec<RunEndedPayload>)> {
        let _lock = LedgerLock::acquire(&self.base_path)?;
        let mut runs = read_runs_file(&self.runs_path())?;
        let before = runs.clone();
        let outcome = change(&mut runs)?;
        if runs != before {
            write_runs_file(&self.runs_path(), &runs)?;
        }
        Ok((outcome, newly_ended(&before, &runs)))
    }

    fn publish_ended(&self, ended: Vec<RunEndedPayload>) {
        let Some(instance_id) = self.event_instance() else {
            return;
        };
        for run in ended {
            match serde_json::to_value(&run) {
                Ok(payload) => publish_best_effort(
                    &instance_id,
                    &self.base_path,
                    EventEnvelope::new(Topic::CostsRuns, "ended", None, payload),
                ),
                Err(error) => warn!(%error, run_id = %run.run_id, "failed to publish run end"),
            }
        }
    }

    pub fn runs_path(&self) -> PathBuf {
        self.base_path.join("runs.jsonl")
    }

    fn backfill_marker_path(&self) -> PathBuf {
        self.base_path.join(".runs-backfilled")
    }

    pub fn load(&self) -> Result<Vec<RunRecord>> {
        read_runs_file(&self.runs_path())
    }

    pub fn ensure_unused_id(&self, id: &str) -> Result<()> {
        ensure_unused_id(&self.load()?, id)
    }

    pub fn record_start(&self, input: RunStartInput) -> Result<RunRecord> {
        self.update(|runs| {
            if let Some(id) = input.id.as_deref() {
                ensure_unused_id(runs, id)?;
            }
            let worktree_path = canonical_ledger_path(&input.worktree_path);
            let repo = input.repo.as_deref().map(canonical_ledger_path);

            for existing in runs.iter_mut() {
                if existing.ended_at.is_none() && existing.worktree_path == worktree_path {
                    existing.ended_at = Some(input.started_at.max(existing.started_at));
                }
            }

            let bot = input.bot.or_else(|| {
                runs.iter()
                    .rev()
                    .find(|run| run.worktree_path == worktree_path && run.branch == input.branch)
                    .and_then(|run| run.bot.clone())
            });
            let parsed = resolve_run_meta(
                input.agent_command.as_deref(),
                input.label.as_deref(),
                &input.overrides,
            );
            let record = RunRecord {
                id: input.id.unwrap_or_else(new_run_id),
                parent_run_id: input.overrides.parent_run_id.clone(),
                project: input.project,
                repo,
                worktree_path,
                branch: input.branch,
                handle: input.handle,
                label: input.label,
                agent_command: input.agent_command,
                harness: parsed.harness,
                model: parsed.model,
                effort: parsed.effort,
                agent: parsed.agent,
                workmux_version: Some(env!("WORKMUX_BUILD_VERSION").to_string()),
                started_at: input.started_at,
                ended_at: None,
                last_status: None,
                spawned_by: input.spawned_by,
                bot,
                title: None,
                end_source: None,
                usage: None,
            };
            runs.push(record.clone());
            Ok(record)
        })
    }

    pub fn chain_to_loop(
        &self,
        mut input: RunStartInput,
        spawner: Option<String>,
    ) -> Result<RunStartInput> {
        let parent = &mut input.overrides.parent_run_id;
        if parent.is_none() {
            let runs = self.load()?;
            *parent = spawner.filter(|id| {
                runs.iter()
                    .any(|run| run.id == *id && run.parent_run_id.is_some())
            });
        }
        Ok(input)
    }

    pub fn record_handle_end(&self, workdir: &Path, handle: &str, ended_at: u64) -> Result<()> {
        let canon = canonical_ledger_path(workdir);
        self.update(|runs| {
            if let Some(run) = runs.iter_mut().find(|run| {
                run.ended_at.is_none()
                    && run.worktree_path == canon
                    && run.handle.as_deref() == Some(handle)
            }) {
                run.ended_at = Some(ended_at.max(run.started_at));
            }
            Ok(())
        })
    }

    pub fn record_status(
        &self,
        workdir: &Path,
        status: &str,
        harness_hint: Option<&str>,
        label_hint: Option<&str>,
    ) -> Result<bool> {
        let canon = canonical_ledger_path(workdir);
        self.update(|runs| {
            let Some(index) = find_open_run_index(runs, &canon) else {
                return Ok(false);
            };

            let run = &mut runs[index];
            let mut changed = false;
            if run.last_status.as_deref() != Some(status) {
                run.last_status = Some(status.to_string());
                changed = true;
            }
            if run.harness.is_none()
                && let Some(harness) = harness_hint.and_then(normalize_harness)
            {
                run.harness = Some(harness);
                changed = true;
            }
            if run.label.is_none()
                && let Some(label) = label_hint.map(str::trim).filter(|s| !s.is_empty())
            {
                run.label = Some(label.to_string());
                let from_label = parse_label_meta(label);
                if run.agent.is_none() {
                    run.agent = from_label.agent;
                }
                if run.model.is_none() {
                    run.model = from_label.model;
                }
                if run.effort.is_none() {
                    run.effort = from_label.effort;
                }
                changed = true;
            }
            Ok(changed)
        })
    }

    #[cfg(test)]
    pub fn record_end(
        &self,
        workdir: &Path,
        ended_at: u64,
        final_status: Option<&str>,
    ) -> Result<bool> {
        self.record_end_with_title(workdir, ended_at, final_status, None)
    }

    pub fn record_end_with_title(
        &self,
        workdir: &Path,
        ended_at: u64,
        final_status: Option<&str>,
        pane_title: Option<&str>,
    ) -> Result<bool> {
        let canon = canonical_ledger_path(workdir);
        self.update(|runs| {
            let Some(index) = find_open_run_index(runs, &canon) else {
                return Ok(false);
            };

            let run = &mut runs[index];
            run.ended_at = Some(ended_at.max(run.started_at));
            if let Some(status) = final_status {
                run.last_status = Some(status.to_string());
            }
            if let Some(title) =
                pane_title.and_then(|raw| run_title(raw, &configured_post_create(workdir)))
            {
                run.title = Some(title);
            }
            Ok(true)
        })
    }

    pub fn awaits_usage(&self, workdir: &Path) -> Result<bool> {
        let canon = canonical_ledger_path(workdir);
        Ok(self.load()?.iter().any(|run| lacks_usage(run, &canon)))
    }

    pub fn record_usage(&self, workdir: &Path, report: &CostReport) -> Result<()> {
        let canon = canonical_ledger_path(workdir);
        self.update(|runs| {
            let mut usages = run_usages(runs, report);
            runs.iter_mut()
                .filter(|run| lacks_usage(run, &canon))
                .for_each(|run| run.usage = usages.remove(&run.id));
            Ok(())
        })
    }

    pub fn relocate(&self, old: &Path, new: &Path) -> Result<()> {
        let new = canonical_ledger_path(new);
        self.update(|runs| {
            for run in runs.iter_mut().filter(|run| run.ended_at.is_none()) {
                if let Ok(rest) = run.worktree_path.strip_prefix(old) {
                    run.worktree_path = normalize_path(&new.join(rest));
                }
            }
            Ok(())
        })
    }

    pub fn reconcile(&self, noticed_at: u64) -> Result<usize> {
        self.update(|runs| {
            let mut closed = 0;
            for run in runs.iter_mut().filter(|run| is_orphaned(run)) {
                run.ended_at = Some(noticed_at.max(run.started_at));
                run.end_source = Some(EndSource::Reconciled);
                closed += 1;
            }
            Ok(closed)
        })
    }

    pub fn backfill_once(
        &self,
        live_agents: &[AgentState],
        fleet_route_path: Option<&Path>,
    ) -> Result<usize> {
        self.update(|runs| {
            let marker = self.backfill_marker_path();
            if marker.exists() {
                return Ok(0);
            }

            let before = runs.len();
            if let Some(path) = fleet_route_path {
                import_fleet_route_workers(path, runs);
            }
            import_live_agents(live_agents, runs);

            write_runs_file(&self.runs_path(), runs)?;
            write_atomic(&marker, b"1\n")?;
            Ok(runs.len().saturating_sub(before))
        })
    }
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub fn canonical_ledger_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| normalize_path(path))
}

pub fn default_fleet_route_path() -> Option<PathBuf> {
    let state_base = std::env::var_os("XDG_STATE_HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home::home_dir().map(|h| h.join(".local/state")))?;
    Some(state_base.join("dotagents").join("fleet-route.json"))
}

pub fn record_run_start_best_effort(input: RunStartInput) {
    #[cfg(test)]
    if std::env::var_os("XDG_STATE_HOME").is_none() {
        return;
    }
    let spawner = std::env::var(RUN_ID_ENV).ok();
    let result = RunLedger::open_default()
        .and_then(|ledger| ledger.record_start(ledger.chain_to_loop(input, spawner)?));
    if let Err(error) = result {
        warn!(%error, "failed to record run start in ledger");
    }
}

pub fn record_loop_orchestrator_end_best_effort(repo: &Path, window: &str) {
    let result = RunLedger::open_default()
        .and_then(|ledger| ledger.record_handle_end(repo, window, now_unix_secs()));
    if let Err(error) = result {
        warn!(%error, "failed to record orchestrator run end in ledger");
    }
}

pub fn record_run_end_best_effort(workdir: &Path, final_status: Option<&str>) {
    #[cfg(test)]
    if std::env::var_os("XDG_STATE_HOME").is_none() {
        return;
    }
    match RunLedger::open_default() {
        Ok(ledger) => {
            let title = stored_pane_title(&ledger.base_path, workdir);
            record_run_end_at_best_effort(
                &ledger.base_path,
                workdir,
                now_unix_secs(),
                final_status,
                title.as_deref(),
            )
        }
        Err(error) => warn!(%error, "failed to record run end in ledger"),
    }
}

pub fn record_run_removed_best_effort(workdir: &Path) {
    #[cfg(test)]
    if std::env::var_os("XDG_STATE_HOME").is_none() {
        return;
    }
    match RunLedger::open_default() {
        Ok(ledger) => {
            let title = stored_pane_title(&ledger.base_path, workdir);
            end_removed_run(
                &ledger,
                workdir,
                now_unix_secs(),
                None,
                title.as_deref(),
                || configured_cost_report(workdir),
            )
        }
        Err(error) => warn!(%error, "failed to record run end in ledger"),
    }
}

pub fn record_worktree_move_best_effort(old: &Path, new: &Path) {
    #[cfg(test)]
    if std::env::var_os("XDG_STATE_HOME").is_none() {
        return;
    }
    let result = RunLedger::open_default().and_then(|ledger| ledger.relocate(old, new));
    if let Err(error) = result {
        warn!(%error, "failed to move runs in ledger");
    }
}

pub fn record_run_status_at_best_effort(
    state_base: &Path,
    workdir: &Path,
    status: &str,
    harness_hint: Option<&str>,
    label_hint: Option<&str>,
) {
    let ledger = RunLedger::at(state_base.to_path_buf());
    if let Err(error) = ledger.record_status(workdir, status, harness_hint, label_hint) {
        warn!(%error, "failed to record run status in ledger");
    }
}

pub fn record_run_end_at_best_effort(
    state_base: &Path,
    workdir: &Path,
    ended_at: u64,
    final_status: Option<&str>,
    pane_title: Option<&str>,
) {
    let ledger = RunLedger::at(state_base.to_path_buf());
    if let Err(error) = ledger.record_end_with_title(workdir, ended_at, final_status, pane_title) {
        warn!(%error, "failed to record run end in ledger");
    }
}

fn end_removed_run(
    ledger: &RunLedger,
    workdir: &Path,
    ended_at: u64,
    final_status: Option<&str>,
    pane_title: Option<&str>,
    cost_report: impl FnOnce() -> Option<CostReport>,
) {
    let awaits_usage = ledger
        .record_end_with_title(workdir, ended_at, final_status, pane_title)
        .and_then(|_| ledger.awaits_usage(workdir));
    match awaits_usage {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            warn!(%error, "failed to record run end in ledger");
            return;
        }
    }
    let Some(report) = cost_report() else {
        return;
    };
    if let Err(error) = ledger.record_usage(workdir, &report) {
        warn!(%error, "failed to record run cost in ledger");
    }
}

fn run_title(raw: &str, post_create: &[String]) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    if is_injected_pane_title(line, post_create) {
        return None;
    }
    let printable: String = strip_oc_title_prefix(line)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let title: String = printable.trim().chars().take(MAX_TITLE_CHARS).collect();
    Some(title.trim_end().to_string()).filter(|title| !title.is_empty())
}

fn stored_pane_title(state_base: &Path, workdir: &Path) -> Option<String> {
    let runs = RunLedger::at(state_base.to_path_buf()).load().ok()?;
    let index = find_open_run_index(&runs, &canonical_ledger_path(workdir))?;
    let agents = StateStore::open_read_only_at(state_base.to_path_buf())
        .list_all_agents()
        .inspect_err(|error| warn!(%error, "failed to read agent state for the run title"))
        .ok()?;
    agents
        .into_iter()
        .filter(|agent| agent.remote.is_none())
        .filter(|agent| {
            find_open_run_index(&runs, &canonical_ledger_path(&agent.workdir)) == Some(index)
        })
        .max_by_key(|agent| agent.updated_ts)
        .and_then(|agent| agent.pane_title)
}

fn configured_post_create(workdir: &Path) -> Vec<String> {
    if cfg!(test) {
        return Vec::new();
    }
    Config::load_with_location_from(workdir, None)
        .inspect_err(|error| warn!(%error, "failed to load config for the run title"))
        .ok()
        .and_then(|(config, _)| config.post_create)
        .unwrap_or_default()
}

fn lacks_usage(run: &RunRecord, canon_workdir: &Path) -> bool {
    run.ended_at.is_some() && run.usage.is_none() && run.worktree_path.starts_with(canon_workdir)
}

fn configured_cost_report(workdir: &Path) -> Option<CostReport> {
    if cfg!(test) {
        return None;
    }
    let config = match Config::load_with_location_from(workdir, None) {
        Ok((config, _)) => config,
        Err(error) => {
            warn!(%error, "failed to load config for the run cost");
            return None;
        }
    };
    let command = config.costs.command()?;
    run_cost_command(command, CostWindow::All, &config.costs)
        .inspect_err(|error| warn!(%error, "failed to read the run cost"))
        .ok()
}

fn ensure_unused_id(runs: &[RunRecord], id: &str) -> Result<()> {
    if runs.iter().any(|run| run.id == id) {
        bail!("run_id '{id}' is already used by another run");
    }
    Ok(())
}

pub fn new_run_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let fallback = (nanos as u64) ^ u64::from(std::process::id());
        bytes = fallback.to_le_bytes();
    }
    let rand_hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{:x}-{rand_hex}", now_unix_secs())
}

fn find_open_run_index(runs: &[RunRecord], canon_workdir: &Path) -> Option<usize> {
    runs.iter()
        .enumerate()
        .filter(|(_, run)| run.ended_at.is_none() && canon_workdir.starts_with(&run.worktree_path))
        .max_by_key(|(_, run)| (run.worktree_path.components().count(), run.started_at))
        .map(|(index, _)| index)
}

fn newly_ended(before: &[RunRecord], after: &[RunRecord]) -> Vec<RunEndedPayload> {
    let open: HashSet<&str> = before
        .iter()
        .filter(|run| run.ended_at.is_none())
        .map(|run| run.id.as_str())
        .collect();
    after
        .iter()
        .filter(|run| open.contains(run.id.as_str()))
        .filter_map(|run| {
            Some(RunEndedPayload {
                run_id: run.id.clone(),
                project: run.project.clone(),
                ended_at: run.ended_at?,
            })
        })
        .collect()
}

fn is_orphaned(run: &RunRecord) -> bool {
    run.ended_at.is_none() && matches!(run.worktree_path.try_exists(), Ok(false))
}

fn read_runs_file(path: &Path) -> Result<Vec<RunRecord>> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Failed to read run ledger {}", path.display()));
        }
    };

    let mut ordered_ids: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, RunRecord> = HashMap::new();

    for (line_no, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<RunRecord>(trimmed) {
            Ok(mut record) => {
                record.worktree_path = normalize_path(&record.worktree_path);
                if !by_id.contains_key(&record.id) {
                    ordered_ids.push(record.id.clone());
                }
                by_id.insert(record.id.clone(), record);
            }
            Err(error) => {
                warn!(path = %path.display(), line = line_no + 1, %error, "skipping malformed ledger line");
            }
        }
    }

    Ok(ordered_ids
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect())
}

fn write_runs_file(path: &Path, runs: &[RunRecord]) -> Result<()> {
    let mut out = String::new();
    for run in runs {
        let line = serde_json::to_string(run).context("Failed to serialize run record")?;
        out.push_str(&line);
        out.push('\n');
    }
    write_atomic(path, out.as_bytes())
}

#[derive(Debug, Deserialize)]
struct FleetRouteState {
    #[serde(default)]
    workers: FleetWorkersField,
}

#[derive(Debug, Default, Deserialize)]
#[serde(untagged)]
enum FleetWorkersField {
    #[default]
    Empty,
    Map(HashMap<String, FleetRouteWorker>),
    List(Vec<FleetRouteWorker>),
}

impl FleetWorkersField {
    fn into_vec(self) -> Vec<(Option<String>, FleetRouteWorker)> {
        match self {
            FleetWorkersField::Empty => Vec::new(),
            FleetWorkersField::Map(map) => {
                let mut pairs: Vec<_> = map.into_iter().map(|(k, v)| (Some(k), v)).collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                pairs
            }
            FleetWorkersField::List(list) => list.into_iter().map(|v| (None, v)).collect(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct FleetRouteWorker {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    repo: Option<PathBuf>,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    harness: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default, rename = "spawnedAt")]
    spawned_at: Option<String>,
}

fn import_fleet_route_workers(path: &Path, runs: &mut Vec<RunRecord>) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    let parsed: FleetRouteState = match serde_json::from_str(&content) {
        Ok(state) => state,
        Err(error) => {
            warn!(path = %path.display(), %error, "failed to parse fleet-route.json during backfill");
            return;
        }
    };

    for (key, worker) in parsed.workers.into_vec() {
        let Some(raw_path) = worker.path.filter(|p| !p.as_os_str().is_empty()) else {
            continue;
        };
        let worktree_path = canonical_ledger_path(&raw_path);
        let started_at = worker
            .spawned_at
            .as_deref()
            .and_then(parse_iso8601_secs)
            .unwrap_or_else(now_unix_secs);

        if has_matching_run(runs, &worktree_path, started_at) {
            continue;
        }

        let project = worker
            .project
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| extract_project_name(&worktree_path));
        let branch = worker
            .branch
            .filter(|s| !s.trim().is_empty())
            .or_else(|| worker.name.clone())
            .unwrap_or_else(|| fallback_dir_name(&worktree_path));
        let harness = worker
            .harness
            .as_deref()
            .and_then(|h| normalize_harness(h).or_else(|| Some(h.to_string())));
        let agent = worker
            .agent
            .filter(|s| !s.trim().is_empty())
            .or_else(|| worker.role.filter(|s| !s.trim().is_empty()));
        let key_slug = key
            .or_else(|| worker.name.clone())
            .unwrap_or_else(|| branch.clone());

        runs.push(RunRecord {
            id: format!("fleet:{key_slug}:{started_at}"),
            parent_run_id: None,
            project,
            repo: worker.repo.as_deref().map(canonical_ledger_path),
            worktree_path,
            branch,
            handle: worker.name,
            label: None,
            agent_command: None,
            harness,
            model: worker.model.filter(|s| !s.trim().is_empty()),
            effort: worker.effort.filter(|s| !s.trim().is_empty()),
            agent,
            workmux_version: None,
            started_at,
            ended_at: None,
            last_status: None,
            spawned_by: None,
            bot: None,
            title: None,
            end_source: None,
            usage: None,
        });
    }
}

fn import_live_agents(live_agents: &[AgentState], runs: &mut Vec<RunRecord>) {
    for state in live_agents {
        if state.remote.is_some() {
            continue;
        }
        let root = find_worktree_root(&state.workdir).unwrap_or_else(|| state.workdir.clone());
        let worktree_path = canonical_ledger_path(&root);
        let started_at = state
            .activity_ts
            .or(state.status_ts)
            .unwrap_or(state.updated_ts);
        let status = state.status.map(|s| s.name().to_string());
        let label = state.label.clone();
        let label_meta = label.as_deref().map(parse_label_meta).unwrap_or_default();
        let harness = state
            .agent_kind
            .as_deref()
            .and_then(normalize_harness)
            .or_else(|| normalize_harness(&state.command));

        if let Some(existing) = runs
            .iter_mut()
            .rev()
            .find(|run| run.ended_at.is_none() && run.worktree_path == worktree_path)
        {
            if existing.last_status.is_none() {
                existing.last_status = status;
            }
            if existing.label.is_none() {
                existing.label = label;
            }
            if existing.harness.is_none() {
                existing.harness = harness;
            }
            if existing.agent.is_none() {
                existing.agent = label_meta.agent;
            }
            if existing.model.is_none() {
                existing.model = label_meta.model;
            }
            if existing.effort.is_none() {
                existing.effort = label_meta.effort;
            }
            continue;
        }

        let project = git::project_identity(&worktree_path)
            .0
            .unwrap_or_else(|| extract_project_name(&worktree_path));
        let repo = git::get_main_worktree_root_in(Some(&worktree_path))
            .ok()
            .map(|p| canonical_ledger_path(&p));
        let branch = git::worktree_branch_in(&worktree_path, &worktree_path)
            .ok()
            .flatten()
            .unwrap_or_else(|| fallback_dir_name(&worktree_path));
        let handle = worktree_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());

        runs.push(RunRecord {
            id: format!("live:{}:{started_at}", state.pane_key.pane_id),
            parent_run_id: None,
            project,
            repo,
            worktree_path,
            branch,
            handle,
            label,
            agent_command: None,
            harness,
            model: label_meta.model,
            effort: label_meta.effort,
            agent: label_meta.agent,
            workmux_version: None,
            started_at,
            ended_at: None,
            last_status: status,
            spawned_by: None,
            bot: None,
            title: None,
            end_source: None,
            usage: None,
        });
    }
}

fn has_matching_run(runs: &[RunRecord], worktree_path: &Path, started_at: u64) -> bool {
    runs.iter().any(|run| {
        run.worktree_path == worktree_path
            && (run.ended_at.is_none() || run.started_at.abs_diff(started_at) <= 120)
    })
}

fn fallback_dir_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot_start::Link;
    use crate::multiplexer::AgentStatus;
    use crate::state::PaneKey;

    fn sample_agent(
        workdir: PathBuf,
        label: Option<&str>,
        status: Option<AgentStatus>,
    ) -> AgentState {
        AgentState {
            name: None,
            orchestrator: None,
            parent: None,
            bot: None,
            pane_key: PaneKey {
                backend: "tmux".into(),
                instance: "default".into(),
                pane_id: "%7".into(),
            },
            workdir,
            status,
            status_ts: Some(1_700_000_200),
            activity_ts: Some(1_700_000_100),
            pane_title: None,
            pane_pid: 42,
            command: "claude".into(),
            updated_ts: 1_700_000_300,
            window_name: Some("wm-feat".into()),
            session_name: Some("main".into()),
            boot_id: Some("1:1".into()),
            agent_kind: Some("claude".into()),
            label: label.map(str::to_string),
            codemaxxing: false,
            agent_session_id: None,
            prompt: None,
            turn_from: None,
            waiting_reason: None,
            remote: None,
            status_token: None,
        }
    }

    #[test]
    fn records_start_status_end_and_closes_reused_path() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let wt = dir.path().join("repo__worktrees/feat-a");
        fs::create_dir_all(&wt).unwrap();

        let first = ledger
            .record_start(RunStartInput {
                id: Some("run-1".into()),
                project: "repo".into(),
                repo: Some(dir.path().join("repo")),
                worktree_path: wt.clone(),
                branch: "feat/a".into(),
                handle: Some("feat-a".into()),
                label: Some("developer · sonnet/medium".into()),
                agent_command: Some("claude --model sonnet --effort medium".into()),
                overrides: RunMetaOverrides::default(),
                spawned_by: None,
                bot: None,
                started_at: 1000,
            })
            .unwrap();
        assert_eq!(first.harness.as_deref(), Some("claude-code"));
        assert_eq!(first.model.as_deref(), Some("sonnet"));
        assert_eq!(first.effort.as_deref(), Some("medium"));
        assert_eq!(first.agent.as_deref(), Some("developer"));
        assert_eq!(
            ledger.load().unwrap()[0].workmux_version.as_deref(),
            Some(env!("WORKMUX_BUILD_VERSION"))
        );

        let sub = wt.join("src");
        fs::create_dir_all(&sub).unwrap();
        assert!(ledger.record_status(&sub, "working", None, None).unwrap());
        assert!(!ledger.record_status(&sub, "working", None, None).unwrap());

        let second = ledger
            .record_start(RunStartInput {
                id: Some("run-2".into()),
                project: "repo".into(),
                repo: Some(dir.path().join("repo")),
                worktree_path: wt.clone(),
                branch: "feat/a".into(),
                handle: Some("feat-a".into()),
                label: Some("reviewer · opus/high".into()),
                agent_command: Some("claude --model opus --effort high".into()),
                overrides: RunMetaOverrides::default(),
                spawned_by: None,
                bot: None,
                started_at: 2000,
            })
            .unwrap();
        assert_eq!(second.agent.as_deref(), Some("reviewer"));

        assert!(ledger.record_end(&wt, 2500, Some("done")).unwrap());

        let runs = ledger.load().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].id, "run-1");
        assert_eq!(runs[0].ended_at, Some(2000));
        assert_eq!(runs[0].last_status.as_deref(), Some("working"));
        assert_eq!(runs[1].id, "run-2");
        assert_eq!(runs[1].ended_at, Some(2500));
        assert_eq!(runs[1].last_status.as_deref(), Some("done"));
    }

    #[test]
    fn backfills_once_from_fleet_route_and_live_agents_without_modifying_fleet_file() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let wt_fleet = dir.path().join("proj__worktrees/task-1");
        let wt_live = dir.path().join("proj__worktrees/task-2");
        fs::create_dir_all(&wt_fleet).unwrap();
        fs::create_dir_all(&wt_live).unwrap();

        let fleet_path = dir.path().join("fleet-route.json");
        let fleet_json = serde_json::json!({
            "workers": {
                "proj:task-1": {
                    "name": "task-1",
                    "project": "proj",
                    "repo": dir.path().join("proj"),
                    "path": wt_fleet,
                    "branch": "feat/task-1",
                    "harness": "claude-code",
                    "model": "sonnet",
                    "effort": "medium",
                    "agent": "developer",
                    "role": "implement",
                    "spawnedAt": "2026-12-12T10:00:00Z"
                }
            }
        });
        let fleet_bytes = serde_json::to_string_pretty(&fleet_json).unwrap();
        fs::write(&fleet_path, &fleet_bytes).unwrap();

        let live = vec![
            sample_agent(
                wt_fleet.clone(),
                Some("developer · sonnet/medium"),
                Some(AgentStatus::Working),
            ),
            sample_agent(
                wt_live.clone(),
                Some("reviewer · opus/high"),
                Some(AgentStatus::Done),
            ),
        ];

        let added = ledger.backfill_once(&live, Some(&fleet_path)).unwrap();
        assert_eq!(added, 2);

        let added_again = ledger.backfill_once(&live, Some(&fleet_path)).unwrap();
        assert_eq!(added_again, 0);

        assert_eq!(fs::read_to_string(&fleet_path).unwrap(), fleet_bytes);

        let runs = ledger.load().unwrap();
        assert_eq!(runs.len(), 2);
        let fleet_run = runs.iter().find(|r| r.branch == "feat/task-1").unwrap();
        assert_eq!(fleet_run.project, "proj");
        assert_eq!(fleet_run.agent.as_deref(), Some("developer"));
        assert_eq!(fleet_run.harness.as_deref(), Some("claude-code"));
        assert_eq!(fleet_run.model.as_deref(), Some("sonnet"));
        assert_eq!(fleet_run.effort.as_deref(), Some("medium"));
        assert_eq!(fleet_run.last_status.as_deref(), Some("working"));

        let live_run = runs
            .iter()
            .find(|r| r.worktree_path == canonical_ledger_path(&wt_live))
            .unwrap();
        assert_eq!(live_run.agent.as_deref(), Some("reviewer"));
        assert_eq!(live_run.model.as_deref(), Some("opus"));
        assert_eq!(live_run.effort.as_deref(), Some("high"));
        assert_eq!(live_run.last_status.as_deref(), Some("done"));
    }

    #[test]
    fn rows_written_before_workmux_version_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        fs::write(
            ledger.runs_path(),
            r#"{"id":"old","project":"demo","worktree_path":"/tmp/demo","branch":"main","started_at":1}"#,
        )
        .unwrap();

        assert_eq!(ledger.load().unwrap()[0].workmux_version, None);
    }

    #[test]
    fn record_start_rejects_a_used_id_without_touching_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let wt = dir.path().join("repo__worktrees/feat-a");
        fs::create_dir_all(&wt).unwrap();
        let input = RunStartInput {
            id: Some("run-1".into()),
            project: "repo".into(),
            repo: None,
            worktree_path: wt,
            branch: "feat/a".into(),
            handle: None,
            label: None,
            agent_command: None,
            overrides: RunMetaOverrides {
                parent_run_id: Some("parent-1".into()),
                ..Default::default()
            },
            spawned_by: None,
            bot: None,
            started_at: 1_700_000_000,
        };

        let first = ledger.record_start(input.clone()).unwrap();
        assert_eq!(first.parent_run_id.as_deref(), Some("parent-1"));

        let error = ledger.record_start(input).unwrap_err().to_string();
        assert!(error.contains("run-1"), "{error}");
        assert!(ledger.ensure_unused_id("run-1").is_err());
        assert!(ledger.ensure_unused_id("run-2").is_ok());

        let runs = ledger.load().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].ended_at, None);
        assert_eq!(runs[0].parent_run_id.as_deref(), Some("parent-1"));
    }

    fn open_run(ledger: &RunLedger, id: &str, worktree: &Path, harness: &str) {
        ledger
            .record_start(RunStartInput {
                id: Some(id.into()),
                project: "repo".into(),
                repo: None,
                worktree_path: worktree.into(),
                branch: "feat/a".into(),
                handle: None,
                label: None,
                agent_command: Some(harness.into()),
                overrides: RunMetaOverrides::default(),
                spawned_by: None,
                bot: None,
                started_at: 1000,
            })
            .unwrap();
    }

    fn run_input(worktree: &Path, spawned_by: Option<OrchestratorRef>) -> RunStartInput {
        RunStartInput {
            id: None,
            project: "repo".into(),
            repo: None,
            worktree_path: worktree.into(),
            branch: "feat/a".into(),
            handle: None,
            label: None,
            agent_command: None,
            overrides: RunMetaOverrides::default(),
            spawned_by,
            bot: None,
            started_at: 1000,
        }
    }

    #[test]
    fn record_start_keeps_the_spawner_and_omits_the_key_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let boss = OrchestratorRef {
            id: "abc".into(),
            name: "fleet-main".into(),
        };

        ledger
            .record_start(run_input(&dir.path().join("a"), Some(boss.clone())))
            .unwrap();
        ledger
            .record_start(run_input(&dir.path().join("b"), None))
            .unwrap();

        assert_eq!(ledger.load().unwrap()[0].spawned_by, Some(boss));
        let written = fs::read_to_string(ledger.runs_path()).unwrap();
        assert!(!written.lines().nth(1).unwrap().contains("spawned_by"));
    }

    #[test]
    fn a_reopened_worktree_keeps_the_mark_of_its_last_run() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let worktree = dir.path().join("a");
        let mark = |work_id: &str| BotOwner {
            bot_id: "abc123".into(),
            link: Link::Direct,
            work_id: work_id.into(),
            issue: None,
            from_person: work_id == "w2",
        };
        let started = |worktree: &Path, branch: &str, bot: Option<BotOwner>| {
            let input = RunStartInput {
                branch: branch.into(),
                bot,
                ..run_input(worktree, None)
            };
            ledger.record_start(input).unwrap().bot
        };

        assert_eq!(
            started(&worktree, "feat/a", Some(mark("w1"))),
            Some(mark("w1"))
        );
        assert_eq!(
            started(&worktree, "feat/a", Some(mark("w2"))),
            Some(mark("w2"))
        );
        assert_eq!(started(&worktree, "feat/a", None), Some(mark("w2")));
        assert_eq!(started(&worktree, "feat/b", None), None);
        assert_eq!(started(&dir.path().join("b"), "feat/a", None), None);

        assert_eq!(ledger.load().unwrap()[2].bot, Some(mark("w2")));
        let written = fs::read_to_string(ledger.runs_path()).unwrap();
        assert!(!written.lines().last().unwrap().contains("\"bot\""));
    }

    #[test]
    fn old_lines_parse_and_gain_no_key_on_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let wt = dir.path().join("wt");
        let line = serde_json::json!({
            "id": "old", "project": "repo", "worktree_path": wt,
            "branch": "feat/a", "started_at": 1000,
        });
        fs::write(ledger.runs_path(), format!("{line}\n")).unwrap();

        assert!(ledger.record_end(&wt, 2000, None).unwrap());

        let runs = ledger.load().unwrap();
        assert_eq!((&runs[0].spawned_by, &runs[0].title), (&None, &None));
        let written = fs::read_to_string(ledger.runs_path()).unwrap();
        assert!(!written.contains("spawned_by") && !written.contains("title"));
    }

    #[test]
    fn run_title_is_one_cleaned_line_of_bounded_length() {
        let hooks = ["bun install".to_string()];
        assert_eq!(
            run_title("\n OC | Fix\tthe cache \nmore", &hooks).as_deref(),
            Some("Fix the cache")
        );
        let long = run_title(&"é".repeat(250), &hooks).unwrap();
        assert_eq!(long, "é".repeat(MAX_TITLE_CHARS));
        for dropped in ["", "  \n ", "bun install", "export _wm_v=1", "OC | "] {
            assert_eq!(run_title(dropped, &hooks), None, "{dropped:?}");
        }
    }

    #[test]
    fn a_saved_title_survives_later_ends_of_the_same_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let wt = dir.path().join("wt");
        ledger.record_start(run_input(&wt, None)).unwrap();

        assert!(
            ledger
                .record_end_with_title(&wt, 2000, None, Some("Fix the cache"))
                .unwrap()
        );
        assert!(!ledger.record_end(&wt, 3000, Some("done")).unwrap());
        assert_eq!(ledger.reconcile(4000).unwrap(), 0);

        assert_eq!(
            ledger.load().unwrap()[0].title.as_deref(),
            Some("Fix the cache")
        );
    }

    #[test]
    fn stored_pane_title_is_the_newest_local_one_of_that_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let wt = dir.path().join("wt");
        ledger.record_start(run_input(&wt, None)).unwrap();
        assert_eq!(stored_pane_title(dir.path(), &wt), None);

        for (pane_id, workdir, updated_ts, title) in [
            ("%1", wt.clone(), 1, "older"),
            ("%2", wt.join("src"), 2, "newer"),
            ("%3", dir.path().join("other"), 3, "elsewhere"),
        ] {
            let mut agent = sample_agent(workdir, None, None);
            agent.pane_key.pane_id = pane_id.into();
            agent.updated_ts = updated_ts;
            agent.pane_title = Some(title.into());
            store.upsert_agent(&agent).unwrap();
        }

        assert_eq!(stored_pane_title(dir.path(), &wt).as_deref(), Some("newer"));
    }

    #[test]
    fn removal_ends_opencode_and_copilot_runs_that_never_report_a_status() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        for harness in ["opencode", "copilot"] {
            let wt = dir.path().join(harness);
            fs::create_dir_all(&wt).unwrap();
            open_run(&ledger, harness, &wt, harness);

            assert!(ledger.record_end(&wt, 2000, None).unwrap());
        }

        let runs = ledger.load().unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().all(|run| run.ended_at == Some(2000)));
        assert!(runs.iter().all(|run| run.end_source.is_none()));
    }

    #[test]
    fn reconcile_ends_only_open_runs_whose_worktree_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let [ended, gone, live] = ["ended", "gone", "live"].map(|name| dir.path().join(name));
        for (id, wt) in [("ended", &ended), ("gone", &gone), ("live", &live)] {
            fs::create_dir_all(wt).unwrap();
            open_run(&ledger, id, wt, "opencode");
        }
        ledger.record_end(&ended, 1500, Some("done")).unwrap();
        let before = ledger.load().unwrap();
        fs::remove_dir_all(&ended).unwrap();
        fs::remove_dir_all(&gone).unwrap();

        assert_eq!(ledger.reconcile(3000).unwrap(), 1);
        assert_eq!(ledger.reconcile(4000).unwrap(), 0);

        let runs = ledger.load().unwrap();
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0], before[0]);
        assert_eq!(runs[1].ended_at, Some(3000));
        assert_eq!(runs[1].end_source, Some(EndSource::Reconciled));
        assert_eq!(runs[2], before[2]);
    }

    #[test]
    fn a_reconcile_that_ends_nothing_leaves_the_file_alone() {
        use std::os::unix::fs::MetadataExt;

        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let wt = dir.path().join("live");
        fs::create_dir_all(&wt).unwrap();
        open_run(&ledger, "live", &wt, "opencode");
        let stamp = || {
            let file = fs::metadata(ledger.runs_path()).unwrap();
            (file.ino(), file.mtime(), file.mtime_nsec())
        };
        let before = stamp();

        assert_eq!(ledger.reconcile(3000).unwrap(), 0);
        assert_eq!(stamp(), before);
    }

    #[test]
    fn an_import_saves_the_details_it_adds_to_a_recorded_run() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let wt = dir.path().join("live");
        fs::create_dir_all(&wt).unwrap();
        open_run(&ledger, "live", &wt, "opencode");
        assert_eq!(ledger.load().unwrap()[0].last_status, None);
        let mut agent = sample_agent(wt, None, None);
        agent.status = Some(crate::multiplexer::AgentStatus::Done);

        assert_eq!(ledger.backfill_once(&[agent], None).unwrap(), 0);
        let runs = ledger.load().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].last_status.as_deref(), Some("done"));
    }

    #[test]
    fn reconcile_ends_imported_runs_once_their_worktree_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let wt_live = dir.path().join("proj__worktrees/task-2");
        fs::create_dir_all(&wt_live).unwrap();
        let fleet_path = dir.path().join("fleet-route.json");
        let fleet_json = serde_json::json!({
            "workers": [{
                "name": "task-1",
                "path": dir.path().join("proj__worktrees/task-1"),
                "harness": "copilot",
                "spawnedAt": "2026-12-12T10:00:00Z"
            }]
        });
        fs::write(&fleet_path, fleet_json.to_string()).unwrap();
        let live = [sample_agent(wt_live.clone(), None, None)];
        ledger.backfill_once(&live, Some(&fleet_path)).unwrap();
        let noticed_at = now_unix_secs();

        assert_eq!(ledger.reconcile(noticed_at).unwrap(), 1);
        fs::remove_dir_all(&wt_live).unwrap();
        assert_eq!(ledger.reconcile(noticed_at).unwrap(), 1);

        let runs = ledger.load().unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().all(|run| run.ended_at == Some(noticed_at)));
        assert!(
            runs.iter()
                .all(|run| run.end_source == Some(EndSource::Reconciled))
        );
    }

    fn publishing_ledger(state: &Path) -> RunLedger {
        RunLedger::at(state.to_path_buf())
            .with_event_instance(format!("no-broker-{}", state.display()))
    }

    fn start_run(ledger: &RunLedger, id: &str, worktree: &Path) {
        ledger
            .record_start(RunStartInput {
                id: Some(id.into()),
                handle: Some("handle".into()),
                ..run_input(worktree, None)
            })
            .unwrap();
    }

    fn ended_events(state: &Path) -> Vec<RunEndedPayload> {
        crate::events::EventLog::new(state, crate::events::DEFAULT_MAX_LOG_BYTES)
            .read_all(Topic::CostsRuns)
            .into_iter()
            .inspect(|event| assert_eq!(event.kind, "ended"))
            .map(|event| serde_json::from_value(event.payload).unwrap())
            .collect()
    }

    fn ended(run_id: &str, ended_at: u64) -> RunEndedPayload {
        RunEndedPayload {
            run_id: run_id.into(),
            project: "repo".into(),
            ended_at,
        }
    }

    type Writer = fn(&RunLedger, &Path);

    const ENDING_WRITERS: [(&str, Writer); 4] = [
        ("replaced by a new run", |ledger, wt| {
            let input = RunStartInput {
                started_at: 2000,
                ..run_input(wt, None)
            };
            ledger.record_start(input).unwrap();
        }),
        ("handle end", |ledger, wt| {
            ledger.record_handle_end(wt, "handle", 2000).unwrap();
        }),
        ("end with title", |ledger, wt| {
            ledger
                .record_end_with_title(wt, 2000, Some("done"), None)
                .unwrap();
        }),
        ("reconcile", |ledger, _| {
            ledger.reconcile(2000).unwrap();
        }),
    ];

    #[test]
    fn every_writer_that_ends_a_run_publishes_one_event_for_it() {
        for (name, end) in ENDING_WRITERS {
            let dir = tempfile::tempdir().unwrap();
            let ledger = publishing_ledger(dir.path());
            let wt = dir.path().join("gone");
            start_run(&ledger, "run-1", &wt);
            assert_eq!(ended_events(dir.path()), [], "{name}");

            end(&ledger, &wt);

            assert_eq!(ended_events(dir.path()), [ended("run-1", 2000)], "{name}");
        }
    }

    #[test]
    fn a_run_that_already_ended_is_not_published_again() {
        for (name, end_again) in ENDING_WRITERS {
            let dir = tempfile::tempdir().unwrap();
            let ledger = publishing_ledger(dir.path());
            let wt = dir.path().join("gone");
            start_run(&ledger, "run-1", &wt);
            ledger.record_end(&wt, 1500, None).unwrap();

            end_again(&ledger, &wt);

            assert_eq!(ended_events(dir.path()), [ended("run-1", 1500)], "{name}");
        }
    }

    #[test]
    fn one_write_that_ends_two_runs_publishes_both() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = publishing_ledger(dir.path());
        start_run(&ledger, "run-1", &dir.path().join("gone-1"));
        start_run(&ledger, "run-2", &dir.path().join("gone-2"));

        ledger.reconcile(2000).unwrap();

        assert_eq!(
            ended_events(dir.path()),
            [ended("run-1", 2000), ended("run-2", 2000)]
        );
    }

    #[test]
    fn writes_that_leave_a_run_open_publish_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = publishing_ledger(dir.path());
        let wt = dir.path().join("wt");
        let moved = dir.path().join("moved");
        start_run(&ledger, "run-1", &wt);

        ledger.record_status(&wt, "done", None, None).unwrap();
        ledger.relocate(&wt, &moved).unwrap();
        ledger
            .record_usage(&moved, &report_with_cost(&moved, "1.5"))
            .unwrap();
        ledger.backfill_once(&[], None).unwrap();

        assert_eq!(ended_events(dir.path()), []);
        assert_eq!(ledger.load().unwrap()[0].ended_at, None);
    }

    #[test]
    fn backfill_creates_the_ledger_even_with_nothing_to_import() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());

        assert_eq!(ledger.backfill_once(&[], None).unwrap(), 0);

        assert!(ledger.runs_path().exists());
    }

    #[test]
    fn a_relocated_run_stays_open() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let old = dir.path().join("old");
        let new = dir.path().join("new");
        fs::create_dir_all(&old).unwrap();
        open_run(&ledger, "run-1", &old, "opencode");
        let old = canonical_ledger_path(&old);
        fs::rename(&old, &new).unwrap();

        ledger.relocate(&old, &new).unwrap();

        assert_eq!(ledger.reconcile(3000).unwrap(), 0);
        let runs = ledger.load().unwrap();
        assert_eq!(runs[0].worktree_path, canonical_ledger_path(&new));
    }

    #[test]
    fn reconcile_leaves_a_run_open_when_its_path_cannot_be_checked() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let file = dir.path().join("file");
        fs::write(&file, "").unwrap();
        open_run(&ledger, "run-1", &file.join("worktree"), "opencode");

        assert_eq!(ledger.reconcile(3000).unwrap(), 0);
    }

    #[test]
    fn an_unknown_end_source_survives_a_rewrite() {
        let row = r#"{"id":"a","project":"demo","worktree_path":"/tmp/demo","branch":"main","started_at":1,"ended_at":2,"end_source":"later"}"#;
        let run: RunRecord = serde_json::from_str(row).unwrap();

        assert_eq!(run.end_source, Some(EndSource::Other("later".into())));
        assert_eq!(serde_json::to_string(&run).unwrap(), row);
    }

    fn report_with_cost(cwd: &Path, cost_usd: &str) -> CostReport {
        let json = serde_json::json!({
            "schema_version": 1,
            "entries": [{
                "cwd": cwd,
                "input": 10,
                "output": 20,
                "cache_read": 30,
                "cache_write": 40,
                "cost_usd": serde_json::from_str::<serde_json::Value>(cost_usd).unwrap(),
            }],
        });
        crate::costs::source::parse_cost_report(&json.to_string()).unwrap()
    }

    fn ended_run(state: &Path) -> (RunLedger, PathBuf) {
        let ledger = RunLedger::at(state.to_path_buf());
        let wt = state.join("wt");
        ledger
            .record_start(RunStartInput {
                id: Some("run-1".into()),
                project: "repo".into(),
                repo: None,
                worktree_path: wt.clone(),
                branch: "feat/a".into(),
                handle: None,
                label: None,
                agent_command: None,
                overrides: RunMetaOverrides::default(),
                spawned_by: None,
                bot: None,
                started_at: 1000,
            })
            .unwrap();
        ledger.record_end(&wt, 2000, None).unwrap();
        (ledger, wt)
    }

    fn written_row(ledger: &RunLedger) -> serde_json::Value {
        serde_json::from_str(fs::read_to_string(ledger.runs_path()).unwrap().trim()).unwrap()
    }

    #[test]
    fn cost_is_read_after_the_end_is_saved_and_without_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, wt) = ended_run(dir.path());
        ledger
            .record_start(RunStartInput {
                id: Some("run-2".into()),
                project: "repo".into(),
                repo: None,
                worktree_path: wt.clone(),
                branch: "feat/a".into(),
                handle: None,
                label: None,
                agent_command: None,
                overrides: RunMetaOverrides::default(),
                spawned_by: None,
                bot: None,
                started_at: 3000,
            })
            .unwrap();

        end_removed_run(&ledger, &wt, 4000, None, None, || {
            assert_eq!(ledger.load().unwrap()[1].ended_at, Some(4000));
            LedgerLock::acquire(dir.path()).unwrap();
            None
        });

        assert_eq!(ledger.load().unwrap()[1].usage, None);
    }

    #[test]
    fn ended_run_row_holds_tokens_and_cost() {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, wt) = ended_run(dir.path());

        ledger
            .record_usage(&wt, &report_with_cost(&wt, "1.5"))
            .unwrap();

        let row = written_row(&ledger);
        assert_eq!(row["input"], 10);
        assert_eq!(row["output"], 20);
        assert_eq!(row["cache_read"], 30);
        assert_eq!(row["cache_write"], 40);
        assert_eq!(row["cost_usd"], 1.5);
        assert_eq!(row["price_known"], true);
    }

    #[test]
    fn unpriced_model_is_recorded_as_price_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, wt) = ended_run(dir.path());

        ledger
            .record_usage(&wt, &report_with_cost(&wt, "null"))
            .unwrap();

        let row = written_row(&ledger);
        assert_eq!(row["price_known"], false);
        assert!(row.get("cost_usd").is_none());
        assert_eq!(row["input"], 10);
    }

    #[test]
    fn run_without_cost_entries_gets_no_usage_fields() {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, wt) = ended_run(dir.path());

        ledger
            .record_usage(&wt, &report_with_cost(Path::new("/elsewhere"), "1.5"))
            .unwrap();

        assert!(written_row(&ledger).get("price_known").is_none());
    }

    #[test]
    fn removal_records_usage_of_a_run_ended_earlier() {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, wt) = ended_run(dir.path());

        end_removed_run(&ledger, &wt, 4000, None, None, || {
            Some(report_with_cost(&wt, "1.5"))
        });

        assert_eq!(written_row(&ledger)["cost_usd"], 1.5);
    }

    #[test]
    fn closing_a_window_records_no_usage() {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, wt) = ended_run(dir.path());

        record_run_end_at_best_effort(dir.path(), &wt, 4000, None, None);

        assert_eq!(ledger.load().unwrap()[0].usage, None);
    }

    #[test]
    fn run_sharing_a_cost_entry_with_another_run_gets_no_usage() {
        let dir = tempfile::tempdir().unwrap();
        let (ledger, wt) = ended_run(dir.path());
        ledger
            .record_start(RunStartInput {
                id: Some("run-2".into()),
                project: "repo".into(),
                repo: None,
                worktree_path: wt.clone(),
                branch: "feat/a".into(),
                handle: None,
                label: None,
                agent_command: None,
                overrides: RunMetaOverrides::default(),
                spawned_by: None,
                bot: None,
                started_at: 3000,
            })
            .unwrap();
        let mut report = report_with_cost(&wt, "1.5");
        let own = report.entries[0].clone();
        report.entries[0].first_at = Some("1970-01-01T00:20:00Z".into());
        report.entries[0].last_at = Some("1970-01-01T01:00:00Z".into());
        let mut early = own;
        early.first_at = Some("1970-01-01T00:55:00Z".into());
        early.last_at = early.first_at.clone();
        report.entries.push(early);

        end_removed_run(&ledger, &wt, 4000, None, None, || Some(report));

        let runs = ledger.load().unwrap();
        assert!(runs.iter().all(|run| run.usage.is_none()));
    }

    #[test]
    fn row_from_before_usage_fields_still_parses() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = RunLedger::at(dir.path().to_path_buf());
        let old = r#"{"id":"old-1","project":"repo","worktree_path":"/repo/wt","branch":"feat/a","started_at":100,"ended_at":200,"last_status":"done"}"#;
        fs::write(ledger.runs_path(), format!("{old}\n")).unwrap();

        let runs = ledger.load().unwrap();

        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].ended_at, Some(200));
        assert_eq!(runs[0].usage, None);
    }
}
