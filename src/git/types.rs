use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct RemoteBranchSpec {
    pub remote: String,
    pub branch: String,
}

#[derive(Debug, Clone)]
pub struct ForkBranchSpec {
    pub owner: String,
    pub branch: String,
}

#[derive(Debug, thiserror::Error)]
#[error("Worktree not found: {0}")]
pub struct WorktreeNotFound(pub String);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStatus {
    pub ahead: usize,
    pub behind: usize,
    pub has_conflict: bool,
    pub is_dirty: bool,
    pub lines_added: usize,
    pub lines_removed: usize,
    #[serde(default)]
    pub uncommitted_added: usize,
    #[serde(default)]
    pub uncommitted_removed: usize,
    #[serde(default)]
    pub cached_at: Option<u64>,
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub has_upstream: bool,
    #[serde(default)]
    pub is_rebasing: bool,
}
