mod agents;
pub(super) use agents::open_url;
pub use agents::{PendingApprove, PendingKind, PendingOrchestrator};
mod appearance;
mod background;
mod bot_card;
mod bot_chat;
mod bot_form;
mod bots;
mod chat;
pub(super) mod costs;
mod events;
mod graph;
mod preview;
pub(super) mod quota;
mod resurrect;
mod types;
pub(super) mod usage;
mod worktrees;

pub use bot_card::{CardOnScreen, card_on_screen};
pub use bot_form::{
    BotForm, BotKind, BotPopup, FormField, FormMode, REPO_ROWS, RepoList, RepoPicker, RepoRow,
};
pub use bots::{BotsCommand, BotsState, HitArea, RowKind, bot_offers, stop_agents_sentence};
pub use chat::{ChatId, ChatTab, ChatView, StartChat};
pub use graph::{FilterEdit, GraphCommand, GraphState};
pub use types::*;

use anyhow::Result;
use ratatui::layout::Rect;
use ratatui::widgets::TableState;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::foreman_panel::{ForemanEntry, ForemanPanel, ForemanPerform, ForemanTarget, perform};
use crate::codemaxxing::Scope;
use crate::command::foreman_store::Store;
use crate::config::Config;
use crate::git::{self, GitStatus};
use crate::github::{CheckSummary, PrSummary};
use crate::multiplexer::{AgentPane, LivePaneInfo, Multiplexer};
use crate::repos::{self, KnownRepo, RepoSource};
use crate::state::StateStore;
use crate::workflow::resurrect::{RecoverableKey, ResurrectCandidate};
use crate::workflow::types::WorktreeInfo;

use super::diff_render::DiffLayout;
use super::foreman_row::{self, ForemanRow, RunningWindow};
use super::grouping;
use super::keymap::Context;
use super::ui::theme::ThemePalette;
use crate::command::foreman_overview;

use super::settings::load_preview_size;
use super::sort::{SortMode, WorktreeSortMode};

fn repo_display_name(repo: &std::path::Path) -> String {
    repo.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| repo.to_string_lossy().into_owned())
}

pub(in crate::command::dashboard) fn foreman_target_for(
    repo: &std::path::Path,
) -> Option<ForemanTarget> {
    let state_dir = crate::xdg::state_dir().ok()?;
    let store = Store::for_repo(&state_dir, repo);
    Some(ForemanTarget {
        name: repo_display_name(repo),
        repo: repo.to_path_buf(),
        store,
    })
}

fn build_foreman_entries(
    state_dir: &std::path::Path,
    repos_config: &crate::config::ReposConfig,
    default_repo: Option<&std::path::Path>,
) -> Vec<ForemanEntry> {
    if !repos_config.focus.is_empty() {
        return repos::resolve_focus_repos(state_dir, repos_config)
            .into_iter()
            .map(|known| ForemanEntry {
                target: ForemanTarget {
                    name: known.name,
                    store: Store::for_repo(state_dir, &known.path),
                    repo: known.path,
                },
                row: None,
            })
            .collect();
    }
    default_repo
        .map(|repo| ForemanEntry {
            target: ForemanTarget {
                name: repo_display_name(repo),
                store: Store::for_repo(state_dir, repo),
                repo: repo.to_path_buf(),
            },
            row: None,
        })
        .into_iter()
        .collect()
}

fn own_claude_sessions(
    states: &[crate::state::AgentState],
    agents: &[AgentPane],
) -> HashMap<String, super::session_model::SessionRef> {
    let session_ids: HashMap<&str, &str> = states
        .iter()
        .filter_map(|state| {
            let id = state.agent_session_id.as_deref()?;
            Some((state.pane_key.pane_id.as_str(), id))
        })
        .collect();
    agents
        .iter()
        .filter(|agent| agent.remote.is_none() && agent.agent_kind.as_deref() == Some("claude"))
        .filter_map(|agent| {
            let session = super::session_model::SessionRef {
                session_id: session_ids.get(agent.pane_id.as_str())?.to_string(),
                cwd: agent.path.clone(),
            };
            Some((agent.pane_id.clone(), session))
        })
        .collect()
}

