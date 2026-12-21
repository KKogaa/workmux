//! Application state and business logic for the dashboard TUI.

mod agents;
pub use agents::{PendingApprove, PendingKind, PendingOrchestrator};
mod appearance;
mod background;
pub(super) mod costs;
mod events;
mod preview;
pub(super) mod quota;
mod resurrect;
mod types;
pub(super) mod usage;
mod worktrees;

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

const PR_FETCH_INTERVAL: Duration = Duration::from_secs(30);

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

/// App state for the TUI
pub struct App {
    /// Terminal area used to route mouse coordinates against the rendered frame.
    pub terminal_area: Rect,
    /// The multiplexer backend
    pub mux: Arc<dyn Multiplexer>,
    pub agents: Vec<AgentPane>,
    /// Full agent list before name filtering (populated by refresh())
    all_agents: Vec<AgentPane>,
    /// Orchestrator windows, and their agent rows from before any filtering.
    orchestrator_windows: Vec<grouping::OrchestratorWindow>,
    orchestrator_candidates: Vec<AgentPane>,
    /// Where the orchestrator groups and headings fall in `agents`.
    pub layout: grouping::Layout,
    /// Latest live pane snapshot from refresh(), used for backend-direct captures
    live_panes: HashMap<String, LivePaneInfo>,
    pub default_foreman_repo: Option<PathBuf>,
    pub active_foreman_repo: Option<PathBuf>,
    pub foreman_entries: Vec<ForemanEntry>,
    pub known_repos: Vec<KnownRepo>,
    pub known_repo_rows: HashMap<PathBuf, ForemanRow>,
    repo_roots: HashMap<PathBuf, PathBuf>,
    pub foreman_panel: Option<ForemanPanel>,
    /// What the foreman popup runs; tests swap it to avoid tmux and config.
    pub foreman_perform: ForemanPerform,
    pub table_state: TableState,
    /// Track the selected item by pane_id to preserve selection across reorders
    selected_pane_id: Option<String>,
    /// The directory from which the dashboard was launched (used to indicate the active worktree).
    pub current_worktree: Option<PathBuf>,
    pub stale_threshold_secs: u64,
    /// Pane IDs manually marked as sleeping in the current tmux server.
    pub sleeping_pane_ids: HashSet<String>,
    pub config: Config,
    pub should_quit: bool,
    pub sort_mode: SortMode,
    /// Current view mode (Dashboard or Diff modal)
    pub view_mode: ViewMode,
    pub diff_layout: Option<DiffLayout>,
    /// Cached preview of the currently selected agent's terminal output
    pub preview: Option<String>,
    /// Track which pane_id the preview was captured from (to detect selection changes)
    preview_pane_id: Option<String>,
    /// Last capture of each remote agent no local pane relays, fetched from
    /// its node in the background.
    remote_previews: HashMap<String, String>,
    /// When the last remote preview fetch started, and whether it is still
    /// running.
    remote_preview_fetch: Option<(std::time::Instant, bool)>,
    /// Input mode: keystrokes are sent directly to the selected agent's pane
    pub input_mode: bool,
    /// Manual scroll offset for the preview (None = auto-scroll to bottom)
    pub preview_scroll: Option<u16>,
    /// Number of lines in the current preview content
    pub preview_line_count: u16,
    /// Height of the preview area (updated during rendering)
    pub preview_height: u16,
    /// Git status for each worktree path
    pub git_statuses: HashMap<PathBuf, GitStatus>,
    /// Last time git status was fetched (to throttle background fetches)
    last_git_fetch: std::time::Instant,
    /// Flag to track if a git fetch is in progress (prevents thread pile-up)
    pub is_git_fetching: Arc<AtomicBool>,
    /// PR info indexed by canonical common Git directory, then branch name
    pr_statuses: HashMap<PathBuf, HashMap<String, PrSummary>>,
    /// GitHub check info indexed by canonical common Git directory, then branch name
    check_statuses: HashMap<PathBuf, HashMap<String, CheckSummary>>,
    /// Last PR fetch time
    last_pr_fetch: std::time::Instant,
    /// Flag to prevent concurrent PR fetches
    is_pr_fetching: Arc<AtomicBool>,
    pub usage: usage::UsageState,
    pub costs: costs::CostsState,
    /// Unified event sender (cloned by all background threads)
    pub event_tx: mpsc::Sender<AppEvent>,
    pub(in crate::command::dashboard) broker_connected: bool,
    pending_broker_refreshes: super::events::RefreshBatch,
    /// Cache of repo roots for agent paths
    main_roots: HashMap<PathBuf, PathBuf>,
    /// Common Git directory keys for agent paths, separate from checkout roots.
    repo_keys: HashMap<PathBuf, PathBuf>,
    /// Cached per-project codemaxxing status keyed by project/worktree path.
    codemaxxing_projects: HashMap<PathBuf, bool>,
    /// Orchestrator window ids that currently have codemaxxing enabled.
    codemaxxing_orchestrators: HashSet<String>,
    /// Frame counter for spinner animation (increments each tick)
    pub spinner_frame: u8,
    /// Whether to show the help overlay
    pub show_help: bool,
    /// Preview pane size as percentage (1-90). Higher = larger preview.
    pub preview_size: u8,
    /// Color palette based on the configured theme
    pub palette: ThemePalette,
    /// Current color scheme
    pub scheme: crate::config::ThemeScheme,
    /// Current theme mode (dark/light)
    pub theme_mode: crate::config::ThemeMode,
    /// Path to the global config file (for persisting theme and repo focus changes)
    pub(in crate::command::dashboard) config_path: Option<PathBuf>,
    /// Show only agents from the launch session (`dashboard --session`)
    pub session_only: bool,
    /// Session name at launch time (for session scope filtering)
    launch_session: Option<String>,
    /// Whether the filter input is active (accepting keystrokes)
    pub filter_active: bool,
    /// Text filter for filtering agents by name. Empty string means no filter.
    pub filter_text: String,
    /// Pane ID awaiting kill confirmation (set when pressing x on a working agent)
    pub pending_kill_pane_id: Option<String>,
    pub pending_approve: Option<PendingApprove>,
    dialog_panes: Vec<String>,
    /// Which tab is active (Agents or Worktrees)
    pub active_tab: DashboardTab,
    /// Full worktree list from background fetch (baseline for filtering/sorting)
    all_worktrees: Vec<WorktreeInfo>,
    /// Filtered and sorted worktree list for display
    pub worktrees: Vec<WorktreeInfo>,
    /// Table state for the worktree view
    pub worktree_table_state: TableState,
    /// Track selected worktree by path for stable selection
    selected_worktree_path: Option<PathBuf>,
    /// Filter text for worktree view (separate from agent filter)
    pub worktree_filter_text: String,
    /// Whether worktree filter input is active
    pub worktree_filter_active: bool,
    /// Current sort mode for the worktree list
    pub worktree_sort_mode: WorktreeSortMode,
    /// Pending worktree removal (shown in confirmation modal)
    pub pending_remove: Option<RemovePlan>,
    pub removals: WorktreeRemovals,
    /// Pending bulk sweep state (shown in sweep modal)
    pub pending_sweep: Option<SweepState>,
    /// Pending project picker state (shown in project picker modal)
    pub pending_project_picker: Option<ProjectPicker>,
    /// Pending base branch picker state (shown in base picker modal)
    pub pending_base_picker: Option<BaseBranchPicker>,
    /// Pending orchestrator picker state (shown in orchestrator modal)
    pub pending_orchestrator_picker: Option<super::orchestrator_picker::OrchestratorPicker>,
    /// Running orchestrators offered by `n`
    pub pending_orchestrator_list: Option<super::orchestrator_list::OrchestratorList>,
    /// Orchestrator to select once it shows up as an agent; any input drops it
    pub pending_orchestrator: Option<PendingOrchestrator>,
    /// Pending add-worktree modal state
    pub pending_add_worktree: Option<AddWorktreeState>,
    /// Active sweep progress overlay (blocks input while removing worktrees)
    pub sweep_progress: Option<SweepProgress>,
    /// Override which repo's worktrees are shown (name, git root path)
    pub worktree_project_override: Option<(String, PathBuf)>,
    /// Flag to prevent concurrent worktree fetches
    is_worktree_fetching: Arc<AtomicBool>,
    /// Last time worktree list was fetched
    last_worktree_fetch: std::time::Instant,
    /// Cached git log preview for selected worktree
    pub worktree_preview: Option<String>,
    /// Path of the worktree whose preview is cached
    worktree_preview_path: Option<PathBuf>,
    /// Temporary status message shown in the footer (auto-clears after timeout)
    pub status_message: Option<(String, std::time::Instant)>,
    /// Whether to show the "New: workmux sidebar" tip in the tab header
    pub show_sidebar_tip: bool,
    /// Whether the agents footer may show the remote servers tip; it is
    /// drawn only when the footer has room for it.
    pub show_remote_tip: bool,
    /// Whether this session has counted a drawn remote servers tip.
    remote_tip_counted: bool,
    /// Every agent that can be restored, before name filtering.
    all_recoverable: Vec<ResurrectCandidate>,
    /// Restorable agents shown below the live ones.
    pub recoverable: Vec<ResurrectCandidate>,
    selected_recoverable_key: Option<RecoverableKey>,
    is_resurrect_fetching: Arc<AtomicBool>,
    last_resurrect_fetch: Option<std::time::Instant>,
    /// Bumped after each restore so older plans are dropped.
    resurrect_generation: u64,
    /// Batch awaiting confirmation (shown in the resurrect-all modal)
    pub pending_resurrect_all: Option<Vec<ResurrectCandidate>>,
    /// Active restore overlay (blocks input while restoring)
    pub resurrect_progress: Option<ResurrectProgress>,
    /// Why the last restore of an item failed.
    pub resurrect_errors: HashMap<RecoverableKey, String>,
    /// Pane IDs of agents detected as interrupted by the sidebar daemon.
    pub interrupted_pane_ids: std::collections::HashSet<String>,
    /// Pending command palette state (shown in command palette modal)
    pub pending_command_palette: Option<CommandPaletteState>,
    pub web_panel: Option<super::web_panel::WebPanelModal>,
    /// Whether the detached web server runs, for the footer
    pub web_running: bool,
    /// Context actions opened for an agent or worktree row.
    pub pending_row_context: Option<RowContextMenu>,
    /// Last selected row click used to recognize double-click activation.
    pub last_mouse_row_click: Option<MouseRowClick>,
}

