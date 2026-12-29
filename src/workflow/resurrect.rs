use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use tracing::{debug, info, warn};

use crate::bot_start::BotOwner;
use crate::codemaxxing;
use crate::command::chat::is_chat_window;
use crate::command::orchestrator::{
    LaunchOptions, OrchestratorLaunchOutcome, OrchestratorSelection, Placement,
    RunningOrchestrator, is_orchestrator_window, is_shell_command, launch, next_window_name,
    parse_orchestrator_label, resolve_selection, running_orchestrators, tag_foreman_loop,
};
use crate::command::{foreman, foreman_store};
use crate::config::{Config, MuxMode};
use crate::events::{EventEnvelope, EventLog, PaneLifecyclePayload, Topic};
use crate::git;
use crate::multiplexer::types::ResumeMode;
use crate::multiplexer::{LivePaneInfo, Multiplexer};
use crate::remote::cache::WorkspaceRecord;
#[cfg(test)]
use crate::state::PaneKey;
use crate::state::store::{RecoveryAgentChoice, is_previous_server_boot, launch_unconfirmed};
use crate::state::{AgentState, AgentStateSource, ResurrectionAgentState, StateStore};
use crate::util::{canon_or_self, owning_worktree};
use crate::workflow::{self, SetupOptions, WorkflowContext};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResurrectScope {
    CurrentRepo(PathBuf),
    AllRepos,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResurrectAction {
    Restore,
    SkipAlreadyOpen,
    SkipMain,
    SkipMissingPath,
    SkipRemoteEnded,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RecoverableKey {
    Orchestrator {
        dir: PathBuf,
        session_name: Option<String>,
        window_name: String,
    },
    Worker {
        repo_root: PathBuf,
        handle: String,
    },
    Remote {
        remote: String,
        ws_id: String,
    },
    Foreman {
        repo_root: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub enum ResurrectTarget {
    Orchestrator {
        dir: PathBuf,
        window_name: String,
        session_name: Option<String>,
        selection: OrchestratorSelection,
        resume: bool,
        foreman_loop: Option<String>,
        bot: Option<BotOwner>,
    },
    Worker {
        repo_root: PathBuf,
        handle: String,
        mode: MuxMode,
        agent: Option<String>,
        codemaxxing: bool,
        bot: Option<BotOwner>,
    },
    Remote {
        record: Box<WorkspaceRecord>,
    },
    Foreman {
        repo_root: PathBuf,
        state_dir: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub struct ResurrectCandidate {
    pub key: RecoverableKey,
    pub repo_name: String,
    pub handle: String,
    pub agent_display: String,
    pub target: ResurrectTarget,
    pub action: ResurrectAction,
    pub stale_sources: Vec<AgentStateSource>,
    pub last_active_ts: Option<u64>,
    pub pane_title: Option<String>,
}

pub struct ResurrectPlan {
    pub candidates: Vec<ResurrectCandidate>,
    pub forgotten_remote_sources: Vec<AgentStateSource>,
    pub unmatched_states: usize,
}

pub struct ResurrectItemOutcome {
    pub key: RecoverableKey,
    pub label: String,
    pub result: Result<(), String>,
}

const CLEAN_CLOSE_KINDS: &[&str] = &["pane-exited", "pane-killed", "session-closed"];

fn parse_boot_change_old_id(reason: &str) -> Option<&str> {
    let (old, _new) = reason.split_once("->")?;
    let old = old.trim();
    (!old.is_empty()).then_some(old)
}

fn parse_event_unix_ts(ts: &str) -> Option<u64> {
    let dt =
        time::OffsetDateTime::parse(ts, &time::format_description::well_known::Rfc3339).ok()?;
    u64::try_from(dt.unix_timestamp()).ok()
}

#[derive(Default)]
struct LifecycleIndex {
    closed_panes_with_pid: HashSet<(String, String, u32)>,
    closed_panes_no_pid: HashSet<(String, String)>,
    closed_sessions: HashMap<(String, String), u64>,
    boot_changed_old: HashSet<String>,
}

impl LifecycleIndex {
    fn load(state_base: &Path, max_log_bytes: u64) -> Self {
        let events = EventLog::new(state_base, max_log_bytes).read_all(Topic::PaneLifecycle);
        Self::from_events(&events)
    }

    fn from_events(events: &[EventEnvelope]) -> Self {
        let mut index = Self::default();
        for event in events {
            let payload: Option<PaneLifecyclePayload> =
                serde_json::from_value(event.payload.clone()).ok();
            if event.kind == "boot-changed" {
                let parsed_old = payload
                    .as_ref()
                    .and_then(|p| p.reason.as_deref())
                    .and_then(parse_boot_change_old_id);
                if let Some(old) = parsed_old {
                    index.boot_changed_old.insert(old.to_string());
                } else if let Some(boot_id) = &event.boot_id {
                    index.boot_changed_old.insert(boot_id.clone());
                }
                continue;
            }
            if !CLEAN_CLOSE_KINDS.contains(&event.kind.as_str()) {
                continue;
            }
            let (Some(boot_id), Some(payload)) = (&event.boot_id, payload) else {
                continue;
            };
            index.record_clean_close(&event.kind, boot_id, &event.ts, payload);
        }
        index
    }

    fn record_clean_close(
        &mut self,
        kind: &str,
        boot_id: &str,
        ts: &str,
        payload: PaneLifecyclePayload,
    ) {
        if let (Some(pane_id), Some(pane_pid)) = (payload.pane_id.clone(), payload.pane_pid) {
            self.closed_panes_with_pid
                .insert((boot_id.to_string(), pane_id, pane_pid));
            return;
        }
        if kind == "session-closed" {
            if let (Some(session), Some(closed_ts)) = (payload.session, parse_event_unix_ts(ts)) {
                let entry = self
                    .closed_sessions
                    .entry((boot_id.to_string(), session))
                    .or_insert(closed_ts);
                *entry = (*entry).max(closed_ts);
            }
            return;
        }
        if let Some(pane_id) = payload.pane_id {
            self.closed_panes_no_pid
                .insert((boot_id.to_string(), pane_id));
        }
    }

    fn has_clean_close(&self, boot_id: &str, state: &AgentState) -> bool {
        if self.closed_panes_with_pid.contains(&(
            boot_id.to_string(),
            state.pane_key.pane_id.clone(),
            state.pane_pid,
        )) {
            return true;
        }
        if self
            .closed_panes_no_pid
            .contains(&(boot_id.to_string(), state.pane_key.pane_id.clone()))
        {
            return true;
        }
        state.session_name.as_ref().is_some_and(|session| {
            self.closed_sessions
                .get(&(boot_id.to_string(), session.clone()))
                .is_some_and(|closed_ts| state.updated_ts <= *closed_ts)
        })
    }

    fn has_boot_change(&self, boot_id: &str) -> bool {
        self.boot_changed_old.contains(boot_id)
    }
}

struct LiveMux {
    panes: HashMap<String, LivePaneInfo>,
    boot_id: Option<String>,
    windows: HashSet<String>,
    sessions: HashSet<String>,
}

impl LiveMux {
    fn observe(mux: &dyn Multiplexer) -> Result<Self> {
        let (panes, boot_id) = mux.get_all_live_pane_info_with_boot_id(false)?;
        Ok(Self {
            panes,
            boot_id,
            windows: mux.get_all_window_names()?,
            sessions: mux.get_all_session_names()?,
        })
    }

    fn is_crash_leftover(
        &self,
        backend: &str,
        lifecycle: &LifecycleIndex,
        stored: &ResurrectionAgentState,
    ) -> bool {
        if matches!(stored.source, AgentStateSource::Recovery { .. }) {
            return true;
        }
        self.is_state_crash_leftover(backend, lifecycle, &stored.state)
    }

    fn is_state_crash_leftover(
        &self,
        backend: &str,
        lifecycle: &LifecycleIndex,
        state: &AgentState,
    ) -> bool {
        if let Some(boot_id) = state.boot_id.as_deref() {
            if lifecycle.has_clean_close(boot_id, state) {
                return false;
            }
            if lifecycle.has_boot_change(boot_id) {
                return true;
            }
        }
        match (&state.boot_id, &self.boot_id) {
            (Some(then), Some(now)) => is_previous_server_boot(backend, then, now),
            _ => !self.panes.get(&state.pane_key.pane_id).is_some_and(|live| {
                live.pid.is_none_or(|pid| pid == state.pane_pid)
                    && live
                        .current_command
                        .as_ref()
                        .is_none_or(|command| *command == state.command)
            }),
        }
    }
}

struct RepoInfo {
    main_root: PathBuf,
    canon_main: PathBuf,
    name: String,
    worktrees: Vec<(PathBuf, String)>,
    config: Config,
}

#[derive(Default)]
struct RepoCache {
    roots: HashMap<PathBuf, Option<PathBuf>>,
    repos: HashMap<PathBuf, Option<Rc<RepoInfo>>>,
}

impl RepoCache {
    fn repo_of(&mut self, dir: &Path) -> Option<Rc<RepoInfo>> {
        let root = self
            .roots
            .entry(dir.to_path_buf())
            .or_insert_with(|| git::get_main_worktree_root_in(Some(dir)).ok())
            .clone()?;
        self.repos
            .entry(canon_or_self(&root))
            .or_insert_with(|| {
                load_repo(&root)
                    .inspect_err(|error| warn!(%error, "resurrect:plan failed to read repository"))
                    .ok()
                    .map(Rc::new)
            })
            .clone()
    }
}

fn load_repo(main_root: &Path) -> Result<RepoInfo> {
    let worktrees = git::list_worktrees_in(Some(main_root))?
        .iter()
        .map(|(path, _branch)| (canon_or_self(path), dir_name(path)))
        .collect();
    let (config, _) = Config::load_with_location_from(&config_dir(main_root), None)?;
    let canon_main = canon_or_self(main_root);
    Ok(RepoInfo {
        main_root: main_root.to_path_buf(),
        name: dir_name(&canon_main),
        canon_main,
        worktrees,
        config,
    })
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn update_selected_agent(selected: &mut Option<RecoveryAgentChoice>, agent: &AgentState) {
    let Some(candidate) = RecoveryAgentChoice::from_state(agent) else {
        return;
    };
    if selected
        .as_ref()
        .is_none_or(|current| candidate.preferred_over(current))
    {
        *selected = Some(candidate);
    }
}

#[derive(Default)]
struct Group {
    sources: Vec<AgentStateSource>,
    newest: Option<AgentState>,
    agent: Option<RecoveryAgentChoice>,
}

impl Group {
    fn add(&mut self, state: AgentState, source: AgentStateSource) {
        self.sources.push(source);
        update_selected_agent(&mut self.agent, &state);
        let rank = |state: &AgentState| (state.orchestrator.is_some(), state.updated_ts);
        if self
            .newest
            .as_ref()
            .is_none_or(|current| rank(&state) > rank(current))
        {
            self.newest = Some(state);
        }
    }

    fn last_active_ts(&self) -> Option<u64> {
        self.newest
            .as_ref()
            .map(|state| state.activity_ts().unwrap_or(state.updated_ts))
    }

    fn pane_title(&self) -> Option<String> {
        self.newest
            .as_ref()
            .and_then(|state| state.pane_title.clone())
    }
}

struct WorkerGroup {
    repo: Option<Rc<RepoInfo>>,
    worktree: PathBuf,
    mode: MuxMode,
    group: Group,
}

type OrchestratorSlot = (PathBuf, Option<String>, String);

struct OrchestratorGroup {
    repo: Option<Rc<RepoInfo>>,
    group: Group,
}

struct Planner<'a> {
    scope: &'a ResurrectScope,
    repos: RepoCache,
    fallback: Config,
    orchestrators: BTreeMap<OrchestratorSlot, OrchestratorGroup>,
    workers: BTreeMap<(PathBuf, String), WorkerGroup>,
    remotes: BTreeMap<(String, String), Group>,
    window_bases: HashSet<String>,
    unmatched_states: usize,
}

impl Planner<'_> {
    fn classify(&mut self, stored: ResurrectionAgentState) {
        let ResurrectionAgentState {
            state,
            source,
            represented_count,
        } = stored;
        if is_chat_window(state.session_name.as_deref(), state.window_name.as_deref()) {
            return;
        }
        if let Some(at) = &state.remote {
            self.remotes
                .entry((at.remote.clone(), at.ws_id.clone()))
                .or_default()
                .add(state, source);
            return;
        }
        let repo = self.repos.repo_of(&state.workdir);
        let base = repo
            .as_ref()
            .map_or(&self.fallback, |repo| &repo.config)
            .orchestrator
            .window_name();
        self.window_bases.insert(base.to_string());
        let orchestrator_window = state
            .orchestrator
            .as_ref()
            .map(|meta| meta.window_name.clone())
            .or_else(|| {
                state
                    .window_name
                    .clone()
                    .filter(|window| is_orchestrator_window(window, base))
            });
        let matched = match orchestrator_window {
            Some(window) => self.add_orchestrator(repo, window, state, source),
            None => self.add_worker(repo, state, source),
        };
        if !matched {
            self.unmatched_states = self.unmatched_states.saturating_add(represented_count);
        }
    }

    fn in_scope(&self, repo: Option<&RepoInfo>) -> bool {
        match self.scope {
            ResurrectScope::AllRepos => true,
            ResurrectScope::CurrentRepo(root) => {
                repo.is_some_and(|repo| repo.canon_main == canon_or_self(root))
            }
        }
    }

    fn add_orchestrator(
        &mut self,
        repo: Option<Rc<RepoInfo>>,
        window: String,
        state: AgentState,
        source: AgentStateSource,
    ) -> bool {
        if !self.in_scope(repo.as_deref()) {
            return false;
        }
        self.orchestrators
            .entry((
                canon_or_self(&state.workdir),
                state.session_name.clone(),
                window,
            ))
            .or_insert_with(|| OrchestratorGroup {
                repo,
                group: Group::default(),
            })
            .group
            .add(state, source);
        true
    }

    fn add_worker(
        &mut self,
        repo: Option<Rc<RepoInfo>>,
        state: AgentState,
        source: AgentStateSource,
    ) -> bool {
        if !state.workdir.exists() {
            if *self.scope != ResurrectScope::AllRepos {
                return false;
            }
            let path = state.workdir.clone();
            self.workers
                .entry((path.clone(), dir_name(&path)))
                .or_insert_with(|| WorkerGroup {
                    repo: None,
                    worktree: path,
                    mode: MuxMode::Window,
                    group: Group::default(),
                })
                .group
                .add(state, source);
            return true;
        }
        let Some(repo) = repo.filter(|repo| self.in_scope(Some(repo))) else {
            return false;
        };
        let canon_agent = canon_or_self(&state.workdir);
        let owner = owning_worktree(&canon_agent, repo.worktrees.iter().map(|(path, _)| path));
        let Some((worktree, handle)) =
            owner.and_then(|owner| repo.worktrees.iter().find(|(path, _)| path == owner))
        else {
            return false;
        };
        let root = Some(repo.main_root.as_path());
        if !git::get_worktree_attachment_in(handle, root).manages_mux() {
            return false;
        }
        debug!(
            pane_id = %state.pane_key.pane_id,
            workdir = %state.workdir.display(),
            handle,
            "resurrect:plan matched agent to worktree"
        );
        let mode = git::get_worktree_mode_opt_in(handle, root).unwrap_or(repo.config.mode());
        self.workers
            .entry((repo.canon_main.clone(), handle.clone()))
            .or_insert_with(|| WorkerGroup {
                repo: Some(repo.clone()),
                worktree: worktree.clone(),
                mode,
                group: Group::default(),
            })
            .group
            .add(state, source);
        true
    }
}

pub fn plan(
    store: &StateStore,
    mux: &dyn Multiplexer,
    scope: &ResurrectScope,
) -> Result<ResurrectPlan> {
    let backend = mux.name();
    let instance = mux.instance_id();
    let relevant = store.resurrection_snapshot(backend, &instance)?;
    let live = LiveMux::observe(mux)?;

    debug!(
        relevant_count = relevant.len(),
        backend, instance, "resurrect:plan loading agent state"
    );

    let fallback = Config::load(None)?;
    let lifecycle = LifecycleIndex::load(store.base_path(), fallback.events.max_log_bytes);
    let mut planner = Planner {
        scope,
        repos: RepoCache::default(),
        fallback,
        orchestrators: BTreeMap::new(),
        workers: BTreeMap::new(),
        remotes: BTreeMap::new(),
        window_bases: HashSet::new(),
        unmatched_states: 0,
    };
    relevant
        .into_iter()
        .filter(|stored| live.is_crash_leftover(backend, &lifecycle, stored))
        .filter(|stored| !launch_unconfirmed(&stored.state))
        .for_each(|stored| planner.classify(stored));

    let mut candidates = Vec::new();
    let mut unmatched_states = planner.unmatched_states;
    for ((dir, _, window), entry) in planner.orchestrators {
        let count = entry.group.sources.len();
        match orchestrator_candidate(dir, window, entry, &planner.fallback, &live) {
            Some(candidate) => candidates.push(candidate),
            None => unmatched_states = unmatched_states.saturating_add(count),
        }
    }
    for ((_, handle), entry) in planner.workers {
        candidates.push(worker_candidate(handle, entry, mux, &live)?);
    }
    resume_one_per_directory(&mut candidates, &live, &planner.window_bases);
    let (remote, forgotten_remote_sources) = plan_remote(planner.remotes, scope, mux)?;
    candidates.extend(remote);
    candidates.extend(plan_foreman(store.base_path(), scope)?);
    candidates.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));

    Ok(ResurrectPlan {
        candidates,
        forgotten_remote_sources,
        unmatched_states,
    })
}

fn resume_one_per_directory(
    candidates: &mut [ResurrectCandidate],
    live: &LiveMux,
    window_bases: &HashSet<String>,
) {
    let mut taken: HashSet<(PathBuf, String)> = HashSet::new();
    let mut order: Vec<&mut ResurrectCandidate> = candidates
        .iter_mut()
        .filter(|candidate| candidate.action == ResurrectAction::Restore)
        .collect();
    order.sort_by_key(|candidate| std::cmp::Reverse(candidate.last_active_ts));
    for candidate in order {
        let ResurrectTarget::Orchestrator {
            dir,
            selection,
            resume,
            ..
        } = &mut candidate.target
        else {
            continue;
        };
        let dir = canon_or_self(dir);
        let occupied = live.panes.values().any(|pane| {
            pane.window.as_deref().is_some_and(|window| {
                window_bases
                    .iter()
                    .any(|base| is_orchestrator_window(window, base))
            }) && !is_shell_command(pane.current_command.as_deref())
                && canon_or_self(&pane.working_dir) == dir
        });
        *resume = taken.insert((dir, selection.harness.clone())) && !occupied;
        if !*resume {
            candidate.agent_display.push_str(" · new conversation");
        }
    }
}

fn sort_key(candidate: &ResurrectCandidate) -> (u8, &str, &str) {
    let kind = match candidate.target {
        ResurrectTarget::Orchestrator { .. } => 0,
        ResurrectTarget::Worker { .. } => 1,
        ResurrectTarget::Remote { .. } => 2,
        ResurrectTarget::Foreman { .. } => 3,
    };
    (kind, &candidate.repo_name, &candidate.handle)
}

fn orchestrator_candidate(
    dir: PathBuf,
    window_name: String,
    entry: OrchestratorGroup,
    fallback: &Config,
    live: &LiveMux,
) -> Option<ResurrectCandidate> {
    let OrchestratorGroup { repo, group } = entry;
    let config = repo.as_ref().map_or(fallback, |repo| &repo.config);
    let state = group.newest.as_ref()?;
    let selection = orchestrator_selection(state, &group, config)
        .inspect_err(|error| warn!(%error, "resurrect:plan cannot rebuild orchestrator settings"))
        .ok()?;
    let base = config.orchestrator.window_name();
    let session = state.session_name.as_deref();
    let action = if !dir.is_dir() {
        ResurrectAction::SkipMissingPath
    } else if running_orchestrators(&live.panes, base, session)
        .iter()
        .any(|running| canon_or_self(&running.dir) == dir && running.window_name == window_name)
    {
        ResurrectAction::SkipAlreadyOpen
    } else {
        ResurrectAction::Restore
    };
    let effort = selection
        .effort
        .as_ref()
        .map(|effort| format!(" ({effort})"))
        .unwrap_or_default();
    Some(ResurrectCandidate {
        key: RecoverableKey::Orchestrator {
            dir: dir.clone(),
            session_name: state.session_name.clone(),
            window_name: window_name.clone(),
        },
        repo_name: repo
            .as_ref()
            .map_or_else(|| dir_name(&dir), |repo| repo.name.clone()),
        handle: window_name.clone(),
        agent_display: format!("{}/{}{effort}", selection.harness, selection.model),
        action,
        last_active_ts: group.last_active_ts(),
        pane_title: group.pane_title(),
        target: ResurrectTarget::Orchestrator {
            dir,
            window_name,
            session_name: state.session_name.clone(),
            selection,
            resume: true,
            foreman_loop: state
                .orchestrator
                .as_ref()
                .and_then(|meta| meta.foreman_loop.clone()),
            bot: state.bot.clone(),
        },
        stale_sources: group.sources,
    })
}

fn orchestrator_selection(
    state: &AgentState,
    group: &Group,
    config: &Config,
) -> Result<OrchestratorSelection> {
    if let Some(meta) = &state.orchestrator {
        return Ok(OrchestratorSelection {
            harness: meta.harness.clone(),
            model: meta.model.clone(),
            effort: meta.effort.clone(),
            codemaxxing: meta.codemaxxing,
        });
    }
    let labelled = state.label.as_deref().and_then(parse_orchestrator_label);
    let harness = labelled
        .map(|(harness, _)| harness)
        .or_else(|| group.agent.as_ref().map(|agent| agent.command.as_str()));
    let (mut selection, _) = resolve_selection(
        &config.orchestrator,
        harness,
        labelled.map(|(_, model)| model),
        None,
    )?;
    selection.codemaxxing = false;
    Ok(selection)
}

fn worker_candidate(
    handle: String,
    entry: WorkerGroup,
    mux: &dyn Multiplexer,
    live: &LiveMux,
) -> Result<ResurrectCandidate> {
    let WorkerGroup {
        repo,
        worktree,
        mode,
        group,
    } = entry;
    let action = match &repo {
        None => ResurrectAction::SkipMissingPath,
        Some(repo) if worktree == repo.canon_main => ResurrectAction::SkipMain,
        Some(repo) if is_open(repo, &handle, &worktree, mode, mux, live)? => {
            ResurrectAction::SkipAlreadyOpen
        }
        Some(_) => ResurrectAction::Restore,
    };
    let repo_root = repo
        .as_ref()
        .map_or_else(|| worktree.clone(), |repo| repo.main_root.clone());
    let agent = group.agent.as_ref().map(|agent| agent.command.clone());
    debug!(
        handle,
        action = ?action,
        mode = ?mode,
        agent = agent.as_deref(),
        pane_count = group.sources.len(),
        "resurrect:plan determined action for handle"
    );
    Ok(ResurrectCandidate {
        key: RecoverableKey::Worker {
            repo_root: repo_root.clone(),
            handle: handle.clone(),
        },
        repo_name: repo
            .as_ref()
            .map_or_else(|| dir_name(&worktree), |repo| repo.name.clone()),
        handle: handle.clone(),
        agent_display: agent
            .clone()
            .or_else(|| repo.as_ref().and_then(|repo| repo.config.agent.clone()))
            .unwrap_or_default(),
        action,
        last_active_ts: group.last_active_ts(),
        pane_title: group.pane_title(),
        target: ResurrectTarget::Worker {
            repo_root,
            handle,
            mode,
            agent,
            codemaxxing: group.newest.as_ref().is_some_and(|state| state.codemaxxing)
                && codemaxxing::enabled_for_dir(&worktree),
            bot: group.newest.as_ref().and_then(|state| state.bot.clone()),
        },
        stale_sources: group.sources,
    })
}

fn is_open(
    repo: &RepoInfo,
    handle: &str,
    worktree: &Path,
    mode: MuxMode,
    mux: &dyn Multiplexer,
    live: &LiveMux,
) -> Result<bool> {
    let root = Some(repo.main_root.as_path());
    let target = if mode == MuxMode::Session {
        git::get_worktree_target_session_in(handle, root)
    } else {
        git::get_worktree_target_window_in(handle, root)
    };
    let prefixed = crate::multiplexer::util::prefixed(
        repo.config.window_prefix(),
        target.as_deref().unwrap_or(handle),
    );
    if mode == MuxMode::Session {
        return Ok(live.sessions.contains(&prefixed));
    }
    let token = mux
        .supports_window_ownership()
        .then(|| git::get_worktree_window_token_in(handle, root))
        .flatten();
    let Some(token) = token else {
        return Ok(live.windows.contains(&prefixed));
    };
    let session = git::get_worktree_window_session_in(handle, root);
    Ok(!mux
        .resolve_owned_window_targets(&token, &prefixed, session.as_deref(), worktree)?
        .is_empty())
}

fn plan_remote(
    workspaces: BTreeMap<(String, String), Group>,
    scope: &ResurrectScope,
    mux: &dyn Multiplexer,
) -> Result<(Vec<ResurrectCandidate>, Vec<AgentStateSource>)> {
    let mut candidates = Vec::new();
    let mut forgotten = Vec::new();
    if workspaces.is_empty() {
        return Ok((candidates, forgotten));
    }
    let records = crate::remote::cache::all();
    for ((remote, ws_id), group) in workspaces {
        let record = records
            .iter()
            .find(|record| record.remote == remote && record.ws_id == ws_id);
        let Some(record) = record else {
            forgotten.extend(group.sources);
            continue;
        };
        if let ResurrectScope::CurrentRepo(root) = scope
            && canon_or_self(&record.project_root) != canon_or_self(root)
        {
            continue;
        }
        if record.execution.is_none() {
            forgotten.extend(group.sources);
            continue;
        }
        let action = if crate::remote::lifecycle::window_target(mux, record)?.is_some() {
            ResurrectAction::SkipAlreadyOpen
        } else if execution_ended(record) {
            ResurrectAction::SkipRemoteEnded
        } else {
            ResurrectAction::Restore
        };
        candidates.push(ResurrectCandidate {
            key: RecoverableKey::Remote { remote, ws_id },
            repo_name: dir_name(&record.project_root),
            handle: record.handle.clone(),
            agent_display: record.remote.clone(),
            action,
            last_active_ts: group.last_active_ts(),
            pane_title: group.pane_title(),
            target: ResurrectTarget::Remote {
                record: Box::new(record.clone()),
            },
            stale_sources: group.sources,
        });
    }
    Ok((candidates, forgotten))
}

fn plan_foreman(state_dir: &Path, scope: &ResurrectScope) -> Result<Vec<ResurrectCandidate>> {
    let mut candidates = Vec::new();
    for foreman_store in foreman_store::Store::all(state_dir)? {
        let record = match foreman_store.load() {
            Ok(Some(record)) => record,
            Ok(None) => continue,
            Err(error) => {
                warn!(%error, dir = %foreman_store.dir().display(), "resurrect:plan failed to read foreman record");
                continue;
            }
        };
        if let ResurrectScope::CurrentRepo(root) = scope
            && canon_or_self(&record.repo) != canon_or_self(root)
        {
            continue;
        }
        if record.state != foreman_store::State::Running {
            continue;
        }
        let alive = match foreman_store.loop_alive() {
            Ok(alive) => alive,
            Err(error) => {
                warn!(%error, dir = %foreman_store.dir().display(), "resurrect:plan failed to check foreman loop lock");
                continue;
            }
        };
        let action = if !record.repo.is_dir() {
            ResurrectAction::SkipMissingPath
        } else if alive {
            ResurrectAction::SkipAlreadyOpen
        } else {
            ResurrectAction::Restore
        };
        candidates.push(ResurrectCandidate {
            key: RecoverableKey::Foreman {
                repo_root: record.repo.clone(),
            },
            repo_name: dir_name(&record.repo),
            handle: foreman::WINDOW_NAME.to_string(),
            agent_display: format!("foreman · cycle {}", record.cycle),
            action,
            last_active_ts: None,
            pane_title: Some(record.objective),
            target: ResurrectTarget::Foreman {
                repo_root: record.repo,
                state_dir: foreman_store.dir().to_path_buf(),
            },
            stale_sources: Vec::new(),
        });
    }
    Ok(candidates)
}

fn execution_ended(record: &WorkspaceRecord) -> bool {
    let Some(execution) = &record.execution else {
        return true;
    };
    crate::remote::observe::load_connected(&record.remote).is_some_and(|observation| {
        observation
            .execution(&record.ws_id, &execution.ex_id)
            .is_some_and(|workspace| workspace.panes.iter().all(|pane| !pane.alive))
    })
}

pub fn execute_item(
    candidate: &ResurrectCandidate,
    store: &StateStore,
    mux: &Arc<dyn Multiplexer>,
    default_session: Option<&str>,
) -> Result<()> {
    match &candidate.target {
        ResurrectTarget::Worker {
            repo_root,
            handle,
            mode,
            agent,
            codemaxxing,
            bot,
        } => open_worker(
            repo_root,
            handle,
            *mode,
            agent.as_deref(),
            *codemaxxing,
            bot.clone(),
            mux,
        )?,
        ResurrectTarget::Orchestrator {
            dir,
            window_name,
            session_name,
            selection,
            resume,
            foreman_loop,
            bot,
        } => {
            let pane_id = open_orchestrator(
                dir,
                window_name,
                session_name.as_deref(),
                selection,
                LaunchOptions {
                    resume: *resume,
                    bot: bot.as_ref(),
                    ..LaunchOptions::default()
                },
                mux.as_ref(),
                default_session,
            )?;
            if let Some(loop_id) = foreman_loop
                && let Err(error) = tag_foreman_loop(mux.as_ref(), &pane_id, loop_id)
            {
                warn!(%error, "resurrect:exec failed to tag the foreman orchestrator");
            }
        }
        ResurrectTarget::Remote { record } => {
            let context = context_for(&record.project_root, mux)?;
            crate::remote::lifecycle::open_window(&context, record, false)?;
        }
        ResurrectTarget::Foreman {
            repo_root,
            state_dir,
        } => {
            let foreman_store = foreman_store::Store::at(state_dir.clone());
            foreman::restart_if_running(&foreman_store, repo_root, mux.as_ref())?;
        }
    }
    info!(handle = candidate.handle, "resurrect:exec restored");
    if let Err(error) = store.consume_agent_sources(&candidate.stale_sources) {
        warn!(%error, "resurrect:exec failed to consume stale state");
    }
    Ok(())
}

fn config_dir(repo_root: &Path) -> PathBuf {
    std::env::current_dir()
        .ok()
        .filter(|cwd| {
            git::get_main_worktree_root_in(Some(cwd))
                .is_ok_and(|root| canon_or_self(&root) == canon_or_self(repo_root))
        })
        .unwrap_or_else(|| repo_root.to_path_buf())
}

fn context_for(repo_root: &Path, mux: &Arc<dyn Multiplexer>) -> Result<WorkflowContext> {
    let (config, location) = Config::load_with_location_from(&config_dir(repo_root), None)?;
    WorkflowContext::new_in(repo_root, config, Arc::clone(mux), location)
}

fn open_worker(
    repo_root: &Path,
    handle: &str,
    mode: MuxMode,
    agent: Option<&str>,
    codemaxxing: bool,
    bot: Option<BotOwner>,
    mux: &Arc<dyn Multiplexer>,
) -> Result<()> {
    let context = context_for(repo_root, mux)?;
    let options = SetupOptions {
        parent: None,
        bot,
        label: None,
        codemaxxing,
        run_meta: crate::costs::RunMetaOverrides::default(),
        run_hooks: false,
        run_file_ops: false,
        run_pane_commands: true,
        prompt_file_path: None,
        focus_window: false,
        working_dir: None,
        config_root: None,
        open_if_exists: false,
        mode,
        target_window_name: None,
        target_session_name: None,
        window_session_name: None,
        window_token: None,
        primary_window: true,
        resume_mode: ResumeMode::Continue,
    };
    workflow::open(handle, &context, options, false, None, None, agent)?;
    Ok(())
}

fn open_orchestrator(
    dir: &Path,
    window_name: &str,
    original_session: Option<&str>,
    selection: &OrchestratorSelection,
    options: LaunchOptions,
    mux: &dyn Multiplexer,
    default_session: Option<&str>,
) -> Result<String> {
    let config = Config::load_with_location_from(dir, None)
        .map(|(config, _)| config)
        .or_else(|_| Config::load(None))?;
    let sessions = mux.get_all_session_names()?;
    let session = original_session
        .filter(|session| sessions.contains(*session))
        .or(default_session);
    let window = free_window_name(mux, config.orchestrator.window_name(), window_name, session)?;
    let place = Placement {
        dir,
        session,
        strict: false,
    };
    let OrchestratorLaunchOutcome::Started { pane_id, .. } =
        launch(mux, &config, selection, &window, place, options)?;
    Ok(pane_id)
}

fn free_window_name(
    mux: &dyn Multiplexer,
    base: &str,
    wanted: &str,
    session: Option<&str>,
) -> Result<String> {
    let taken: Vec<RunningOrchestrator> = mux
        .get_all_live_pane_info()?
        .into_iter()
        .filter(|(_, pane)| session.is_none_or(|session| pane.session.as_deref() == Some(session)))
        .filter_map(|(pane_id, pane)| {
            let window_name = pane.window.filter(|w| is_orchestrator_window(w, base))?;
            Some(RunningOrchestrator {
                pane_id,
                window_name,
                dir: pane.working_dir,
            })
        })
        .collect();
    if taken.iter().any(|running| running.window_name == wanted) {
        Ok(next_window_name(&taken, base))
    } else {
        Ok(wanted.to_string())
    }
}

pub fn execute_batch(
    candidates: &[ResurrectCandidate],
    store: &StateStore,
    mux: &Arc<dyn Multiplexer>,
    default_session: Option<&str>,
    mut on_progress: impl FnMut(usize, usize, &ResurrectCandidate),
) -> Vec<ResurrectItemOutcome> {
    let total = candidates.len();
    candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| {
            on_progress(index + 1, total, candidate);
            let result = execute_item(candidate, store, mux, default_session)
                .inspect_err(
                    |error| warn!(handle = candidate.handle, %error, "resurrect:exec failed"),
                )
                .map_err(|error| format!("{error:#}"));
            ResurrectItemOutcome {
                key: candidate.key.clone(),
                label: candidate.label(),
                result,
            }
        })
        .collect()
}

impl ResurrectCandidate {
    pub fn label(&self) -> String {
        match &self.target {
            ResurrectTarget::Remote { record } => {
                crate::remote::agents::label(&record.handle, &record.remote)
            }
            _ => self.handle.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_agent_state(command: &str, agent_kind: Option<&str>, updated_ts: u64) -> AgentState {
        AgentState {
            name: None,
            orchestrator: None,
            parent: None,
            bot: None,
            waiting_reason: None,
            label: None,
            codemaxxing: false,
            pane_key: PaneKey {
                backend: "tmux".to_string(),
                instance: "default".to_string(),
                pane_id: format!("%{updated_ts}"),
            },
            workdir: PathBuf::from("/repo/worktree"),
            status: None,
            status_ts: None,
            activity_ts: Some(updated_ts),
            pane_title: None,
            pane_pid: 12345,
            command: command.to_string(),
            updated_ts,
            window_name: None,
            session_name: None,
            boot_id: None,
            agent_kind: agent_kind.map(|kind| kind.to_string()),
            agent_session_id: None,
            prompt: None,
            turn_from: None,
            remote: None,
            status_token: None,
        }
    }

    use crate::multiplexer::AgentStatus;
    use crate::state::OrchestratorStateMeta;
    use crate::test_support::{
        ISOLATED_TEST_CANARY, init_repo, is_isolated_child, run_git, run_isolated_test,
    };
    use crate::workflow::create::tests::TestMux;
    use tempfile::TempDir;

    fn temp_store() -> (StateStore, TempDir) {
        let dir = TempDir::new().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        (store, dir)
    }

    fn repo_with_worktree(handle: &str) -> (TempDir, PathBuf, PathBuf) {
        let root = TempDir::new().unwrap();
        let main = root.path().join("main");
        std::fs::create_dir(&main).unwrap();
        init_repo(&main);
        let worktree = root.path().join(handle);
        run_git(
            &main,
            &["worktree", "add", "-b", handle, worktree.to_str().unwrap()],
        );
        (root, main, worktree)
    }

    fn seed(
        store: &StateStore,
        mux: &TestMux,
        pane: u64,
        workdir: &Path,
        orchestrator: Option<(&str, &str)>,
    ) {
        let mut state = test_agent_state("claude", Some("claude"), pane);
        state.pane_key.instance = mux.instance_id();
        state.workdir = workdir.to_path_buf();
        if let Some((window, harness)) = orchestrator {
            state.orchestrator = Some(OrchestratorStateMeta {
                harness: harness.to_string(),
                model: "m1".to_string(),
                effort: Some("high".to_string()),
                window_name: window.to_string(),
                codemaxxing: true,
                foreman_loop: None,
            });
            state.window_name = Some(window.to_string());
            state.codemaxxing = true;
        }
        store.upsert_agent(&state).unwrap();
    }

    fn summary(plan: &ResurrectPlan) -> Vec<(String, ResurrectAction)> {
        plan.candidates
            .iter()
            .map(|c| (c.handle.clone(), c.action.clone()))
            .collect()
    }

    #[test]
    fn orchestrators_sharing_a_directory_or_name_stay_apart_and_one_resumes() {
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let dir = TempDir::new().unwrap();
        let seed_in = |pane: u64, window: &str, session: &str| {
            seed(&store, &mux, pane, dir.path(), Some((window, "claude")));
            let mut state = store
                .list_all_agents()
                .unwrap()
                .into_iter()
                .find(|state| state.pane_key.pane_id == format!("%{pane}"))
                .unwrap();
            state.session_name = Some(session.to_string());
            store.upsert_agent(&state).unwrap();
        };
        seed_in(1, "orchestrator", "a");
        seed_in(2, "orchestrator", "b");
        seed_in(3, "orchestrator-2", "a");

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();

        let resumes: Vec<bool> = plan
            .candidates
            .iter()
            .filter_map(|candidate| match &candidate.target {
                ResurrectTarget::Orchestrator { resume, .. } => Some(*resume),
                _ => None,
            })
            .collect();
        assert_eq!(resumes.len(), 3);
        assert_eq!(resumes.iter().filter(|resume| **resume).count(), 1);
    }

    #[test]
    fn a_running_orchestrator_with_a_custom_window_name_blocks_resume() {
        const NAME: &str = "workflow::resurrect::tests::a_running_orchestrator_with_a_custom_window_name_blocks_resume";
        if !is_isolated_child(NAME) {
            let home = TempDir::new().unwrap();
            let config = home.path().join("workmux");
            std::fs::create_dir(&config).unwrap();
            std::fs::write(
                config.join("config.yaml"),
                "orchestrator:\n  window_name: boss\n",
            )
            .unwrap();
            run_isolated_test(
                NAME,
                home.path(),
                &[
                    ("HOME", home.path()),
                    ("XDG_CONFIG_HOME", home.path()),
                    ("XDG_STATE_HOME", home.path()),
                ],
            );
            return;
        }
        println!("{}", ISOLATED_TEST_CANARY);
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let dir = TempDir::new().unwrap();
        seed(&store, &mux, 1, dir.path(), Some(("boss", "claude")));
        mux.live_panes.lock().unwrap().insert(
            "%9".to_string(),
            live_pane(dir.path(), Some("boss-2".to_string())),
        );

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();

        assert_eq!(plan.candidates[0].action, ResurrectAction::Restore);
        assert!(matches!(
            plan.candidates[0].target,
            ResurrectTarget::Orchestrator { resume: false, .. }
        ));
    }

    #[test]
    fn registering_an_orchestrator_again_keeps_its_status_and_session() {
        const NAME: &str = "workflow::resurrect::tests::registering_an_orchestrator_again_keeps_its_status_and_session";
        if !is_isolated_child(NAME) {
            let home = TempDir::new().unwrap();
            run_isolated_test(
                NAME,
                home.path(),
                &[
                    ("HOME", home.path()),
                    ("XDG_CONFIG_HOME", home.path()),
                    ("XDG_STATE_HOME", home.path()),
                ],
            );
            return;
        }
        println!("{}", ISOLATED_TEST_CANARY);
        let store = StateStore::new().unwrap();
        let mux = TestMux::default();
        let dir = TempDir::new().unwrap();
        seed(
            &store,
            &mux,
            1,
            dir.path(),
            Some(("orchestrator", "claude")),
        );
        let mut state = store.list_all_agents().unwrap().remove(0);
        state.pane_pid = 12345;
        state.boot_id = Some("boot".to_string());
        state.status = Some(AgentStatus::Working);
        state.agent_session_id = Some("session".to_string());
        store.upsert_agent(&state).unwrap();
        mux.live_panes.lock().unwrap().insert(
            "%1".to_string(),
            live_pane(dir.path(), Some("orchestrator".to_string())),
        );

        crate::state::persist_orchestrator_registration(&mux, "%1");

        let kept = store.list_all_agents().unwrap().remove(0);
        assert_eq!(kept.status, Some(AgentStatus::Working));
        assert_eq!(kept.agent_session_id.as_deref(), Some("session"));
    }

    fn live_pane(dir: &Path, window: Option<String>) -> LivePaneInfo {
        LivePaneInfo {
            pid: Some(12345),
            current_command: Some("claude".to_string()),
            working_dir: dir.to_path_buf(),
            title: None,
            session: None,
            window,
            session_id: None,
            window_id: None,
            window_index: None,
        }
    }

    #[test]
    fn a_worker_keeps_codemaxxing_only_while_the_setting_is_on() {
        const NAME: &str =
            "workflow::resurrect::tests::a_worker_keeps_codemaxxing_only_while_the_setting_is_on";
        if !is_isolated_child(NAME) {
            let home = TempDir::new().unwrap();
            run_isolated_test(
                NAME,
                home.path(),
                &[
                    ("HOME", home.path()),
                    ("XDG_CONFIG_HOME", home.path()),
                    ("XDG_STATE_HOME", home.path()),
                ],
            );
            return;
        }
        println!("{}", ISOLATED_TEST_CANARY);
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let (_root, main, worktree) = repo_with_worktree("feat");
        seed(&store, &mux, 1, &worktree, None);
        let mut state = store.list_all_agents().unwrap().remove(0);
        state.codemaxxing = true;
        store.upsert_agent(&state).unwrap();
        let planned = || {
            let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();
            matches!(
                plan.candidates[0].target,
                ResurrectTarget::Worker {
                    codemaxxing: true,
                    ..
                }
            )
        };

        assert!(!planned());
        crate::config::set_project_codemaxxing(&main, true).unwrap();
        assert!(planned());
    }

    #[test]
    fn a_restored_orchestrator_keeps_its_foreman_loop() {
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let dir = TempDir::new().unwrap();
        seed(
            &store,
            &mux,
            1,
            dir.path(),
            Some(("orchestrator", "claude")),
        );
        let mut state = store.list_all_agents().unwrap().remove(0);
        state.orchestrator.as_mut().unwrap().foreman_loop = Some("loop-1".to_string());
        store.upsert_agent(&state).unwrap();

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();

        assert!(matches!(
            &plan.candidates[0].target,
            ResurrectTarget::Orchestrator { foreman_loop, .. }
                if foreman_loop.as_deref() == Some("loop-1")
        ));
    }

    #[test]
    fn restored_work_still_belongs_to_its_bot() {
        const NAME: &str = "workflow::resurrect::tests::restored_work_still_belongs_to_its_bot";
        if !is_isolated_child(NAME) {
            let home = TempDir::new().unwrap();
            run_isolated_test(
                NAME,
                home.path(),
                &[
                    ("HOME", home.path()),
                    ("XDG_CONFIG_HOME", home.path()),
                    ("XDG_STATE_HOME", home.path()),
                ],
            );
            return;
        }
        println!("{}", ISOLATED_TEST_CANARY);
        let config_dir = crate::xdg::config_dir().unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("config.yaml"),
            "orchestrator:\n  harnesses:\n    claude:\n      command: sh\n",
        )
        .unwrap();
        let (store, _dir) = temp_store();
        let old = TestMux::default();
        let (_root, main, worktree) = repo_with_worktree("feat");
        seed(&store, &old, 1, &worktree, None);
        seed(&store, &old, 2, &main, Some(("orchestrator", "claude")));
        let mark = |mut state: AgentState| {
            let id = state.pane_key.pane_id.trim_start_matches('%');
            let suffix = if id == "1" { ":acme/app#12" } else { "" };
            state.bot = BotOwner::decode(&format!("abc123:direct:w{id}{suffix}"));
            store.upsert_agent(&state).unwrap();
        };
        store.list_all_agents().unwrap().into_iter().for_each(mark);

        let plan = plan(&store, &old, &ResurrectScope::AllRepos).unwrap();
        let restarted = Arc::new(TestMux::default());
        let mux: Arc<dyn Multiplexer> = restarted.clone();
        let outcomes = execute_batch(&plan.candidates, &store, &mux, None, |_, _, _| {});

        outcomes
            .iter()
            .for_each(|item| assert_eq!(item.result, Ok(()), "{}", item.label));
        let mut owned: Vec<String> = crate::bot_start::owned_panes(restarted.as_ref())
            .unwrap()
            .iter()
            .map(|work| work.owner.encode())
            .collect();
        owned.sort();
        assert_eq!(owned, ["abc123:direct:w1:acme/app#12", "abc123:direct:w2"]);
    }

    #[test]
    fn the_chat_is_not_offered() {
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let dir = TempDir::new().unwrap();
        seed(&store, &mux, 1, dir.path(), Some(("chat", "claude")));
        let candidates = || {
            plan(&store, &mux, &ResurrectScope::AllRepos)
                .unwrap()
                .candidates
                .len()
        };
        assert_eq!(candidates(), 1);

        let mut state = store.list_all_agents().unwrap().remove(0);
        state.session_name = Some("workmux-chat".to_string());
        store.upsert_agent(&state).unwrap();

        assert_eq!(candidates(), 0);

        state.session_name = Some("workmux-bots".to_string());
        state.window_name = Some("orchestrator".to_string());
        store.upsert_agent(&state).unwrap();
        assert_eq!(candidates(), 1);

        state.window_name = Some("bot-0123456789ab".to_string());
        store.upsert_agent(&state).unwrap();
        assert_eq!(candidates(), 0);
    }

    #[test]
    fn an_orchestrator_never_seen_running_is_not_offered() {
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let dir = TempDir::new().unwrap();
        seed(
            &store,
            &mux,
            1,
            dir.path(),
            Some(("orchestrator", "claude")),
        );
        let mut state = store.list_all_agents().unwrap().remove(0);
        state.command = "bash".to_string();
        store.upsert_agent(&state).unwrap();

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();

        assert!(plan.candidates.is_empty());
    }

    #[test]
    fn all_repos_plans_workers_of_every_repository_and_orchestrators() {
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let (_a, _main_a, first) = repo_with_worktree("same");
        let (_b, main_b, second) = repo_with_worktree("same");
        let plain = TempDir::new().unwrap();
        seed(&store, &mux, 1, &first, None);
        seed(&store, &mux, 2, &second, None);
        seed(&store, &mux, 3, &main_b, None);
        seed(
            &store,
            &mux,
            4,
            plain.path(),
            Some(("orchestrator", "claude")),
        );

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();

        assert_eq!(
            summary(&plan),
            [
                ("orchestrator".to_string(), ResurrectAction::Restore),
                ("main".to_string(), ResurrectAction::SkipMain),
                ("same".to_string(), ResurrectAction::Restore),
                ("same".to_string(), ResurrectAction::Restore),
            ]
        );
        assert_eq!(plan.unmatched_states, 0);
        let orchestrator = &plan.candidates[0];
        assert_eq!(orchestrator.agent_display, "claude/m1 (high)");
        assert!(matches!(
            &orchestrator.target,
            ResurrectTarget::Orchestrator { selection, .. } if selection.codemaxxing
        ));
    }

    #[test]
    fn current_repo_counts_other_repositories_as_unmatched() {
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let (_a, main_a, first) = repo_with_worktree("alpha");
        let (_b, main_b, second) = repo_with_worktree("beta");
        seed(&store, &mux, 1, &first, None);
        seed(&store, &mux, 2, &second, None);
        seed(&store, &mux, 3, &main_b, Some(("orchestrator", "claude")));

        let plan = plan(&store, &mux, &ResurrectScope::CurrentRepo(main_a)).unwrap();

        assert_eq!(
            summary(&plan),
            [("alpha".to_string(), ResurrectAction::Restore)]
        );
        assert_eq!(plan.unmatched_states, 2);
    }

    #[test]
    fn live_panes_and_removed_directories_are_not_restored() {
        let (store, _dir) = temp_store();
        let mux = TestMux::default();
        let (_a, _main, worktree) = repo_with_worktree("alive");
        let gone = TempDir::new().unwrap().path().join("gone");
        seed(&store, &mux, 1, &worktree, None);
        seed(&store, &mux, 2, &gone, Some(("orchestrator", "claude")));
        mux.live_panes.lock().unwrap().insert(
            "%1".to_string(),
            LivePaneInfo {
                pid: Some(12345),
                current_command: Some("claude".to_string()),
                working_dir: worktree.clone(),
                title: None,
                session: None,
                window: None,
                session_id: None,
                window_id: None,
                window_index: None,
            },
        );

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();

        assert_eq!(
            summary(&plan),
            [("orchestrator".to_string(), ResurrectAction::SkipMissingPath)]
        );
    }

    #[test]
    fn a_failed_item_keeps_its_state_and_the_next_one_still_runs() {
        const NAME: &str =
            "workflow::resurrect::tests::a_failed_item_keeps_its_state_and_the_next_one_still_runs";
        if !is_isolated_child(NAME) {
            let home = TempDir::new().unwrap();
            let config = home.path().join("workmux");
            std::fs::create_dir(&config).unwrap();
            std::fs::write(
                config.join("config.yaml"),
                "orchestrator:\n  harnesses:\n    shell:\n      command: sh\n      model_flag: --model\n      models: [m1]\n",
            )
            .unwrap();
            run_isolated_test(
                NAME,
                home.path(),
                &[
                    ("XDG_CONFIG_HOME", home.path()),
                    ("XDG_STATE_HOME", home.path()),
                ],
            );
            return;
        }
        println!("{}", ISOLATED_TEST_CANARY);
        let (store, _dir) = temp_store();
        let mux = Arc::new(TestMux::default());
        let dir = TempDir::new().unwrap();
        seed(&store, &mux, 1, dir.path(), Some(("orchestrator", "nope")));
        seed(
            &store,
            &mux,
            2,
            dir.path(),
            Some(("orchestrator-2", "shell")),
        );
        let plan = plan(&store, mux.as_ref(), &ResurrectScope::AllRepos).unwrap();
        let shared: Arc<dyn Multiplexer> = mux.clone();

        let outcomes = execute_batch(&plan.candidates, &store, &shared, None, |_, _, _| {});

        assert!(outcomes[0].result.as_ref().unwrap_err().contains("nope"));
        assert_eq!(outcomes[1].result, Ok(()));
        let left = store.resurrection_snapshot("tmux", "test").unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].state.pane_key.pane_id, "%1");
    }

    #[test]
    fn resurrect_agent_prefers_valid_agent_kind() {
        let state = test_agent_state("node", Some("codex"), 1);

        assert_eq!(
            RecoveryAgentChoice::from_state(&state).map(|choice| choice.command),
            Some("codex".to_string())
        );
    }

    #[test]
    fn resurrect_agent_uses_known_foreground_command() {
        let state = test_agent_state("codex --yolo", None, 1);

        assert_eq!(
            RecoveryAgentChoice::from_state(&state).map(|choice| choice.command),
            Some("codex".to_string())
        );
    }

    #[test]
    fn resurrect_agent_ignores_unknown_foreground_command() {
        let state = test_agent_state("node", None, 1);

        assert_eq!(RecoveryAgentChoice::from_state(&state), None);
    }

    #[test]
    fn update_selected_agent_keeps_newest_valid_agent() {
        let older = test_agent_state("claude", None, 10);
        let newer_invalid = test_agent_state("node", None, 30);
        let newer = test_agent_state("codex", None, 20);
        let mut selected = None;

        update_selected_agent(&mut selected, &older);
        update_selected_agent(&mut selected, &newer_invalid);
        update_selected_agent(&mut selected, &newer);

        assert_eq!(
            selected.map(|choice| choice.command),
            Some("codex".to_string())
        );
    }

    #[test]
    fn update_selected_agent_breaks_ties_deterministically() {
        let command_state = test_agent_state("codex", None, 10);
        let kind_state = test_agent_state("node", Some("pi"), 10);
        let mut selected = None;

        update_selected_agent(&mut selected, &command_state);
        update_selected_agent(&mut selected, &kind_state);

        assert_eq!(
            selected.map(|choice| choice.command),
            Some("pi".to_string())
        );
    }

    fn seed_foreman_record(
        state_dir: &Path,
        repo: &Path,
        state: foreman_store::State,
        cycle: u64,
    ) -> foreman_store::Store {
        let foreman_store = foreman_store::Store::for_repo(state_dir, repo);
        foreman_store.ensure_writable().unwrap();
        let now = foreman_store::now().unwrap();
        let record = foreman_store::Record {
            v: foreman_store::SCHEMA_VERSION,
            loop_id: "loop-1".to_string(),
            repo: repo.to_path_buf(),
            objective: "ship it".to_string(),
            config: foreman_store::ConfigSnapshot {
                cycle_interval_secs: 60,
                boundary_poll_secs: 1,
                max_orchestrators: Some(2),
            },
            cycle,
            state,
            paused_at: None,
            started_at: now.clone(),
            updated_at: now,
            last_decision: None,
            window: None,
            policy_state: Default::default(),
            attempts: Default::default(),
            parked: Vec::new(),
            in_flight: Vec::new(),
            breaker: Default::default(),
            paused_until: None,
            logged_window_opening: None,
            policy_errors: 0,
        };
        foreman_store.save(&record).unwrap();
        foreman_store
    }

    #[test]
    fn a_running_foreman_is_planned_for_restore_and_respects_scope() {
        let (store, dir) = temp_store();
        let mux = TestMux::default();
        let repo_a = TempDir::new().unwrap();
        let repo_b = TempDir::new().unwrap();
        seed_foreman_record(dir.path(), repo_a.path(), foreman_store::State::Running, 7);

        let all = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();
        assert_eq!(all.candidates.len(), 1);
        let candidate = &all.candidates[0];
        assert_eq!(
            candidate.key,
            RecoverableKey::Foreman {
                repo_root: repo_a.path().to_path_buf(),
            }
        );
        assert_eq!(candidate.handle, foreman::WINDOW_NAME);
        assert_eq!(candidate.agent_display, "foreman · cycle 7");
        assert_eq!(candidate.action, ResurrectAction::Restore);
        assert!(matches!(
            &candidate.target,
            ResurrectTarget::Foreman { repo_root, .. } if repo_root == repo_a.path()
        ));

        let same_repo = plan(
            &store,
            &mux,
            &ResurrectScope::CurrentRepo(repo_a.path().to_path_buf()),
        )
        .unwrap();
        assert_eq!(same_repo.candidates.len(), 1);

        let other_repo = plan(
            &store,
            &mux,
            &ResurrectScope::CurrentRepo(repo_b.path().to_path_buf()),
        )
        .unwrap();
        assert!(other_repo.candidates.is_empty());
    }

    #[test]
    fn a_paused_or_stopped_foreman_is_not_restored() {
        let (store, dir) = temp_store();
        let mux = TestMux::default();
        let paused_repo = TempDir::new().unwrap();
        let stopped_repo = TempDir::new().unwrap();
        seed_foreman_record(
            dir.path(),
            paused_repo.path(),
            foreman_store::State::Paused,
            3,
        );
        seed_foreman_record(
            dir.path(),
            stopped_repo.path(),
            foreman_store::State::Stopped,
            5,
        );

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();
        assert!(plan.candidates.is_empty());
    }

    #[test]
    fn a_running_foreman_whose_loop_is_alive_is_skipped() {
        let (store, dir) = temp_store();
        let mux = TestMux::default();
        let repo = TempDir::new().unwrap();
        let foreman_store =
            seed_foreman_record(dir.path(), repo.path(), foreman_store::State::Running, 2);
        let _alive = foreman_store.lock_loop().unwrap();

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();
        assert_eq!(plan.candidates.len(), 1);
        assert_eq!(plan.candidates[0].action, ResurrectAction::SkipAlreadyOpen);
    }

    #[test]
    fn a_running_foreman_sorts_after_its_orchestrator() {
        let (store, dir) = temp_store();
        let mux = TestMux::default();
        let repo = TempDir::new().unwrap();
        seed(
            &store,
            &mux,
            1,
            repo.path(),
            Some(("orchestrator", "claude")),
        );
        seed_foreman_record(dir.path(), repo.path(), foreman_store::State::Running, 2);

        let plan = plan(&store, &mux, &ResurrectScope::AllRepos).unwrap();
        assert_eq!(plan.candidates.len(), 2);
        assert!(matches!(
            plan.candidates[0].target,
            ResurrectTarget::Orchestrator { .. }
        ));
        assert!(matches!(
            plan.candidates[1].target,
            ResurrectTarget::Foreman { .. }
        ));
    }

    fn make_lifecycle_event(
        kind: &str,
        boot_id: Option<&str>,
        payload: PaneLifecyclePayload,
    ) -> EventEnvelope {
        EventEnvelope::new(
            Topic::PaneLifecycle,
            kind,
            boot_id.map(str::to_string),
            serde_json::to_value(payload).unwrap(),
        )
    }

    fn make_state(
        pane_id: &str,
        pane_pid: u32,
        boot_id: Option<&str>,
        session_name: Option<&str>,
    ) -> AgentState {
        let mut state = test_agent_state("claude", Some("claude"), 1);
        state.pane_key.pane_id = pane_id.to_string();
        state.pane_pid = pane_pid;
        state.boot_id = boot_id.map(str::to_string);
        state.session_name = session_name.map(str::to_string);
        state
    }

    #[test]
    fn parse_boot_change_old_id_extracts_previous_boot() {
        assert_eq!(parse_boot_change_old_id("100:1 -> 200:2"), Some("100:1"));
        assert_eq!(parse_boot_change_old_id("old->new"), Some("old"));
        assert_eq!(parse_boot_change_old_id("  a:b  ->  c:d "), Some("a:b"));
        assert_eq!(parse_boot_change_old_id(" -> 200:2"), None);
        assert_eq!(parse_boot_change_old_id("no arrow here"), None);
        assert_eq!(parse_boot_change_old_id(""), None);
    }

    #[test]
    fn clean_close_events_exclude_candidate_from_resurrect() {
        let live = LiveMux {
            panes: HashMap::new(),
            boot_id: Some("200:2".to_string()),
            windows: HashSet::new(),
            sessions: HashSet::new(),
        };
        let events = vec![
            make_lifecycle_event(
                "pane-exited",
                Some("100:1"),
                PaneLifecyclePayload {
                    pane_id: Some("%1".to_string()),
                    pane_pid: Some(11),
                    window_id: None,
                    session: None,
                    command: None,
                    exit_status: None,
                    signal: None,
                    reason: None,
                },
            ),
            make_lifecycle_event(
                "pane-killed",
                Some("100:1"),
                PaneLifecyclePayload {
                    pane_id: Some("%2".to_string()),
                    pane_pid: Some(22),
                    window_id: None,
                    session: None,
                    command: None,
                    exit_status: None,
                    signal: None,
                    reason: None,
                },
            ),
            make_lifecycle_event(
                "session-closed",
                Some("100:1"),
                PaneLifecyclePayload {
                    pane_id: None,
                    pane_pid: None,
                    window_id: None,
                    session: Some("work".to_string()),
                    command: None,
                    exit_status: None,
                    signal: None,
                    reason: None,
                },
            ),
            make_lifecycle_event(
                "pane-exited",
                Some("100:1"),
                PaneLifecyclePayload {
                    pane_id: Some("%3".to_string()),
                    pane_pid: None,
                    window_id: Some("@3".to_string()),
                    session: None,
                    command: None,
                    exit_status: None,
                    signal: None,
                    reason: None,
                },
            ),
            make_lifecycle_event(
                "pane-died",
                Some("100:1"),
                PaneLifecyclePayload {
                    pane_id: Some("%4".to_string()),
                    pane_pid: Some(44),
                    window_id: None,
                    session: None,
                    command: None,
                    exit_status: Some(1),
                    signal: None,
                    reason: None,
                },
            ),
            make_lifecycle_event(
                "window-unlinked",
                Some("100:1"),
                PaneLifecyclePayload {
                    pane_id: None,
                    pane_pid: None,
                    window_id: Some("@5".to_string()),
                    session: Some("other".to_string()),
                    command: None,
                    exit_status: None,
                    signal: None,
                    reason: None,
                },
            ),
            make_lifecycle_event(
                "boot-changed",
                Some("200:2"),
                PaneLifecyclePayload {
                    pane_id: None,
                    pane_pid: None,
                    window_id: None,
                    session: None,
                    command: None,
                    exit_status: None,
                    signal: None,
                    reason: Some("100:1 -> 200:2".to_string()),
                },
            ),
        ];
        let lifecycle = LifecycleIndex::from_events(&events);

        assert!(!live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%1", 11, Some("100:1"), None)
        ));
        assert!(!live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%2", 22, Some("100:1"), None)
        ));
        assert!(!live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%9", 99, Some("100:1"), Some("work"))
        ));
        assert!(!live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%3", 33, Some("100:1"), None)
        ));
        assert!(live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%1", 999, Some("100:1"), None)
        ));
        assert!(live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%4", 44, Some("100:1"), None)
        ));
        assert!(live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%5", 55, Some("100:1"), Some("other"))
        ));
    }

    #[test]
    fn boot_changed_marks_old_boot_as_crash_without_marking_new_boot() {
        let live = LiveMux {
            panes: HashMap::new(),
            boot_id: Some("200:2".to_string()),
            windows: HashSet::new(),
            sessions: HashSet::new(),
        };
        let events = vec![
            make_lifecycle_event(
                "boot-changed",
                Some("200:2"),
                PaneLifecyclePayload {
                    pane_id: None,
                    pane_pid: None,
                    window_id: None,
                    session: None,
                    command: None,
                    exit_status: None,
                    signal: None,
                    reason: Some("100:1 -> 200:2".to_string()),
                },
            ),
            make_lifecycle_event(
                "boot-changed",
                Some("90:9"),
                PaneLifecyclePayload {
                    pane_id: None,
                    pane_pid: None,
                    window_id: None,
                    session: None,
                    command: None,
                    exit_status: None,
                    signal: None,
                    reason: None,
                },
            ),
        ];
        let lifecycle = LifecycleIndex::from_events(&events);

        assert!(live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%1", 11, Some("100:1"), None)
        ));
        assert!(live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%1", 11, Some("90:9"), None)
        ));
        assert!(!live.is_state_crash_leftover(
            "tmux",
            &lifecycle,
            &make_state("%1", 11, Some("200:2"), None)
        ));
    }

    #[test]
    fn missing_lifecycle_log_falls_back_to_boot_id_check() {
        let live = LiveMux {
            panes: HashMap::new(),
            boot_id: Some("200:2".to_string()),
            windows: HashSet::new(),
            sessions: HashSet::new(),
        };
        let empty = LifecycleIndex::default();

        assert!(live.is_state_crash_leftover(
            "tmux",
            &empty,
            &make_state("%1", 11, Some("100:1"), None)
        ));
        assert!(!live.is_state_crash_leftover(
            "tmux",
            &empty,
            &make_state("%1", 11, Some("200:2"), None)
        ));
    }

    #[test]
    fn session_closed_does_not_mask_recreated_session_with_later_updated_ts() {
        let live = LiveMux {
            panes: HashMap::new(),
            boot_id: Some("200:2".to_string()),
            windows: HashSet::new(),
            sessions: HashSet::new(),
        };
        let mut closed = make_lifecycle_event(
            "session-closed",
            Some("100:1"),
            PaneLifecyclePayload {
                pane_id: None,
                pane_pid: None,
                window_id: None,
                session: Some("work".to_string()),
                command: None,
                exit_status: None,
                signal: None,
                reason: None,
            },
        );
        closed.ts = "2026-01-01T00:01:40Z".to_string();
        let closed_ts = parse_event_unix_ts(&closed.ts).unwrap();
        let lifecycle = LifecycleIndex::from_events(&[closed]);

        let mut old_agent = make_state("%1", 11, Some("100:1"), Some("work"));
        old_agent.updated_ts = closed_ts - 5;
        let mut new_agent = make_state("%2", 22, Some("100:1"), Some("work"));
        new_agent.updated_ts = closed_ts + 5;

        assert!(!live.is_state_crash_leftover("tmux", &lifecycle, &old_agent));
        assert!(live.is_state_crash_leftover("tmux", &lifecycle, &new_agent));
    }
}