pub struct App {
    pub terminal_area: Rect,
    pub mux: Arc<dyn Multiplexer>,
    pub agents: Vec<AgentPane>,
    all_agents: Vec<AgentPane>,
    orchestrator_windows: Vec<grouping::OrchestratorWindow>,
    orchestrator_candidates: Vec<AgentPane>,
    pub row_meta: HashMap<String, super::row_meta::AgentRowMeta>,
    runs_cache: super::row_meta::CachedRunsIndex,
    pub run_started: HashMap<String, u64>,
    pub graph: GraphState,
    pub bots: BotsState,
    pub session_models: super::session_model::SessionModels,
    pub layout: grouping::Layout,
    live_panes: HashMap<String, LivePaneInfo>,
    pub default_foreman_repo: Option<PathBuf>,
    pub active_foreman_repo: Option<PathBuf>,
    pub foreman_entries: Vec<ForemanEntry>,
    pub known_repos: Vec<KnownRepo>,
    pub known_repo_rows: HashMap<PathBuf, ForemanRow>,
    repo_roots: HashMap<PathBuf, PathBuf>,
    pub foreman_panel: Option<ForemanPanel>,
    pub foreman_perform: ForemanPerform,
    pub table_state: TableState,
    selected_pane_id: Option<String>,
    pub current_worktree: Option<PathBuf>,
    pub stale_threshold_secs: u64,
    pub sleeping_pane_ids: HashSet<String>,
    pub config: Config,
    pub should_quit: bool,
    pub sort_mode: SortMode,
    pub view_mode: ViewMode,
    pub diff_layout: Option<DiffLayout>,
    pub preview: Option<String>,
    preview_pane_id: Option<String>,
    pub chat: ChatTab,
    pub bot_chats: HashMap<String, ChatTab>,
    pub start_chat_with: StartChat,
    remote_previews: HashMap<String, String>,
    remote_preview_fetch: Option<(std::time::Instant, bool)>,
    pub input_mode: bool,
    pub preview_scroll: Option<u16>,
    pub preview_line_count: u16,
    pub preview_height: u16,
    pub git_statuses: HashMap<PathBuf, GitStatus>,
    last_git_fetch: std::time::Instant,
    pub is_git_fetching: Arc<AtomicBool>,
    pr_statuses: HashMap<PathBuf, HashMap<String, PrSummary>>,
    check_statuses: HashMap<PathBuf, HashMap<String, CheckSummary>>,
    last_pr_fetch: Option<std::time::Instant>,
    is_pr_fetching: Arc<AtomicBool>,
    pub usage: usage::UsageState,
    pub costs: costs::CostsState,
    pub event_tx: mpsc::Sender<AppEvent>,
    pub(in crate::command::dashboard) broker_connected: bool,
    pub(in crate::command::dashboard) sidebar_active: bool,
    pending_broker_refreshes: super::events::RefreshBatch,
    pub(in crate::command::dashboard) main_roots: HashMap<PathBuf, PathBuf>,
    repo_keys: HashMap<PathBuf, PathBuf>,
    pub(in crate::command::dashboard) codemaxxing_projects: HashMap<PathBuf, bool>,
    codemaxxing_orchestrators: HashSet<String>,
    pub spinner_frame: u8,
    pub show_help: bool,
    pub preview_size: u8,
    pub palette: ThemePalette,
    pub scheme: crate::config::ThemeScheme,
    pub theme_mode: crate::config::ThemeMode,
    pub(in crate::command::dashboard) config_path: Option<PathBuf>,
    pub session_only: bool,
    launch_session: Option<String>,
    pub filter_active: bool,
    pub filter_text: String,
    pub pending_kill_pane_id: Option<String>,
    pub pending_approve: Option<PendingApprove>,
    dialog_panes: Vec<String>,
    pub active_tab: DashboardTab,
    all_worktrees: Vec<WorktreeInfo>,
    pub worktrees: Vec<WorktreeInfo>,
    pub worktree_table_state: TableState,
    selected_worktree_path: Option<PathBuf>,
    pub worktree_filter_text: String,
    pub worktree_filter_active: bool,
    pub worktree_sort_mode: WorktreeSortMode,
    pub pending_remove: Option<RemovePlan>,
    pub removals: WorktreeRemovals,
    pub pending_sweep: Option<SweepState>,
    pub pending_project_picker: Option<ProjectPicker>,
    pub pending_base_picker: Option<BaseBranchPicker>,
    pub pending_orchestrator_picker: Option<super::orchestrator_picker::OrchestratorPicker>,
    pub pending_orchestrator_list: Option<super::orchestrator_list::OrchestratorList>,
    pub pending_orchestrator: Option<PendingOrchestrator>,
    pub pending_add_worktree: Option<AddWorktreeState>,
    pub sweep_progress: Option<SweepProgress>,
    pub worktree_project_override: Option<(String, PathBuf)>,
    is_worktree_fetching: Arc<AtomicBool>,
    last_worktree_fetch: std::time::Instant,
    pub worktree_preview: Option<String>,
    worktree_preview_path: Option<PathBuf>,
    pub status_message: Option<(String, std::time::Instant)>,
    pub show_sidebar_tip: bool,
    pub show_remote_tip: bool,
    remote_tip_counted: bool,
    all_recoverable: Vec<ResurrectCandidate>,
    pub recoverable: Vec<ResurrectCandidate>,
    selected_recoverable_key: Option<RecoverableKey>,
    is_resurrect_fetching: Arc<AtomicBool>,
    last_resurrect_fetch: Option<std::time::Instant>,
    resurrect_generation: u64,
    pub pending_resurrect_all: Option<Vec<ResurrectCandidate>>,
    pub resurrect_progress: Option<ResurrectProgress>,
    pub resurrect_errors: HashMap<RecoverableKey, String>,
    pub interrupted_pane_ids: std::collections::HashSet<String>,
    pub pending_command_palette: Option<CommandPaletteState>,
    pub web_panel: Option<super::web_panel::WebPanelModal>,
    pub web_running: bool,
    pub pending_row_context: Option<RowContextMenu>,
    pub last_mouse_row_click: Option<MouseRowClick>,
}

