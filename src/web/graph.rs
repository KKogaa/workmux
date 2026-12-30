use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use anyhow::Result;
use serde::Serialize;

use crate::command::dashboard::graph::{self, Child, NodeId, ORCHESTRATOR_ROLE, Root, RootKind};
use crate::command::dashboard::grouping::{self, OrchestratorWindow};
use crate::command::dashboard::row_meta::{self, CachedRunsIndex, RunRoleModel, RunsIndex};
use crate::command::dashboard::run_history::{EndedRun, RunHistory};
use crate::command::orchestrator_lifecycle;
use crate::config::Config;
use crate::costs::RunLedger;
use crate::git;
use crate::github::{self, BranchQueryRequest, BranchSummary, CheckState, CheckSummary, PrSummary};
use crate::multiplexer::{AgentPane, AgentStatus, Multiplexer};
use crate::web::agents::AgentCard;
use crate::web::pr::PR_TTL;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GraphResponse {
    pub generated_at: u64,
    pub history_error: Option<String>,
    pub teams: Vec<Team>,
}

impl GraphResponse {
    pub fn without_clock(&self) -> Self {
        let mut copy = self.clone();
        copy.generated_at = 0;
        copy
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Team {
    pub id: String,
    pub kind: TeamKind,
    pub orchestrator: Option<Run>,
    pub agents: Vec<Run>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TeamKind {
    Orchestrator,
    None,
    Unknown,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Run {
    pub id: String,
    pub pane_id: Option<String>,
    pub name: String,
    pub project: String,
    pub branch: Option<String>,
    pub role: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub task: Option<String>,
    pub status: RunStatus,
    pub stale: bool,
    pub status_since: Option<u64>,
    pub waiting_reason: Option<String>,
    pub last_status: Option<String>,
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    pub spawned_by: Option<Spawner>,
    pub spawn_number: Option<usize>,
    pub can_send_keys: bool,
    pub pr: Option<Pr>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Spawner {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Working,
    Waiting,
    Check,
    Done,
    Idle,
    Ended,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Pr {
    pub number: u32,
    pub url: Option<String>,
    pub state: PrState,
    pub is_draft: bool,
    pub checks: Option<Checks>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Checks {
    pub state: ChecksState,
    pub passed: Option<u32>,
    pub total: Option<u32>,
    pub failing_name: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChecksState {
    Pass,
    Fail,
    Pending,
}

pub struct GraphInputs {
    pub now: u64,
    pub orchestrator_base: String,
    pub agents: Vec<AgentPane>,
    pub cards: HashMap<String, AgentCard>,
    pub windows: Vec<OrchestratorWindow>,
    pub meta: HashMap<String, RunRoleModel>,
    pub branches: HashMap<String, String>,
    pub running_prs: HashMap<String, BranchSummary>,
    pub ended_prs: HashMap<(PathBuf, String), BranchSummary>,
    pub runs_index: Option<RunsIndex>,
    pub history: RunHistory,
    pub history_error: Option<String>,
}

struct EndedPrEntry {
    at: Instant,
    summary: Option<BranchSummary>,
}

#[derive(Default)]
struct EndedPrState {
    entries: HashMap<(PathBuf, String), EndedPrEntry>,
    in_flight: bool,
}

#[derive(Default)]
struct EndedPrs {
    state: Arc<Mutex<EndedPrState>>,
}

impl EndedPrs {
    fn snapshot_and_refresh(
        &self,
        wanted: &[(PathBuf, String)],
        now: Instant,
        fetch: impl FnOnce(Vec<BranchQueryRequest>) -> HashMap<PathBuf, github::BranchQueryOutcome>
        + Send
        + 'static,
    ) -> HashMap<(PathBuf, String), BranchSummary> {
        let mut by_repo: HashMap<PathBuf, Vec<String>> = HashMap::new();
        let mut snapshot = HashMap::new();

        let should_spawn = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            for (repo, branch) in wanted {
                if is_default_branch(branch) {
                    continue;
                }
                let key = (repo.clone(), branch.clone());
                let cached = state.entries.get(&key);
                if let Some(summary) = cached.and_then(|e| e.summary.clone()) {
                    snapshot.insert(key.clone(), summary);
                }
                let stale = match cached {
                    None => true,
                    Some(entry) if is_final_pr(entry.summary.as_ref()) => false,
                    Some(entry) => now.saturating_duration_since(entry.at) >= PR_TTL,
                };
                if stale && !state.in_flight {
                    by_repo
                        .entry(repo.clone())
                        .or_default()
                        .push(branch.clone());
                }
            }
            if !state.in_flight && !by_repo.is_empty() {
                state.in_flight = true;
                true
            } else {
                false
            }
        };

        if should_spawn {
            let requests: Vec<BranchQueryRequest> = by_repo
                .into_iter()
                .map(|(repo_root, branches)| BranchQueryRequest {
                    repo_key: repo_root.clone(),
                    repo_root,
                    branches,
                    wanted: Default::default(),
                })
                .collect();
            let shared = Arc::clone(&self.state);
            std::thread::spawn(move || {
                let _guard = InFlightGuard(Arc::clone(&shared));
                let outcomes = fetch(requests);
                let finished_at = Instant::now();
                let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
                for (repo, outcome) in outcomes {
                    record_outcome(&mut state, &repo, outcome, finished_at);
                }
            });
        }

        snapshot
    }
}

struct InFlightGuard(Arc<Mutex<EndedPrState>>);

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .in_flight = false;
    }
}

fn record_outcome(
    state: &mut EndedPrState,
    repo: &Path,
    outcome: github::BranchQueryOutcome,
    finished_at: Instant,
) {
    for (branch, summary) in outcome.answered {
        state.entries.insert(
            (repo.to_path_buf(), branch),
            EndedPrEntry {
                at: finished_at,
                summary: Some(summary),
            },
        );
    }
    for branch in outcome.requested {
        state
            .entries
            .entry((repo.to_path_buf(), branch))
            .or_insert(EndedPrEntry {
                at: finished_at,
                summary: None,
            });
    }
}

fn kept_ended_prs(
    history: &RunHistory,
    windows: &[OrchestratorWindow],
    now: u64,
) -> Vec<(PathBuf, String)> {
    let live_ids: HashSet<&str> = windows
        .iter()
        .filter(|w| w.running)
        .filter_map(|w| w.id.as_deref())
        .collect();
    let mut seen = HashSet::new();
    history
        .ended
        .iter()
        .filter(|run| {
            let live_spawner = run
                .spawned_by
                .as_ref()
                .is_some_and(|by| live_ids.contains(by.id.as_str()));
            live_spawner || now.saturating_sub(run.ended_at) <= graph::ENDED_KEPT_SECS
        })
        .filter_map(|run| Some((run.repo.clone()?, run.branch.clone())))
        .filter(|key| seen.insert(key.clone()))
        .collect()
}

fn is_final_pr(summary: Option<&BranchSummary>) -> bool {
    summary
        .and_then(|s| s.pr.as_ref())
        .is_some_and(|pr| matches!(pr.state.to_ascii_uppercase().as_str(), "MERGED" | "CLOSED"))
}

fn is_default_branch(branch: &str) -> bool {
    matches!(branch, "main" | "master")
}

#[derive(Default)]
pub struct GraphSource {
    runs: Mutex<CachedRunsIndex>,
    prs: EndedPrs,
}

impl GraphSource {
    pub fn read(
        &self,
        mux: &dyn Multiplexer,
        agents: Vec<AgentPane>,
        cards: &[AgentCard],
        config: &Config,
        now: u64,
    ) -> Result<GraphResponse> {
        let live_panes = mux.get_all_live_pane_info()?;
        let orch_ids = mux.orchestrator_window_ids();
        let orch_base = config.orchestrator.window_name().to_string();
        let windows = grouping::orchestrator_windows(&live_panes, &orch_ids, &orch_base);

        let (runs_index, history, history_error) = self.load_history();
        let meta = describe_agents(mux, &agents, &windows, runs_index.as_ref());
        let (branches, running_prs) = load_running_prs(&agents);
        let ended_wanted = kept_ended_prs(&history, &windows, now);
        let ended_prs = self.prs.snapshot_and_refresh(
            &ended_wanted,
            Instant::now(),
            github::list_branch_summaries_batch,
        );

        let card_map = cards
            .iter()
            .map(|card| (card.pane_id.clone(), card.clone()))
            .collect();

        let inputs = GraphInputs {
            now,
            orchestrator_base: orch_base,
            agents,
            cards: card_map,
            windows,
            meta,
            branches,
            running_prs,
            ended_prs,
            runs_index,
            history,
            history_error,
        };
        Ok(graph(&inputs))
    }

    pub fn with_parents(
        &self,
        mux: &dyn Multiplexer,
        mut agents: Vec<AgentPane>,
        config: &Config,
    ) -> Result<Vec<AgentPane>> {
        let live_panes = mux.get_all_live_pane_info()?;
        let orch_ids = mux.orchestrator_window_ids();
        let orch_base = config.orchestrator.window_name().to_string();
        let windows = grouping::orchestrator_windows(&live_panes, &orch_ids, &orch_base);
        let (runs_index, history, _) = self.load_history();
        if let Some(runs_index) = runs_index.as_ref() {
            graph::attach_open_parents(&mut agents, &windows, runs_index, &history);
        }
        Ok(agents)
    }

    fn load_history(&self) -> (Option<RunsIndex>, RunHistory, Option<String>) {
        let mut cache = self.runs.lock().unwrap_or_else(PoisonError::into_inner);
        let ledger = match RunLedger::open_default() {
            Ok(ledger) => ledger,
            Err(error) => {
                cache.invalidate();
                return (None, RunHistory::default(), Some(format!("{error:#}")));
            }
        };
        cache.refresh(&ledger);
        if let Some(error) = cache.error() {
            let reason = error.to_string();
            cache.invalidate();
            return (None, RunHistory::default(), Some(reason));
        }
        (Some(cache.index().clone()), cache.history().clone(), None)
    }
}

fn describe_agents(
    mux: &dyn Multiplexer,
    agents: &[AgentPane],
    windows: &[OrchestratorWindow],
    runs_index: Option<&RunsIndex>,
) -> HashMap<String, RunRoleModel> {
    let orch_panes: HashSet<&str> = windows
        .iter()
        .flat_map(|w| w.panes.iter().map(String::as_str))
        .collect();
    let mut meta = HashMap::with_capacity(agents.len());
    for agent in agents {
        let is_orch = orch_panes.contains(agent.pane_id.as_str());
        let orch_meta = is_orch
            .then(|| mux.pane_orchestrator_meta(&agent.pane_id))
            .flatten();
        let described =
            row_meta::describe(mux, agent, is_orch, orch_meta.as_ref(), runs_index, None);
        meta.insert(agent.pane_id.clone(), described);
    }
    meta
}

fn load_running_prs(
    agents: &[AgentPane],
) -> (HashMap<String, String>, HashMap<String, BranchSummary>) {
    let pr_cache = github::load_pr_cache();
    let check_cache = github::load_check_cache();
    let mut branches = HashMap::new();
    let mut summaries = HashMap::new();

    for agent in agents {
        if agent.remote.is_some() {
            continue;
        }
        let Ok(branch) = git::get_current_branch_in(&agent.path) else {
            continue;
        };
        branches.insert(agent.pane_id.clone(), branch.clone());
        if is_default_branch(&branch) {
            continue;
        }
        let Ok(repo_key) = git::get_repository_key_in(Some(&agent.path)) else {
            continue;
        };
        let pr = pr_cache
            .get(&repo_key)
            .and_then(|by_branch| by_branch.get(&branch))
            .cloned();
        let checks = check_cache
            .get(&repo_key)
            .and_then(|by_branch| by_branch.get(&branch))
            .cloned();
        if pr.is_some() || checks.is_some() {
            summaries.insert(agent.pane_id.clone(), BranchSummary { pr, checks });
        }
    }
    (branches, summaries)
}

pub fn graph(inputs: &GraphInputs) -> GraphResponse {
    let mut agents = inputs.agents.clone();
    let links = inputs
        .runs_index
        .as_ref()
        .map(|runs_index| {
            graph::attach_open_parents(&mut agents, &inputs.windows, runs_index, &inputs.history)
        })
        .unwrap_or_default();

    let candidates: Vec<AgentPane> = agents
        .iter()
        .filter(|agent| {
            inputs
                .windows
                .iter()
                .any(|window| window.panes.contains(&agent.pane_id))
        })
        .cloned()
        .collect();

    let describe = |agent: &AgentPane| match inputs.cards.get(&agent.pane_id) {
        Some(card) => (card.worktree.clone(), card.project.clone()),
        None => (agent.window_name.clone(), String::new()),
    };

    let mut tree = graph::build(agents, &candidates, &inputs.windows, describe, |_| true);
    if inputs.history_error.is_none()
        && let Some(runs_index) = &inputs.runs_index
    {
        tree.set_open_runs(|agent| runs_index.open_run(&agent.path).map(str::to_string));
        tree.add_ended(&inputs.history, &inputs.windows, inputs.now);
        tree.date_ended_roots(&inputs.history);
        tree.order_by_start(|agent| runs_index.started_at(&agent.path));
    }
    tree.nest(&links);
    tree.label_projects();

    let mut used_ids = HashSet::new();
    let teams = tree
        .roots
        .iter()
        .map(|root| build_team(root, inputs, &mut used_ids))
        .collect();

    GraphResponse {
        generated_at: inputs.now,
        history_error: inputs.history_error.clone(),
        teams,
    }
}

fn team_identity(root: &Root, has_history_error: bool) -> (String, TeamKind) {
    match &root.id {
        NodeId::Orchestrator(key) => (format!("orchestrator:{key}"), TeamKind::Orchestrator),
        NodeId::NoOrchestrator if has_history_error => ("unknown".to_string(), TeamKind::Unknown),
        _ => ("none".to_string(), TeamKind::None),
    }
}

fn build_team(root: &Root, inputs: &GraphInputs, used_ids: &mut HashSet<String>) -> Team {
    let has_history_error = inputs.history_error.is_some();
    let (id, kind) = team_identity(root, has_history_error);
    let orchestrator = (kind == TeamKind::Orchestrator)
        .then(|| build_orchestrator_run(root, &id, inputs, used_ids));
    let spawner = (kind == TeamKind::Orchestrator).then(|| Spawner {
        id: id.clone(),
        name: orchestrator
            .as_ref()
            .map_or_else(|| root.name.clone(), |orch| orch.name.clone()),
    });

    let mut agents: Vec<Run> = (0..root.child_count())
        .map(|index| {
            let spawn_number = (kind == TeamKind::Orchestrator)
                .then(|| root.number(index))
                .flatten();
            match root.child(index) {
                Child::Running(child) => build_running_run(
                    &child.agent,
                    &child.name,
                    &child.project,
                    child.open_run_id.as_deref(),
                    spawner.clone(),
                    spawn_number,
                    inputs,
                    used_ids,
                ),
                Child::Ended(ended) => {
                    build_ended_run(ended, spawner.clone(), spawn_number, inputs, used_ids)
                }
            }
        })
        .collect();
    name_parent_agents(root, &mut agents);

    Team {
        id,
        kind,
        orchestrator,
        agents,
    }
}

fn name_parent_agents(root: &Root, agents: &mut [Run]) {
    let spawners: Vec<(usize, Spawner)> = (0..agents.len())
        .filter_map(|index| {
            let parent = &agents[root.parent_of(index)?];
            let spawner = Spawner {
                id: parent.id.clone(),
                name: parent.name.clone(),
            };
            Some((index, spawner))
        })
        .collect();
    spawners
        .into_iter()
        .for_each(|(index, spawner)| agents[index].spawned_by = Some(spawner));
}

fn build_orchestrator_run(
    root: &Root,
    id: &str,
    inputs: &GraphInputs,
    used_ids: &mut HashSet<String>,
) -> Run {
    used_ids.insert(id.to_string());
    let agent = root.agent.as_ref();
    let card = agent.and_then(|a| inputs.cards.get(&a.pane_id));
    let project = card.map_or_else(|| root.project.clone(), |card| card.project.clone());
    let (meta_role, model, effort) = agent
        .and_then(|a| inputs.meta.get(&a.pane_id))
        .cloned()
        .unwrap_or_default();
    let status = match (root.kind, agent) {
        (RootKind::Ended, _) => RunStatus::Ended,
        (RootKind::Live, Some(a))
            if orchestrator_lifecycle::is_idle(a, &inputs.orchestrator_base) =>
        {
            RunStatus::Idle
        }
        (RootKind::Live, Some(a)) => status_of(a.status),
        _ => RunStatus::Idle,
    };
    let started_at = if inputs.history_error.is_some() {
        None
    } else {
        inputs.history.started_by_handle.get(&root.name).copied()
    };
    let branch = agent.and_then(|a| inputs.branches.get(&a.pane_id)).cloned();
    let pr =
        agent.and_then(|a| pr_from_summary(inputs.running_prs.get(&a.pane_id), branch.as_deref()));
    let task = match agent {
        Some(a) => non_empty_task([
            card.and_then(|c| c.summary.as_deref()),
            inputs
                .running_prs
                .get(&a.pane_id)
                .and_then(|s| s.pr.as_ref())
                .map(|p| p.title.as_str()),
            a.prompt.as_deref(),
            branch.as_deref(),
        ]),
        None => None,
    };
    Run {
        id: id.to_string(),
        pane_id: agent.map(|a| a.pane_id.clone()),
        name: root.name.clone(),
        project,
        branch,
        role: meta_role.or_else(|| Some(ORCHESTRATOR_ROLE.to_string())),
        model,
        effort,
        task,
        status,
        stale: root.kind == RootKind::Live && card.is_some_and(|c| c.stale),
        status_since: (root.kind == RootKind::Live)
            .then(|| agent.and_then(|a| a.status_ts))
            .flatten(),
        waiting_reason: agent.and_then(|a| a.waiting_reason.clone()),
        last_status: None,
        started_at,
        ended_at: root.ended_at,
        spawned_by: None,
        spawn_number: None,
        can_send_keys: root.kind == RootKind::Live && card.is_some_and(|c| c.can_send_keys),
        pr,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_running_run(
    agent: &AgentPane,
    name: &str,
    project: &str,
    open_run_id: Option<&str>,
    spawned_by: Option<Spawner>,
    spawn_number: Option<usize>,
    inputs: &GraphInputs,
    used_ids: &mut HashSet<String>,
) -> Run {
    let id = claim_agent_id(open_run_id, &agent.pane_id, used_ids);
    let card = inputs.cards.get(&agent.pane_id);
    let (role, model, effort) = inputs.meta.get(&agent.pane_id).cloned().unwrap_or_default();
    let branch = inputs.branches.get(&agent.pane_id).cloned();
    let summary = inputs.running_prs.get(&agent.pane_id);
    let pr = pr_from_summary(summary, branch.as_deref());
    let task = non_empty_task([
        card.and_then(|c| c.summary.as_deref()),
        summary
            .and_then(|s| s.pr.as_ref())
            .map(|p| p.title.as_str()),
        agent.prompt.as_deref(),
        branch.as_deref(),
    ]);
    let started_at = if inputs.history_error.is_some() {
        None
    } else {
        inputs
            .runs_index
            .as_ref()
            .and_then(|idx| idx.started_at(&agent.path))
    };

    Run {
        id,
        pane_id: Some(agent.pane_id.clone()),
        name: name.to_string(),
        project: project.to_string(),
        branch,
        role,
        model,
        effort,
        task,
        status: status_of(agent.status),
        stale: card.is_some_and(|c| c.stale),
        status_since: agent.status_ts,
        waiting_reason: agent.waiting_reason.clone(),
        last_status: None,
        started_at,
        ended_at: None,
        spawned_by,
        spawn_number,
        can_send_keys: card.is_some_and(|c| c.can_send_keys),
        pr,
    }
}

fn build_ended_run(
    ended: &EndedRun,
    spawned_by: Option<Spawner>,
    spawn_number: Option<usize>,
    inputs: &GraphInputs,
    used_ids: &mut HashSet<String>,
) -> Run {
    let id = format!("run:{}", ended.id);
    used_ids.insert(id.clone());
    let pr = ended
        .repo
        .as_ref()
        .and_then(|repo| inputs.ended_prs.get(&(repo.clone(), ended.branch.clone())))
        .and_then(|summary| pr_from_summary(Some(summary), Some(ended.branch.as_str())));

    Run {
        id,
        pane_id: None,
        name: ended.name.clone(),
        project: ended.project.clone(),
        branch: Some(ended.branch.clone()),
        role: ended.role.clone(),
        model: ended.model.clone(),
        effort: ended.effort.clone(),
        task: (!ended.task.is_empty()).then(|| ended.task.clone()),
        status: RunStatus::Ended,
        stale: false,
        status_since: None,
        waiting_reason: None,
        last_status: ended.last_status.clone(),
        started_at: (ended.started_at > 0).then_some(ended.started_at),
        ended_at: Some(ended.ended_at),
        spawned_by,
        spawn_number,
        can_send_keys: false,
        pr,
    }
}

fn claim_agent_id(
    open_run_id: Option<&str>,
    pane_id: &str,
    used_ids: &mut HashSet<String>,
) -> String {
    if let Some(run_id) = open_run_id {
        let candidate = format!("run:{run_id}");
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
    }
    let fallback = format!("pane:{pane_id}");
    used_ids.insert(fallback.clone());
    fallback
}

fn status_of(status: Option<AgentStatus>) -> RunStatus {
    match status {
        Some(AgentStatus::Working) => RunStatus::Working,
        Some(AgentStatus::Waiting) => RunStatus::Waiting,
        Some(AgentStatus::Check) => RunStatus::Check,
        Some(AgentStatus::Done) => RunStatus::Done,
        None => RunStatus::Idle,
    }
}

fn non_empty_task<'a>(candidates: impl IntoIterator<Item = Option<&'a str>>) -> Option<String> {
    let text = graph::first_task(candidates);
    (!text.is_empty()).then_some(text)
}

fn pr_from_summary(summary: Option<&BranchSummary>, branch: Option<&str>) -> Option<Pr> {
    if branch.is_some_and(is_default_branch) {
        return None;
    }
    let summary = summary?;
    let pr: &PrSummary = summary.pr.as_ref()?;
    let state = match pr.state.to_ascii_uppercase().as_str() {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => PrState::Open,
    };
    let checks = summary
        .checks
        .as_ref()
        .filter(|check| branch.is_none_or(|b| check.should_display_for_branch(b)))
        .map(checks_of)
        .or_else(|| {
            pr.checks.as_ref().map(|state| {
                let meta = pr.check_meta.as_ref();
                checks_from_state(state, meta.and_then(|m| m.failing_name.clone()))
            })
        });
    Some(Pr {
        number: pr.number,
        url: pr.url.clone(),
        state,
        is_draft: pr.is_draft,
        checks,
    })
}

fn checks_of(summary: &CheckSummary) -> Checks {
    checks_from_state(
        &summary.state,
        summary.meta.as_ref().and_then(|m| m.failing_name.clone()),
    )
}

fn checks_from_state(state: &CheckState, failing_name: Option<String>) -> Checks {
    match state {
        CheckState::Success => Checks {
            state: ChecksState::Pass,
            passed: None,
            total: None,
            failing_name: None,
        },
        CheckState::Failure { passed, total } => Checks {
            state: ChecksState::Fail,
            passed: Some(*passed),
            total: Some(*total),
            failing_name,
        },
        CheckState::Pending { passed, total } => Checks {
            state: ChecksState::Pending,
            passed: Some(*passed),
            total: Some(*total),
            failing_name: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::costs::RunRecord;
    use crate::github::CheckMeta;
    use crate::multiplexer::OrchestratorRef;

    fn agent(pane_id: &str, window: &str, path: &str, status: Option<&str>) -> AgentPane {
        serde_json::from_value(serde_json::json!({
            "session": "main",
            "window_name": window,
            "pane_id": pane_id,
            "path": path,
            "status": status,
            "status_ts": 100,
        }))
        .unwrap()
    }

    fn card_for(pane_id: &str, project: &str, worktree: &str, stale: bool) -> AgentCard {
        AgentCard {
            pane_id: pane_id.to_string(),
            project: project.to_string(),
            worktree: worktree.to_string(),
            session: "main".to_string(),
            window_name: worktree.to_string(),
            agent_kind: Some("claude".to_string()),
            status: "working",
            stale,
            elapsed_secs: Some(10),
            title: None,
            role: None,
            item: None,
            runtime: None,
            summary: Some("Doing work".to_string()),
            waiting_reason: None,
            codemaxxing: false,
            remote_name: None,
            can_send_keys: true,
        }
    }

    fn run_record(value: serde_json::Value) -> RunRecord {
        serde_json::from_value(value).unwrap()
    }

    fn window(id: &str, name: &str, panes: &[&str], running: bool) -> OrchestratorWindow {
        OrchestratorWindow {
            id: Some(id.to_string()),
            name: name.to_string(),
            session: "main".to_string(),
            panes: panes.iter().map(|s| s.to_string()).collect(),
            running,
        }
    }

    fn inputs_with(
        now: u64,
        agents: Vec<AgentPane>,
        cards: Vec<AgentCard>,
        windows: Vec<OrchestratorWindow>,
        records: Vec<RunRecord>,
    ) -> GraphInputs {
        GraphInputs {
            now,
            orchestrator_base: "orchestrator".to_string(),
            agents,
            cards: cards.into_iter().map(|c| (c.pane_id.clone(), c)).collect(),
            windows,
            meta: HashMap::new(),
            branches: HashMap::new(),
            running_prs: HashMap::new(),
            ended_prs: HashMap::new(),
            runs_index: Some(RunsIndex::from_records(&records)),
            history: RunHistory::from_records(&records),
            history_error: None,
        }
    }

    #[test]
    fn full_reply_matches_contract_json_shape() {
        let orch = agent("%1", "orchestrator", "/repo", Some("working"));
        let mut worker = agent("%2", "wm-feat", "/wt/feat", Some("waiting"));
        worker.parent = Some(OrchestratorRef {
            id: "@1".to_string(),
            name: "orchestrator".to_string(),
        });
        worker.waiting_reason = Some("needs approval".to_string());
        let records = vec![
            run_record(serde_json::json!({
                "id": "r-orch",
                "project": "app",
                "worktree_path": "/repo",
                "branch": "main",
                "handle": "orchestrator",
                "agent": "orchestrator",
                "started_at": 10,
                "ended_at": null
            })),
            run_record(serde_json::json!({
                "id": "r-feat",
                "project": "app",
                "worktree_path": "/wt/feat",
                "branch": "feat/a",
                "handle": "feat",
                "agent": "developer",
                "started_at": 20,
                "ended_at": null
            })),
        ];
        let mut inputs = inputs_with(
            200,
            vec![orch, worker],
            vec![
                card_for("%1", "app", "orchestrator", false),
                card_for("%2", "app", "feat", false),
            ],
            vec![window("@1", "orchestrator", &["%1"], true)],
            records,
        );
        inputs.meta.insert(
            "%2".to_string(),
            (
                Some("developer".to_string()),
                Some("sonnet".to_string()),
                Some("high".to_string()),
            ),
        );
        inputs
            .branches
            .insert("%2".to_string(), "feat/a".to_string());

        let json = serde_json::to_value(graph(&inputs)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "generated_at": 200,
                "history_error": null,
                "teams": [{
                    "id": "orchestrator:@1",
                    "kind": "orchestrator",
                    "orchestrator": {
                        "id": "orchestrator:@1",
                        "pane_id": "%1",
                        "name": "orchestrator",
                        "project": "app",
                        "branch": null,
                        "role": "orch",
                        "model": null,
                        "effort": null,
                        "task": "Doing work",
                        "status": "working",
                        "stale": false,
                        "status_since": 100,
                        "waiting_reason": null,
                        "last_status": null,
                        "started_at": 10,
                        "ended_at": null,
                        "spawned_by": null,
                        "spawn_number": null,
                        "can_send_keys": true,
                        "pr": null
                    },
                    "agents": [{
                        "id": "run:r-feat",
                        "pane_id": "%2",
                        "name": "feat",
                        "project": "app",
                        "branch": "feat/a",
                        "role": "developer",
                        "model": "sonnet",
                        "effort": "high",
                        "task": "Doing work",
                        "status": "waiting",
                        "stale": false,
                        "status_since": 100,
                        "waiting_reason": "needs approval",
                        "last_status": null,
                        "started_at": 20,
                        "ended_at": null,
                        "spawned_by": { "id": "orchestrator:@1", "name": "orchestrator" },
                        "spawn_number": 1,
                        "can_send_keys": true,
                        "pr": null
                    }]
                }]
            })
        );
    }

    #[test]
    fn mixes_running_and_ended_in_spawn_order_and_sorts_unknown_start_last() {
        let orch = agent("%1", "orchestrator", "/repo", Some("done"));
        let mut live_early = agent("%2", "wm-early", "/wt/early", Some("working"));
        let mut live_unknown = agent("%3", "wm-unknown", "/wt/unknown", Some("working"));
        for w in [&mut live_early, &mut live_unknown] {
            w.parent = Some(OrchestratorRef {
                id: "@1".to_string(),
                name: "orchestrator".to_string(),
            });
        }
        let records = vec![
            run_record(serde_json::json!({
                "id": "r-early",
                "project": "app",
                "worktree_path": "/wt/early",
                "branch": "feat/early",
                "handle": "early",
                "agent": "developer",
                "started_at": 10,
                "ended_at": null
            })),
            run_record(serde_json::json!({
                "id": "r-mid",
                "project": "app",
                "worktree_path": "/wt/mid",
                "branch": "feat/mid",
                "handle": "mid",
                "agent": "developer",
                "started_at": 20,
                "ended_at": 50,
                "spawned_by": { "id": "@1", "name": "orchestrator" }
            })),
        ];
        let inputs = inputs_with(
            200,
            vec![orch, live_early, live_unknown],
            vec![
                card_for("%1", "app", "orchestrator", false),
                card_for("%2", "app", "early", false),
                card_for("%3", "app", "unknown", true),
            ],
            vec![window("@1", "orchestrator", &["%1"], true)],
            records,
        );

        let reply = graph(&inputs);
        let team = &reply.teams[0];
        assert_eq!(team.orchestrator.as_ref().unwrap().status, RunStatus::Idle);
        let summary: Vec<_> = team
            .agents
            .iter()
            .map(|r| (r.id.as_str(), r.spawn_number, r.status, r.stale))
            .collect();
        assert_eq!(
            summary,
            [
                ("run:r-early", Some(1), RunStatus::Working, false),
                ("run:r-mid", Some(2), RunStatus::Ended, false),
                ("pane:%3", None, RunStatus::Working, true),
            ]
        );
    }

    #[test]
    fn parent_run_places_running_and_ended_under_same_orchestrator_and_unowned_in_none() {
        let orch = agent("%1", "orchestrator", "/repo", Some("working"));
        let running_child = agent("%2", "wm-child", "/wt/child", Some("working"));
        let orphan = agent("%3", "wm-solo", "/wt/solo", Some("working"));
        let records = vec![
            run_record(serde_json::json!({
                "id": "r-orch",
                "project": "app",
                "worktree_path": "/repo",
                "branch": "main",
                "handle": "orchestrator",
                "agent": "orchestrator",
                "started_at": 1,
                "ended_at": null
            })),
            run_record(serde_json::json!({
                "id": "r-child",
                "parent_run_id": "r-orch",
                "project": "app",
                "worktree_path": "/wt/child",
                "branch": "feat/child",
                "handle": "child",
                "agent": "developer",
                "started_at": 10,
                "ended_at": null
            })),
            run_record(serde_json::json!({
                "id": "r-ended-child",
                "parent_run_id": "r-orch",
                "project": "app",
                "worktree_path": "/wt/ended-child",
                "branch": "feat/ended-child",
                "handle": "ended-child",
                "agent": "developer",
                "started_at": 20,
                "ended_at": 30
            })),
            run_record(serde_json::json!({
                "id": "r-solo",
                "project": "app",
                "worktree_path": "/wt/solo",
                "branch": "feat/solo",
                "handle": "solo",
                "agent": "developer",
                "started_at": 5,
                "ended_at": null
            })),
        ];
        let reply = graph(&inputs_with(
            100,
            vec![orch, running_child, orphan],
            vec![
                card_for("%1", "app", "orchestrator", false),
                card_for("%2", "app", "child", false),
                card_for("%3", "app", "solo", false),
            ],
            vec![window("@1", "orchestrator", &["%1"], true)],
            records,
        ));

        assert_eq!(reply.teams.len(), 2);
        let orch_team = &reply.teams[0];
        let ids: Vec<_> = orch_team.agents.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["run:r-child", "run:r-ended-child"]);

        let none_team = &reply.teams[1];
        assert_eq!(none_team.kind, TeamKind::None);
        assert_eq!(none_team.agents[0].spawn_number, None);
        assert_eq!(none_team.agents[0].spawned_by, None);
    }

    #[test]
    fn a_nested_agent_joins_its_orchestrators_team_and_names_its_parent() {
        let orch = agent("%1", "orchestrator", "/repo", Some("working"));
        let mut lead = agent("%2", "wm-lead", "/wt/lead", Some("working"));
        lead.parent = Some(OrchestratorRef {
            id: "@1".to_string(),
            name: "orchestrator".to_string(),
        });
        let sub = agent("%3", "wm-sub", "/wt/sub", Some("working"));
        let record = |id: &str, handle: &str, parent: Option<&str>, ended_at: Option<u64>| {
            run_record(serde_json::json!({
                "id": id,
                "parent_run_id": parent,
                "project": "app",
                "worktree_path": format!("/wt/{handle}"),
                "branch": format!("feat/{handle}"),
                "handle": handle,
                "agent": "developer",
                "started_at": 10,
                "ended_at": ended_at
            }))
        };
        let reply = graph(&inputs_with(
            100,
            vec![orch, lead, sub],
            vec![
                card_for("%1", "app", "orchestrator", false),
                card_for("%2", "app", "lead", false),
                card_for("%3", "app", "sub", false),
            ],
            vec![window("@1", "orchestrator", &["%1"], true)],
            vec![
                record("r-lead", "lead", None, None),
                record("r-sub", "sub", Some("r-lead"), None),
                record("r-done", "done", Some("r-lead"), Some(50)),
            ],
        ));

        assert_eq!(reply.teams.len(), 1);
        let spawners: Vec<_> = reply.teams[0]
            .agents
            .iter()
            .map(|run| {
                (
                    run.id.as_str(),
                    run.spawned_by.as_ref().map(|by| by.id.as_str()),
                )
            })
            .collect();
        assert_eq!(
            spawners,
            [
                ("run:r-done", Some("run:r-lead")),
                ("run:r-lead", Some("orchestrator:@1")),
                ("run:r-sub", Some("run:r-lead")),
            ]
        );
    }

    #[test]
    fn duplicate_open_orchestrator_names_return_null_started_at() {
        let orch = agent("%1", "orchestrator", "/repo", Some("working"));
        let records = vec![
            run_record(serde_json::json!({
                "id": "r-orch-1",
                "project": "app",
                "worktree_path": "/repo1",
                "branch": "main",
                "handle": "orchestrator",
                "agent": "orchestrator",
                "started_at": 10,
                "ended_at": null
            })),
            run_record(serde_json::json!({
                "id": "r-orch-2",
                "project": "app",
                "worktree_path": "/repo2",
                "branch": "main",
                "handle": "orchestrator",
                "agent": "orchestrator",
                "started_at": 20,
                "ended_at": null
            })),
        ];
        let reply = graph(&inputs_with(
            100,
            vec![orch],
            vec![card_for("%1", "app", "orchestrator", false)],
            vec![window("@1", "orchestrator", &["%1"], true)],
            records,
        ));

        assert_eq!(
            reply.teams[0].orchestrator.as_ref().unwrap().started_at,
            None
        );
    }

    #[test]
    fn orchestrators_in_one_worktree_keep_their_own_names() {
        let reply = graph(&inputs_with(
            100,
            vec![
                agent("%1", "orchestrator-notes", "/repo", Some("working")),
                agent("%2", "orchestrator-search", "/repo", Some("working")),
            ],
            vec![
                card_for("%1", "app", "main", false),
                card_for("%2", "app", "main", false),
            ],
            vec![
                window("@1", "orchestrator-notes", &["%1"], true),
                window("@2", "orchestrator-search", &["%2"], true),
            ],
            Vec::new(),
        ));

        let names: Vec<_> = reply
            .teams
            .iter()
            .filter_map(|team| team.orchestrator.as_ref())
            .map(|run| run.name.as_str())
            .collect();
        assert_eq!(names, ["orchestrator-notes", "orchestrator-search"]);
    }

    #[test]
    fn two_agents_in_one_directory_get_unique_ids() {
        let orch = agent("%1", "orchestrator", "/repo", Some("working"));
        let mut a = agent("%2", "wm-a", "/shared", Some("working"));
        let mut b = agent("%3", "wm-b", "/shared", Some("working"));
        for w in [&mut a, &mut b] {
            w.parent = Some(OrchestratorRef {
                id: "@1".to_string(),
                name: "orchestrator".to_string(),
            });
        }
        let records = vec![run_record(serde_json::json!({
            "id": "r-shared",
            "project": "app",
            "worktree_path": "/shared",
            "branch": "feat/shared",
            "handle": "a",
            "agent": "developer",
            "started_at": 10,
            "ended_at": null
        }))];
        let reply = graph(&inputs_with(
            100,
            vec![orch, a, b],
            vec![
                card_for("%1", "app", "orchestrator", false),
                card_for("%2", "app", "a", false),
                card_for("%3", "app", "b", false),
            ],
            vec![window("@1", "orchestrator", &["%1"], true)],
            records,
        ));

        let ids: Vec<_> = reply.teams[0]
            .agents
            .iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(ids, ["run:r-shared", "pane:%3"]);
    }

    #[test]
    fn history_error_uses_unknown_team_and_clears_numbers_and_starts() {
        let solo = agent("%2", "wm-solo", "/wt/solo", Some("working"));
        let mut inputs = inputs_with(
            100,
            vec![solo],
            vec![card_for("%2", "app", "solo", false)],
            vec![],
            vec![],
        );
        inputs.runs_index = None;
        inputs.history_error = Some("invalid json".to_string());

        let reply = graph(&inputs);
        assert_eq!(reply.history_error.as_deref(), Some("invalid json"));
        assert_eq!(reply.teams.len(), 1);
        assert_eq!(reply.teams[0].kind, TeamKind::Unknown);
        assert_eq!(reply.teams[0].id, "unknown");
        assert_eq!(reply.teams[0].agents[0].spawn_number, None);
        assert_eq!(reply.teams[0].agents[0].started_at, None);
    }

    #[test]
    fn ended_run_retention_respects_live_orchestrator_and_ended_at_for_orchestrator() {
        let now = graph::ENDED_KEPT_SECS + 1000;
        let orch = agent("%1", "orchestrator", "/repo", Some("working"));
        let records = vec![
            run_record(serde_json::json!({
                "id": "r-kept",
                "project": "app",
                "worktree_path": "/wt/kept",
                "branch": "feat/kept",
                "handle": "kept",
                "agent": "developer",
                "started_at": 10,
                "ended_at": 20,
                "spawned_by": { "id": "@1", "name": "orchestrator" }
            })),
            run_record(serde_json::json!({
                "id": "r-old",
                "project": "app",
                "worktree_path": "/wt/old",
                "branch": "feat/old",
                "handle": "old",
                "agent": "developer",
                "started_at": 10,
                "ended_at": 20
            })),
            run_record(serde_json::json!({
                "id": "r-ended-orch",
                "project": "app",
                "worktree_path": "/wt/eo",
                "branch": "main",
                "handle": "orch-old",
                "agent": "orchestrator",
                "started_at": 10,
                "ended_at": now - 10
            })),
            run_record(serde_json::json!({
                "id": "r-ended-orch-child",
                "parent_run_id": "r-ended-orch",
                "project": "app",
                "worktree_path": "/wt/eoc",
                "branch": "feat/eoc",
                "handle": "eoc",
                "agent": "developer",
                "started_at": now - 20,
                "ended_at": now - 10
            })),
        ];
        let reply = graph(&inputs_with(
            now,
            vec![orch],
            vec![card_for("%1", "app", "orchestrator", false)],
            vec![window("@1", "orchestrator", &["%1"], true)],
            records,
        ));

        assert_eq!(reply.teams.len(), 2);
        assert_eq!(reply.teams[0].agents[0].id, "run:r-kept");
        assert_eq!(
            reply.teams[1].orchestrator.as_ref().unwrap().ended_at,
            Some(now - 10)
        );
        assert_eq!(reply.teams[1].agents[0].id, "run:r-ended-orch-child");
    }

    #[test]
    fn pr_mapping_covers_states_checks_and_skips_main() {
        let open = BranchSummary {
            pr: Some(PrSummary {
                number: 42,
                title: "Fix".to_string(),
                state: "OPEN".to_string(),
                is_draft: true,
                checks: None,
                check_meta: None,
                url: Some("https://github.com/o/r/pull/42".to_string()),
                closing_issues: Vec::new(),
            }),
            checks: Some(CheckSummary {
                state: CheckState::Failure {
                    passed: 2,
                    total: 3,
                },
                meta: Some(CheckMeta {
                    failing_name: Some("clippy".to_string()),
                    ..CheckMeta::default()
                }),
            }),
        };
        assert_eq!(
            pr_from_summary(Some(&open), Some("feat/x")),
            Some(Pr {
                number: 42,
                url: Some("https://github.com/o/r/pull/42".to_string()),
                state: PrState::Open,
                is_draft: true,
                checks: Some(Checks {
                    state: ChecksState::Fail,
                    passed: Some(2),
                    total: Some(3),
                    failing_name: Some("clippy".to_string()),
                }),
            })
        );
        assert_eq!(pr_from_summary(Some(&open), Some("main")), None);
        let pass = BranchSummary {
            pr: open.pr.clone(),
            checks: Some(CheckSummary {
                state: CheckState::Success,
                meta: None,
            }),
        };
        assert_eq!(
            pr_from_summary(Some(&pass), Some("feat/x")).unwrap().checks,
            Some(Checks {
                state: ChecksState::Pass,
                passed: None,
                total: None,
                failing_name: None,
            })
        );
    }

    #[test]
    fn ended_prs_returns_immediately_when_unanswered() {
        let prs = EndedPrs::default();
        let wanted = vec![(PathBuf::from("/repo"), "feat/ended".to_string())];
        let snap = prs.snapshot_and_refresh(&wanted, Instant::now(), |_| HashMap::new());
        assert!(snap.is_empty());
    }

    #[test]
    fn kept_ended_prs_filters_expired_and_deduplicates() {
        let now = graph::ENDED_KEPT_SECS + 1000;
        let repo = PathBuf::from("/repo");
        let make =
            |id: &str, branch: &str, ended_at: u64, spawned_by: Option<OrchestratorRef>| EndedRun {
                id: id.to_string(),
                name: id.to_string(),
                project: "app".to_string(),
                repo: Some(repo.clone()),
                branch: branch.to_string(),
                task: String::new(),
                role: None,
                model: None,
                effort: None,
                last_status: None,
                started_at: 1,
                ended_at,
                spawned_by,
                parent_name: None,
                parent_run_id: None,
            };
        let live_orch = OrchestratorRef {
            id: "@1".to_string(),
            name: "orchestrator".to_string(),
        };
        let history = RunHistory {
            ended: vec![
                make("kept-live", "feat/live", 10, Some(live_orch)),
                make("kept-live-dup", "feat/live", 20, None),
                make("recent", "feat/recent", now - 10, None),
                make("expired", "feat/expired", 10, None),
            ],
            ..RunHistory::default()
        };
        let windows = [window("@1", "orchestrator", &["%1"], true)];
        assert_eq!(
            kept_ended_prs(&history, &windows, now),
            vec![
                (repo.clone(), "feat/live".to_string()),
                (repo, "feat/recent".to_string()),
            ]
        );
    }

    #[test]
    fn record_outcome_preserves_previous_summary_for_unanswered_branches() {
        let repo = PathBuf::from("/repo");
        let existing = BranchSummary {
            pr: Some(PrSummary {
                number: 1,
                title: "Existing".to_string(),
                state: "OPEN".to_string(),
                is_draft: false,
                checks: None,
                check_meta: None,
                url: None,
                closing_issues: Vec::new(),
            }),
            checks: None,
        };
        let mut state = EndedPrState::default();
        let t0 = Instant::now();
        state.entries.insert(
            (repo.clone(), "feat/keep".to_string()),
            EndedPrEntry {
                at: t0,
                summary: Some(existing.clone()),
            },
        );
        let outcome = github::BranchQueryOutcome {
            requested: HashSet::from(["feat/keep".to_string(), "feat/missing".to_string()]),
            answered: HashMap::new(),
            merged: None,
            facts: None,
        };
        record_outcome(&mut state, &repo, outcome, t0);
        assert_eq!(
            state
                .entries
                .get(&(repo.clone(), "feat/keep".to_string()))
                .and_then(|e| e.summary.as_ref()),
            Some(&existing)
        );
        assert_eq!(
            state
                .entries
                .get(&(repo, "feat/missing".to_string()))
                .and_then(|e| e.summary.as_ref()),
            None
        );
    }

    fn wait_for_idle(prs: &EndedPrs) {
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        for _ in 0..2000 {
            if !prs.state.lock().unwrap().in_flight || Instant::now() >= deadline {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn ended_prs_skips_final_and_refreshes_open_after_ttl() {
        let repo = PathBuf::from("/repo");
        let make_summary = |number: u32, state: &str| BranchSummary {
            pr: Some(PrSummary {
                number,
                title: "PR".to_string(),
                state: state.to_string(),
                is_draft: false,
                checks: None,
                check_meta: None,
                url: None,
                closing_issues: Vec::new(),
            }),
            checks: None,
        };
        let prs = EndedPrs::default();
        let t0 = Instant::now();
        {
            let mut state = prs.state.lock().unwrap();
            state.entries.insert(
                (repo.clone(), "feat/merged".to_string()),
                EndedPrEntry {
                    at: t0,
                    summary: Some(make_summary(10, "MERGED")),
                },
            );
            state.entries.insert(
                (repo.clone(), "feat/open".to_string()),
                EndedPrEntry {
                    at: t0,
                    summary: Some(make_summary(11, "OPEN")),
                },
            );
        }
        let called = Arc::new(Mutex::new(Vec::<String>::new()));
        let called_bg = Arc::clone(&called);
        let wanted = vec![
            (repo.clone(), "feat/merged".to_string()),
            (repo.clone(), "feat/open".to_string()),
        ];
        let snap = prs.snapshot_and_refresh(&wanted, t0 + PR_TTL, move |reqs| {
            let mut out = called_bg.lock().unwrap();
            for req in reqs {
                out.extend(req.branches);
            }
            HashMap::new()
        });
        assert_eq!(snap.len(), 2);
        wait_for_idle(&prs);
        assert_eq!(*called.lock().unwrap(), vec!["feat/open".to_string()]);
    }

    #[test]
    fn ended_prs_clears_in_flight_even_when_fetch_panics() {
        let prs = EndedPrs::default();
        let wanted = vec![(PathBuf::from("/repo"), "feat/panic".to_string())];
        let _ = prs.snapshot_and_refresh(&wanted, Instant::now(), |_| panic!("boom"));
        wait_for_idle(&prs);
        assert!(!prs.state.lock().unwrap().in_flight);
    }

    #[test]
    fn attach_open_parents_gives_a_worker_its_parent_from_run_history() {
        let dir = tempfile::tempdir().unwrap();
        let orch_path = dir.path().join("orch");
        let worker_path = dir.path().join("worker");
        let records = vec![
            run_record(serde_json::json!({
                "id": "run-orch",
                "project": "app",
                "worktree_path": orch_path,
                "branch": "main",
                "handle": "orch-1",
                "agent": "orchestrator",
                "started_at": 10,
                "ended_at": null
            })),
            run_record(serde_json::json!({
                "id": "run-worker",
                "parent_run_id": "run-orch",
                "project": "app",
                "worktree_path": worker_path,
                "branch": "feat/1-worker",
                "handle": "feat-1",
                "agent": "developer",
                "started_at": 20,
                "ended_at": null
            })),
        ];
        let index = RunsIndex::from_records(&records);
        let history = RunHistory::from_records(&records);

        let worker = agent(
            "%2",
            "wm-feat-1",
            worker_path.to_str().unwrap(),
            Some("working"),
        );
        let orch_window = window("orch-1", "orch-1", &["%1"], true);
        let mut agents = vec![worker];
        graph::attach_open_parents(&mut agents, &[orch_window], &index, &history);

        let parent = agents[0].parent.as_ref().expect("worker should get parent");
        assert_eq!(parent.id, "orch-1");
        assert_eq!(parent.name, "orch-1");
    }
}
