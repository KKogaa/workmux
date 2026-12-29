use std::path::PathBuf;

use crate::config::MuxMode;
use crate::git::RepositoryIdentity;
use crate::github::PrSummary;
use crate::multiplexer::conversation::{ConversationForker, SessionInfo};
use crate::multiplexer::types::ResumeMode;
use crate::multiplexer::{AgentStatus, WindowTarget};
use crate::prompt::Prompt;

pub struct CreateArgs<'a> {
    pub branch_name: &'a str,
    pub handle: &'a str,
    pub base_branch: Option<&'a str>,
    pub remote_branch: Option<&'a str>,
    pub checkout_ref: Option<super::pr::CheckoutRef>,
    pub prompt: Option<&'a Prompt>,
    pub options: SetupOptions,
    pub mode_override: Option<MuxMode>,
    pub agent: Option<&'a str>,
    pub is_explicit_name: bool,
    pub prompt_file_only: bool,
    pub fork_source: Option<ForkSource>,
    pub rescue: Option<ChangeTransfer>,
}

#[derive(Debug, Clone)]
pub struct ChangeTransfer {
    pub source: PathBuf,
    pub include_untracked: bool,
    pub patch: bool,
}

pub struct ProvisionResult {
    pub worktree_path: PathBuf,
    pub working_directory: PathBuf,
    pub branch_name: String,
    pub post_create_hooks_run: usize,
    pub base_branch: Option<String>,
    pub resolved_handle: String,
}

pub struct CreateResult {
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub post_create_hooks_run: usize,
    pub base_branch: Option<String>,
    pub did_switch: bool,
    pub resolved_handle: String,
    pub mux_target_full_name: String,
    pub mode: MuxMode,
}

pub struct MergeResult {
    pub branch_merged: String,
    pub main_branch: String,
    pub had_staged_changes: bool,
    pub cleanup_scheduled: bool,
    pub cleanup_error: Option<anyhow::Error>,
}

pub struct RemoveResult {
    pub branch_removed: Option<String>,
    pub cleanup_scheduled: bool,
}

pub struct RenameResult {
    pub old_path: PathBuf,
    pub new_path: PathBuf,
    pub old_handle: String,
    pub new_handle: String,
    pub old_branch: String,
    pub new_branch: Option<String>,
    pub tmux_renamed: usize,
    pub agents_migrated: usize,
}

#[derive(Clone, Debug)]
pub struct WorktreeCleanupIdentity {
    pub device: u64,
    pub inode: u64,
    pub repository: RepositoryIdentity,
}

pub struct DeferredCleanup {
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub handle: String,
    pub keep_branch: bool,
    pub force: bool,
    pub expected_identity: WorktreeCleanupIdentity,
}

#[derive(Clone, Debug)]
pub enum SourceTarget {
    Window(WindowTarget),
    Session { name: String, id: Option<String> },
}

pub struct CleanupResult {
    pub tmux_window_killed: bool,
    pub source_target_is_active: bool,
    pub source_target_to_close: Option<SourceTarget>,
    pub deferred_cleanup: Option<DeferredCleanup>,
}

#[derive(Debug, Clone)]
pub struct SetupOptions {
    pub run_hooks: bool,
    pub run_file_ops: bool,
    pub run_pane_commands: bool,
    pub prompt_file_path: Option<PathBuf>,
    pub focus_window: bool,
    pub working_dir: Option<PathBuf>,
    pub config_root: Option<PathBuf>,
    pub open_if_exists: bool,
    pub mode: MuxMode,
    pub target_window_name: Option<String>,
    pub target_session_name: Option<String>,
    pub window_session_name: Option<String>,
    pub window_token: Option<String>,
    pub primary_window: bool,
    pub label: Option<String>,
    pub parent: Option<crate::multiplexer::OrchestratorRef>,
    pub bot: Option<crate::bot_start::BotOwner>,
    pub run_meta: crate::costs::RunMetaOverrides,
    pub resume_mode: ResumeMode,
    pub codemaxxing: bool,
}

impl SetupOptions {
    #[allow(dead_code)]
    pub fn all() -> Self {
        Self {
            run_hooks: true,
            run_file_ops: true,
            run_pane_commands: true,
            prompt_file_path: None,
            focus_window: true,
            working_dir: None,
            config_root: None,
            open_if_exists: false,
            mode: MuxMode::default(),
            target_window_name: None,
            target_session_name: None,
            window_session_name: None,
            window_token: None,
            primary_window: true,
            label: None,
            parent: None,
            bot: None,
            run_meta: crate::costs::RunMetaOverrides::default(),
            resume_mode: ResumeMode::default(),
            codemaxxing: false,
        }
    }

    pub fn new(run_hooks: bool, run_file_ops: bool, run_pane_commands: bool) -> Self {
        Self {
            run_hooks,
            run_file_ops,
            run_pane_commands,
            prompt_file_path: None,
            focus_window: true,
            working_dir: None,
            config_root: None,
            open_if_exists: false,
            mode: MuxMode::default(),
            target_window_name: None,
            target_session_name: None,
            window_session_name: None,
            window_token: None,
            primary_window: true,
            label: None,
            parent: None,
            bot: None,
            run_meta: crate::costs::RunMetaOverrides::default(),
            resume_mode: ResumeMode::default(),
            codemaxxing: false,
        }
    }

    #[allow(dead_code)]
    pub fn with_prompt(
        run_hooks: bool,
        run_file_ops: bool,
        run_pane_commands: bool,
        prompt_file_path: Option<PathBuf>,
    ) -> Self {
        Self {
            run_hooks,
            run_file_ops,
            run_pane_commands,
            prompt_file_path,
            focus_window: true,
            working_dir: None,
            config_root: None,
            open_if_exists: false,
            mode: MuxMode::default(),
            target_window_name: None,
            target_session_name: None,
            window_session_name: None,
            window_token: None,
            primary_window: true,
            label: None,
            parent: None,
            bot: None,
            run_meta: crate::costs::RunMetaOverrides::default(),
            resume_mode: ResumeMode::default(),
            codemaxxing: false,
        }
    }

    pub fn primary_mux_target_name<'a>(&'a self, handle: &'a str) -> &'a str {
        match self.mode {
            MuxMode::Window => self.target_window_name.as_deref().unwrap_or(handle),
            MuxMode::Session => self.target_session_name.as_deref().unwrap_or(handle),
        }
    }

    pub fn has_explicit_primary_mux_target(&self) -> bool {
        match self.mode {
            MuxMode::Window => self.target_window_name.is_some(),
            MuxMode::Session => self.target_session_name.is_some(),
        }
    }
}

pub struct ForkSource {
    pub forker: Box<dyn ConversationForker>,
    pub session: SessionInfo,
}

#[derive(Clone)]
pub struct AgentStatusSummary {
    pub statuses: Vec<AgentStatus>,
    pub details: Vec<Option<String>>,
    pub codemaxxing: bool,
}

#[derive(Clone)]
pub struct WorktreeInfo {
    pub repo_key: PathBuf,
    pub handle: String,
    pub branch: String,
    pub path: PathBuf,
    pub is_main: bool,
    pub mode: MuxMode,
    pub has_mux_window: bool,
    pub has_unmerged: bool,
    pub pr_info: Option<PrSummary>,
    pub agent_status: Option<AgentStatusSummary>,
    pub created_at: Option<u64>,
    pub base_branch: Option<String>,
}