impl App {
    pub fn new(
        mux: Arc<dyn Multiplexer>,
        cli_session_filter: bool,
        event_tx: mpsc::Sender<AppEvent>,
    ) -> Result<Self> {
        let config = Config::load(None)?;

        let initial_snapshot = mux.get_all_live_pane_info_with_boot_id(false).ok();

        let current_worktree = match &initial_snapshot {
            Some((live_panes, _)) => mux.client_active_pane_path_from(live_panes),
            None => mux.get_client_active_pane_path(),
        }
        .or_else(|_| std::env::current_dir())
        .ok();

        let preview_size = load_preview_size()
            .unwrap_or_else(|| config.dashboard.preview_size())
            .clamp(10, 90);

        let theme_mode = config
            .theme
            .mode
            .unwrap_or_else(|| match terminal_light::luma() {
                Ok(luma) if luma > 0.6 => crate::config::ThemeMode::Light,
                _ => crate::config::ThemeMode::Dark,
            });
        let scheme = config.theme.scheme;
        let palette = ThemePalette::from_config(&config.theme, theme_mode);
        let config_path = crate::config::global_config_path();
        let sort_mode = SortMode::load_with_default(
            config
                .dashboard
                .sort_mode
                .as_deref()
                .map(SortMode::parse)
                .unwrap_or_default(),
        );
        let launch_session = match &initial_snapshot {
            Some((live_panes, _)) => mux.client_session_from(live_panes),
            None => mux.client_session(),
        };
        let git_statuses = git::load_status_cache();
        let pr_statuses = crate::github::load_pr_cache();
        let check_statuses = crate::github::load_check_cache();
        let show_sidebar_tip = crate::tips::should_show_sidebar_tip();
        let show_remote_tip = !show_sidebar_tip && should_show_remote_tip(mux.as_ref(), &config);

        let default_foreman_repo = current_worktree
            .as_deref()
            .and_then(|wt| git::get_main_worktree_root_in(Some(wt)).ok());
        let state_dir_opt = crate::xdg::state_dir().ok();
        if let (Some(state_dir), Some(repo)) = (&state_dir_opt, &default_foreman_repo) {
            repos::remember(state_dir, repo, RepoSource::Remembered);
        }
        let known_repos = state_dir_opt
            .as_deref()
            .and_then(|sd| repos::list_known(sd, &config.repos, false).ok())
            .unwrap_or_default();
        let foreman_entries = state_dir_opt
            .as_deref()
            .map(|sd| build_foreman_entries(sd, &config.repos, default_foreman_repo.as_deref()))
            .unwrap_or_default();
        let active_foreman_repo = default_foreman_repo.clone();
        let discovery_tx = (!config.repos.roots.is_empty()).then(|| event_tx.clone());
        let discovery_cfg = config.repos.clone();

        let mut app = Self {
            terminal_area: Rect::default(),
            mux,
            agents: Vec::new(),
            all_agents: Vec::new(),
            orchestrator_windows: Vec::new(),
            orchestrator_candidates: Vec::new(),
            row_meta: HashMap::new(),
            runs_cache: super::row_meta::CachedRunsIndex::default(),
            run_started: HashMap::new(),
            bots: BotsState::default(),
            graph: GraphState {
                hide_ended: !super::settings::load_graph_show_ended(),
                save_show_ended: Some(super::settings::save_graph_show_ended),
                density: super::settings::load_graph_density(),
                save_density: Some(super::settings::save_graph_density),
                ..GraphState::default()
            },
            session_models: super::session_model::SessionModels::default(),
            layout: grouping::Layout::default(),
            live_panes: HashMap::new(),
            table_state: TableState::default(),
            selected_pane_id: None,
            default_foreman_repo,
            active_foreman_repo,
            foreman_entries,
            known_repos,
            known_repo_rows: HashMap::new(),
            repo_roots: HashMap::new(),
            foreman_panel: None,
            foreman_perform: perform,
            current_worktree,
            stale_threshold_secs: config.stale_after_secs(),
            sleeping_pane_ids: HashSet::new(),
            config,
            should_quit: false,
            sort_mode,
            view_mode: ViewMode::default(),
            diff_layout: None,
            preview: None,
            preview_pane_id: None,
            chat: ChatTab::default(),
            bot_chats: HashMap::new(),
            start_chat_with: chat::start_and_wait,
            remote_previews: HashMap::new(),
            remote_preview_fetch: None,
            input_mode: false,
            preview_scroll: None,
            preview_line_count: 0,
            preview_height: 0,
            git_statuses,
            last_git_fetch: std::time::Instant::now() - Duration::from_secs(60),
            is_git_fetching: Arc::new(AtomicBool::new(false)),
            pr_statuses,
            check_statuses,
            last_pr_fetch: None,
            is_pr_fetching: Arc::new(AtomicBool::new(false)),
            usage: usage::UsageState::detect(),
            costs: costs::CostsState::default(),
            event_tx,
            broker_connected: false,
            sidebar_active: false,
            pending_broker_refreshes: super::events::RefreshBatch::default(),
            main_roots: HashMap::new(),
            repo_keys: HashMap::new(),
            codemaxxing_projects: HashMap::new(),
            codemaxxing_orchestrators: HashSet::new(),
            spinner_frame: 0,
            show_help: false,
            preview_size,
            palette,
            scheme,
            theme_mode,
            config_path,
            session_only: cli_session_filter,
            launch_session,
            filter_active: false,
            filter_text: String::new(),
            pending_kill_pane_id: None,
            pending_approve: None,
            dialog_panes: Vec::new(),
            active_tab: DashboardTab::Agents,
            all_worktrees: Vec::new(),
            worktrees: Vec::new(),
            worktree_table_state: TableState::default(),
            selected_worktree_path: None,
            worktree_filter_text: String::new(),
            worktree_filter_active: false,
            worktree_sort_mode: WorktreeSortMode::load(),
            pending_remove: None,
            removals: WorktreeRemovals::default(),
            pending_sweep: None,
            pending_project_picker: None,
            pending_base_picker: None,
            pending_orchestrator_picker: None,
            pending_orchestrator_list: None,
            pending_orchestrator: None,
            pending_add_worktree: None,
            worktree_project_override: None,
            is_worktree_fetching: Arc::new(AtomicBool::new(false)),
            last_worktree_fetch: std::time::Instant::now() - Duration::from_secs(60),
            worktree_preview: None,
            worktree_preview_path: None,
            status_message: None,
            show_sidebar_tip,
            show_remote_tip,
            remote_tip_counted: false,
            interrupted_pane_ids: std::collections::HashSet::new(),
            pending_command_palette: None,
            web_panel: None,
            web_running: false,
            pending_row_context: None,
            last_mouse_row_click: None,
            sweep_progress: None,
            all_recoverable: Vec::new(),
            recoverable: Vec::new(),
            selected_recoverable_key: None,
            is_resurrect_fetching: Arc::new(AtomicBool::new(false)),
            last_resurrect_fetch: None,
            resurrect_generation: 0,
            pending_resurrect_all: None,
            resurrect_progress: None,
            resurrect_errors: HashMap::new(),
        };

        app.refresh_with_snapshot(initial_snapshot);

        if let (Some(tx), Some(state_dir)) = (discovery_tx, state_dir_opt) {
            std::thread::spawn(move || {
                if let Ok(found) = repos::sync_discovered(&state_dir, &discovery_cfg) {
                    let _ = tx.send(AppEvent::ReposDiscovered(found));
                }
            });
        }

        if !app.agents.is_empty() {
            app.set_selection(Some(0));
        }

        app.update_preview();

        app.spawn_worktree_fetch();
        app.spawn_resurrect_fetch(true);

        Ok(app)
    }

    pub fn refresh(&mut self) {
        self.sidebar_active = crate::command::sidebar::sidebar_active(self.mux.as_ref());
        self.refresh_with_snapshot(None);
        self.spawn_resurrect_fetch(false);
    }

