use serde::Deserialize;
use serde::Serialize;
use std::fmt;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum InputExitKey {
    #[default]
    Escape,
    Ctrl(char),
}

impl TryFrom<String> for InputExitKey {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        let value = value.to_ascii_lowercase();
        if value == "esc" {
            return Ok(Self::Escape);
        }
        if let Some(letter) = value.strip_prefix("ctrl+")
            && letter.len() == 1
            && letter.as_bytes()[0].is_ascii_lowercase()
        {
            return Ok(Self::Ctrl(letter.as_bytes()[0] as char));
        }
        Err("input_exit_key must be Esc or Ctrl+<letter> (a-z)".into())
    }
}

impl From<InputExitKey> for String {
    fn from(key: InputExitKey) -> Self {
        match key {
            InputExitKey::Escape => "Esc".into(),
            InputExitKey::Ctrl(letter) => format!("Ctrl+{letter}"),
        }
    }
}

impl fmt::Display for InputExitKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from(*self))
    }
}

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct DashboardConfig {
    pub resurrect_interval: Option<u64>,

    pub input_exit_key: Option<InputExitKey>,

    pub worktrees_tab: Option<bool>,

    pub commit: Option<String>,

    pub merge: Option<String>,

    pub layout: Option<DashboardLayout>,

    pub preview_size: Option<u8>,

    #[serde(default)]
    pub show_check_counts: Option<bool>,

    pub agent_columns: Option<Vec<AgentColumn>>,

    pub worktree_columns: Option<Vec<WorktreeColumn>>,

    #[serde(default)]
    pub sort_mode: Option<String>,

    pub usage_command: Option<String>,
    pub usage_interval: Option<u64>,
    pub usage_timeout: Option<u64>,
    pub usage_block_at_pct: Option<u8>,
    pub status_command: Option<String>,
    pub status_interval: Option<u64>,
    pub status_timeout: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct CostsConfig {
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub interval: Option<u64>,
    #[serde(default)]
    pub timeout: Option<u64>,
    #[serde(default)]
    pub output_limit_bytes: Option<u64>,
    #[serde(default)]
    pub stderr_limit_bytes: Option<u64>,
    #[serde(default)]
    pub poll_interval_ms: Option<u64>,
}

impl CostsConfig {
    pub fn command(&self) -> Option<&str> {
        self.command
            .as_deref()
            .map(str::trim)
            .filter(|cmd| !cmd.is_empty())
    }

    pub fn interval(&self) -> u64 {
        self.interval.unwrap_or(60).max(5)
    }

    pub fn timeout(&self) -> u64 {
        self.timeout.unwrap_or(10).max(1)
    }

    pub fn output_limit_bytes(&self) -> u64 {
        self.output_limit_bytes.unwrap_or(4 * 1024 * 1024).max(1)
    }

    pub fn stderr_limit_bytes(&self) -> u64 {
        self.stderr_limit_bytes.unwrap_or(4 * 1024).max(1)
    }

    pub fn poll_interval_ms(&self) -> u64 {
        self.poll_interval_ms.unwrap_or(10).max(1)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardLayout {
    #[default]
    Stacked,
    SideBySide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentColumn {
    Number,
    Project,
    Worktree,
    Machine,
    Git,
    Pr,
    PrTitle,
    PrIssues,
    Window,
    Label,
    Status,
    Time,
    Title,
    Prompt,
}

pub const DEFAULT_AGENT_COLUMNS: [AgentColumn; 10] = [
    AgentColumn::Number,
    AgentColumn::Project,
    AgentColumn::Worktree,
    AgentColumn::Machine,
    AgentColumn::Git,
    AgentColumn::Pr,
    AgentColumn::Status,
    AgentColumn::Label,
    AgentColumn::Time,
    AgentColumn::Title,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeColumn {
    Number,
    Project,
    Worktree,
    Git,
    Pr,
    PrTitle,
    PrIssues,
    Mux,
    Age,
    Agent,
}

pub const DEFAULT_WORKTREE_COLUMNS: [WorktreeColumn; 8] = [
    WorktreeColumn::Number,
    WorktreeColumn::Project,
    WorktreeColumn::Worktree,
    WorktreeColumn::Git,
    WorktreeColumn::Pr,
    WorktreeColumn::Mux,
    WorktreeColumn::Age,
    WorktreeColumn::Agent,
];

fn columns_or_default<T: Copy + PartialEq>(configured: Option<&[T]>, defaults: &[T]) -> Vec<T> {
    let mut columns = Vec::new();
    for column in configured.unwrap_or(defaults) {
        if !columns.contains(column) {
            columns.push(*column);
        }
    }
    if columns.is_empty() {
        defaults.to_vec()
    } else {
        columns
    }
}

impl DashboardConfig {
    pub fn input_exit_key(&self) -> InputExitKey {
        self.input_exit_key.unwrap_or_default()
    }

    pub fn worktrees_tab(&self) -> bool {
        self.worktrees_tab.unwrap_or(true)
    }

    pub fn commit(&self) -> &str {
        self.commit
            .as_deref()
            .unwrap_or("Commit staged changes with a descriptive message")
    }

    pub fn merge(&self) -> &str {
        self.merge.as_deref().unwrap_or("!workmux merge")
    }

    pub fn preview_size(&self) -> u8 {
        self.preview_size.unwrap_or(60).clamp(10, 90)
    }

    pub fn agent_columns(&self) -> Vec<AgentColumn> {
        columns_or_default(self.agent_columns.as_deref(), &DEFAULT_AGENT_COLUMNS)
    }

    pub fn worktree_columns(&self) -> Vec<WorktreeColumn> {
        columns_or_default(self.worktree_columns.as_deref(), &DEFAULT_WORKTREE_COLUMNS)
    }

    pub fn show_check_counts(&self) -> bool {
        self.show_check_counts.unwrap_or(false)
    }

    pub fn usage_command(&self) -> Option<&str> {
        self.usage_command
            .as_deref()
            .or(self.status_command.as_deref())
            .map(str::trim)
            .filter(|c| !c.is_empty())
    }

    pub fn usage_disabled(&self) -> bool {
        self.usage_command
            .as_deref()
            .or(self.status_command.as_deref())
            .is_some_and(|c| c.trim().is_empty())
    }

    pub fn usage_block_at_pct(&self) -> u8 {
        self.usage_block_at_pct.unwrap_or(80).clamp(1, 100)
    }

    pub fn resurrect_interval(&self) -> u64 {
        self.resurrect_interval.unwrap_or(5).max(1)
    }

    pub fn usage_interval(&self) -> u64 {
        self.usage_interval
            .or(self.status_interval)
            .unwrap_or(60)
            .max(5)
    }

    pub fn toktop_timeout(&self) -> u64 {
        self.usage_timeout
            .or(self.status_timeout)
            .unwrap_or(60)
            .max(1)
    }

    pub fn usage_timeout(&self) -> u64 {
        self.usage_timeout
            .or(self.status_timeout)
            .unwrap_or(10)
            .max(1)
    }
}

#[cfg(test)]
mod tests;
