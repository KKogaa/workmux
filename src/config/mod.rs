use crate::config::durations::deserialize_stale_after;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::collections::HashMap;
mod accessors;
mod agents;
pub use agents::*;
mod codemaxxing;
pub use codemaxxing::*;
mod dashboard;
pub use dashboard::*;
mod defaults;
mod discovery;
pub use discovery::*;
mod durations;
pub use durations::*;
mod example;
pub use example::*;
mod failover;
pub use failover::*;
mod foreman;
pub use foreman::*;
mod init;
mod layout;
pub use layout::*;
mod load;
mod merge;
mod options;
pub use options::*;
mod orchestrator;
pub use orchestrator::*;
mod paths;
pub use paths::*;
mod projects;
pub use projects::*;
mod sandbox;
pub use sandbox::*;
mod sidebar;
pub use sidebar::*;
mod theme;
pub use theme::*;
mod turn_end;
pub use turn_end::*;
#[cfg(test)]
mod testing;

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct Config {
    #[serde(default)]
    pub main_branch: Option<String>,

    #[serde(default)]
    pub base_branch: Option<String>,

    #[serde(default)]
    pub worktree_dir: Option<String>,

    #[serde(default)]
    pub window_prefix: Option<String>,

    #[serde(default)]
    pub panes: Option<Vec<PaneConfig>>,

    #[serde(default)]
    pub layouts: Option<HashMap<String, LayoutConfig>>,

    #[serde(default)]
    pub windows: Option<Vec<WindowConfig>>,

    #[serde(default)]
    pub hook_shell: Option<Vec<String>>,

    #[serde(default)]
    pub post_create: Option<Vec<String>>,

    #[serde(default)]
    pub pre_merge: Option<Vec<String>>,

    #[serde(default)]
    pub pre_remove: Option<Vec<String>>,

    #[serde(default)]
    pub agent: Option<String>,

    #[serde(default)]
    pub merge_strategy: Option<MergeStrategy>,

    #[serde(default)]
    pub merge_keep: Option<bool>,

    #[serde(default)]
    pub confirm_unmerged_removal: Option<bool>,

    #[serde(default)]
    pub worktree_naming: WorktreeNaming,

    #[serde(default)]
    pub worktree_prefix: Option<String>,

    #[serde(default)]
    pub files: FileConfig,

    #[serde(default)]
    pub remote_files: FileConfig,

    #[serde(default)]
    pub status_format: Option<bool>,

    #[serde(default)]
    pub track_agents: Option<AgentScope>,

    #[serde(default)]
    pub status_icons: StatusIcons,

    #[serde(default)]
    pub auto_name: Option<AutoNameConfig>,

    #[serde(default)]
    pub dashboard: DashboardConfig,

    #[serde(default)]
    pub orchestrator: OrchestratorConfig,

    #[serde(default)]
    pub chat: ChatConfig,

    #[serde(default)]
    pub sidebar: SidebarConfig,

    #[serde(default)]
    pub approval: ApprovalConfig,

    #[serde(default)]
    pub limits: LimitsConfig,

    #[serde(default)]
    pub turn_end: TurnEndConfig,

    #[serde(default)]
    pub costs: CostsConfig,

    #[serde(default)]
    pub nerdfont: Option<bool>,

    #[serde(
        default,
        rename = "stale_after",
        deserialize_with = "deserialize_stale_after"
    )]
    pub stale_after_secs: Option<u64>,

    #[serde(default)]
    pub theme: ThemeConfig,

    #[serde(default)]
    pub mode: Option<MuxMode>,

    #[serde(default)]
    pub default_session: Option<String>,

    #[serde(default)]
    pub parent_session: Option<String>,

    #[serde(default)]
    pub window_placement: Option<WindowPlacement>,

    #[serde(default)]
    pub auto_update_check: Option<bool>,

    #[serde(default)]
    pub prompt_file_only: Option<bool>,

    #[serde(default)]
    pub agents: BTreeMap<String, AgentEntry>,

    #[serde(skip)]
    pub agent_type: Option<String>,

    #[serde(skip)]
    pub selected_agent: Option<String>,

    #[serde(default)]
    pub sandbox: SandboxConfig,

    #[serde(default)]
    pub remotes: BTreeMap<String, RemoteConfig>,

    #[serde(default)]
    pub placement: Option<String>,

    #[serde(default)]
    pub notifications: NotificationsConfig,

    #[serde(default)]
    pub repos: ReposConfig,

    #[serde(default)]
    pub web: crate::web::WebConfig,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codemaxxing: Option<CodemaxxingConfig>,

    #[serde(default)]
    pub foreman: ForemanConfig,

    #[serde(default)]
    pub failover: FailoverConfig,

    #[serde(default)]
    pub on_turn_end: OnTurnEndConfig,

    #[serde(default)]
    pub events: EventsConfig,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub github_accounts: BTreeMap<String, String>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, ProjectOverride>,
}