impl App {
    pub fn new(
        mux: Arc<dyn Multiplexer>,
        cli_session_filter: bool,
        event_tx: mpsc::Sender<AppEvent>,
    ) -> Result<Self> {
        let config = Config::load(None)?;

        // Fetch one live pane snapshot up front so backends that derive the
        // active pane, launch session, and reconciled agents from the same
        // query avoid repeating it during startup.
        let initial_snapshot = mux.get_all_live_pane_info_with_boot_id(false).ok();

        // Get the active pane's directory to indicate the active worktree.
        // Try multiplexer first (handles popup case), fall back to current_dir.
        let current_worktree = match &initial_snapshot {
            Some((live_panes, _)) => mux.client_active_pane_path_from(live_panes),
            None => mux.get_client_active_pane_path(),
        }
        .or_else(|_| std::env::current_dir())
        .ok();

        // Preview size: CLI override > tmux saved > config default
        // Clamp to 10-90 to handle manually corrupted tmux variables
        let preview_size = load_preview_size()
            .unwrap_or_else(|| config.dashboard.preview_size())
            .clamp(10, 90);

        // Determine theme mode: config override or auto-detect from terminal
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
        // Sort mode: persisted preference > config.yaml default > priority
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
        // One feature tip at a time: the remote tip waits for the sidebar tip.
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
            remote_previews: HashMap::new(),
            remote_preview_fetch: None,
            input_mode: false,
            preview_scroll: None,
            preview_line_count: 0,
            preview_height: 0,
            git_statuses,
            // Set to past to trigger immediate fetch on first refresh
            last_git_fetch: std::time::Instant::now() - Duration::from_secs(60),
            is_git_fetching: Arc::new(AtomicBool::new(false)),
            pr_statuses,
            check_statuses,
            // Set to past to trigger immediate fetch on first refresh
            last_pr_fetch: std::time::Instant::now() - PR_FETCH_INTERVAL,
            is_pr_fetching: Arc::new(AtomicBool::new(false)),
            usage: usage::UsageState::detect(),
            costs: costs::CostsState::default(),
            event_tx,
            broker_connected: false,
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
            // Set to past so first switch triggers immediate fetch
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

        // Select first item if available
        if !app.agents.is_empty() {
            app.set_selection(Some(0));
        }

        // Initial preview fetch
        app.update_preview();

        // Fetch worktree list early so PR fetching can include worktree repo roots
        app.spawn_worktree_fetch();
        app.spawn_resurrect_fetch(true);

        Ok(app)
    }