    pub(in crate::command::dashboard) fn flush_broker_refreshes(&mut self) {
        let batch = self.pending_broker_refreshes.take();
        if batch.is_empty() {
            return;
        }
        if batch.resync {
            self.refresh();
            return;
        }
        if batch.needs_agents() {
            self.sleeping_pane_ids = load_sleeping_pane_ids(self.mux.as_ref());
            self.refresh_agents_state(None, self.sidebar_active);
        } else if batch.needs_foreman() {
            self.refresh_foreman_row();
            self.request_bots();
        }
        if batch.needs_git_pr() {
            self.last_git_fetch = std::time::Instant::now();
            self.spawn_git_status_fetch();
            self.maybe_spawn_pr_status_fetch();
        }
        if batch.needs_worktrees() && self.active_tab == DashboardTab::Worktrees {
            self.last_worktree_fetch = std::time::Instant::now();
            self.spawn_worktree_fetch();
        }
    }

    pub(in crate::command::dashboard) fn refresh_safety_net(&mut self) {
        self.refresh_web_state();
        self.session_models.scan();
        self.maybe_spawn_usage_command();
        if self.active_tab == DashboardTab::Costs {
            self.refresh_costs_live_statuses();
            self.maybe_spawn_costs_fetch();
        }
        self.maybe_spawn_pr_status_fetch();
        self.spawn_resurrect_fetch(false);
    }

    pub(in crate::command::dashboard) fn clear_expired_status_message(&mut self) {
        if let Some((_, created)) = &self.status_message
            && created.elapsed() >= Duration::from_millis(1500)
        {
            self.status_message = None;
        }
    }

    fn refresh_with_snapshot(
        &mut self,
        snapshot: Option<(HashMap<String, LivePaneInfo>, Option<String>)>,
    ) {
        self.sleeping_pane_ids = load_sleeping_pane_ids(self.mux.as_ref());
        self.refresh_web_state();
        self.refresh_agents_state(snapshot, true);

        if self.last_git_fetch.elapsed() >= Duration::from_secs(5) {
            self.last_git_fetch = std::time::Instant::now();
            self.spawn_git_status_fetch();
        }

        self.maybe_spawn_usage_command();
        if self.active_tab == DashboardTab::Costs {
            self.refresh_costs_live_statuses();
            self.maybe_spawn_costs_fetch();
        }

        self.maybe_spawn_pr_status_fetch();

        if self.active_tab == DashboardTab::Worktrees
            && self.last_worktree_fetch.elapsed() >= Duration::from_secs(5)
        {
            self.last_worktree_fetch = std::time::Instant::now();
            self.spawn_worktree_fetch();
        }

        self.clear_expired_status_message();
    }

