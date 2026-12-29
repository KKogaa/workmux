use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WindowTarget {
    pub full_name: String,
    pub parent_session: Option<String>,
    pub window_id: Option<String>,
}

impl WindowTarget {
    pub fn new(full_name: String, parent_session: Option<String>) -> Self {
        Self {
            full_name,
            parent_session,
            window_id: None,
        }
    }

    pub fn with_id(full_name: String, parent_session: Option<String>, window_id: String) -> Self {
        Self {
            full_name,
            parent_session,
            window_id: Some(window_id),
        }
    }

    pub fn parent_session(&self) -> Option<&str> {
        self.parent_session.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnedWindowTarget {
    pub target: WindowTarget,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowOwnershipRecord {
    pub window_id: String,
    pub window_name: String,
    pub session_name: String,
    pub token: Option<String>,
    pub pane_path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ResumeMode {
    #[default]
    None,
    Continue,
    ForkSession(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    Working,
    Waiting,
    Check,
    Done,
}

impl AgentStatus {
    pub fn name(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Check => "check",
            Self::Done => "done",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentPane {
    pub session: String,
    pub window_name: String,
    pub pane_id: String,
    #[serde(default)]
    pub window_id: String,
    #[serde(default)]
    pub window_index: Option<u32>,
    pub path: PathBuf,
    pub pane_title: Option<String>,
    pub status: Option<AgentStatus>,
    pub status_ts: Option<u64>,
    #[serde(default)]
    pub activity_ts: Option<u64>,
    #[serde(default)]
    pub updated_ts: Option<u64>,
    #[serde(default)]
    pub window_cmd: Option<String>,
    #[serde(default)]
    pub agent_command: Option<String>,
    #[serde(default)]
    pub agent_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<OrchestratorRef>,

    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codemaxxing: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,

    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteAgent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemoteRef {
    pub remote: String,
    pub ws_id: String,
    pub ex_id: String,
    pub pane: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteAgent {
    #[serde(flatten)]
    pub at: RemoteRef,
    #[serde(default)]
    pub handle: String,
    #[serde(default)]
    pub project_root: PathBuf,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub attached: bool,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub last_seen: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<crate::git::GitStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<EndReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    HostReboot,
}

impl EndReason {
    pub fn label(self) -> &'static str {
        match self {
            Self::HostReboot => "exited (host rebooted)",
        }
    }
}

impl RemoteAgent {
    pub fn new(at: RemoteRef) -> Self {
        Self {
            at,
            handle: String::new(),
            project_root: PathBuf::new(),
            host: String::new(),
            attached: true,
            connected: false,
            last_seen: None,
            git: None,
            ended: None,
        }
    }
}

impl AgentPane {
    pub fn activity_ts(&self) -> Option<u64> {
        self.activity_ts
            .or(self.status_ts)
            .or_else(|| self.status.is_none().then_some(self.updated_ts).flatten())
    }
}

#[derive(Debug, Clone)]
pub struct CreateWindowParams<'a> {
    pub prefix: &'a str,
    pub name: &'a str,
    pub cwd: &'a std::path::Path,
    pub after_window: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct CreateSessionParams<'a> {
    pub prefix: &'a str,
    pub name: &'a str,
    pub cwd: &'a std::path::Path,
    pub initial_window_name: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct CreateWindowInSessionParams<'a> {
    pub session_name: &'a str,
    pub name: Option<&'a str>,
    pub cwd: &'a std::path::Path,
}

#[derive(Debug, Clone)]
pub struct PaneSetupResult {
    pub focus_pane_id: String,
    pub zoom_pane_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PaneSetupOptions<'a> {
    pub run_commands: bool,
    pub prompt_file_path: Option<&'a std::path::Path>,
    pub worktree_root: Option<&'a std::path::Path>,
    pub lima_vm_name: Option<&'a str>,
    pub resume_mode: ResumeMode,
    pub sandbox_supervisor: Option<&'a str>,
    pub path_prefix: Option<&'a std::path::Path>,
    pub agent_env: Vec<(&'static str, String)>,
    pub codemaxxing: bool,
    pub initial_title: Option<&'a str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendType {
    #[default]
    Tmux,
    WezTerm,
    Kitty,
    Zellij,
    Rex,
}

impl std::fmt::Display for BackendType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackendType::Tmux => write!(f, "tmux"),
            BackendType::WezTerm => write!(f, "wezterm"),
            BackendType::Kitty => write!(f, "kitty"),
            BackendType::Zellij => write!(f, "zellij"),
            BackendType::Rex => write!(f, "rex"),
        }
    }
}

impl BackendType {
    pub const ALL: [BackendType; 5] = [
        BackendType::Tmux,
        BackendType::WezTerm,
        BackendType::Kitty,
        BackendType::Zellij,
        BackendType::Rex,
    ];

    pub fn expected_names() -> String {
        Self::ALL
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("|")
    }
}

impl std::str::FromStr for BackendType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let wanted = s.to_lowercase();
        Self::ALL
            .into_iter()
            .find(|backend| backend.to_string() == wanted)
            .ok_or_else(|| format!("unknown backend: {}", wanted))
    }
}

#[derive(Debug)]
pub struct LivePaneSnapshot {
    pub pane: LivePaneInfo,
    pub boot_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LivePaneInfo {
    pub pid: Option<u32>,

    pub current_command: Option<String>,

    pub working_dir: PathBuf,

    pub title: Option<String>,

    pub session: Option<String>,

    pub window: Option<String>,

    pub session_id: Option<String>,

    pub window_id: Option<String>,

    pub window_index: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaneScreenMode {
    pub alternate_screen: bool,
    pub mouse_sgr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatPane {
    pub pane_id: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPane {
    pub pane_id: String,
    pub window: String,
    pub dir: PathBuf,
    pub orchestrator: bool,
    pub owner: String,
    pub asked: bool,
    pub command: Option<String>,
    pub marked_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OrchestratorRef {
    pub id: String,
    pub name: String,
}

impl OrchestratorRef {
    pub fn encode(&self) -> String {
        format!("{} {}", self.id, self.name)
    }

    pub fn decode(value: &str) -> Option<Self> {
        let (id, name) = value.trim().split_once(' ')?;
        Some(Self {
            id: id.to_string(),
            name: name.to_string(),
        })
    }
}