    pub fn refresh(&mut self) {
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
            self.refresh_agents_state(None);
        } else if batch.needs_foreman() {
            self.refresh_foreman_row();
        }
        if batch.needs_git_pr() {
            self.last_git_fetch = std::time::Instant::now();
            self.spawn_git_status_fetch();
            if self.spawn_pr_status_fetch() {
                self.last_pr_fetch = std::time::Instant::now();
            }
        }
        if batch.needs_worktrees() && self.active_tab == DashboardTab::Worktrees {
            self.last_worktree_fetch = std::time::Instant::now();
            self.spawn_worktree_fetch();
        }
    }

    pub(in crate::command::dashboard) fn refresh_safety_net(&mut self) {
        self.refresh_web_state();
        self.maybe_spawn_usage_command();
        if self.active_tab == DashboardTab::Costs {
            self.refresh_costs_live_statuses();
            self.maybe_spawn_costs_fetch();
        }
        if self.last_pr_fetch.elapsed() >= PR_FETCH_INTERVAL && self.spawn_pr_status_fetch() {
            self.last_pr_fetch = std::time::Instant::now();
        }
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
        self.refresh_agents_state(snapshot);

        // Trigger background git status fetch every 5 seconds
        if self.last_git_fetch.elapsed() >= Duration::from_secs(5) {
            self.last_git_fetch = std::time::Instant::now();
            self.spawn_git_status_fetch();
        }

        self.maybe_spawn_usage_command();
        if self.active_tab == DashboardTab::Costs {
            self.refresh_costs_live_statuses();
            self.maybe_spawn_costs_fetch();
        }

        // Trigger PR fetch every 30 seconds (only update timer if fetch actually started)
        if self.last_pr_fetch.elapsed() >= PR_FETCH_INTERVAL && self.spawn_pr_status_fetch() {
            self.last_pr_fetch = std::time::Instant::now();
        }

        // Trigger background worktree fetch every 5 seconds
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
    ) {
        // Load agents from StateStore with reconciliation against live pane state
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

        // Load interrupted pane IDs from daemon runtime state
        if let Ok(store) = StateStore::new() {
            let backend = self.mux.name();
            let instance = self.mux.instance_id();
            let runtime = store.read_runtime(backend, &instance);
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            // Ignore stale runtime state (daemon not running for >15s)
            if now.saturating_sub(runtime.updated_ts) <= 15 {
                self.interrupted_pane_ids = runtime.interrupted_pane_ids;
            } else {
                self.interrupted_pane_ids.clear();
            }
        }

        // Cache repo roots for ALL agents before filtering (project picker needs all projects).
        // A remote agent's path is not a local checkout.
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
            // Resolve repo roots in parallel using threads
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
        self.prune_idle_orchestrators(now_ts);
        self.refresh_foreman_row();

        // Apply session scope filter after caching repo roots
        if self.session_only {
            agents::retain_session(&mut self.all_agents, self.launch_session.as_deref());
        }

        // Apply name filter, sort, and restore selection
        self.apply_filters();
        self.resolve_pending_orchestrator();
    }

    /// Find the orchestrator windows and keep their rows from `all_agents`, so
    /// call this before anything narrows that list.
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
        let global = crate::config::global_codemaxxing_enabled();
        let overrides = crate::state::StateStore::open_read_only()
            .and_then(|store| store.codemaxxing_overrides());
        for (path, common_dir) in paths {
            let enabled = global
                || overrides.as_ref().is_ok_and(|overrides| {
                    crate::config::project_codemaxxing_cached(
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

    pub fn selection_codemaxxing(&self) -> bool {
        match self.codemaxxing_target() {
            Ok(CodemaxxingTarget::Orchestrator { enabled, .. })
            | Ok(CodemaxxingTarget::Project { enabled, .. }) => enabled,
            Err(_) => false,
        }
    }

    pub fn toggle_codemaxxing(&mut self) {
        if matches!(self.active_tab, DashboardTab::Usage | DashboardTab::Costs) {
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
                format!("⚡ Codemaxxing ON for {window}")
            } else {
                format!("Codemaxxing OFF for {window}")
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
                format!("⚡ Codemaxxing ON for {project}")
            } else {
                format!("Codemaxxing OFF for {project}")
            },
            summary,
            next,
        ))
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
                DashboardTab::Usage => Context::UsageNormal,
                DashboardTab::Costs => Context::CostsNormal,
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

/// Remote agents run in tmux windows on the local machine, so the tip only
/// shows in a local tmux dashboard.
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
        DashboardTab::Usage | DashboardTab::Costs => Err(""),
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