    fn refresh_agents_state(
        &mut self,
        snapshot: Option<(HashMap<String, LivePaneInfo>, Option<String>)>,
        prune_stale: bool,
    ) {
        let now_ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let snapshot =
            snapshot.or_else(|| self.mux.get_all_live_pane_info_with_boot_id(false).ok());
        self.all_agents = match snapshot {
            Some((live_panes, boot_id)) => {
                self.live_panes = live_panes;
                StateStore::new()
                    .and_then(|store| {
                        store.load_all_reconciled_agents_from_snapshot(
                            self.mux.as_ref(),
                            &self.live_panes,
                            boot_id.as_deref(),
                            prune_stale,
                        )
                    })
                    .map(|mut agents| {
                        crate::command::agent_scope::retain_workmux_agents(
                            &self.config,
                            self.mux.as_ref(),
                            &mut agents,
                        );
                        crate::remote::agents::for_views(&self.config, agents, now_ts)
                    })
                    .unwrap_or_default()
            }
            None => {
                self.live_panes.clear();
                Vec::new()
            }
        };

        self.dialog_panes = crate::dialog::overlay(&mut self.all_agents, self.mux.as_ref());

        if let Ok(store) = StateStore::new() {
            let backend = self.mux.name();
            let instance = self.mux.instance_id();
            let runtime = store.read_runtime(backend, &instance);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            if now.saturating_sub(runtime.updated_ts) <= 15 {
                self.interrupted_pane_ids = runtime.interrupted_pane_ids;
            } else {
                self.interrupted_pane_ids.clear();
            }
        }

        for agent in &self.all_agents {
            if let Some(remote) = &agent.remote {
                self.repo_roots
                    .insert(agent.path.clone(), remote.project_root.clone());
            }
        }
        let paths_to_resolve: Vec<PathBuf> = self
            .all_agents
            .iter()
            .filter(|a| a.remote.is_none())
            .filter(|a| {
                !self.repo_roots.contains_key(&a.path) || !self.repo_keys.contains_key(&a.path)
            })
            .map(|a| a.path.clone())
            .collect();

        if !paths_to_resolve.is_empty() {
            let results: Vec<_> = paths_to_resolve
                .into_iter()
                .map(|path| {
                    std::thread::spawn(move || {
                        let root = git::get_repo_root_for(&path).ok();
                        let key = git::get_repository_key_in(Some(&path)).ok();
                        (path, root, key)
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .filter_map(|handle| handle.join().ok())
                .collect();

            for (path, root, key) in results {
                if let Some(r) = root {
                    self.repo_roots.insert(path.clone(), r);
                }
                if let Some(key) = key {
                    self.repo_keys.insert(path, key);
                }
            }
        }
        self.refresh_codemaxxing_projects();

        self.refresh_orchestrators();
        self.refresh_row_meta();
        self.prune_idle_orchestrators(now_ts);
        self.refresh_foreman_row();
        let all_for_bots = self.all_agents.clone();
        self.sync_bots_agents(&all_for_bots);
        self.request_bots();

        if self.session_only {
            agents::retain_session(&mut self.all_agents, self.launch_session.as_deref());
        }

        self.apply_filters();
        self.resolve_pending_orchestrator();
    }

    fn refresh_orchestrators(&mut self) {
        self.orchestrator_windows = grouping::orchestrator_windows(
            &self.live_panes,
            &self.mux.orchestrator_window_ids(),
            self.config.orchestrator.window_name(),
        );
        self.orchestrator_candidates = self
            .all_agents
            .iter()
            .filter(|agent| {
                self.orchestrator_windows
                    .iter()
                    .any(|window| window.panes.contains(&agent.pane_id))
            })
            .cloned()
            .collect();
        self.codemaxxing_orchestrators = self.mux.codemaxxing_orchestrator_ids();
    }

    pub fn is_orchestrator_pane(&self, pane_id: &str) -> bool {
        self.row_meta
            .get(pane_id)
            .is_some_and(|meta| meta.is_orchestrator)
            || self
                .orchestrator_windows
                .iter()
                .any(|window| window.panes.iter().any(|p| p == pane_id))
    }

    pub fn is_main_checkout(&self, path: &std::path::Path) -> bool {
        self.main_roots.get(path).is_some_and(|root| root == path)
    }

    #[cfg(test)]
    pub(in crate::command::dashboard) fn set_pr(
        &mut self,
        path: &std::path::Path,
        branch: &str,
        pr: PrSummary,
    ) {
        self.repo_keys
            .insert(path.to_path_buf(), path.to_path_buf());
        let branches = self.pr_statuses.entry(path.to_path_buf()).or_default();
        branches.insert(branch.to_string(), pr);
    }

    fn refresh_row_meta(&mut self) {
        use super::row_meta::{AgentRowMeta, ForemanIndex, is_foreman_window};

        let orch_base = self.config.orchestrator.window_name();
        let foreman_index = crate::xdg::state_dir()
            .map(|dir| ForemanIndex::load(&dir))
            .unwrap_or_default();
        let runs_index = match crate::costs::RunLedger::open_default() {
            Ok(store) => Some(self.runs_cache.refresh(&store)),
            Err(_) => None,
        };
        let backend = self.mux.name();
        let instance = self.mux.instance_id();
        let states: Vec<crate::state::AgentState> = StateStore::new()
            .and_then(|store| store.list_all_agents())
            .unwrap_or_default()
            .into_iter()
            .filter(|state| {
                state.pane_key.backend == backend && state.pane_key.instance == instance
            })
            .collect();
        let sessions = own_claude_sessions(&states, &self.all_agents);
        self.session_models.track(sessions);
        self.session_models.scan();
        let state_orch_meta: HashMap<String, crate::state::OrchestratorStateMeta> = states
            .into_iter()
            .filter_map(|state| Some((state.pane_key.pane_id, state.orchestrator?)))
            .collect();

        let orch_window_by_pane: HashMap<&str, &grouping::OrchestratorWindow> = self
            .orchestrator_windows
            .iter()
            .flat_map(|window| window.panes.iter().map(move |pane| (pane.as_str(), window)))
            .collect();

        let mut parent_origins: HashMap<String, super::row_meta::Origin> = HashMap::new();
        let mut next_meta: HashMap<String, AgentRowMeta> = HashMap::new();
        self.run_started = self
            .all_agents
            .iter()
            .filter_map(|agent| {
                let started = runs_index?.started_at(&agent.path)?;
                Some((agent.pane_id.clone(), started))
            })
            .collect();

        for agent in &self.all_agents {
            let orch_window = orch_window_by_pane.get(agent.pane_id.as_str()).copied();
            let is_orch = orch_window.is_some() || is_foreman_window(&agent.window_name, orch_base);
            if !is_orch {
                continue;
            }
            let orch_meta = state_orch_meta
                .get(&agent.pane_id)
                .cloned()
                .or_else(|| self.mux.pane_orchestrator_meta(&agent.pane_id));
            let foreman_loop = self
                .mux
                .pane_foreman_loop(&agent.pane_id)
                .or_else(|| orch_meta.as_ref().and_then(|m| m.foreman_loop.clone()));
            let origin = foreman_index.resolve_orchestrator(
                &agent.pane_id,
                &agent.window_name,
                foreman_loop.as_deref(),
                orch_base,
            );
            if let Some(id) = orch_window.and_then(|w| w.id.as_deref()) {
                parent_origins.insert(id.to_string(), origin.clone());
            }
            let repo_path = self.main_roots.get(&agent.path).map(|p| p.as_path());
            let (role, model, effort) = super::row_meta::describe(
                self.mux.as_ref(),
                agent,
                true,
                orch_meta.as_ref(),
                runs_index,
                repo_path,
            );
            next_meta.insert(
                agent.pane_id.clone(),
                AgentRowMeta {
                    origin,
                    role,
                    model,
                    effort,
                    is_orchestrator: true,
                },
            );
        }

        for agent in &self.all_agents {
            if next_meta.contains_key(&agent.pane_id) {
                continue;
            }
            let origin = foreman_index.resolve_worker(agent, &parent_origins, orch_base);
            let (role, model, effort) =
                super::row_meta::describe(self.mux.as_ref(), agent, false, None, runs_index, None);
            next_meta.insert(
                agent.pane_id.clone(),
                AgentRowMeta {
                    origin,
                    role,
                    model,
                    effort,
                    is_orchestrator: false,
                },
            );
        }

        self.row_meta = next_meta;
    }

    pub(in crate::command::dashboard) fn reload_known_repos(&mut self) {
        let Ok(state_dir) = crate::xdg::state_dir() else {
            return;
        };
        if let Ok(known) = repos::list_known(&state_dir, &self.config.repos, false) {
            self.known_repos = known;
        }
        self.foreman_entries = build_foreman_entries(
            &state_dir,
            &self.config.repos,
            self.default_foreman_repo.as_deref(),
        );
        self.refresh_foreman_row();
    }

    pub(in crate::command::dashboard) fn active_foreman_target(&self) -> Option<ForemanTarget> {
        let repo = self.active_foreman_repo.as_deref()?;
        if let Some(entry) = self.foreman_entries.iter().find(|e| e.target.repo == repo) {
            return Some(entry.target.clone());
        }
        foreman_target_for(repo)
    }

    pub(in crate::command::dashboard) fn active_foreman_row(&self) -> Option<&ForemanRow> {
        let repo = self.active_foreman_repo.as_deref()?;
        if let Some(entry) = self.foreman_entries.iter().find(|e| e.target.repo == repo) {
            return entry.row.as_ref();
        }
        self.known_repo_rows.get(repo)
    }

    pub(in crate::command::dashboard) fn visible_foreman_entries(&self) -> Vec<&ForemanEntry> {
        self.foreman_entries
            .iter()
            .filter(|entry| entry.row.is_some())
            .collect()
    }

    pub(in crate::command::dashboard) fn is_single_default_foreman_view(&self) -> bool {
        self.config.repos.focus.is_empty() && self.visible_foreman_entries().len() == 1
    }

    fn agent_repos(&mut self) -> HashSet<PathBuf> {
        let roots = &mut self.main_roots;
        self.all_agents
            .iter()
            .filter(|agent| agent.remote.is_none())
            .map(|agent| {
                roots
                    .entry(agent.path.clone())
                    .or_insert_with(|| foreman_overview::main_root(&agent.path))
                    .clone()
            })
            .collect()
    }

    pub(in crate::command::dashboard) fn refresh_foreman_row(&mut self) {
        let agent_repos = self.agent_repos();
        let running: Vec<RunningWindow> = self
            .orchestrator_windows
            .iter()
            .filter(|window| window.running)
            .filter_map(|window| {
                Some(RunningWindow {
                    name: &window.name,
                    pane_id: window.panes.first()?,
                })
            })
            .collect();
        let unmanaged = |repo: &std::path::Path, row: Option<ForemanRow>| {
            row.or_else(|| agent_repos.contains(repo).then_some(ForemanRow::Unmanaged))
        };
        for entry in &mut self.foreman_entries {
            entry.row = unmanaged(
                &entry.target.repo,
                foreman_row::read(&entry.target.store, &running, |pane| {
                    self.mux.pane_foreman_loop(pane)
                }),
            );
            if let Some(row) = &entry.row {
                self.known_repo_rows
                    .insert(entry.target.repo.clone(), row.clone());
            } else {
                self.known_repo_rows.remove(&entry.target.repo);
            }
        }
        let picker_open = matches!(self.foreman_panel, Some(ForemanPanel::PickRepo { .. }));
        let active_outside_entries = self.active_foreman_repo.as_deref().is_some_and(|active| {
            !self
                .foreman_entries
                .iter()
                .any(|entry| entry.target.repo == active)
        });
        if !picker_open && !active_outside_entries {
            return;
        }
        let Ok(state_dir) = crate::xdg::state_dir() else {
            return;
        };
        let entry_repos: HashSet<PathBuf> = self
            .foreman_entries
            .iter()
            .map(|e| e.target.repo.clone())
            .collect();
        if picker_open {
            for known in &self.known_repos {
                if entry_repos.contains(&known.path) {
                    continue;
                }
                let store = Store::for_repo(&state_dir, &known.path);
                let read =
                    foreman_row::read(&store, &running, |pane| self.mux.pane_foreman_loop(pane));
                match unmanaged(&known.path, read) {
                    Some(row) => {
                        self.known_repo_rows.insert(known.path.clone(), row);
                    }
                    None => {
                        self.known_repo_rows.remove(&known.path);
                    }
                }
            }
        } else if let Some(active) = self.active_foreman_repo.clone() {
            let store = Store::for_repo(&state_dir, &active);
            let read = foreman_row::read(&store, &running, |pane| self.mux.pane_foreman_loop(pane));
            match unmanaged(&active, read) {
                Some(row) => {
                    self.known_repo_rows.insert(active, row);
                }
                None => {
                    self.known_repo_rows.remove(&active);
                }
            }
        }
    }

    pub fn is_orchestrator_codemaxxing(&self, pane_id: &str) -> bool {
        self.orchestrator_windows.iter().any(|window| {
            window.panes.iter().any(|p| p == pane_id)
                && window
                    .id
                    .as_ref()
                    .is_some_and(|id| self.codemaxxing_orchestrators.contains(id))
        })
    }

    pub fn is_project_codemaxxing(&self, path: &std::path::Path) -> bool {
        let key = self
            .repo_roots
            .get(path)
            .map(|p| p.as_path())
            .unwrap_or(path);
        self.codemaxxing_projects
            .get(key)
            .or_else(|| self.codemaxxing_projects.get(path))
            .copied()
            .unwrap_or(false)
    }

    pub fn refresh_codemaxxing_projects(&mut self) {
        let mut paths: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
        for agent in &self.all_agents {
            if agent.remote.is_none() {
                let key = self
                    .repo_roots
                    .get(&agent.path)
                    .cloned()
                    .unwrap_or_else(|| agent.path.clone());
                paths
                    .entry(key)
                    .or_insert_with(|| self.repo_keys.get(&agent.path).cloned());
            }
        }
        for wt in &self.all_worktrees {
            let key = self
                .repo_roots
                .get(&wt.path)
                .cloned()
                .unwrap_or_else(|| wt.path.clone());
            paths
                .entry(key)
                .or_insert_with(|| Some(wt.repo_key.clone()));
        }
        if let Some((_, root)) = &self.worktree_project_override {
            paths.entry(root.clone()).or_insert(None);
        }
        if let Some(cwd) = &self.current_worktree {
            let key = self
                .repo_roots
                .get(cwd)
                .cloned()
                .unwrap_or_else(|| cwd.clone());
            paths
                .entry(key)
                .or_insert_with(|| self.repo_keys.get(cwd).cloned());
        }
        self.codemaxxing_projects.clear();
        let global_config = crate::config::Config::load_global().ok().flatten();
        let global = global_config
            .as_ref()
            .is_some_and(crate::config::Config::is_codemaxxing);
        let overrides = crate::state::StateStore::open_read_only()
            .and_then(|store| store.codemaxxing_overrides());
        for (path, common_dir) in paths {
            let enabled = global
                || overrides.as_ref().is_ok_and(|overrides| {
                    crate::config::project_codemaxxing_cached(
                        global_config.as_ref(),
                        overrides,
                        &path,
                        common_dir.as_deref(),
                    )
                });
            self.codemaxxing_projects.insert(path, enabled);
        }
    }

    fn codemaxxing_target(&self) -> Result<CodemaxxingTarget, &'static str> {
        let selected_worktree = self
            .worktree_table_state
            .selected()
            .and_then(|idx| self.worktrees.get(idx))
            .map(|wt| wt.path.as_path());
        let selected_agent = self
            .table_state
            .selected()
            .and_then(|idx| self.agents.get(idx));
        resolve_codemaxxing_target(
            self.active_tab,
            selected_worktree,
            self.worktree_project_override
                .as_ref()
                .map(|(_, path)| path.as_path()),
            selected_agent,
            self.current_worktree.as_deref(),
            |pane_id| self.layout.headers.contains(pane_id),
            |pane_id| self.is_orchestrator_codemaxxing(pane_id),
            |path| self.is_project_codemaxxing(path),
        )
    }

    pub fn selected_codemaxxing_switch(&self) -> (&'static str, bool) {
        self.codemaxxing_target()
            .map_or(("Codemaxxing", false), |target| target.switch())
    }

    pub fn toggle_codemaxxing(&mut self) {
        if matches!(
            self.active_tab,
            DashboardTab::Bots | DashboardTab::Usage | DashboardTab::Costs | DashboardTab::Chat
        ) {
            return;
        }
        let target = match self.codemaxxing_target() {
            Ok(target) => target,
            Err(msg) => {
                self.status_message = Some((msg.to_string(), std::time::Instant::now()));
                return;
            }
        };
        let msg = self
            .apply_codemaxxing_toggle(target)
            .unwrap_or_else(|err| format!("Failed to toggle codemaxxing: {err}"));
        self.status_message = Some((msg, std::time::Instant::now()));
    }

    fn apply_codemaxxing_toggle(&mut self, target: CodemaxxingTarget) -> Result<String> {
        match target {
            CodemaxxingTarget::Orchestrator {
                pane_id,
                window,
                enabled,
            } => self.toggle_orchestrator_codemaxxing(&pane_id, &window, !enabled),
            CodemaxxingTarget::Project { path, .. } => self.toggle_project_codemaxxing(&path),
        }
    }

    fn toggle_orchestrator_codemaxxing(
        &mut self,
        pane_id: &str,
        window: &str,
        next: bool,
    ) -> Result<String> {
        crate::command::orchestrator::set_codemaxxing(self.mux.as_ref(), pane_id, next)?;
        self.refresh_orchestrators();
        let summary = self
            .mux
            .pane_orchestrator_id(pane_id)
            .and_then(|id| {
                crate::codemaxxing::report(self.mux.as_ref(), Scope::Orchestrator(id)).ok()
            })
            .map(|report| report.summary());
        Ok(with_apply_summary(
            if next {
                format!("⚡ Orchestrator codemaxxing ON for {window}")
            } else {
                format!("Orchestrator codemaxxing OFF for {window}")
            },
            summary,
            next,
        ))
    }

    fn toggle_project_codemaxxing(&mut self, target_path: &std::path::Path) -> Result<String> {
        if crate::config::global_codemaxxing_enabled() {
            return Ok("Codemaxxing is ON globally (workmux codemaxxing off --global)".to_string());
        }
        let next = !crate::config::project_codemaxxing_enabled(target_path);
        crate::config::set_project_codemaxxing(target_path, next)?;
        let project = super::agent::extract_project_name(target_path);
        self.refresh_codemaxxing_projects();
        let summary = crate::codemaxxing::main_root_of(target_path)
            .and_then(|root| {
                crate::codemaxxing::report(self.mux.as_ref(), Scope::Project(root)).ok()
            })
            .map(|report| report.summary());
        Ok(with_apply_summary(
            if next {
                format!("⚡ Project codemaxxing ON for {project}")
            } else {
                format!("Project codemaxxing OFF for {project}")
            },
            summary,
            next,
        ))
    }

    /// Something is drawn over the tab.
    pub fn has_modal(&self) -> bool {
        self.sweep_progress.is_some()
            || self.show_help
            || self.pending_kill_pane_id.is_some()
            || self.pending_approve.is_some()
            || self.pending_remove.is_some()
            || self.pending_resurrect_all.is_some()
            || self.resurrect_progress.is_some()
            || self.pending_base_picker.is_some()
            || self.pending_orchestrator_picker.is_some()
            || self.pending_orchestrator_list.is_some()
            || self.pending_project_picker.is_some()
            || self.pending_sweep.is_some()
            || self.pending_add_worktree.is_some()
            || self.pending_command_palette.is_some()
            || self.pending_row_context.is_some()
            || self.web_panel.is_some()
            || self.foreman_panel.is_some()
            || self.bots.confirm_stop.is_some()
            || self.bots.popup.is_some()
            || self.asks_new_chat()
    }

    pub fn asks_new_chat(&self) -> bool {
        self.focused_chat_tab().is_some_and(|tab| tab.confirm_new)
    }

    pub(crate) fn keymap_context(&self) -> Context {
        match &self.view_mode {
            ViewMode::Dashboard => match self.active_tab {
                DashboardTab::Agents => {
                    if self.filter_active {
                        Context::DashboardFilter
                    } else if self.input_mode {
                        Context::DashboardInput
                    } else {
                        Context::DashboardNormal
                    }
                }
                DashboardTab::Worktrees => {
                    if self.worktree_filter_active {
                        Context::WorktreeFilter
                    } else {
                        Context::WorktreeNormal
                    }
                }
                DashboardTab::Graph => {
                    if self.graph.filter_active {
                        Context::GraphFilter
                    } else {
                        Context::GraphNormal
                    }
                }
                DashboardTab::Bots => {
                    if self.input_mode {
                        Context::DashboardInput
                    } else if self.bots.in_work {
                        Context::BotWorkNormal
                    } else if self.focused_chat().is_some() {
                        Context::BotChatNormal
                    } else {
                        Context::BotsNormal
                    }
                }
                DashboardTab::Usage => Context::UsageNormal,
                DashboardTab::Costs => Context::CostsNormal,
                DashboardTab::Chat => {
                    if self.input_mode {
                        Context::DashboardInput
                    } else {
                        Context::ChatNormal
                    }
                }
            },
            ViewMode::Diff(diff) => {
                if diff.patch_mode {
                    if diff.comment_input.is_some() {
                        Context::Comment
                    } else {
                        Context::Patch
                    }
                } else {
                    Context::DiffNormal
                }
            }
        }
    }
}

fn should_show_remote_tip(mux: &dyn Multiplexer, config: &Config) -> bool {
    mux.name() == "tmux"
        && !crate::remote::node::operation::in_session()
        && !crate::sandbox::guest::is_sandbox_guest()
        && crate::tips::remote_tip_due(!config.remotes.is_empty())
}

fn load_sleeping_pane_ids(mux: &dyn Multiplexer) -> HashSet<String> {
    if mux.name() != "tmux" {
        return HashSet::new();
    }

    crate::multiplexer::TmuxBackend::for_socket(&mux.instance_id())
        .global_option("@workmux_sleeping_panes")
        .ok()
        .flatten()
        .map(|value| value.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

#[derive(Debug, PartialEq, Eq)]
enum CodemaxxingTarget {
    Orchestrator {
        pane_id: String,
        window: String,
        enabled: bool,
    },
    Project {
        path: PathBuf,
        enabled: bool,
    },
}

impl CodemaxxingTarget {
    fn switch(&self) -> (&'static str, bool) {
        match self {
            Self::Orchestrator { enabled, .. } => ("Orchestrator codemaxxing", *enabled),
            Self::Project { enabled, .. } => ("Project codemaxxing", *enabled),
        }
    }
}

fn with_apply_summary(head: String, summary: Option<String>, enabled: bool) -> String {
    let mut text = match summary {
        Some(summary) => format!("{head} ({summary})"),
        None => head,
    };
    if enabled && !crate::codemaxxing::hook_installed() {
        text.push_str(". ");
        text.push_str(crate::codemaxxing::HOOK_MISSING_HINT);
    }
    text
}

#[allow(clippy::too_many_arguments)]
fn resolve_codemaxxing_target(
    active_tab: DashboardTab,
    selected_worktree: Option<&std::path::Path>,
    worktree_project_override: Option<&std::path::Path>,
    selected_agent: Option<&AgentPane>,
    current_worktree: Option<&std::path::Path>,
    is_header: impl FnOnce(&str) -> bool,
    is_orchestrator_on: impl FnOnce(&str) -> bool,
    is_project_on: impl FnOnce(&std::path::Path) -> bool,
) -> Result<CodemaxxingTarget, &'static str> {
    match active_tab {
        DashboardTab::Worktrees => {
            let path = selected_worktree
                .or(worktree_project_override)
                .or(current_worktree)
                .ok_or("No local project selected to toggle codemaxxing")?
                .to_path_buf();
            let enabled = is_project_on(&path);
            Ok(CodemaxxingTarget::Project { path, enabled })
        }
        DashboardTab::Agents => resolve_agent_codemaxxing_target(
            selected_agent,
            current_worktree,
            is_header,
            is_orchestrator_on,
            is_project_on,
        ),
        DashboardTab::Graph
        | DashboardTab::Bots
        | DashboardTab::Usage
        | DashboardTab::Costs
        | DashboardTab::Chat => Err(""),
    }
}

fn resolve_agent_codemaxxing_target(
    selected_agent: Option<&AgentPane>,
    current_worktree: Option<&std::path::Path>,
    is_header: impl FnOnce(&str) -> bool,
    is_orchestrator_on: impl FnOnce(&str) -> bool,
    is_project_on: impl FnOnce(&std::path::Path) -> bool,
) -> Result<CodemaxxingTarget, &'static str> {
    let Some(agent) = selected_agent else {
        let path = current_worktree
            .ok_or("No local project selected to toggle codemaxxing")?
            .to_path_buf();
        let enabled = is_project_on(&path);
        return Ok(CodemaxxingTarget::Project { path, enabled });
    };
    if agent.remote.is_some() {
        return Err("Codemaxxing toggle is not supported for remote agents");
    }
    if is_header(&agent.pane_id) {
        return Ok(CodemaxxingTarget::Orchestrator {
            pane_id: agent.pane_id.clone(),
            window: agent.window_name.clone(),
            enabled: is_orchestrator_on(&agent.pane_id),
        });
    }
    let enabled = is_project_on(&agent.path);
    Ok(CodemaxxingTarget::Project {
        path: agent.path.clone(),
        enabled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_agent(pane_id: &str, window: &str, path: &str) -> AgentPane {
        AgentPane {
            name: None,
            parent: None,
            waiting_reason: None,
            label: None,
            codemaxxing: false,
            session: "main".to_string(),
            window_name: window.to_string(),
            pane_id: pane_id.to_string(),
            window_id: "@1".to_string(),
            window_index: Some(1),
            path: PathBuf::from(path),
            pane_title: None,
            status: None,
            status_ts: None,
            activity_ts: None,
            updated_ts: None,
            window_cmd: None,
            agent_command: None,
            agent_kind: None,
            prompt: None,
            remote: None,
        }
    }

    #[test]
    fn selection_codemaxxing_reads_orchestrator_on_header_and_project_elsewhere() {
        let orch = test_agent("%1", "orchestrator", "/tmp/orch-repo");
        let worker = test_agent("%2", "wm-feat", "/tmp/agent-repo");
        let worktree = PathBuf::from("/tmp/agent-repo");

        let header_on = resolve_codemaxxing_target(
            DashboardTab::Agents,
            None,
            None,
            Some(&orch),
            None,
            |p| p == "%1",
            |p| p == "%1",
            |_| false,
        );
        assert_eq!(
            header_on,
            Ok(CodemaxxingTarget::Orchestrator {
                pane_id: "%1".into(),
                window: "orchestrator".into(),
                enabled: true,
            })
        );

        let header_off = resolve_codemaxxing_target(
            DashboardTab::Agents,
            None,
            None,
            Some(&orch),
            None,
            |p| p == "%1",
            |_| false,
            |_| true,
        );
        assert_eq!(
            header_off,
            Ok(CodemaxxingTarget::Orchestrator {
                pane_id: "%1".into(),
                window: "orchestrator".into(),
                enabled: false,
            })
        );

        let worker_target = resolve_codemaxxing_target(
            DashboardTab::Agents,
            None,
            None,
            Some(&worker),
            None,
            |p| p == "%1",
            |_| false,
            |p| p == std::path::Path::new("/tmp/agent-repo"),
        );
        assert_eq!(
            worker_target,
            Ok(CodemaxxingTarget::Project {
                path: worktree.clone(),
                enabled: true,
            })
        );

        let wt_target = resolve_codemaxxing_target(
            DashboardTab::Worktrees,
            Some(&worktree),
            None,
            None,
            None,
            |_| false,
            |_| false,
            |p| p == std::path::Path::new("/tmp/agent-repo"),
        );
        assert_eq!(
            wt_target,
            Ok(CodemaxxingTarget::Project {
                path: worktree,
                enabled: true,
            })
        );
    }
}
