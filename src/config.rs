use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fmt;
use std::fs;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use tracing::debug;

use crate::command::foreman_window::{RunWindow, parse_clock};
use crate::state::StateStore;
use crate::util::{PROJECT_PLACEHOLDER, expand_project_placeholder};
use crate::{cmd, git, nerdfont};
use which::{which, which_in};

/// Default script for cleaning up node_modules directories before worktree deletion.
/// This script moves node_modules to a temporary location and deletes them in the background,
/// making the workmux remove command return almost instantly.
const NODE_MODULES_CLEANUP_SCRIPT: &str = include_str!("scripts/cleanup_node_modules.sh");

/// Placeholder usable in `pre_remove` that expands to the built-in
/// node_modules cleanup script. Lets a project keep the fast cleanup alongside
/// its own hooks, which would otherwise replace the automatic default.
const CLEANUP_NODE_MODULES_PLACEHOLDER: &str = "<cleanup-node-modules>";

/// Names of lockfiles that mark a directory as a Node.js package.
const NODE_LOCKFILES: [&str; 3] = ["pnpm-lock.yaml", "package-lock.json", "yarn.lock"];

/// Default inactivity period before an agent is considered stale.
pub const DEFAULT_STALE_AFTER_SECS: u64 = 60 * 60;

/// Default idle period before an open dashboard prunes an orchestrator.
pub const DEFAULT_ORCHESTRATOR_PRUNE_AFTER_SECS: u64 = 60 * 60;

fn parse_stale_after(value: &str) -> Result<u64, String> {
    let value = value.trim();
    let digit_count = value.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count == 0 {
        return Err("expected seconds or a duration such as 90m or 5h".to_string());
    }

    let amount = value[..digit_count]
        .parse::<u64>()
        .map_err(|_| "duration is too large".to_string())?;
    let multiplier = match value[digit_count..].trim().to_ascii_lowercase().as_str() {
        "" | "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        _ => return Err("duration unit must be s, m, h, or d".to_string()),
    };
    amount
        .checked_mul(multiplier)
        .ok_or_else(|| "duration is too large".to_string())
}

pub const DEFAULT_FOREMAN_CYCLE_INTERVAL_SECS: u64 = 10 * 60;
pub const DEFAULT_FOREMAN_WATCHDOG_INTERVAL_SECS: u64 = 5 * 60;
pub const DEFAULT_FOREMAN_BOUNDARY_POLL_SECS: u64 = 1;
pub const DEFAULT_FOREMAN_HANDOVER_TIMEOUT_SECS: u64 = 10;
pub const DEFAULT_FOREMAN_MAX_ORCHESTRATORS: usize = 1;
pub const DEFAULT_FOREMAN_IDLE_AFTER_SECS: u64 = 30 * 60;
pub const DEFAULT_FOREMAN_DIGEST_AT: &str = "07:30";
pub const DEFAULT_FOREMAN_POLICY_COMMAND: &str = "fleet-route foreman-cycle";
pub const DEFAULT_FOREMAN_POLICY_TIMEOUT_SECS: u64 = 5 * 60;
pub const DEFAULT_FOREMAN_BREAKER_MAX_ATTEMPTS: u32 = 2;
pub const DEFAULT_FOREMAN_BREAKER_LOOP_FAILURES: u32 = 3;
pub const DEFAULT_FOREMAN_THRASH_SAME_OUTPUT: u32 = 3;
pub const DEFAULT_FOREMAN_THRASH_CYCLES_WITHOUT_MERGE: u32 = 12;
pub const DEFAULT_FAILOVER_ROUTE_COMMAND: &str = "fleet-route failover";
pub const DEFAULT_FAILOVER_ROUTE_TIMEOUT_SECS: u64 = 60;
pub const DEFAULT_FAILOVER_MAX_FAILOVERS: u32 = 2;
pub const DEFAULT_FAILOVER_TRANSCRIPT_MESSAGES: usize = 12;
pub const DEFAULT_FAILOVER_TRANSCRIPT_CHARS: usize = 4000;
pub const DEFAULT_FAILOVER_PANE_TAIL_LINES: u16 = 40;
pub const DEFAULT_FAILOVER_REASON_CHARS: usize = 500;
pub const DEFAULT_FAILOVER_ROUTE_POLL_MS: u64 = 200;

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct FailoverConfig {
    #[serde(default)]
    pub enabled: Option<bool>,

    #[serde(default)]
    pub route_command: Option<String>,

    #[serde(
        default,
        rename = "route_timeout",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub route_timeout_secs: Option<u64>,

    #[serde(default)]
    pub max_failovers: Option<u32>,

    #[serde(default)]
    pub transcript_messages: Option<usize>,

    #[serde(default)]
    pub transcript_chars: Option<usize>,

    #[serde(default)]
    pub pane_tail_lines: Option<u16>,

    #[serde(default)]
    pub reason_chars: Option<usize>,

    #[serde(default)]
    pub route_poll_ms: Option<u64>,
}

impl FailoverConfig {
    pub fn applies_to(&self, codemaxxing: bool) -> bool {
        self.enabled.unwrap_or(codemaxxing)
    }

    pub fn route_command(&self) -> &str {
        self.route_command
            .as_deref()
            .unwrap_or(DEFAULT_FAILOVER_ROUTE_COMMAND)
    }

    pub fn route_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.route_timeout_secs
                .unwrap_or(DEFAULT_FAILOVER_ROUTE_TIMEOUT_SECS),
        )
    }

    pub fn max_failovers(&self) -> u32 {
        self.max_failovers.unwrap_or(DEFAULT_FAILOVER_MAX_FAILOVERS)
    }

    pub fn transcript_messages(&self) -> usize {
        self.transcript_messages
            .unwrap_or(DEFAULT_FAILOVER_TRANSCRIPT_MESSAGES)
    }

    pub fn transcript_chars(&self) -> usize {
        self.transcript_chars
            .unwrap_or(DEFAULT_FAILOVER_TRANSCRIPT_CHARS)
    }

    pub fn pane_tail_lines(&self) -> u16 {
        self.pane_tail_lines
            .unwrap_or(DEFAULT_FAILOVER_PANE_TAIL_LINES)
    }

    pub fn reason_chars(&self) -> usize {
        self.reason_chars.unwrap_or(DEFAULT_FAILOVER_REASON_CHARS)
    }

    pub fn route_poll(&self) -> std::time::Duration {
        std::time::Duration::from_millis(
            self.route_poll_ms
                .unwrap_or(DEFAULT_FAILOVER_ROUTE_POLL_MS)
                .max(1),
        )
    }
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct BreakerConfig {
    #[serde(default)]
    pub max_attempts: Option<NonZeroU32>,

    #[serde(default)]
    pub loop_failures: Option<NonZeroU32>,
}

impl BreakerConfig {
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
            .map_or(DEFAULT_FOREMAN_BREAKER_MAX_ATTEMPTS, NonZeroU32::get)
    }

    pub fn loop_failures(&self) -> u32 {
        self.loop_failures
            .map_or(DEFAULT_FOREMAN_BREAKER_LOOP_FAILURES, NonZeroU32::get)
    }

    fn tightened_by(&self, project: &Self) -> Self {
        let lower = |global: u32, project: Option<NonZeroU32>| {
            NonZeroU32::new(project.map_or(global, |value| value.get().min(global)))
        };
        Self {
            max_attempts: lower(self.max_attempts(), project.max_attempts),
            loop_failures: lower(self.loop_failures(), project.loop_failures),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq)]
pub struct ThrashConfig {
    #[serde(default)]
    pub same_output: Option<NonZeroU32>,

    #[serde(default)]
    pub cycles_without_merge: Option<NonZeroU32>,

    #[serde(default, deserialize_with = "deserialize_positive_f64")]
    pub max_quota_per_merge: Option<f64>,
}

fn deserialize_positive_f64<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<f64>::deserialize(deserializer)?;
    match value {
        Some(n) if !n.is_finite() || n <= 0.0 => Err(serde::de::Error::custom(
            "foreman.thrash.max_quota_per_merge must be a positive finite number",
        )),
        other => Ok(other),
    }
}

impl ThrashConfig {
    pub fn same_output(&self) -> u32 {
        self.same_output
            .map_or(DEFAULT_FOREMAN_THRASH_SAME_OUTPUT, NonZeroU32::get)
    }

    pub fn cycles_without_merge(&self) -> u32 {
        self.cycles_without_merge
            .map_or(DEFAULT_FOREMAN_THRASH_CYCLES_WITHOUT_MERGE, NonZeroU32::get)
    }

    fn tightened_by(&self, project: &Self) -> Self {
        let lower = |global: u32, project: Option<NonZeroU32>| {
            NonZeroU32::new(project.map_or(global, |value| value.get().min(global)))
        };
        let max_quota_per_merge = match (self.max_quota_per_merge, project.max_quota_per_merge) {
            (Some(global), Some(proj)) => Some(global.min(proj)),
            (global, proj) => global.or(proj),
        };
        Self {
            same_output: lower(self.same_output(), project.same_output),
            cycles_without_merge: lower(self.cycles_without_merge(), project.cycles_without_merge),
            max_quota_per_merge,
        }
    }
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq)]
pub struct ForemanConfig {
    #[serde(
        default,
        rename = "cycle_interval",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub cycle_interval_secs: Option<u64>,

    #[serde(
        default,
        rename = "watchdog_interval",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub watchdog_interval_secs: Option<u64>,

    #[serde(
        default,
        rename = "boundary_poll",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub boundary_poll_secs: Option<u64>,

    #[serde(
        default,
        rename = "handover_timeout",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub handover_timeout_secs: Option<u64>,

    #[serde(
        default,
        rename = "idle_after",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub idle_after_secs: Option<u64>,

    #[serde(default, deserialize_with = "deserialize_digest_at")]
    pub digest_at: Option<String>,

    #[serde(default)]
    pub window: Option<RunWindow>,

    #[serde(default)]
    pub max_orchestrators: Option<usize>,

    #[serde(default)]
    pub policy_command: Option<String>,

    #[serde(
        default,
        rename = "policy_timeout",
        deserialize_with = "deserialize_foreman_duration"
    )]
    pub policy_timeout_secs: Option<u64>,

    #[serde(default)]
    pub breaker: BreakerConfig,

    #[serde(default)]
    pub thrash: ThrashConfig,
}

fn deserialize_digest_at<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    match value.as_deref().map(parse_clock) {
        Some(None) => Err(serde::de::Error::custom("foreman.digest_at must be HH:MM")),
        _ => Ok(value),
    }
}

impl ForemanConfig {
    pub fn digest_at(&self) -> time::Time {
        parse_clock(
            self.digest_at
                .as_deref()
                .unwrap_or(DEFAULT_FOREMAN_DIGEST_AT),
        )
        .unwrap_or(time::Time::MIDNIGHT)
    }

    pub fn window(&self) -> RunWindow {
        self.window.unwrap_or_default()
    }

    pub fn cycle_interval_secs(&self) -> u64 {
        self.cycle_interval_secs
            .unwrap_or(DEFAULT_FOREMAN_CYCLE_INTERVAL_SECS)
    }

    pub fn watchdog_interval_secs(&self) -> u64 {
        self.watchdog_interval_secs
            .unwrap_or(DEFAULT_FOREMAN_WATCHDOG_INTERVAL_SECS)
    }

    pub fn boundary_poll_secs(&self) -> u64 {
        self.boundary_poll_secs
            .unwrap_or(DEFAULT_FOREMAN_BOUNDARY_POLL_SECS)
    }

    pub fn idle_after(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.idle_after_secs
                .unwrap_or(DEFAULT_FOREMAN_IDLE_AFTER_SECS),
        )
    }

    pub fn max_orchestrators(&self) -> usize {
        self.max_orchestrators
            .unwrap_or(DEFAULT_FOREMAN_MAX_ORCHESTRATORS)
    }

    pub fn policy_command(&self) -> &str {
        self.policy_command
            .as_deref()
            .unwrap_or(DEFAULT_FOREMAN_POLICY_COMMAND)
    }

    pub fn policy_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.policy_timeout_secs
                .unwrap_or(DEFAULT_FOREMAN_POLICY_TIMEOUT_SECS),
        )
    }

    pub fn handover_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.handover_timeout_secs
                .unwrap_or(DEFAULT_FOREMAN_HANDOVER_TIMEOUT_SECS),
        )
    }
}

fn deserialize_foreman_duration<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match deserialize_stale_after(deserializer)? {
        Some(0) => Err(serde::de::Error::custom(
            "foreman durations must be greater than zero",
        )),
        value => Ok(value),
    }
}

fn parse_prune_after(value: &str) -> Result<u64, String> {
    if value.trim().eq_ignore_ascii_case("off") {
        return Ok(0);
    }
    parse_stale_after(value)
}

fn deserialize_prune_after<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PruneAfter {
        Seconds(u64),
        Duration(String),
    }

    match Option::<PruneAfter>::deserialize(deserializer)? {
        None => Ok(None),
        Some(PruneAfter::Seconds(secs)) => Ok(Some(secs)),
        Some(PruneAfter::Duration(value)) => parse_prune_after(&value)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

fn deserialize_stale_after<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct StaleAfterVisitor;

    impl<'de> serde::de::Visitor<'de> for StaleAfterVisitor {
        type Value = Option<u64>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("seconds as an integer or a duration such as 90m or 5h")
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(Some(value))
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            u64::try_from(value)
                .map(Some)
                .map_err(|_| E::custom("stale_after cannot be negative"))
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            parse_stale_after(value).map(Some).map_err(E::custom)
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            self.visit_str(&value)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(None)
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(None)
        }
    }

    deserializer.deserialize_any(StaleAfterVisitor)
}

/// Whether `root` or any of its immediate subdirectories contains a Node.js
/// lockfile.
///
/// Monorepos often keep the lockfile in a package directory (`dashboard/`,
/// `frontend/`) rather than at the root, so a root-only check would miss them.
/// The search stops at depth 1 and skips hidden directories and `node_modules`
/// to keep the cost to a handful of directory reads.
fn has_node_lockfile(root: &Path) -> bool {
    fn has_lockfile_in(dir: &Path) -> bool {
        NODE_LOCKFILES.iter().any(|name| dir.join(name).is_file())
    }

    if has_lockfile_in(root) {
        return true;
    }

    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };

    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" {
            return false;
        }
        entry.file_type().is_ok_and(|t| t.is_dir()) && has_lockfile_in(&entry.path())
    })
}

/// Configuration for file operations during worktree creation
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct FileConfig {
    /// Glob patterns for files to copy from the repo root to the new worktree
    #[serde(default)]
    pub copy: Option<Vec<String>>,

    /// Glob patterns for files to symlink from the repo root into the new worktree
    #[serde(default)]
    pub symlink: Option<Vec<String>>,
}

/// Configuration for agent status icons displayed in tmux window bar
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct StatusIcons {
    /// Icon shown when agent is working. Default: 🤖
    pub working: Option<String>,
    /// Icon shown when agent is waiting for input. Default: 💬
    pub waiting: Option<String>,
    /// Icon shown when agent is done. Default: ✅
    pub done: Option<String>,
    pub check: Option<String>,
    /// Icon shown for an orchestrator whose turn ended. Default: 💤
    pub idle: Option<String>,
}

impl StatusIcons {
    pub fn working(&self) -> &str {
        self.working.as_deref().unwrap_or("🤖")
    }

    pub fn waiting(&self) -> &str {
        self.waiting.as_deref().unwrap_or("💬")
    }

    pub fn done(&self) -> &str {
        self.done.as_deref().unwrap_or("✅")
    }

    pub fn check(&self) -> &str {
        self.check.as_deref().unwrap_or("⚠")
    }

    pub fn idle(&self) -> &str {
        self.idle.as_deref().unwrap_or("💤")
    }
}

/// Configuration for LLM-based branch name generation
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct AutoNameConfig {
    /// Custom command to use instead of `llm` for branch name generation.
    /// The command string is split into program and arguments (e.g., "claude -p").
    /// The composed prompt is piped via stdin at execution time.
    /// When set, `model` is ignored.
    pub command: Option<String>,

    /// Model to use with llm CLI (e.g., "gpt-4o-mini", "claude-3-5-sonnet").
    /// If not set, uses llm's default model. Ignored when `command` is set.
    pub model: Option<String>,

    /// Custom system prompt for branch name generation.
    /// If not set, uses the default prompt that asks for a kebab-case branch name.
    pub system_prompt: Option<String>,

    /// Whether to always run in background mode when using --auto-name.
    /// If true, the window will be created but not focused.
    pub background: Option<bool>,
}

/// Key reserved for leaving dashboard input mode.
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

/// Configuration for dashboard actions (commit, merge keybindings)
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct DashboardConfig {
    /// Seconds between rebuilds of the recoverable agents list. Default: 5.
    pub resurrect_interval: Option<u64>,

    /// Key that exits input mode. Default: Esc.
    pub input_exit_key: Option<InputExitKey>,

    /// Show the Worktrees tab. Default: true.
    pub worktrees_tab: Option<bool>,

    /// Text to send to agent for commit action (c key).
    /// Default: "Commit staged changes with a descriptive message"
    pub commit: Option<String>,

    /// Text to send to agent for merge action (m key).
    /// Default: "!workmux merge"
    pub merge: Option<String>,

    /// Dashboard arrangement: stacked (default) or side_by_side.
    pub layout: Option<DashboardLayout>,

    /// Size of the preview pane as a percentage of content height or width (10-90).
    /// Default: 60 (60% for preview, 40% for table)
    pub preview_size: Option<u8>,

    /// Show check pass/total counts alongside check icon (default: false)
    #[serde(default)]
    pub show_check_counts: Option<bool>,

    /// Columns of the agents table, in display order. Columns left out of the
    /// list are not rendered.
    /// Default: number, project, worktree, machine, git, pr, status, time, title.
    pub agent_columns: Option<Vec<AgentColumn>>,

    /// Columns of the worktree table, in display order. Omit a column to hide it.
    /// Default: number, project, worktree, git, pr, mux, age, agent.
    pub worktree_columns: Option<Vec<WorktreeColumn>>,

    /// Default sort mode for the agent list: "priority", "project", "recency", "natural".
    /// Used when the dashboard has no persisted sort preference.
    /// Default: "priority"
    #[serde(default)]
    pub sort_mode: Option<String>,

    pub usage_command: Option<String>,
    pub usage_interval: Option<u64>,
    pub usage_timeout: Option<u64>,
    /// Used percentage at which the built-in Usage view marks a quota pool as blocked.
    /// Default: 80.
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

/// Turn-end approval detection, on top of the built-in question detection.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct ApprovalConfig {
    /// Regexes matched against the lines at the end of an agent's last
    /// message. A match records the agent as waiting instead of done.
    #[serde(default)]
    pub patterns: Option<Vec<String>>,

    /// Text the dashboard `a` key sends to a waiting agent.
    /// Default: "approved, go ahead".
    #[serde(default)]
    pub approve_text: Option<String>,

    #[serde(default)]
    pub merge_text: Option<String>,
}

impl ApprovalConfig {
    pub const DEFAULT_APPROVE_TEXT: &str = "approved, go ahead";
    pub const DEFAULT_MERGE_TEXT: &str = "merge the PR and delete the branch";

    /// Configured patterns; empty when unset.
    pub fn patterns(&self) -> &[String] {
        self.patterns.as_deref().unwrap_or_default()
    }

    /// Text sent on approval; blank falls back to the default.
    pub fn approve_text(&self) -> &str {
        self.approve_text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(Self::DEFAULT_APPROVE_TEXT)
    }

    pub fn merge_text(&self) -> &str {
        self.merge_text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or(Self::DEFAULT_MERGE_TEXT)
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct LimitsConfig {
    #[serde(default)]
    pub enabled: Option<bool>,

    #[serde(default)]
    pub patterns: Option<Vec<String>>,
}

impl LimitsConfig {
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(true)
    }

    pub fn patterns(&self) -> Vec<String> {
        self.patterns.clone().unwrap_or_else(|| {
            DEFAULT_LIMIT_PATTERNS
                .iter()
                .map(|pattern| (*pattern).to_string())
                .collect()
        })
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct TurnEndConfig {
    #[serde(default)]
    pub scan_lines: Option<usize>,

    #[serde(default)]
    pub max_reason_chars: Option<usize>,

    #[serde(default)]
    pub message_markers: Option<Vec<String>>,
}

impl TurnEndConfig {
    pub fn scan_lines(&self) -> usize {
        self.scan_lines.unwrap_or(12).max(1)
    }

    pub fn max_reason_chars(&self) -> usize {
        self.max_reason_chars.unwrap_or(200).max(1)
    }

    pub fn message_markers(&self) -> Vec<String> {
        self.message_markers
            .clone()
            .unwrap_or_else(|| ["⏺", "●", "✦"].into_iter().map(str::to_string).collect())
    }
}

const DEFAULT_LIMIT_PATTERNS: &[&str] = &[
    r"(?i)usage limit reached for",
    r"(?i)rate limit reached for requests?",
    r"(?i)(?:you(?:'|’)ve|you have) (?:hit|reached) your (?:(?:\d+[- ]hour |usage ))?limit",
    r"(?i)out of (?:extra )?usage",
    r"(?i)(?:too many requests|HTTP\s*429\b)",
    r"(?i)(?:quota.*(?:exceeded|exhausted|reached|limit)|(?:exceeded|exhausted|reached).*quota)",
    r"(?i)(?:exceeded|exhausted).*premium request allowance",
    r"(?i)(?:premium )?requests? (?:limit|allowance) (?:reached|exceeded|exhausted)",
    r"(?i)resource[_ ]exhausted",
    r"(?i)rate limit exceeded",
];

/// Which agent sessions workmux tracks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentScope {
    /// Track every agent session in any pane.
    #[default]
    All,
    /// Track only agents in windows workmux created. Ignored by backends
    /// without window ownership.
    WorkmuxOnly,
}

/// Arrangement of the dashboard table and preview.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardLayout {
    /// Table above the preview.
    #[default]
    Stacked,
    /// Preview on the left, table on the right.
    SideBySide,
}

/// A configurable column of the dashboard agents table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentColumn {
    /// Jump key of the row, shown under the `#` header.
    Number,
    /// Project name.
    Project,
    /// Worktree name, with a pane suffix for multi-pane windows.
    Worktree,
    /// Remote the agent runs on, or `local`. Rendered only while at least one
    /// agent is remote.
    Machine,
    /// Git status of the worktree.
    Git,
    /// Pull request and check status. Rendered only while at least one agent
    /// has GitHub status to show.
    Pr,
    /// Pull request title.
    PrTitle,
    /// Issues GitHub reports as closed by the pull request.
    PrIssues,
    /// Multiplexer window index, as shown in the tmux status bar.
    Window,
    /// Free-form label from `workmux add --label`. Rendered only while at
    /// least one agent has a label.
    Label,
    /// Agent status (icons).
    Status,
    /// Time elapsed in the current status.
    Time,
    /// Agent pane title.
    Title,
    /// Latest prompt the user sent to the agent.
    Prompt,
}

/// Columns used when the config does not set `dashboard.agent_columns`.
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

/// A configurable column of the dashboard worktree table.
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

/// Columns used when the config does not set `dashboard.worktree_columns`.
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

    /// Get the preview size percentage (clamped to 10-90).
    /// Default: 60
    pub fn preview_size(&self) -> u8 {
        self.preview_size.unwrap_or(60).clamp(10, 90)
    }

    /// Columns of the agents table, in display order. Duplicates are dropped so
    /// a column is never rendered twice, and an empty or absent list falls back
    /// to the default order.
    pub fn agent_columns(&self) -> Vec<AgentColumn> {
        columns_or_default(self.agent_columns.as_deref(), &DEFAULT_AGENT_COLUMNS)
    }

    /// Columns of the worktree table, in display order. Duplicates are dropped so
    /// a column is never rendered twice, and an empty or absent list falls back
    /// to the default order.
    pub fn worktree_columns(&self) -> Vec<WorktreeColumn> {
        columns_or_default(self.worktree_columns.as_deref(), &DEFAULT_WORKTREE_COLUMNS)
    }

    /// Whether to show check pass/total counts alongside check icons.
    /// Default: false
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

    /// A command set to blank turns the Usage tab off, including the built-in view.
    pub fn usage_disabled(&self) -> bool {
        self.usage_command
            .as_deref()
            .or(self.status_command.as_deref())
            .is_some_and(|c| c.trim().is_empty())
    }

    pub fn usage_block_at_pct(&self) -> u8 {
        self.usage_block_at_pct.unwrap_or(80).clamp(1, 100)
    }

    /// Seconds between rebuilds of the recoverable agents list.
    pub fn resurrect_interval(&self) -> u64 {
        self.resurrect_interval.unwrap_or(5).max(1)
    }

    pub fn usage_interval(&self) -> u64 {
        self.usage_interval
            .or(self.status_interval)
            .unwrap_or(60)
            .max(5)
    }

    /// Timeout for the built-in `toktop` view. The default leaves room for
    /// toktop's vendor fetches, which run one at a time with a 10 s limit each.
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

/// Per-mode template strings for sidebar rendering.
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct TemplatesConfig {
    /// Single-line template for compact mode.
    pub compact: Option<String>,
    /// Multi-line templates for tile mode (one string per line).
    pub tiles: Option<Vec<String>>,
    /// Multi-line templates for horizontal bar chips (one string per line).
    #[serde(alias = "top")]
    pub horizontal: Option<Vec<String>>,
    /// Templates used instead of the ones above while grouping is on.
    pub grouped: Option<GroupedTemplatesConfig>,
}

/// Templates for the grouped presentation. A section header carries the
/// project or session name, so rows there can drop what the header already
/// says. Anything left unset falls back to the ungrouped template of the same
/// name, then to the built-in grouped default.
#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GroupedTemplatesConfig {
    /// Single-line template for compact mode.
    pub compact: Option<String>,
    /// Multi-line templates for tile mode (one string per line).
    pub tiles: Option<Vec<String>>,
    /// Single-line template for group header rows.
    pub header: Option<String>,
}

/// Detailed per-agent icon override: `{ icon, color }`.
///
/// `deny_unknown_fields` catches typos like `colour:` instead of silently
/// dropping them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentIconDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// Per-agent icon and color override.
///
/// Backwards compatible: a bare string (`claude: "C"`) parses as `Plain`.
/// Detailed form (`claude: { icon: "C", color: "#d97757" }`) parses as
/// `Detailed`. Bare key with no value (`claude:`) parses as `Null` and
/// behaves like no override.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum AgentIconConfig {
    Plain(String),
    Detailed(AgentIconDetails),
    Null,
}

impl AgentIconConfig {
    /// Icon override, if any.
    pub fn icon(&self) -> Option<&str> {
        match self {
            Self::Plain(s) => Some(s.as_str()),
            Self::Detailed(d) => d.icon.as_deref(),
            Self::Null => None,
        }
    }

    /// Color override, if any. The string is unparsed; callers parse and
    /// validate at config-load time.
    pub fn color(&self) -> Option<&str> {
        match self {
            Self::Plain(_) | Self::Null => None,
            Self::Detailed(d) => d.color.as_deref(),
        }
    }
}

/// Per-agent icon overrides. Maps agent kind (e.g. "claude", "codex") to
/// either a bare icon string or `{ icon, color }`.
pub type AgentIcons = BTreeMap<String, AgentIconConfig>;

/// Configuration for horizontal sidebar rendering.
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct HorizontalSidebarConfig {
    /// Maximum width of each horizontal item in columns. Default: 24.
    pub item_width: Option<u16>,
}

impl HorizontalSidebarConfig {
    pub fn item_width(&self) -> usize {
        self.item_width.unwrap_or(24).clamp(12, 80) as usize
    }
}

/// Action performed by Enter on a sidebar agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SidebarEnterAction {
    /// Switch to and focus the agent pane.
    #[default]
    Focus,
    /// Show the agent's window while keeping focus in its sidebar.
    Select,
}

/// A named sidebar scope. Lists and filter fields are combined with OR.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidebarView {
    pub name: String,
    #[serde(default)]
    pub sessions: Vec<String>,
    #[serde(default)]
    pub project_dirs: Vec<String>,
    #[serde(default)]
    pub other: bool,
}

pub fn validate_sidebar_views(views: &[SidebarView]) -> anyhow::Result<()> {
    let mut names = std::collections::HashSet::new();
    let mut other = false;
    for view in views {
        anyhow::ensure!(
            !view.name.trim().is_empty()
                && view.name == view.name.trim()
                && !view.name.chars().any(char::is_control)
                && view.name != "All"
                && names.insert(&view.name),
            "sidebar view names must be unique, nonempty, single-line, trimmed and not All"
        );
        let has_filters = !view.sessions.is_empty() || !view.project_dirs.is_empty();
        anyhow::ensure!(
            view.other != has_filters,
            "sidebar view {:?}: use filters or other: true, exclusively",
            view.name
        );
        anyhow::ensure!(
            !view.other || !other,
            "only one sidebar Other view is allowed"
        );
        other |= view.other;
        for dir in &view.project_dirs {
            anyhow::ensure!(
                crate::util::expand_tilde(dir).is_absolute(),
                "sidebar project_dirs must be absolute or start with ~/: {dir}"
            );
        }
    }
    Ok(())
}

/// Configuration for the sidebar.
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct SidebarConfig {
    /// Named scopes, in cycle order. Global configuration only.
    pub views: Option<Vec<SidebarView>>,
    /// Position of the sidebar pane. Default: left.
    pub position: Option<SidebarPosition>,

    /// Width of the left sidebar. Can be an absolute column count (e.g. 40)
    /// or a percentage of terminal width (e.g. "15%").
    /// Default: "10%" (clamped to 25-50 columns)
    pub width: Option<SidebarWidth>,

    /// Height of the top sidebar. Can be an absolute row count (e.g. 3)
    /// or a percentage of terminal height (e.g. "10%").
    /// Default: "10%" (clamped to 1-5 rows)
    pub height: Option<SidebarHeight>,

    /// Layout mode: "compact" or "tiles". Default: "tiles"
    pub layout: Option<String>,

    /// Action performed by Enter on an agent: "focus" or "select".
    /// Default: "focus".
    pub enter_action: Option<SidebarEnterAction>,

    /// Horizontal bar configuration.
    #[serde(default)]
    pub horizontal: HorizontalSidebarConfig,

    /// Custom templates for sidebar rendering.
    pub templates: Option<TemplatesConfig>,

    /// Collect Git status and GitHub pull request/check data for the sidebar.
    /// This daemon-wide setting is read only from global config. Default: true.
    pub git_status: Option<bool>,

    /// Per-agent icon overrides.
    pub agent_icons: Option<AgentIcons>,

    /// Row ordering: "recency" (default), "priority" or "window".
    pub sort: Option<SidebarSort>,

    /// Group agents into labeled sections: "project" or "session". Unset or
    /// "none" keeps one combined list.
    pub group_by: Option<SidebarGroupBy>,

    /// Dim agents whose sidebar activity state exceeds the stale threshold.
    /// Default: true.
    pub dim_stale: Option<bool>,

    /// Fold stale agents behind their group's toggle, giving the ones on show
    /// a single line instead of a full tile. Part of the grouped presentation,
    /// so it has no effect while grouping is off. Default: true.
    pub collapse_stale: Option<bool>,
}

impl SidebarConfig {
    pub fn enter_action(&self) -> SidebarEnterAction {
        self.enter_action.unwrap_or_default()
    }

    pub fn git_status(&self) -> bool {
        self.git_status.unwrap_or(true)
    }

    pub fn dim_stale(&self) -> bool {
        self.dim_stale.unwrap_or(true)
    }

    /// Whether stale agents fold behind their group's toggle. Folding belongs
    /// to the grouped presentation, so callers apply this only once grouping
    /// is on.
    pub fn collapse_stale(&self) -> bool {
        self.collapse_stale.unwrap_or(true)
    }

    /// Grouping asked for by config, with `none` resolved. Grouping is opt in:
    /// an unset value keeps the single flat list.
    pub fn group_by(&self) -> Option<SidebarGroupBy> {
        match self.group_by? {
            SidebarGroupBy::None => None,
            mode => Some(mode),
        }
    }
}

/// Sidebar row ordering within a group, or within the whole list when
/// grouping is not configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SidebarSort {
    /// Most recent status change first, sleeping agents last.
    #[default]
    Recency,
    /// Agents needing attention first: waiting, done, working, unknown,
    /// stale or interrupted, sleeping. Recent activity breaks ties.
    Priority,
    /// Multiplexer window order (session name, then window index). Keeps
    /// rows stable while agents work, matching the tmux window list.
    Window,
}

/// Sidebar grouping: how agents are divided into labeled sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SidebarGroupBy {
    /// One combined list with no sections.
    #[serde(alias = "off")]
    None,
    /// One section per repository.
    Project,
    /// One section per multiplexer session.
    Session,
}

/// Sidebar pane position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum SidebarPosition {
    #[default]
    Left,
    Top,
}

/// Sidebar width: either absolute columns or a percentage of terminal width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarWidth {
    Absolute(u16),
    Percent(u16),
}

impl SidebarWidth {
    /// Resolve to an absolute column count given the terminal width.
    pub fn resolve(&self, terminal_width: u16) -> u16 {
        match self {
            SidebarWidth::Absolute(w) => *w,
            SidebarWidth::Percent(p) => {
                if terminal_width == 0 {
                    25
                } else {
                    terminal_width * p / 100
                }
            }
        }
    }
}

impl Serialize for SidebarWidth {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SidebarWidth::Absolute(w) => serializer.serialize_u16(*w),
            SidebarWidth::Percent(p) => serializer.serialize_str(&format!("{}%", p)),
        }
    }
}

macro_rules! impl_dimension_deserialize {
    ($name:ident, $dimension:literal, $expect:literal) => {
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                use serde::de;

                struct Visitor;

                impl<'de> de::Visitor<'de> for Visitor {
                    type Value = $name;

                    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                        formatter.write_str($expect)
                    }

                    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                        Ok($name::Absolute(v as u16))
                    }

                    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                        if v < 0 {
                            return Err(de::Error::custom(concat!(
                                $dimension,
                                " cannot be negative"
                            )));
                        }
                        Ok($name::Absolute(v as u16))
                    }

                    fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                        if let Some(pct) = v.strip_suffix('%') {
                            let p: u16 = pct
                                .trim()
                                .parse()
                                .map_err(|_| de::Error::custom("invalid percentage"))?;
                            if p == 0 || p > 100 {
                                return Err(de::Error::custom("percentage must be 1-100"));
                            }
                            Ok($name::Percent(p))
                        } else {
                            let val: u16 = v
                                .trim()
                                .parse()
                                .map_err(|_| de::Error::custom(concat!("invalid ", $dimension)))?;
                            Ok($name::Absolute(val))
                        }
                    }
                }

                deserializer.deserialize_any(Visitor)
            }
        }
    };
}

impl_dimension_deserialize!(
    SidebarWidth,
    "width",
    "a number (columns) or a string like \"15%\""
);

impl std::str::FromStr for SidebarWidth {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        parse_sidebar_dimension(value, "width").map(|value| match value {
            SidebarDimension::Absolute(value) => Self::Absolute(value),
            SidebarDimension::Percent(value) => Self::Percent(value),
        })
    }
}

/// Sidebar height: either absolute rows or a percentage of terminal height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarHeight {
    Absolute(u16),
    Percent(u16),
}

impl SidebarHeight {
    /// Resolve to an absolute row count given the terminal height.
    pub fn resolve(&self, terminal_height: u16) -> u16 {
        match self {
            SidebarHeight::Absolute(h) => *h,
            SidebarHeight::Percent(p) => terminal_height * p / 100,
        }
    }
}

impl Serialize for SidebarHeight {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            SidebarHeight::Absolute(h) => serializer.serialize_u16(*h),
            SidebarHeight::Percent(p) => serializer.serialize_str(&format!("{}%", p)),
        }
    }
}

impl_dimension_deserialize!(
    SidebarHeight,
    "height",
    "a number (rows) or a string like \"10%\""
);

impl std::str::FromStr for SidebarHeight {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        parse_sidebar_dimension(value, "height").map(|value| match value {
            SidebarDimension::Absolute(value) => Self::Absolute(value),
            SidebarDimension::Percent(value) => Self::Percent(value),
        })
    }
}

/// Shared parser for command-line sidebar dimensions.
fn parse_sidebar_dimension(value: &str, name: &str) -> Result<SidebarDimension, String> {
    if let Some(percent) = value.strip_suffix('%') {
        let percent = percent
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("invalid {name} percentage"))?;
        if percent == 0 || percent > 100 {
            return Err(format!("{name} percentage must be 1-100"));
        }
        Ok(SidebarDimension::Percent(percent))
    } else {
        let value = value
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("invalid {name}"))?;
        Ok(SidebarDimension::Absolute(value))
    }
}

enum SidebarDimension {
    Absolute(u16),
    Percent(u16),
}

/// Configuration for a single window within a session (session mode only)
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct WindowConfig {
    /// Optional window name. If omitted, tmux auto-names based on running command.
    #[serde(default)]
    pub name: Option<String>,

    /// Panes within this window. Same schema as top-level `panes`.
    #[serde(default)]
    pub panes: Option<Vec<PaneConfig>>,
}

/// Global configuration for launching the fleet orchestrator session.
#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct OrchestratorConfig {
    /// Tmux window name for the orchestrator (default: "orchestrator").
    #[serde(default)]
    pub window_name: Option<String>,

    /// Default harness, model, and effort preselected by the picker and CLI.
    #[serde(default)]
    pub default: OrchestratorDefaults,

    /// Harness definitions merged over the built-in defaults.
    #[serde(default)]
    pub harnesses: BTreeMap<String, OrchestratorHarnessConfig>,

    /// Idle period after which an open dashboard prunes an orchestrator.
    /// `off` or 0 disables pruning. Default: 1h.
    #[serde(
        default,
        rename = "prune_after",
        deserialize_with = "deserialize_prune_after"
    )]
    pub prune_after_secs: Option<u64>,
}

/// Default selections for the orchestrator launcher.
#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct OrchestratorDefaults {
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

/// Configuration for a single orchestrator harness.
#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct OrchestratorHarnessConfig {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub model_flag: String,
    #[serde(default)]
    pub effort_flag: Option<String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub models: Vec<String>,
}

impl OrchestratorHarnessConfig {
    fn merged_over(&self, mut base: Self) -> Self {
        if !self.command.trim().is_empty() {
            base.command = self.command.clone();
        }
        if !self.model_flag.trim().is_empty() {
            base.model_flag = self.model_flag.clone();
        }
        if self.effort_flag.is_some() {
            base.effort_flag = self.effort_flag.clone();
        }
        if !self.extra_args.is_empty() {
            base.extra_args = self.extra_args.clone();
        }
        for (k, v) in &self.env {
            base.env.insert(k.clone(), v.clone());
        }
        if !self.models.is_empty() {
            base.models = self.models.clone();
        }
        base
    }
}

impl OrchestratorConfig {
    pub fn window_name(&self) -> &str {
        self.window_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("orchestrator")
    }

    pub fn default_harness(&self) -> &str {
        self.default
            .harness
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("claude")
    }

    pub fn explicit_default_model(&self) -> Option<&str> {
        self.default
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn default_effort(&self) -> &str {
        self.default
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("high")
    }

    pub fn is_empty(&self) -> bool {
        self.window_name.is_none()
            && self.default == OrchestratorDefaults::default()
            && self.harnesses.is_empty()
            && self.prune_after_secs.is_none()
    }

    /// Resolve the orchestrator prune age; `None` when pruning is disabled.
    pub fn prune_after(&self) -> Option<u64> {
        let secs = self
            .prune_after_secs
            .unwrap_or(DEFAULT_ORCHESTRATOR_PRUNE_AFTER_SECS);
        (secs > 0).then_some(secs)
    }

    pub fn builtin_harnesses() -> Vec<(String, OrchestratorHarnessConfig)> {
        vec![
            (
                "claude".to_string(),
                OrchestratorHarnessConfig {
                    command: "claude".to_string(),
                    model_flag: "--model".to_string(),
                    effort_flag: Some("--effort".to_string()),
                    extra_args: vec!["--autocompact".to_string(), "120k".to_string()],
                    env: BTreeMap::new(),
                    models: vec!["sonnet".to_string(), "opus".to_string()],
                },
            ),
            (
                "agy".to_string(),
                OrchestratorHarnessConfig {
                    command: "agy".to_string(),
                    model_flag: "--model".to_string(),
                    effort_flag: Some("--effort".to_string()),
                    extra_args: Vec::new(),
                    env: BTreeMap::new(),
                    models: vec![
                        "gemini-4-neon-high".to_string(),
                        "gemini-4-neon-medium".to_string(),
                        "claude-opus-5-5-high".to_string(),
                    ],
                },
            ),
            (
                "copilot".to_string(),
                OrchestratorHarnessConfig {
                    command: "copilot-fleet".to_string(),
                    model_flag: "--model".to_string(),
                    effort_flag: Some("--reasoning-effort".to_string()),
                    extra_args: Vec::new(),
                    env: BTreeMap::new(),
                    models: vec!["auto".to_string()],
                },
            ),
            (
                "opencode".to_string(),
                OrchestratorHarnessConfig {
                    command: "opencode".to_string(),
                    model_flag: "--model".to_string(),
                    effort_flag: None,
                    extra_args: Vec::new(),
                    env: BTreeMap::new(),
                    models: vec![
                        "zai-coding-plan/glm-5.4".to_string(),
                        "zai-coding-plan/glm-5.3-flash".to_string(),
                    ],
                },
            ),
        ]
    }

    pub fn resolved_harnesses(&self) -> Vec<(String, OrchestratorHarnessConfig)> {
        let mut entries: Vec<(String, OrchestratorHarnessConfig)> = Self::builtin_harnesses()
            .into_iter()
            .map(|(name, builtin)| {
                let resolved = self
                    .harnesses
                    .get(&name)
                    .map(|override_cfg| override_cfg.merged_over(builtin.clone()))
                    .unwrap_or(builtin);
                (name, resolved)
            })
            .collect();

        for (name, custom) in &self.harnesses {
            if !entries.iter().any(|(existing, _)| existing == name) {
                entries.push((name.clone(), custom.clone()));
            }
        }

        entries
    }

    pub fn harness(&self, name: &str) -> Option<OrchestratorHarnessConfig> {
        let builtin = Self::builtin_harnesses()
            .into_iter()
            .find(|(builtin_name, _)| builtin_name == name)
            .map(|(_, cfg)| cfg);

        match (builtin, self.harnesses.get(name)) {
            (Some(base), Some(override_cfg)) => Some(override_cfg.merged_over(base)),
            (Some(base), None) => Some(base),
            (None, Some(custom)) => Some(custom.clone()),
            (None, None) => None,
        }
    }
}

/// Configuration for the workmux tool, read from .workmux.yaml
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct Config {
    /// The primary branch to merge into (optional, auto-detected if not set)
    #[serde(default)]
    pub main_branch: Option<String>,

    /// Default base branch/commit to branch from when creating new worktrees.
    /// The value "auto" uses the effective main branch.
    /// Used as fallback when --base is not passed to `workmux add`.
    #[serde(default)]
    pub base_branch: Option<String>,

    /// Directory where worktrees should be created (optional, defaults to <project>__worktrees pattern)
    /// Can be relative to repo root or absolute path
    #[serde(default)]
    pub worktree_dir: Option<String>,

    /// Prefix for tmux window names (optional, defaults to "wm-")
    /// Supports a `{project}` placeholder for the repository's configuration name.
    #[serde(default)]
    pub window_prefix: Option<String>,

    /// Tmux pane configuration (single window layout, mutually exclusive with `windows`)
    #[serde(default)]
    pub panes: Option<Vec<PaneConfig>>,

    /// Named pane layouts, selectable with `-l/--layout`.
    #[serde(default)]
    pub layouts: Option<HashMap<String, LayoutConfig>>,

    /// Multiple window configuration (session mode only, mutually exclusive with `panes`)
    #[serde(default)]
    pub windows: Option<Vec<WindowConfig>>,

    /// Executable and arguments used to run lifecycle hook commands.
    /// The hook command is appended as the final argument.
    #[serde(default)]
    pub hook_shell: Option<Vec<String>>,

    /// Commands to run after creating the worktree
    #[serde(default)]
    pub post_create: Option<Vec<String>>,

    /// Commands to run before merging (e.g., linting, tests)
    #[serde(default)]
    pub pre_merge: Option<Vec<String>>,

    /// Commands to run before removing the worktree (e.g., for backups)
    #[serde(default)]
    pub pre_remove: Option<Vec<String>>,

    /// The agent command to use (e.g., "claude", "gemini")
    #[serde(default)]
    pub agent: Option<String>,

    /// Default merge strategy for `workmux merge`
    #[serde(default)]
    pub merge_strategy: Option<MergeStrategy>,

    /// Keep worktree, window, and branch by default after `workmux merge`
    #[serde(default)]
    pub merge_keep: Option<bool>,

    /// Confirm before deleting branches with commits not merged into their base.
    /// Default: true.
    #[serde(default)]
    pub confirm_unmerged_removal: Option<bool>,

    /// Strategy for deriving worktree/window names from branch names
    #[serde(default)]
    pub worktree_naming: WorktreeNaming,

    /// Prefix for worktree directory and window names
    #[serde(default)]
    pub worktree_prefix: Option<String>,

    /// File operations to perform after creating a local worktree
    #[serde(default)]
    pub files: FileConfig,

    /// Supplemental files to transfer when creating a remote workspace.
    #[serde(default)]
    pub remote_files: FileConfig,

    /// Whether to auto-apply workmux status to tmux window format.
    /// Default: true
    #[serde(default)]
    pub status_format: Option<bool>,

    /// Which agents workmux tracks: `all` (default) or `workmux-only`.
    #[serde(default)]
    pub track_agents: Option<AgentScope>,

    /// Custom icons for agent status display.
    #[serde(default)]
    pub status_icons: StatusIcons,

    /// Configuration for LLM-based branch name generation
    #[serde(default)]
    pub auto_name: Option<AutoNameConfig>,

    /// Dashboard actions configuration
    #[serde(default)]
    pub dashboard: DashboardConfig,

    /// Fleet orchestrator launcher configuration (global-only).
    #[serde(default)]
    pub orchestrator: OrchestratorConfig,

    /// Sidebar configuration
    #[serde(default)]
    pub sidebar: SidebarConfig,

    /// Detection of agents that end a turn by asking for approval
    #[serde(default)]
    pub approval: ApprovalConfig,

    #[serde(default)]
    pub limits: LimitsConfig,

    #[serde(default)]
    pub turn_end: TurnEndConfig,

    #[serde(default)]
    pub costs: CostsConfig,

    /// Whether to use nerdfont icons (None = prompt user on first run)
    #[serde(default)]
    pub nerdfont: Option<bool>,

    /// Inactivity period before an agent is considered stale, in seconds.
    /// Accepts integer seconds or a duration string such as `90m` or `5h`.
    #[serde(
        default,
        rename = "stale_after",
        deserialize_with = "deserialize_stale_after"
    )]
    pub stale_after_secs: Option<u64>,

    /// Color theme for the dashboard
    #[serde(default)]
    pub theme: ThemeConfig,

    /// Mode for tmux operations: window (default) or session
    #[serde(default)]
    /// None means "use default" (Window), Some means explicitly set
    pub mode: Option<MuxMode>,

    /// Session mode only. Session to return to when a workmux-managed session
    /// closes. Not prefixed with `window_prefix`, so it can name a session
    /// workmux does not manage.
    #[serde(default)]
    pub default_session: Option<String>,

    #[serde(default)]
    pub parent_session: Option<String>,

    /// Placement for new tmux windows in window mode.
    #[serde(default)]
    pub window_placement: Option<WindowPlacement>,

    /// Automatically check for updates in the background. Default: true
    #[serde(default)]
    pub auto_update_check: Option<bool>,

    /// Write prompt files without injecting into agent commands.
    /// Useful when your editor has an embedded agent that reads prompt files directly.
    #[serde(default)]
    pub prompt_file_only: Option<bool>,

    /// Named agent commands. Maps short names to command strings or
    /// `{ command, type }` objects. Global-only for security.
    #[serde(default)]
    pub agents: BTreeMap<String, AgentEntry>,

    /// Resolved agent type override from the agents map.
    /// Set internally during config loading, not deserialized.
    #[serde(skip)]
    pub agent_type: Option<String>,

    /// Selected agent name before resolving through the agents map.
    /// Set internally during config loading, not deserialized.
    #[serde(skip)]
    pub selected_agent: Option<String>,

    /// Container sandbox configuration
    #[serde(default)]
    pub sandbox: SandboxConfig,

    /// SSH remotes that can run agents, keyed by remote name. Global-only:
    /// a project config must not be able to point workmux at a host.
    #[serde(default)]
    pub remotes: BTreeMap<String, RemoteConfig>,

    /// Where new agents run: `local` (default) or a remote name.
    #[serde(default)]
    pub placement: Option<String>,

    /// Desktop notifications for agent status changes. Global-only.
    #[serde(default)]
    pub notifications: NotificationsConfig,

    /// Repository registry discovery roots and pinned focus repos. Global-only.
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
    pub events: EventsConfig,

    /// Maps GitHub repository owners (case-insensitive match against `origin`)
    /// to `gh` CLI account logins. Global-only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub github_accounts: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventsConfig {
    pub broker: bool,
    pub max_log_bytes: u64,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self {
            broker: true,
            max_log_bytes: crate::events::DEFAULT_MAX_LOG_BYTES,
        }
    }
}

pub const DEFAULT_REPOS_MAX_DEPTH: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReposConfig {
    /// Directories scanned (up to `max_depth`) for git repositories.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
    /// Pinned focus repositories (absolute, `~`-prefixed path, or unique repo name).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub focus: Vec<String>,
    /// Maximum directory depth when scanning `roots` (default: 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<usize>,
}

impl ReposConfig {
    pub fn max_depth(&self) -> usize {
        self.max_depth.unwrap_or(DEFAULT_REPOS_MAX_DEPTH).max(1)
    }

    pub fn expanded_roots(&self) -> Vec<PathBuf> {
        self.roots
            .iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| crate::util::expand_tilde(s))
            .collect()
    }
}

/// Environment scrubbing rules for codemaxxed panes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodemaxxingEnvConfig {
    /// Glob patterns for environment variable names to unset in codemaxxed panes.
    /// When `None`, built-in secret patterns are used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,

    /// Glob patterns for environment variable names to keep even if matched by `deny`.
    /// When `None`, the configured harnesses' own auth variables are allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
}

impl CodemaxxingEnvConfig {
    pub fn is_empty(&self) -> bool {
        self.deny.is_none() && self.allow.is_none()
    }
}

/// Per-pane guards for codemaxxed panes, set in the pane's environment and PATH.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuardsConfig {
    /// Hide kubectl, docker, az and vercel credentials from codemaxxed panes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub work_cloud_cli: bool,

    /// The only gh account codemaxxed panes can use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_gh_account: Option<String>,
}

impl GuardsConfig {
    pub fn is_empty(&self) -> bool {
        !self.work_cloud_cli && self.work_gh_account.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CodemaxxingConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<DenyRule>,

    #[serde(default, skip_serializing_if = "CodemaxxingEnvConfig::is_empty")]
    pub env: CodemaxxingEnvConfig,

    /// Pane guards. Like `env`, only the global config sets them.
    #[serde(default, skip_serializing_if = "GuardsConfig::is_empty")]
    pub guards: GuardsConfig,

    /// Audit findings the owner accepts, as `name` or `kind:name`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodemaxxingMapping {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    deny: Vec<DenyRule>,
    #[serde(default)]
    env: CodemaxxingEnvConfig,
    #[serde(default)]
    guards: GuardsConfig,
    #[serde(default)]
    accept: Vec<String>,
}

impl<'de> Deserialize<'de> for CodemaxxingConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        match serde_yaml::Value::deserialize(deserializer)? {
            serde_yaml::Value::Bool(enabled) => Ok(Self {
                enabled: Some(enabled),
                ..Self::default()
            }),
            serde_yaml::Value::Mapping(mapping) => {
                if let Some((key, _)) = mapping.iter().find(|(_, value)| value.is_null()) {
                    let key = key.as_str().unwrap_or("?");
                    return Err(D::Error::custom(format!("codemaxxing.{key} has no value")));
                }
                let blank = mapping
                    .get("deny")
                    .and_then(serde_yaml::Value::as_sequence)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_yaml::Value::as_mapping)
                    .flat_map(|rule| rule.iter())
                    .find(|(_, value)| value.is_null());
                if let Some((key, _)) = blank {
                    let key = key.as_str().unwrap_or("?");
                    return Err(D::Error::custom(format!(
                        "codemaxxing.deny: {key} has no value"
                    )));
                }
                let raw: CodemaxxingMapping =
                    serde_yaml::from_value(serde_yaml::Value::Mapping(mapping))
                        .map_err(|e| D::Error::custom(format!("codemaxxing: {e}")))?;
                for rule in &raw.deny {
                    rule.validate().map_err(D::Error::custom)?;
                }
                Ok(Self {
                    enabled: raw.enabled,
                    deny: raw.deny,
                    env: raw.env,
                    guards: raw.guards,
                    accept: raw.accept,
                })
            }
            _ => Err(D::Error::custom(
                "codemaxxing must be true, false or a mapping",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DenyRule {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

impl DenyRule {
    fn validate(&self) -> Result<(), String> {
        let name = &self.name;
        if name.trim().is_empty() {
            return Err("codemaxxing.deny: a rule has an empty name".to_string());
        }
        if self.tool.is_none() && self.pattern.is_none() {
            return Err(format!(
                "codemaxxing.deny: rule '{name}' needs a tool or a pattern"
            ));
        }
        for regex in [&self.tool, &self.pattern].into_iter().flatten() {
            if regex.is_empty() {
                return Err(format!(
                    "codemaxxing.deny: rule '{name}' has an empty regex"
                ));
            }
            regex::Regex::new(regex)
                .map_err(|e| format!("codemaxxing.deny: rule '{name}': {e}"))?;
        }
        Ok(())
    }
}

/// Desktop notifications for agent status changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationsConfig {
    /// Agent events that show a desktop notification. Empty or unset sends
    /// none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub desktop: Vec<crate::notifications::DesktopEvent>,

    /// Seconds an agent must stay in a notified state before the
    /// notification is shown. 0 shows it immediately. Default: 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_seconds: Option<u64>,

    /// Push notifications through an ntfy topic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntfy: Option<crate::notifications::NtfyConfig>,
}

impl NotificationsConfig {
    /// Longest accepted delay; larger values are clamped.
    pub const MAX_DELAY_SECONDS: u64 = 3600;

    pub fn delay(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.delay_seconds.unwrap_or(1).min(Self::MAX_DELAY_SECONDS))
    }
}

/// A named agent environment value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentEnvValue {
    Literal(String),
    FromEnv {
        #[serde(rename = "from_env")]
        from_env: String,
    },
}

impl AgentEnvValue {
    pub fn shell_value(&self) -> String {
        match self {
            Self::Literal(value) => crate::multiplexer::agent::shell_quote(value),
            Self::FromEnv { from_env } => format!("\"${}\"", from_env),
        }
    }
}

pub(crate) fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A named agent entry: either a plain command string or a structured launch profile.
///
/// Deserializes from:
/// - `"claude --flags"` (string shorthand)
/// - `{ command: "/path/to/wrapper", type: "claude" }` (explicit type override)
/// - `{ type: "claude", args: ["-p"], env: { KEY: value } }`
#[derive(Debug, Clone, Serialize)]
pub struct AgentEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Explicit agent type override for profile detection.
    /// When set, profile resolution uses this instead of the executable stem.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    /// Arguments appended after the executable, before any injected prompt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Environment variables set for this agent process.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, AgentEnvValue>,
}

impl AgentEntry {
    pub fn command_or_default(&self, name: &str) -> String {
        self.command
            .clone()
            .or_else(|| self.agent_type.clone())
            .unwrap_or_else(|| name.to_string())
    }
}

impl<'de> Deserialize<'de> for AgentEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawEntry {
            String(String),
            Map {
                #[serde(default)]
                command: Option<String>,
                #[serde(rename = "type")]
                agent_type: Option<String>,
                #[serde(default)]
                args: Vec<String>,
                #[serde(default)]
                env: BTreeMap<String, AgentEnvValue>,
            },
        }

        match RawEntry::deserialize(deserializer)? {
            RawEntry::String(s) => Ok(AgentEntry {
                command: Some(s),
                agent_type: None,
                args: Vec::new(),
                env: BTreeMap::new(),
            }),
            RawEntry::Map {
                command,
                agent_type,
                args,
                env,
            } => {
                for (key, value) in &env {
                    if !is_valid_env_name(key) {
                        return Err(serde::de::Error::custom(format!(
                            "agent env key must be a valid environment variable name: {key}"
                        )));
                    }
                    if let AgentEnvValue::FromEnv { from_env } = value
                        && !is_valid_env_name(from_env)
                    {
                        return Err(serde::de::Error::custom(format!(
                            "agent env from_env value must be a valid environment variable name: {from_env}"
                        )));
                    }
                }
                Ok(AgentEntry {
                    command,
                    agent_type,
                    args,
                    env,
                })
            }
        }
    }
}

/// Configuration for a single multiplexer pane
#[derive(Debug, Deserialize, Serialize, Clone, Default, PartialEq, Eq)]
pub struct PaneConfig {
    /// Optional display name for the pane.
    ///
    /// Supported by the Zellij backend. Other backends may ignore this value.
    #[serde(default)]
    pub name: Option<String>,

    /// A command to run when the pane is created. The pane will remain open
    /// with an interactive shell after the command completes. If not provided,
    /// the pane will start with the default shell.
    #[serde(default)]
    pub command: Option<String>,

    /// Whether this pane should receive focus after creation
    #[serde(default)]
    pub focus: bool,

    /// Split direction for the new pane (horizontal, vertical, or Zellij-only stacked).
    ///
    /// The pane splits from `target` when specified, otherwise from the most
    /// recently created pane.
    #[serde(default)]
    pub split: Option<SplitDirection>,

    /// The size of the new pane in lines (for vertical splits) or cells (for horizontal splits).
    /// Mutually exclusive with `percentage`.
    #[serde(default)]
    pub size: Option<u16>,

    /// The size of the new pane as a percentage of the available space.
    /// Mutually exclusive with `size`.
    #[serde(default)]
    pub percentage: Option<u8>,

    /// The 0-based index of the pane to split.
    /// If not specified, splits the most recently created pane.
    /// Only used when `split` is specified.
    #[serde(default)]
    pub target: Option<usize>,

    /// Whether this pane should be zoomed (fullscreen) after creation.
    /// Implies `focus: true`.
    #[serde(default)]
    pub zoom: bool,
}

/// A named pane layout, selectable with `-l/--layout` at add-time.
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct LayoutConfig {
    /// Pane configuration for this layout.
    pub panes: Vec<PaneConfig>,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SplitDirection {
    Horizontal,
    Vertical,
    Stacked,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MergeStrategy {
    #[default]
    Merge,
    Rebase,
    Squash,
}

/// Dark or light mode for the dashboard
#[derive(Debug, Serialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl<'de> serde::Deserialize<'de> for ThemeMode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.to_lowercase().as_str() {
            "light" => Ok(ThemeMode::Light),
            _ => Ok(ThemeMode::Dark),
        }
    }
}

/// Named color scheme for the dashboard
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeScheme {
    #[default]
    Default,
    Emberforge,
    GlacierSignal,
    ObsidianPop,
    SlateGarden,
    PhosphorArcade,
    Lasergrid,
    Mossfire,
    NightSorbet,
    GraphiteCode,
    FestivalCircuit,
    TealDrift,
}

impl ThemeScheme {
    pub const ALL: [ThemeScheme; 12] = [
        ThemeScheme::Default,
        ThemeScheme::Emberforge,
        ThemeScheme::GlacierSignal,
        ThemeScheme::ObsidianPop,
        ThemeScheme::SlateGarden,
        ThemeScheme::PhosphorArcade,
        ThemeScheme::Lasergrid,
        ThemeScheme::Mossfire,
        ThemeScheme::NightSorbet,
        ThemeScheme::GraphiteCode,
        ThemeScheme::FestivalCircuit,
        ThemeScheme::TealDrift,
    ];

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    #[allow(dead_code)]
    pub fn name(&self) -> &'static str {
        match self {
            ThemeScheme::Default => "Default",
            ThemeScheme::Emberforge => "Emberforge",
            ThemeScheme::GlacierSignal => "Glacier Signal",
            ThemeScheme::ObsidianPop => "Obsidian Pop",
            ThemeScheme::SlateGarden => "Slate Garden",
            ThemeScheme::PhosphorArcade => "Phosphor Arcade",
            ThemeScheme::Lasergrid => "Lasergrid",
            ThemeScheme::Mossfire => "Mossfire",
            ThemeScheme::NightSorbet => "Night Sorbet",
            ThemeScheme::GraphiteCode => "Graphite Code",
            ThemeScheme::FestivalCircuit => "Festival Circuit",
            ThemeScheme::TealDrift => "Teal Drift",
        }
    }

    pub fn slug(&self) -> &'static str {
        match self {
            ThemeScheme::Default => "default",
            ThemeScheme::Emberforge => "emberforge",
            ThemeScheme::GlacierSignal => "glacier-signal",
            ThemeScheme::ObsidianPop => "obsidian-pop",
            ThemeScheme::SlateGarden => "slate-garden",
            ThemeScheme::PhosphorArcade => "phosphor-arcade",
            ThemeScheme::Lasergrid => "lasergrid",
            ThemeScheme::Mossfire => "mossfire",
            ThemeScheme::NightSorbet => "night-sorbet",
            ThemeScheme::GraphiteCode => "graphite-code",
            ThemeScheme::FestivalCircuit => "festival-circuit",
            ThemeScheme::TealDrift => "teal-drift",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        Self::ALL.iter().find(|v| v.slug() == s).copied()
    }
}

impl serde::Serialize for ThemeScheme {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.slug())
    }
}

impl<'de> serde::Deserialize<'de> for ThemeScheme {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(Self::from_slug(&s.to_lowercase()).unwrap_or_default())
    }
}

/// Custom color overrides for the theme palette.
/// Each field corresponds to a `ThemePalette` field and accepts a CSS hex color (e.g. "#51afef").
/// Shorthand aliases: `bg` for `current_row_bg`, `fg` for `text`, `error` for `danger`.
#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
pub struct CustomThemeColors {
    #[serde(default, alias = "bg")]
    pub current_row_bg: Option<String>,
    #[serde(default)]
    pub highlight_row_bg: Option<String>,
    #[serde(default)]
    pub current_worktree_fg: Option<String>,
    #[serde(default)]
    pub dimmed: Option<String>,
    #[serde(default, alias = "fg")]
    pub text: Option<String>,
    #[serde(default)]
    pub border: Option<String>,
    #[serde(default)]
    pub help_border: Option<String>,
    #[serde(default)]
    pub help_muted: Option<String>,
    #[serde(default)]
    pub header: Option<String>,
    #[serde(default)]
    pub keycap: Option<String>,
    #[serde(default)]
    pub info: Option<String>,
    #[serde(default)]
    pub success: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default, alias = "error")]
    pub danger: Option<String>,
    #[serde(default)]
    pub accent: Option<String>,
}

/// Theme configuration: scheme + optional mode override + custom color overrides.
/// Supports deserializing from:
///   - `theme: emberforge` (scheme name, auto-detect mode)
///   - `theme: dark` or `theme: light` (legacy mode override)
///   - `theme: { scheme: emberforge, mode: dark }` (structured)
///   - `theme: { scheme: emberforge, custom: { accent: "#51afef" } }` (with overrides)
#[derive(Debug, Serialize, Clone, Default, PartialEq, Eq)]
pub struct ThemeConfig {
    pub scheme: ThemeScheme,
    /// None = auto-detect from terminal background
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<ThemeMode>,
    /// Custom color overrides applied on top of the base scheme
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomThemeColors>,
}

impl<'de> serde::Deserialize<'de> for ThemeConfig {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de;

        struct ThemeVisitor;

        impl<'de> de::Visitor<'de> for ThemeVisitor {
            type Value = ThemeConfig;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a theme scheme name, \"dark\", \"light\", or a {scheme, mode} map")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<ThemeConfig, E> {
                let lower = v.to_lowercase();
                match lower.as_str() {
                    "dark" => Ok(ThemeConfig {
                        scheme: ThemeScheme::Default,
                        mode: Some(ThemeMode::Dark),
                        custom: None,
                    }),
                    "light" => Ok(ThemeConfig {
                        scheme: ThemeScheme::Default,
                        mode: Some(ThemeMode::Light),
                        custom: None,
                    }),
                    _ => Ok(ThemeConfig {
                        scheme: ThemeScheme::from_slug(&lower).unwrap_or_default(),
                        mode: None,
                        custom: None,
                    }),
                }
            }

            fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<ThemeConfig, M::Error> {
                let mut scheme = None;
                let mut mode = None;
                let mut custom = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "scheme" => {
                            let s: String = map.next_value()?;
                            scheme = ThemeScheme::from_slug(&s.to_lowercase());
                        }
                        "mode" => {
                            let s: String = map.next_value()?;
                            mode = Some(match s.to_lowercase().as_str() {
                                "light" => ThemeMode::Light,
                                _ => ThemeMode::Dark,
                            });
                        }
                        "custom" => {
                            custom = Some(map.next_value::<CustomThemeColors>()?);
                        }
                        _ => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(ThemeConfig {
                    scheme: scheme.unwrap_or_default(),
                    mode,
                    custom,
                })
            }
        }

        d.deserialize_any(ThemeVisitor)
    }
}

/// Placement for new tmux windows in window mode.
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowPlacement {
    /// Place the new window immediately after the calling window.
    #[default]
    AfterCurrent,
    /// Place the new window after the rightmost window in the current session.
    Rightmost,
}

/// An SSH-reachable host that can run agents, defined under `remotes:` in the
/// global config.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfig {
    /// SSH destination: an alias from `~/.ssh/config` or `user@host`.
    pub host: String,
    /// Node root on the remote (default: `~/.workmux-node`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Override sandbox.enabled for this remote; unset follows the effective sandbox setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<RemoteIsolation>,
    /// Local path of a Linux workmux binary to upload instead of downloading
    /// the release matching this workmux version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RemoteIsolation {
    /// Run agents in a docker container on the remote.
    Container,
    /// Run agents directly on the remote host.
    #[default]
    None,
}

/// Mode for multiplexer operations: create windows within the current session or create new sessions
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MuxMode {
    /// Create windows within the current tmux session (default)
    #[default]
    Window,
    /// Create new tmux sessions for each worktree
    Session,
}

/// Strategy for deriving worktree/window names from branch names
#[derive(Debug, Deserialize, Serialize, Clone, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum WorktreeNaming {
    /// Use the full branch name (slashes become dashes after slugification)
    #[default]
    Full,
    /// Use only the part after the last `/` (e.g., `prj-123/feature` → `feature`)
    Basename,
}

/// Sandbox backend type
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SandboxBackend {
    /// Docker/Podman containers (default)
    #[default]
    Container,
    /// Lima VM backend
    Lima,
}

/// Container runtime for sandbox
#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum SandboxRuntime {
    /// Docker (default fallback when neither runtime is found in PATH)
    #[default]
    Docker,
    /// Podman
    Podman,
    /// Apple Container (macOS only, uses `container` binary)
    #[serde(rename = "apple-container")]
    AppleContainer,
}

impl SandboxRuntime {
    /// Auto-detect container runtime by checking PATH.
    ///
    /// On macOS, prefers Apple Container (`container`) over Docker/Podman.
    /// The `container` probe is gated behind macOS since the generic binary name
    /// could false-positive on Linux. Falls back to Docker if nothing is found
    /// (will fail later with a clear "command not found" error).
    pub fn detect() -> Self {
        #[cfg(target_os = "macos")]
        if which("container").is_ok() {
            return SandboxRuntime::AppleContainer;
        }

        if which("docker").is_ok() {
            SandboxRuntime::Docker
        } else if which("podman").is_ok() {
            SandboxRuntime::Podman
        } else {
            debug!("no container runtime found in PATH, defaulting to docker");
            SandboxRuntime::Docker
        }
    }

    /// Returns the binary name for this runtime.
    pub fn binary_name(&self) -> &'static str {
        match self {
            SandboxRuntime::Docker => "docker",
            SandboxRuntime::Podman => "podman",
            SandboxRuntime::AppleContainer => "container",
        }
    }

    /// Human-readable name for user-facing messages.
    pub fn display_name(&self) -> &'static str {
        match self {
            SandboxRuntime::Docker => "docker",
            SandboxRuntime::Podman => "podman",
            SandboxRuntime::AppleContainer => "apple-container",
        }
    }

    /// Whether this runtime needs `--add-host host.docker.internal:host-gateway`.
    /// Only Docker requires this.
    pub fn needs_add_host(&self) -> bool {
        matches!(self, SandboxRuntime::Docker)
    }

    /// Whether this runtime needs `--userns=keep-id`.
    /// Only Podman requires this.
    pub fn needs_userns_keep_id(&self) -> bool {
        matches!(self, SandboxRuntime::Podman)
    }

    /// Whether this runtime needs `--cap-add=NET_ADMIN` and `--security-opt
    /// no-new-privileges` in network deny mode. Apple Container runs each
    /// container as a full VM where root already has all capabilities.
    pub fn needs_deny_mode_caps(&self) -> bool {
        matches!(self, SandboxRuntime::Docker | SandboxRuntime::Podman)
    }

    /// Whether this runtime supports binding individual files (not just directories).
    /// Apple Container only supports directory mounts via virtiofs.
    pub fn supports_file_mounts(&self) -> bool {
        !matches!(self, SandboxRuntime::AppleContainer)
    }

    /// Returns the arguments for pulling an image.
    /// Apple Container uses `image pull`, others use `pull`.
    pub fn pull_args(&self, image: &str) -> Vec<String> {
        match self {
            SandboxRuntime::AppleContainer => {
                vec!["image".into(), "pull".into(), image.into()]
            }
            _ => vec!["pull".into(), image.into()],
        }
    }

    /// Returns the default hostname that a container guest should use to reach the host.
    ///
    /// - Docker: `host.docker.internal` (Docker Desktop built-in)
    /// - Podman: `host.containers.internal` (Podman built-in)
    /// - Apple Container: `192.168.64.1` (default gateway for Apple VMs)
    pub fn rpc_host_address(&self) -> &'static str {
        match self {
            SandboxRuntime::Docker => "host.docker.internal",
            SandboxRuntime::Podman => "host.containers.internal",
            SandboxRuntime::AppleContainer => "192.168.64.1",
        }
    }

    /// Returns the default memory limit for this runtime, if one should be applied
    /// when the user hasn't configured an explicit value.
    ///
    /// Apple Container defaults to 1 GB RAM per VM which is insufficient for most
    /// workloads. Since memory is a ceiling (not an upfront allocation), a generous
    /// default is safe. Docker/Podman use host resources directly and don't need this.
    pub fn default_memory(&self) -> Option<&'static str> {
        match self {
            SandboxRuntime::AppleContainer => Some("16G"),
            _ => None,
        }
    }

    /// Returns the serde name for this runtime (used for state store serialization).
    pub fn serde_name(&self) -> &'static str {
        match self {
            SandboxRuntime::Docker => "docker",
            SandboxRuntime::Podman => "podman",
            SandboxRuntime::AppleContainer => "apple-container",
        }
    }

    /// Parse a runtime from its serde name. Returns None for unrecognized values.
    pub fn from_serde_name(s: &str) -> Option<Self> {
        match s {
            "docker" => Some(SandboxRuntime::Docker),
            "podman" => Some(SandboxRuntime::Podman),
            "apple-container" => Some(SandboxRuntime::AppleContainer),
            _ => None,
        }
    }
}

/// Isolation level for Lima backend
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum IsolationLevel {
    /// Single shared VM for all projects (fastest)
    Shared,
    /// One VM per git repository (default, balanced)
    #[default]
    Project,
}

/// Which panes to sandbox
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SandboxTarget {
    /// Only sandbox agent panes (default, recommended)
    #[default]
    Agent,
    /// Sandbox all panes
    All,
}

/// Toolchain integration mode for Lima sandboxes.
/// Controls whether devbox.json/flake.nix are detected and used
/// to wrap agent commands with the appropriate environment.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ToolchainMode {
    /// Auto-detect devbox.json or flake.nix and wrap commands (default)
    #[default]
    Auto,
    /// Disable toolchain integration
    Off,
    /// Force Devbox mode (use devbox.json)
    Devbox,
    /// Force Nix flake mode (use flake.nix)
    Flake,
}

/// An extra mount point for the sandbox.
///
/// Supports two forms:
/// - Simple string: `"~/my-notes"` (read-only, mirrored path)
/// - Detailed spec: `{ host_path: "~/data", guest_path: "/mnt/data", writable: true }`
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
#[serde(untagged)]
pub enum ExtraMount {
    /// Simple host path (read-only, guest path mirrors host path)
    Path(String),
    /// Detailed mount specification
    Spec {
        host_path: String,
        #[serde(default)]
        guest_path: Option<String>,
        #[serde(default)]
        writable: Option<bool>,
    },
}

impl ExtraMount {
    /// Resolve the mount to (host_path, guest_path, read_only).
    /// Expands `~` in host_path to the user's home directory.
    /// Returns an error if host_path or guest_path is not absolute after expansion.
    pub fn resolve(&self) -> anyhow::Result<(PathBuf, PathBuf, bool)> {
        let (host_str, guest_str, writable) = match self {
            Self::Path(p) => (p.as_str(), None, false),
            Self::Spec {
                host_path,
                guest_path,
                writable,
            } => (
                host_path.as_str(),
                guest_path.as_deref(),
                writable.unwrap_or(false),
            ),
        };

        let host_path = crate::util::expand_tilde(host_str);
        if !host_path.is_absolute() {
            anyhow::bail!(
                "extra_mounts: host path must be absolute (got '{}'). Use an absolute path or ~/.",
                host_str
            );
        }

        let guest_path = guest_str
            .map(PathBuf::from)
            .unwrap_or_else(|| host_path.clone());
        if !guest_path.is_absolute() {
            anyhow::bail!(
                "extra_mounts: guest_path must be absolute (got '{}')",
                guest_str.unwrap_or("")
            );
        }

        let read_only = !writable;
        Ok((host_path, guest_path, read_only))
    }
}

/// Lima-specific sandbox configuration.
/// Nested under `sandbox.lima` in YAML.
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct LimaConfig {
    /// Isolation level. Default: project
    #[serde(default)]
    pub isolation: Option<IsolationLevel>,

    /// Projects directory for shared isolation (required when isolation: shared)
    #[serde(default)]
    pub projects_dir: Option<PathBuf>,

    /// Number of CPUs for Lima VMs. Default: 4 (Lima default)
    #[serde(default)]
    pub cpus: Option<u32>,

    /// Memory for Lima VMs (e.g. "4GiB", "8GiB"). Default: "4GiB" (Lima default)
    #[serde(default)]
    pub memory: Option<String>,

    /// Disk size for Lima VMs (e.g. "100GiB"). Default: "100GiB" (Lima default)
    #[serde(default)]
    pub disk: Option<String>,

    /// Custom user provision script run once during Lima VM creation,
    /// after built-in system and user provisioning steps.
    /// Runs as user (not root). Use `sudo` for system-level commands.
    #[serde(default)]
    pub provision: Option<String>,

    /// Skip built-in provisioning scripts (system dependencies and tool installation).
    /// Useful when using a custom image that already has everything pre-installed.
    /// Custom `provision` script still runs if specified.
    #[serde(default)]
    pub skip_default_provision: Option<bool>,

    /// Accept Lima's reduced Git metadata isolation without an interactive prompt.
    #[serde(default)]
    pub accept_reduced_git_metadata_isolation: Option<bool>,
}

impl LimaConfig {
    pub fn isolation(&self) -> IsolationLevel {
        self.isolation.clone().unwrap_or_default()
    }

    pub fn cpus(&self) -> u32 {
        self.cpus.unwrap_or(4)
    }

    pub fn memory(&self) -> &str {
        self.memory.as_deref().unwrap_or("4GiB")
    }

    pub fn disk(&self) -> &str {
        self.disk.as_deref().unwrap_or("100GiB")
    }

    pub fn provision_script(&self) -> Option<&str> {
        self.provision.as_deref().filter(|s| !s.trim().is_empty())
    }

    pub fn skip_default_provision(&self) -> bool {
        self.skip_default_provision.unwrap_or(false)
    }

    pub fn accepts_reduced_git_metadata_isolation(&self) -> bool {
        self.accept_reduced_git_metadata_isolation.unwrap_or(false)
    }

    /// Merge: project overrides global, per-field.
    fn merge(global: Self, project: Self) -> Self {
        Self {
            isolation: project.isolation.or(global.isolation),
            projects_dir: project.projects_dir.or(global.projects_dir),
            cpus: project.cpus.or(global.cpus),
            memory: project.memory.or(global.memory),
            disk: project.disk.or(global.disk),
            provision: project.provision.or(global.provision),
            skip_default_provision: project
                .skip_default_provision
                .or(global.skip_default_provision),
            accept_reduced_git_metadata_isolation: project
                .accept_reduced_git_metadata_isolation
                .or(global.accept_reduced_git_metadata_isolation),
        }
    }
}

/// Host device mapping for container sandboxes.
///
/// Supports two YAML forms:
/// - string: `"/dev/kvm"`, `"/dev/dri:/dev/dri"`, `"/dev/dri:/dev/dri:rwm"`
/// - struct: `{ host_path, guest_path?, permissions? }`
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
#[serde(untagged)]
pub enum ContainerDevice {
    String(String),
    Struct {
        host_path: String,
        #[serde(default)]
        guest_path: Option<String>,
        #[serde(default)]
        permissions: Option<String>,
    },
}

impl ContainerDevice {
    /// Render as the value for a `--device` flag.
    pub fn to_arg(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Struct {
                host_path,
                guest_path,
                permissions,
            } => {
                let gp = guest_path.as_deref().unwrap_or(host_path.as_str());
                match permissions.as_deref() {
                    Some(p) => format!("{host_path}:{gp}:{p}"),
                    None if guest_path.is_some() => format!("{host_path}:{gp}"),
                    None => host_path.clone(),
                }
            }
        }
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        match self {
            Self::String(s) => {
                if s.is_empty() {
                    anyhow::bail!("empty device entry");
                }
                if s.chars().any(char::is_whitespace) {
                    anyhow::bail!("device entry must not contain whitespace: {s}");
                }
                let mut parts = s.split(':');
                let host = parts.next().unwrap_or("");
                if !host.starts_with('/') {
                    anyhow::bail!("device host path must be absolute: {s}");
                }
                if let Some(second) = parts.next() {
                    let third = parts.next();
                    if parts.next().is_some() {
                        anyhow::bail!("device entry has too many ':' separators: {s}");
                    }
                    // second is either a guest path (absolute) or a permissions token.
                    // third, if present, must be a permissions token.
                    let is_perms = |tok: &str| {
                        !tok.is_empty() && tok.chars().all(|c| matches!(c, 'r' | 'w' | 'm'))
                    };
                    match third {
                        Some(perms) => {
                            if !second.starts_with('/') {
                                anyhow::bail!("device guest path must be absolute: {s}");
                            }
                            if !is_perms(perms) {
                                anyhow::bail!(
                                    "invalid device permissions (expected subset of r/w/m): {s}"
                                );
                            }
                        }
                        None => {
                            if !second.starts_with('/') && !is_perms(second) {
                                anyhow::bail!(
                                    "device entry second token must be an absolute path or r/w/m permissions: {s}"
                                );
                            }
                        }
                    }
                }
                Ok(())
            }
            Self::Struct {
                host_path,
                guest_path,
                permissions,
            } => {
                if host_path.is_empty()
                    || !host_path.starts_with('/')
                    || host_path.chars().any(char::is_whitespace)
                {
                    anyhow::bail!(
                        "device host_path must be an absolute path with no whitespace: {host_path}"
                    );
                }
                if let Some(gp) = guest_path
                    && (gp.is_empty()
                        || !gp.starts_with('/')
                        || gp.chars().any(char::is_whitespace))
                {
                    anyhow::bail!(
                        "device guest_path must be an absolute path with no whitespace: {gp}"
                    );
                }
                if let Some(p) = permissions
                    && (p.is_empty() || !p.chars().all(|c| matches!(c, 'r' | 'w' | 'm')))
                {
                    anyhow::bail!("invalid device permissions (expected subset of r/w/m): {p}");
                }
                Ok(())
            }
        }
    }
}

pub(crate) fn validate_group_add_entry(group: &str) -> anyhow::Result<()> {
    let trimmed = group.trim();
    if trimmed.is_empty() {
        anyhow::bail!("empty group_add entry");
    }
    if trimmed
        .chars()
        .any(|c| c.is_whitespace() || c == ',' || c == ':')
    {
        anyhow::bail!("group_add entry must not contain whitespace or separators: {group}");
    }
    Ok(())
}

/// Container-specific sandbox configuration.
/// Nested under `sandbox.container` in YAML.
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct ContainerConfig {
    /// Container runtime. Auto-detected from PATH if not set.
    #[serde(default)]
    pub runtime: Option<SandboxRuntime>,

    /// Number of CPUs for the container. Only passed when explicitly set.
    /// Apple Container defaults to 4 CPUs which is sufficient for most workloads.
    #[serde(default)]
    pub cpus: Option<u32>,

    /// Memory limit for the container (e.g. "8G", "16G").
    /// For Apple Container, defaults to "16G" when not set (the VM's 1 GB default
    /// is too low). For Docker/Podman, only passed when explicitly set.
    #[serde(default)]
    pub memory: Option<String>,

    /// Host device nodes exposed to the container sandbox (docker `--device`).
    /// Global-only: ignored in project config.
    #[serde(default)]
    pub devices: Option<Vec<ContainerDevice>>,

    /// Supplementary groups added to the sandboxed process
    /// (docker `--group-add`). Values can be group names or numeric GIDs.
    /// Global-only: ignored in project config.
    #[serde(default)]
    pub group_add: Option<Vec<String>>,

    /// Files (relative to the worktree root) to mask out of the container's
    /// worktree bind mounts. Each path is shadowed by bind-mounting `/dev/null`
    /// over it so agents running inside the container cannot read the host
    /// file. Useful for keeping `.env` and other secret-bearing files out of
    /// the sandbox without restructuring the project.
    ///
    /// Masking applies to both the current worktree and, where applicable, the
    /// main-worktree mount (which workmux adds for symlink resolution), so a
    /// symlinked secret cannot be read via the alias path.
    ///
    /// Only existing regular files are masked; missing paths are skipped with
    /// a warning. Directories are not supported.
    ///
    /// Security: this field is global-only. It is ignored when set in a
    /// project's `.workmux.yaml`, and workmux fails fast rather than running
    /// with excluded_files on a runtime that lacks file-level bind mounts
    /// (Apple Container).
    #[serde(default)]
    pub excluded_files: Option<Vec<String>>,

    /// OCI runtime to run the container under (docker/local Podman `--runtime`).
    /// When unset, workmux omits `--runtime` and the engine uses its configured
    /// default. Set to e.g. "kata" to run the container under a VM-based OCI
    /// runtime for stronger isolation. The named runtime must be installed and
    /// registered with the container runtime. Global-only: ignored in project
    /// config, since it changes the isolation boundary.
    #[serde(default)]
    pub oci_runtime: Option<String>,

    /// Extra Linux capabilities to grant the container (docker/podman
    /// `--cap-add`). Each entry is passed verbatim, e.g. "ALL" or "SYS_ADMIN".
    /// Global-only: ignored in project config, since capabilities relax the
    /// isolation boundary. Empty by default.
    ///
    /// Needed for docker-in-docker under a VM runtime (`oci_runtime: kata`),
    /// where `--privileged` is not usable (it injects host device nodes that
    /// collide with the guest's, failing to boot). Granting capabilities +
    /// security_opt instead boots cleanly, and the daemon stays confined to
    /// the guest VM.
    #[serde(default)]
    pub cap_add: Option<Vec<String>>,

    /// Extra security options for the container (docker/podman
    /// `--security-opt`). Each entry is passed verbatim, e.g.
    /// "seccomp=unconfined" or "systempaths=unconfined". Global-only: ignored
    /// in project config, since these options control the isolation boundary.
    /// Empty by default. See `cap_add` for the docker-in-docker rationale.
    #[serde(default)]
    pub security_opt: Option<Vec<String>>,
}

impl ContainerConfig {
    pub fn runtime(&self) -> SandboxRuntime {
        self.runtime.unwrap_or_else(SandboxRuntime::detect)
    }

    /// OCI runtime name to pass to `docker/podman run --runtime`, if configured.
    pub fn oci_runtime(&self) -> Option<&str> {
        self.oci_runtime.as_deref()
    }

    pub fn devices(&self) -> &[ContainerDevice] {
        self.devices.as_deref().unwrap_or(&[])
    }

    pub fn group_add(&self) -> &[String] {
        self.group_add.as_deref().unwrap_or(&[])
    }

    /// Extra capabilities to pass to `docker/podman run --cap-add`.
    /// Returns empty slice when unset.
    pub fn cap_add(&self) -> &[String] {
        self.cap_add.as_deref().unwrap_or(&[])
    }

    /// Extra security options to pass to `docker/podman run --security-opt`.
    /// Returns empty slice when unset.
    pub fn security_opt(&self) -> &[String] {
        self.security_opt.as_deref().unwrap_or(&[])
    }

    /// Files to mask out of the worktree bind mount (relative to worktree root).
    /// Returns empty slice when unset.
    pub fn excluded_files(&self) -> &[String] {
        self.excluded_files.as_deref().unwrap_or(&[])
    }

    /// Structural validation for hardware access fields. Called at config load.
    pub fn validate(&self) -> anyhow::Result<()> {
        for d in self.devices() {
            d.validate()?;
        }
        for g in self.group_add() {
            validate_group_add_entry(g)?;
        }
        Ok(())
    }

    /// Merge: project overrides global, per-field, EXCEPT for `devices`,
    /// `group_add`, `oci_runtime`, `cap_add` and `security_opt` which are
    /// security-sensitive and global-only. Warnings for project-level attempts
    /// are emitted in `Config::merge` where both values are visible.
    fn merge(global: Self, project: Self) -> Self {
        // Security: excluded_files is global-only. Project config cannot set it --
        // otherwise a repo's .workmux.yaml could delete user-level secret
        // protections by providing an empty/overriding list.
        if project.excluded_files.is_some() {
            tracing::warn!(
                "sandbox.container.excluded_files in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        Self {
            runtime: project.runtime.or(global.runtime),
            cpus: project.cpus.or(global.cpus),
            memory: project.memory.or(global.memory),
            devices: global.devices,
            group_add: global.group_add,
            excluded_files: global.excluded_files,
            oci_runtime: global.oci_runtime,
            cap_add: global.cap_add,
            security_opt: global.security_opt,
        }
    }
}

/// Network restriction policy for sandboxed containers.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum NetworkPolicy {
    /// No network restrictions (default).
    Allow,
    /// Block all outbound except whitelisted domains via CONNECT proxy.
    Deny,
}

/// Detailed allowed domain rule: `{ host, allow_private_ips }`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedDomainDetails {
    pub host: String,
    #[serde(default)]
    pub allow_private_ips: bool,
}

/// Allowed outbound HTTPS domain entry.
///
/// Backwards compatible: a bare string parses as a public-only rule.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum AllowedDomainEntry {
    Plain(String),
    Detailed(AllowedDomainDetails),
}

impl AllowedDomainEntry {
    pub fn host(&self) -> &str {
        match self {
            Self::Plain(host) => host,
            Self::Detailed(details) => &details.host,
        }
    }

    pub fn allow_private_ips(&self) -> bool {
        match self {
            Self::Plain(_) => false,
            Self::Detailed(details) => details.allow_private_ips,
        }
    }
}

/// Runtime form of an allowed domain rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedDomainRule {
    pub host: String,
    pub allow_private_ips: bool,
}

pub const DEFAULT_NETWORK_MAX_CONNECTIONS: usize = 128;
pub const MAX_NETWORK_MAX_CONNECTIONS: usize = 1024;

/// Network restriction configuration for the container sandbox.
///
/// When `policy` is `deny`, all outbound connections are blocked except those
/// to whitelisted domains via an HTTP CONNECT proxy. An iptables firewall
/// inside the container enforces that only the proxy and RPC ports are
/// reachable, preventing bypass via direct connections.
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct NetworkConfig {
    /// Network restriction policy. Default: allow (no restrictions).
    /// Set to "deny" to block all outbound except whitelisted domains.
    #[serde(default)]
    pub policy: Option<NetworkPolicy>,

    /// Allowed outbound HTTPS domains when policy is "deny".
    /// Supports exact matches and wildcard prefixes (e.g., "*.googleapis.com").
    /// The host RPC endpoint is always allowed regardless of this list.
    #[serde(default)]
    pub allowed_domains: Option<Vec<AllowedDomainEntry>>,

    /// Maximum number of concurrent CONNECT proxy connections.
    #[serde(default)]
    pub max_connections: Option<usize>,
}

impl NetworkConfig {
    /// Get the effective network policy. Default: Allow.
    pub fn policy(&self) -> NetworkPolicy {
        self.policy.clone().unwrap_or(NetworkPolicy::Allow)
    }

    /// Get the allowed domains list (empty if not set).
    pub fn allowed_domains(&self) -> &[AllowedDomainEntry] {
        self.allowed_domains.as_deref().unwrap_or(&[])
    }

    /// Get the maximum number of concurrent proxy connections.
    pub fn max_connections(&self) -> usize {
        self.max_connections
            .unwrap_or(DEFAULT_NETWORK_MAX_CONNECTIONS)
    }

    /// Get normalized allowed domain rules.
    pub fn allowed_domain_rules(&self) -> Vec<AllowedDomainRule> {
        self.allowed_domains()
            .iter()
            .map(|entry| AllowedDomainRule {
                host: entry.host().to_string(),
                allow_private_ips: entry.allow_private_ips(),
            })
            .collect()
    }

    /// Validate all domain entries. Called at config load time.
    pub fn validate(&self) -> anyhow::Result<()> {
        if let Some(max_connections) = self.max_connections
            && !(1..=MAX_NETWORK_MAX_CONNECTIONS).contains(&max_connections)
        {
            anyhow::bail!(
                "network.max_connections must be between 1 and {}",
                MAX_NETWORK_MAX_CONNECTIONS
            );
        }

        for entry in self.allowed_domains() {
            let host = entry.host();
            validate_domain(host)?;
            if entry.allow_private_ips() && host.starts_with("*.") {
                anyhow::bail!(
                    "allow_private_ips is only allowed for exact domains: {}",
                    host
                );
            }
        }
        Ok(())
    }
}

/// Validate a single domain entry for the allowed_domains list.
fn validate_domain(domain: &str) -> anyhow::Result<()> {
    use std::net::IpAddr;
    // Reject IP literals
    if domain.parse::<IpAddr>().is_ok() {
        anyhow::bail!("IP literals not allowed in allowed_domains: {}", domain);
    }
    // Reject trailing dots
    if domain.ends_with('.') {
        anyhow::bail!("trailing dot not allowed in domain: {}", domain);
    }
    // Wildcard must be *.suffix form only
    if domain.contains('*') && !domain.starts_with("*.") {
        anyhow::bail!("invalid wildcard pattern (must be *.suffix): {}", domain);
    }
    // Empty domains
    if domain.is_empty() {
        anyhow::bail!("empty domain not allowed in allowed_domains");
    }
    Ok(())
}

/// Configuration for sandboxing (Container or Lima)
#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct SandboxConfig {
    /// Enable sandboxing. Default: false
    #[serde(default)]
    pub enabled: Option<bool>,

    /// Sandbox backend. Default: container
    #[serde(default)]
    pub backend: Option<SandboxBackend>,

    /// Which panes to sandbox. Default: agent
    #[serde(default)]
    pub target: Option<SandboxTarget>,

    /// Container/VM image. For containers: Docker image name.
    /// For Lima: qcow2 image URL or file:// path.
    #[serde(default)]
    pub image: Option<String>,

    /// Environment variables to pass to sandbox.
    /// Default: []
    #[serde(default)]
    pub env_passthrough: Option<Vec<String>>,

    /// Environment variables to set in the sandbox with explicit values.
    /// Unlike env_passthrough (which reads from host), these are set directly.
    /// Global-only: project config cannot set this to prevent a sandboxed agent
    /// from injecting env vars into its next session via .workmux.yaml.
    #[serde(default)]
    pub env: Option<HashMap<String, String>>,

    /// Override the hostname used by containers to reach the host RPC server.
    /// Defaults to `host.docker.internal` (Docker) or `host.containers.internal` (Podman).
    /// Useful for non-standard Podman or custom networking setups.
    #[serde(default)]
    pub rpc_host: Option<String>,

    /// Toolchain integration mode for sandboxes.
    /// Controls automatic detection and use of devbox.json/flake.nix.
    /// Default: auto (detect and wrap automatically)
    #[serde(default)]
    pub toolchain: Option<ToolchainMode>,

    /// Commands to proxy from guest to host via host-exec RPC.
    /// When set, shims are created in the guest VM that forward these
    /// commands to the host's toolchain environment.
    #[serde(default)]
    pub host_commands: Option<Vec<String>>,

    /// Extra mount points for the sandbox.
    /// Paths are mounted read-only by default. Supports simple string paths
    /// or detailed specs with guest_path and writable options.
    #[serde(default)]
    pub extra_mounts: Option<Vec<ExtraMount>>,

    /// Custom host directory for agent config (mounted instead of the default).
    /// Supports `{agent}` placeholder, e.g. `~/sandbox-config/{agent}`.
    /// When not set, defaults to the agent's standard config directory
    /// (e.g. `~/.claude/`, `~/.gemini/`).
    #[serde(default)]
    pub agent_config_dir: Option<String>,

    /// Lima-specific configuration
    #[serde(default)]
    pub lima: LimaConfig,

    /// Container-specific configuration
    #[serde(default)]
    pub container: ContainerConfig,

    /// Network restriction configuration (container backend only).
    #[serde(default)]
    pub network: NetworkConfig,

    /// Allow host-exec to run without bwrap sandboxing on Linux.
    /// Default: false (fail closed -- refuse to run if bwrap is missing).
    /// When true, falls back to unsandboxed execution with a warning.
    #[serde(default)]
    pub dangerously_allow_unsandboxed_host_exec: Option<bool>,
}

impl SandboxConfig {
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(false)
    }

    pub fn backend(&self) -> SandboxBackend {
        self.backend.clone().unwrap_or_default()
    }

    pub fn runtime(&self) -> SandboxRuntime {
        self.container.runtime()
    }

    pub fn target(&self) -> SandboxTarget {
        self.target.clone().unwrap_or_default()
    }

    /// Get the image name, falling back to the default ghcr.io image for the agent.
    ///
    /// `agent` must be a canonical agent name (e.g. "claude", "codex"), not a raw
    /// command string. Use `resolve_profile().name()` to obtain it.
    pub fn resolved_image(&self, agent: &str) -> String {
        match &self.image {
            Some(image) => image.clone(),
            None => format!("{}:{}", crate::sandbox::DEFAULT_IMAGE_REGISTRY, agent),
        }
    }

    pub fn env_passthrough(&self) -> Vec<&str> {
        self.env_passthrough
            .as_ref()
            .map(|v| v.iter().map(|s| s.as_str()).collect())
            .unwrap_or_default()
    }

    /// Get explicit environment variables to set in the sandbox.
    pub fn env_vars(&self) -> Vec<(&str, &str)> {
        self.env
            .as_ref()
            .map(|m| m.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect())
            .unwrap_or_default()
    }

    /// Get the RPC host address, using config override or runtime default.
    pub fn resolved_rpc_host(&self) -> String {
        self.rpc_host
            .clone()
            .unwrap_or_else(|| self.runtime().rpc_host_address().to_string())
    }

    pub fn toolchain(&self) -> ToolchainMode {
        self.toolchain.clone().unwrap_or_default()
    }

    pub fn host_commands(&self) -> &[String] {
        self.host_commands.as_deref().unwrap_or(&[])
    }

    pub fn extra_mounts(&self) -> &[ExtraMount] {
        self.extra_mounts.as_deref().unwrap_or(&[])
    }

    pub fn allow_unsandboxed_host_exec(&self) -> bool {
        self.dangerously_allow_unsandboxed_host_exec
            .unwrap_or(false)
    }

    /// Returns true if network policy is deny (restrictions active).
    pub fn network_policy_is_deny(&self) -> bool {
        self.network.policy() == NetworkPolicy::Deny
    }

    /// Returns the resolved agent config directory path for the given agent.
    /// Performs `{agent}` substitution and tilde expansion on the configured path.
    /// Falls back to the agent's default config directory when not configured.
    pub fn resolved_agent_config_dir(&self, agent: &str) -> Option<PathBuf> {
        self.resolved_agent_config_dir_with_env(agent, |key| std::env::var_os(key))
    }

    fn resolved_agent_config_dir_with_env(
        &self,
        agent: &str,
        get_env: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Option<PathBuf> {
        if let Some(ref dir) = self.agent_config_dir {
            let expanded = dir.replace("{agent}", agent);
            Some(crate::util::expand_tilde(&expanded))
        } else {
            let home = home::home_dir()?;
            match agent {
                "claude" => Some(home.join(".claude")),
                "copilot" => Some(home.join(".copilot")),
                "gemini" => Some(home.join(".gemini")),
                "agy" => Some(home.join(".gemini/antigravity-cli")),
                "codex" => Some(home.join(".codex")),
                "opencode" => Some(home.join(".local/share/opencode")),
                "pi" => Some(home.join(".pi/agent")),
                "omp" => Some(crate::agent_setup::omp::omp_agent_dir_with_env(
                    &home, get_env,
                )),
                _ => None,
            }
        }
    }
}

/// Result of config discovery, including the relative path from repo root
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigLocation {
    /// Absolute path to the config file
    pub config_path: PathBuf,
    /// Absolute path to the directory containing the config
    pub config_dir: PathBuf,
    /// Relative path from repo root to config dir (e.g., "backend" for backend/.workmux.yaml)
    /// Empty if config is at repo root
    pub rel_dir: PathBuf,
}

/// Find the nearest .workmux.yaml by walking up from start_dir to repo root.
/// Returns ConfigLocation with the relative path computed at discovery time.
pub fn find_project_config(start_dir: &Path) -> anyhow::Result<Option<ConfigLocation>> {
    match discover_project_config(start_dir) {
        Ok(discovery) => Ok(discovery.location),
        Err(error) => {
            debug!(%error, "config:project discovery failed");
            Ok(None)
        }
    }
}

fn project_root_of_common_dir(common_dir: &Path) -> PathBuf {
    let common_dir = common_dir
        .canonicalize()
        .unwrap_or_else(|_| common_dir.to_path_buf());
    match common_dir.parent() {
        Some(parent) if common_dir.ends_with(".git") => parent.to_path_buf(),
        _ => common_dir,
    }
}

fn codemaxxing_project_root(dir: &Path) -> anyhow::Result<PathBuf> {
    git::get_git_common_dir_in(Some(dir)).map(|common| project_root_of_common_dir(&common))
}

fn local_codemaxxing(store: &StateStore, dir: &Path) -> Option<bool> {
    let overrides = match store.codemaxxing_overrides() {
        Ok(overrides) => overrides,
        Err(error) => {
            tracing::warn!(%error, "unreadable codemaxxing state; codemaxxing is off");
            return Some(false);
        }
    };
    if overrides.is_empty() {
        return None;
    }
    overrides.get(&codemaxxing_project_root(dir).ok()?).copied()
}

pub fn try_project_codemaxxing_enabled(
    start_dir: &Path,
) -> anyhow::Result<(bool, Option<PathBuf>)> {
    codemaxxing_enabled_in(&StateStore::open_read_only()?, start_dir)
}

fn codemaxxing_enabled_in(
    store: &StateStore,
    start_dir: &Path,
) -> anyhow::Result<(bool, Option<PathBuf>)> {
    if let Some(enabled) = local_codemaxxing(store, start_dir) {
        return Ok((enabled, Some(store.codemaxxing_path())));
    }
    let path = main_worktree_codemaxxing_config_path(start_dir)?;
    if !path.is_file() {
        return Ok((false, None));
    }
    let enabled = Config::load_from_path(&path)?.is_some_and(|cfg| cfg.is_codemaxxing());
    Ok((enabled, Some(path)))
}

/// `codemaxxing.accept` from the global config and the main worktree's project
/// config, so a worker's branch cannot widen what is accepted.
pub fn codemaxxing_accept(start_dir: &Path) -> anyhow::Result<Vec<String>> {
    accept_with_global(Config::load_global()?, start_dir)
}

fn accept_with_global(global: Option<Config>, start_dir: &Path) -> anyhow::Result<Vec<String>> {
    let project = match main_worktree_codemaxxing_config_path(start_dir) {
        Ok(path) => Config::load_from_path(&path)?,
        Err(_) => None,
    };
    Ok([global, project]
        .into_iter()
        .flatten()
        .filter_map(|config| config.codemaxxing)
        .flat_map(|codemaxxing| codemaxxing.accept)
        .collect())
}

pub fn project_codemaxxing_enabled(start_dir: &Path) -> bool {
    StateStore::open_read_only()
        .ok()
        .and_then(|store| local_codemaxxing(&store, start_dir))
        .unwrap_or_else(|| {
            main_worktree_codemaxxing_config_path(start_dir)
                .is_ok_and(|path| read_enabled_switch_only(&path))
        })
}

fn read_enabled_switch_only(path: &Path) -> bool {
    let Some(yaml) = std::fs::read_to_string(path)
        .ok()
        .and_then(|content| serde_yaml::from_str::<serde_yaml::Value>(&content).ok())
    else {
        return false;
    };
    yaml.get("codemaxxing")
        .and_then(|value| value.as_bool().or_else(|| value.get("enabled")?.as_bool()))
        .unwrap_or(false)
}

pub fn codemaxxing_deny_rules(start_dir: &Path) -> anyhow::Result<Vec<DenyRule>> {
    let global = Config::load_global()?;
    let project = match git::get_repo_root_for(start_dir) {
        Ok(_) => Config::load_from_path(&main_worktree_codemaxxing_config_path(start_dir)?)?,
        Err(_) => None,
    };
    Ok([global, project]
        .into_iter()
        .flatten()
        .filter_map(|config| config.codemaxxing)
        .flat_map(|codemaxxing| codemaxxing.deny)
        .collect())
}

fn merge_codemaxxing(
    global: Option<CodemaxxingConfig>,
    project: Option<CodemaxxingConfig>,
) -> Option<CodemaxxingConfig> {
    if project.as_ref().is_some_and(|p| !p.guards.is_empty()) {
        tracing::warn!(
            "codemaxxing.guards in project config (.workmux.yaml) is ignored -- \
            move it to your global config (~/.config/workmux/config.yaml)"
        );
    }
    if project.as_ref().is_some_and(|p| !p.env.is_empty()) {
        tracing::warn!(
            "codemaxxing.env in project config (.workmux.yaml) is ignored -- \
            move it to your global config (~/.config/workmux/config.yaml)"
        );
    }
    if global.is_none() {
        return project.map(|mut p| {
            p.env = CodemaxxingEnvConfig::default();
            p.guards = GuardsConfig::default();
            p
        });
    }
    let global = global.unwrap_or_default();
    let project = project.unwrap_or_default();
    let mut deny = global.deny;
    deny.extend(project.deny);
    let mut accept = global.accept;
    accept.extend(project.accept);
    Some(CodemaxxingConfig {
        enabled: if global.enabled == Some(true) {
            Some(true)
        } else {
            project.enabled
        },
        deny,
        env: global.env,
        guards: global.guards,
        accept,
    })
}

pub fn project_codemaxxing_cached(
    overrides: &BTreeMap<PathBuf, bool>,
    dir: &Path,
    common_dir: Option<&Path>,
) -> bool {
    let key = common_dir
        .map(project_root_of_common_dir)
        .unwrap_or_else(|| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()));
    overrides.get(&key).copied().unwrap_or_else(|| {
        codemaxxing_in_config_dir(common_dir.and_then(Path::parent).unwrap_or(dir))
    })
}

fn codemaxxing_in_config_dir(dir: &Path) -> bool {
    for name in [".workmux.yaml", ".workmux.yml"] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Config::load_from_path(&candidate)
                .ok()
                .flatten()
                .is_some_and(|cfg| cfg.is_codemaxxing());
        }
    }
    false
}

pub fn set_project_codemaxxing(start_dir: &Path, enabled: bool) -> anyhow::Result<PathBuf> {
    set_codemaxxing_in(&StateStore::new()?, start_dir, enabled)
}

fn set_codemaxxing_in(
    store: &StateStore,
    start_dir: &Path,
    enabled: bool,
) -> anyhow::Result<PathBuf> {
    let root = codemaxxing_project_root(start_dir)
        .context("Not inside a git repository; cannot set codemaxxing")?;
    store.set_codemaxxing_override(root, enabled)?;
    Ok(store.codemaxxing_path())
}

fn write_codemaxxing(path: &Path, enabled: bool) -> anyhow::Result<()> {
    let existing = if path.exists() {
        std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read {}", path.display()))?
    } else {
        String::new()
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    anyhow::ensure!(
        !existing.lines().any(is_inline_codemaxxing_mapping),
        "{}: set codemaxxing.enabled by hand, or write the mapping in block form",
        path.display()
    );
    std::fs::write(path, update_codemaxxing_yaml(&existing, enabled))
        .with_context(|| format!("Failed to write {}", path.display()))
}

pub(crate) fn main_worktree_codemaxxing_config_path(start_dir: &Path) -> anyhow::Result<PathBuf> {
    let main = git::get_main_worktree_root_in(Some(start_dir))
        .or_else(|_| git::get_repo_root_for(start_dir))
        .context("Not inside a git repository; cannot locate a project .workmux.yaml")?;
    let relative = git::worktree_root_if_present(start_dir)
        .ok()
        .flatten()
        .and_then(|root| {
            let start = start_dir.canonicalize().ok()?;
            let root = root.canonicalize().ok()?;
            start.strip_prefix(root).ok().map(Path::to_path_buf)
        })
        .unwrap_or_default();
    let nested = main.join(relative);
    let probe = if nested.is_dir() {
        nested
    } else {
        main.clone()
    };
    if let Some(location) = find_project_config(&probe)? {
        return Ok(location.config_path);
    }
    Ok(main.join(".workmux.yaml"))
}

pub fn global_codemaxxing_enabled() -> bool {
    global_config_path().is_some_and(|path| read_enabled_switch_only(&path))
}

pub fn set_global_codemaxxing(enabled: bool) -> anyhow::Result<PathBuf> {
    let path = match global_config_path() {
        Some(path) => path,
        None => crate::xdg::config_dir()?.join("config.yaml"),
    };
    write_codemaxxing(&path, enabled)?;
    Ok(path)
}

fn codemaxxing_key_rest(line: &str) -> Option<&str> {
    line.strip_prefix("codemaxxing:").filter(|rest| {
        rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with('#')
    })
}

fn is_inline_codemaxxing_mapping(line: &str) -> bool {
    codemaxxing_key_rest(line).is_some_and(|rest| rest.trim_start().starts_with('{'))
}

fn is_blank_or_comment(line: &str) -> bool {
    line.trim().is_empty() || line.trim_start().starts_with('#')
}

fn update_codemaxxing_block(content: &str, enabled: bool) -> Option<String> {
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    let header = lines
        .iter()
        .position(|line| codemaxxing_key_rest(line).is_some_and(is_blank_or_comment))?;
    let body = &lines[header + 1..];
    let first = body.iter().find(|line| !is_blank_or_comment(line))?;
    let indent: String = first.chars().take_while(|c| c.is_whitespace()).collect();
    if indent.is_empty() {
        return None;
    }
    let prefix = format!("{indent}enabled:");
    let existing = body
        .iter()
        .take_while(|line| is_blank_or_comment(line) || line.starts_with(&indent))
        .position(|line| line.starts_with(&prefix));
    let new_line = format!("{indent}enabled: {enabled}");
    match existing {
        Some(offset) => lines[header + 1 + offset] = new_line,
        None => lines.insert(header + 1, new_line),
    }
    Some(lines.join("\n") + "\n")
}

pub(crate) fn update_codemaxxing_yaml(content: &str, enabled: bool) -> String {
    if let Some(updated) = update_codemaxxing_block(content, enabled) {
        return updated;
    }
    let new_line = format!("codemaxxing: {enabled}");
    let mut replaced = false;
    let mut lines: Vec<String> = Vec::new();
    for line in content.lines() {
        if codemaxxing_key_rest(line).is_some() {
            if !replaced {
                lines.push(new_line.clone());
                replaced = true;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(new_line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// A successful observation includes repository identity even when no config exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectConfigDiscovery {
    pub location: Option<ConfigLocation>,
    repository: Option<git::RepositoryIdentity>,
    main_root: Option<PathBuf>,
    repository_stamps: Vec<(u64, u64)>,
    config_stamp: Option<(u64, u64, u64, i64, i64, i64, i64)>,
}

impl ProjectConfigDiscovery {
    fn with_location(mut self, location: ConfigLocation) -> anyhow::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(&location.config_path)?;
        self.config_stamp = Some((
            metadata.dev(),
            metadata.ino(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ));
        self.location = Some(location);
        Ok(self)
    }
}

/// Discover without converting failed probes into confirmed absence.
pub(crate) fn discover_project_config(start_dir: &Path) -> anyhow::Result<ProjectConfigDiscovery> {
    let config_names = [".workmux.yaml", ".workmux.yml"];
    let mut discovery = ProjectConfigDiscovery {
        location: None,
        repository: None,
        main_root: None,
        repository_stamps: Vec::new(),
        config_stamp: None,
    };
    let Some(repo_root) = git::worktree_root_if_present(start_dir)? else {
        return Ok(discovery);
    };
    let repo_root = repo_root.canonicalize()?;
    let mut dir = start_dir.canonicalize()?;
    let repository = git::RepositoryIdentity::discover(&repo_root)?;
    let linked = repository.admin_dir != repository.common_dir;
    use std::os::unix::fs::MetadataExt;
    for path in [
        &repository.worktree,
        &repository.dot_git,
        &repository.admin_dir,
        &repository.common_dir,
    ] {
        let metadata = std::fs::metadata(path)?;
        discovery
            .repository_stamps
            .push((metadata.dev(), metadata.ino()));
    }
    discovery.repository = Some(repository);

    if !dir.starts_with(&repo_root) {
        return Ok(discovery);
    }

    loop {
        for name in &config_names {
            let candidate = dir.join(name);
            if candidate.try_exists()? {
                let rel_dir = dir.strip_prefix(&repo_root)?.to_path_buf();
                return discovery.with_location(ConfigLocation {
                    config_path: candidate,
                    config_dir: dir,
                    rel_dir,
                });
            }
        }
        if dir == repo_root || !dir.pop() {
            break;
        }
    }

    // A regular main worktree cannot fall back to a different main worktree.
    if linked {
        let main_root = git::get_main_worktree_root_in(Some(&repo_root))?.canonicalize()?;
        discovery.main_root = Some(main_root.clone());
        if main_root != repo_root {
            for name in &config_names {
                let candidate = main_root.join(name);
                if candidate.try_exists()? {
                    return discovery.with_location(ConfigLocation {
                        config_path: candidate,
                        config_dir: main_root,
                        rel_dir: PathBuf::new(),
                    });
                }
            }
        }
    }
    Ok(discovery)
}

impl WorktreeNaming {
    /// Derive a name from a branch name using this strategy
    pub fn derive_name(&self, branch: &str) -> String {
        match self {
            Self::Full => branch.to_string(),
            Self::Basename => branch
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(branch)
                .to_string(),
        }
    }
}

fn validate_hook_shell(hook_shell: Option<&[String]>) -> anyhow::Result<()> {
    let hook_shell = hook_shell.expect("hook_shell default is applied before validation");
    if hook_shell.is_empty() {
        anyhow::bail!("'hook_shell' must contain an executable");
    }
    if hook_shell[0].trim().is_empty() {
        anyhow::bail!("'hook_shell' executable must not be empty");
    }
    Ok(())
}

/// Validate windows configuration
pub fn validate_windows_config(windows: &[WindowConfig]) -> anyhow::Result<()> {
    if windows.is_empty() {
        anyhow::bail!("'windows' list must not be empty.");
    }
    for (i, window) in windows.iter().enumerate() {
        if let Some(panes) = &window.panes {
            validate_panes_config(panes).map_err(|e| {
                anyhow::anyhow!(
                    "Window {} ({}): {}",
                    i,
                    window.name.as_deref().unwrap_or("unnamed"),
                    e
                )
            })?;
        }
    }
    Ok(())
}

/// Validate pane configuration
pub fn validate_panes_config(panes: &[PaneConfig]) -> anyhow::Result<()> {
    for (i, pane) in panes.iter().enumerate() {
        if let Some(name) = pane.name.as_deref()
            && name.trim().is_empty()
        {
            anyhow::bail!("Pane {} has an empty 'name'.", i);
        }

        if i == 0 {
            // First pane cannot have a split or size
            if pane.split.is_some() {
                anyhow::bail!("First pane (index 0) cannot have a 'split' direction.");
            }
            if pane.size.is_some() || pane.percentage.is_some() {
                anyhow::bail!("First pane (index 0) cannot have 'size' or 'percentage'.");
            }
        } else {
            // Subsequent panes must have a split
            if pane.split.is_none() {
                anyhow::bail!("Pane {} must have a 'split' direction specified.", i);
            }
        }

        // size and percentage are mutually exclusive
        if pane.size.is_some() && pane.percentage.is_some() {
            anyhow::bail!(
                "Pane {} cannot have both 'size' and 'percentage' specified.",
                i
            );
        }

        // Validate percentage range
        if let Some(p) = pane.percentage
            && !(1..=100).contains(&p)
        {
            anyhow::bail!(
                "Pane {} has invalid percentage {}. Must be between 1 and 100.",
                i,
                p
            );
        }

        if matches!(pane.split, Some(SplitDirection::Stacked))
            && (pane.size.is_some() || pane.percentage.is_some())
        {
            anyhow::bail!(
                "Pane {} with 'split: stacked' cannot have 'size' or 'percentage' specified.",
                i
            );
        }

        // If target is specified, validate it's a valid index
        if let Some(target) = pane.target
            && target >= i
        {
            anyhow::bail!(
                "Pane {} has invalid target {}. Target must reference a previously created pane (0-{}).",
                i,
                target,
                i.saturating_sub(1)
            );
        }
    }

    // Only one pane can have zoom
    let zoom_count = panes.iter().filter(|p| p.zoom).count();
    if zoom_count > 1 {
        anyhow::bail!(
            "Only one pane can have 'zoom: true' (found {}).",
            zoom_count
        );
    }

    Ok(())
}

/// Validate layouts configuration by validating each layout's panes.
#[cfg(test)]
pub fn validate_layouts_config(layouts: &HashMap<String, LayoutConfig>) -> anyhow::Result<()> {
    for (name, layout) in layouts {
        validate_panes_config(&layout.panes)
            .map_err(|e| anyhow::anyhow!("Invalid panes in layout '{}': {}", name, e))?;
    }
    Ok(())
}

/// Get the path to the global config file.
///
/// Resolves via `$XDG_CONFIG_HOME/workmux/` (default `~/.config/workmux/`).
/// If a custom `XDG_CONFIG_HOME` is set and no config exists there yet,
/// falls back to the legacy `~/.config/workmux/` location for reading.
/// Prefers existing .yml file to avoid shadowing, otherwise defaults to .yaml.
pub fn global_config_path() -> Option<PathBuf> {
    let xdg_dir = crate::xdg::config_dir().ok()?;
    let yaml = xdg_dir.join("config.yaml");
    let yml = xdg_dir.join("config.yml");

    // Check XDG location first
    if yml.exists() && !yaml.exists() {
        return Some(yml);
    }
    if yaml.exists() {
        return Some(yaml);
    }

    // Legacy fallback: if XDG_CONFIG_HOME points elsewhere, check ~/.config/workmux/
    if let Some(home) = home::home_dir() {
        let legacy_dir = home.join(".config/workmux");
        if legacy_dir != xdg_dir {
            let legacy_yml = legacy_dir.join("config.yml");
            let legacy_yaml = legacy_dir.join("config.yaml");
            if legacy_yml.exists() && !legacy_yaml.exists() {
                return Some(legacy_yml);
            }
            if legacy_yaml.exists() {
                return Some(legacy_yaml);
            }
        }
    }

    // Default to XDG path for new config files
    Some(yaml)
}

/// Merge sidebar templates field by field so a project override that sets one
/// template keeps inheriting the others.
fn merge_sidebar_templates(
    global: Option<&TemplatesConfig>,
    project: Option<&TemplatesConfig>,
) -> Option<TemplatesConfig> {
    match (global, project) {
        (None, None) => None,
        (Some(g), None) => Some(g.clone()),
        (None, Some(p)) => Some(p.clone()),
        (Some(g), Some(p)) => Some(TemplatesConfig {
            compact: p.compact.clone().or_else(|| g.compact.clone()),
            tiles: p.tiles.clone().or_else(|| g.tiles.clone()),
            horizontal: p.horizontal.clone().or_else(|| g.horizontal.clone()),
            grouped: merge_grouped_templates(g.grouped.as_ref(), p.grouped.as_ref()),
        }),
    }
}

/// Merge the grouped templates field by field, like their ungrouped peers.
fn merge_grouped_templates(
    global: Option<&GroupedTemplatesConfig>,
    project: Option<&GroupedTemplatesConfig>,
) -> Option<GroupedTemplatesConfig> {
    match (global, project) {
        (None, None) => None,
        (Some(g), None) => Some(g.clone()),
        (None, Some(p)) => Some(p.clone()),
        (Some(g), Some(p)) => Some(GroupedTemplatesConfig {
            compact: p.compact.clone().or_else(|| g.compact.clone()),
            tiles: p.tiles.clone().or_else(|| g.tiles.clone()),
            header: p.header.clone().or_else(|| g.header.clone()),
        }),
    }
}

impl Config {
    /// Whether only agents in workmux-created windows are tracked.
    pub fn workmux_only_agents(&self) -> bool {
        self.track_agents == Some(AgentScope::WorkmuxOnly)
    }

    /// Whether status hooks store the latest user prompt. Prompts are kept
    /// only while the dashboard or sidebar is configured to show them.
    pub fn prompt_capture_enabled(&self) -> bool {
        self.dashboard
            .agent_columns()
            .contains(&AgentColumn::Prompt)
            || self
                .sidebar
                .templates
                .as_ref()
                .is_some_and(crate::command::sidebar::templates_use_prompt)
    }

    /// Load and merge global and project configurations.
    pub fn load(cli_agent: Option<&str>) -> anyhow::Result<Self> {
        Self::load_with_override(cli_agent, None)
    }

    pub fn load_with_override(
        cli_agent: Option<&str>,
        config_override: Option<&Path>,
    ) -> anyhow::Result<Self> {
        Self::load_with_location(cli_agent, config_override).map(|(cfg, _)| cfg)
    }

    /// Load and merge configs, returning the final config and project config location.
    /// The location indicates where the project config was found (for working dir calculation).
    pub fn load_with_location(
        cli_agent: Option<&str>,
        config_override: Option<&Path>,
    ) -> anyhow::Result<(Self, Option<ConfigLocation>)> {
        let start_dir = std::env::current_dir().unwrap_or_default();
        Self::load_with_location_from_override(&start_dir, cli_agent, config_override)
    }

    /// Like `load_with_location`, but searches for the project config starting
    /// from `start_dir` instead of CWD.
    pub fn load_with_location_from(
        start_dir: &std::path::Path,
        cli_agent: Option<&str>,
    ) -> anyhow::Result<(Self, Option<ConfigLocation>)> {
        Self::load_with_location_from_override(start_dir, cli_agent, None)
    }

    pub fn load_with_location_from_override(
        start_dir: &std::path::Path,
        cli_agent: Option<&str>,
        config_override: Option<&Path>,
    ) -> anyhow::Result<(Self, Option<ConfigLocation>)> {
        let frozen_path = std::env::var_os(crate::frozen_config::FROZEN_CONFIG_ENV);
        Self::load_with_location_from_sources(
            start_dir,
            cli_agent,
            config_override,
            frozen_path.as_deref().map(Path::new),
            crate::sandbox::guest::is_sandbox_guest(),
        )
    }

    fn load_with_location_from_sources(
        start_dir: &std::path::Path,
        cli_agent: Option<&str>,
        config_override: Option<&Path>,
        frozen_path: Option<&Path>,
        is_sandbox_guest: bool,
    ) -> anyhow::Result<(Self, Option<ConfigLocation>)> {
        if let Some(path) = frozen_path {
            if is_sandbox_guest {
                anyhow::bail!("Frozen configuration is only valid for host commands");
            }
            if config_override.is_some() {
                anyhow::bail!("Frozen configuration cannot be combined with --config");
            }
            return crate::frozen_config::load(path);
        }

        debug!(start_dir = %start_dir.display(), "config:loading with location from");
        let global_config = Self::load_global()?.unwrap_or_default();

        let (project_config, location) = if let Some(path) = config_override {
            let meta = std::fs::metadata(path)
                .with_context(|| format!("Config file not found: {}", path.display()))?;
            if meta.is_dir() {
                anyhow::bail!(
                    "--config path must be a file, not a directory: {}",
                    path.display()
                );
            }
            if !meta.is_file() {
                anyhow::bail!("--config path must be a regular file: {}", path.display());
            }
            let abs_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            let config = Self::load_from_path(&abs_path)?
                .ok_or_else(|| anyhow::anyhow!("Config file not found: {}", path.display()))?;
            let config_dir = abs_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| start_dir.to_path_buf());
            // rel_dir is intentionally empty: --config overrides don't imply a subproject layout,
            // so panes always open at the worktree root regardless of where the config file lives.
            let location = ConfigLocation {
                config_path: abs_path,
                config_dir: config_dir.clone(),
                rel_dir: PathBuf::new(),
            };
            (config, Some(location))
        } else {
            let location = find_project_config(start_dir)?;
            let project_config = if let Some(ref loc) = location {
                Self::load_from_path(&loc.config_path)?.unwrap_or_default()
            } else {
                Self::default()
            };
            (project_config, location)
        };

        let defaults_root = location
            .as_ref()
            .and_then(|loc| {
                let repo_root = git::get_repo_root_for(start_dir).ok()?;
                if loc.config_dir.starts_with(&repo_root) {
                    Some(loc.config_dir.clone())
                } else {
                    Some(repo_root)
                }
            })
            .or_else(|| git::get_repo_root_for(start_dir).ok())
            .unwrap_or_else(|| start_dir.to_path_buf());

        let global_on = global_config.is_codemaxxing();
        let mut config = Self::merge_and_apply_defaults(
            global_config,
            project_config,
            cli_agent,
            &defaults_root,
        )?;

        if !global_on
            && let Ok(store) = StateStore::open_read_only()
            && let Some(enabled) = local_codemaxxing(&store, start_dir)
        {
            config.codemaxxing.get_or_insert_default().enabled = Some(enabled);
        }

        // Resolve `{project}` consistently so every worktree of a
        // repository resolves the same prefix, whatever directory it runs from.
        // Outside a repository there is no project, so the template stands.
        if let Some(prefix) = config.window_prefix.as_deref()
            && prefix.contains(PROJECT_PLACEHOLDER)
            && let Ok(project_name) = git::config_project_name_in(Some(start_dir))
        {
            config.window_prefix = Some(expand_project_placeholder(prefix, &project_name));
        }

        debug!(
            agent = ?config.agent,
            has_location = location.is_some(),
            "config:loaded with location from"
        );
        Ok((config, location))
    }

    /// Merge global and project configs, resolve agent, and apply defaults.
    fn merge_and_apply_defaults(
        global_config: Self,
        project_config: Self,
        cli_agent: Option<&str>,
        defaults_root: &std::path::Path,
    ) -> anyhow::Result<Self> {
        let has_explicit_agent =
            cli_agent.is_some() || project_config.agent.is_some() || global_config.agent.is_some();

        let final_agent = cli_agent
            .map(|s| s.to_string())
            .or_else(|| project_config.agent.clone())
            .or_else(|| global_config.agent.clone())
            .unwrap_or_else(|| "claude".to_string());

        let mut config = global_config.merge(project_config);

        config.selected_agent = Some(final_agent.clone());

        // Resolve agent name through agents map
        if let Some(entry) = config.agents.get(&final_agent) {
            config.agent_type = entry.agent_type.clone();
            config.agent = Some(entry.command_or_default(&final_agent));
        } else {
            config.agent = Some(final_agent);
        }

        if !defaults_root.as_os_str().is_empty() {
            let has_node_modules = has_node_lockfile(defaults_root);

            if config.panes.is_none() && config.windows.is_none() {
                if defaults_root.join("CLAUDE.md").exists() || has_explicit_agent {
                    config.panes = Some(Self::agent_default_panes());
                } else {
                    config.panes = Some(Self::default_panes());
                }
            }

            if config.pre_remove.is_none() && has_node_modules {
                config.pre_remove = Some(vec![NODE_MODULES_CLEANUP_SCRIPT.to_string()]);
            }
        } else if config.panes.is_none() && config.windows.is_none() {
            if has_explicit_agent {
                config.panes = Some(Self::agent_default_panes());
            } else {
                config.panes = Some(Self::default_panes());
            }
        }

        // Runs after the merge so the placeholder is expanded wherever it came
        // from, including entries spliced in from the global config.
        if let Some(hooks) = config.pre_remove.as_mut() {
            for hook in hooks.iter_mut() {
                if hook.trim() == CLEANUP_NODE_MODULES_PLACEHOLDER {
                    *hook = NODE_MODULES_CLEANUP_SCRIPT.to_string();
                }
            }
        }

        if config.hook_shell.is_none() {
            config.hook_shell = Some(vec!["bash".to_string(), "-c".to_string()]);
        }
        validate_sidebar_views(config.sidebar.views.as_deref().unwrap_or_default())?;
        validate_hook_shell(config.hook_shell.as_deref())?;

        config
            .sandbox
            .network
            .validate()
            .context("Invalid sandbox network config")?;
        config
            .sandbox
            .container
            .validate()
            .context("Invalid sandbox container config")?;

        Ok(config)
    }

    /// Load configuration from a specific path.
    fn load_from_path(path: &Path) -> anyhow::Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        debug!(path = %path.display(), "config:reading file");
        let contents = fs::read_to_string(path)?;
        let config: Config = serde_yaml::from_str(&contents)
            .map_err(|e| anyhow::anyhow!("Failed to parse config at {}: {}", path.display(), e))?;
        Ok(Some(config))
    }

    /// Load the global configuration file.
    ///
    /// Uses `global_config_path()` which resolves via XDG_CONFIG_HOME with
    /// legacy fallback.
    pub(crate) fn load_global() -> anyhow::Result<Option<Self>> {
        if let Some(path) = global_config_path()
            && path.exists()
        {
            return Self::load_from_path(&path);
        }
        Ok(None)
    }

    /// Merge a project config into a global config.
    /// Project config takes precedence. For lists, "<global>" placeholder expands to global items.
    fn merge(self, project: Self) -> Self {
        /// Merge vectors with "<global>" placeholder expansion.
        /// When project contains "<global>", it expands to global items at that position.
        fn merge_vec_with_placeholder(
            global: Option<Vec<String>>,
            project: Option<Vec<String>>,
        ) -> Option<Vec<String>> {
            match project {
                Some(project_items) => {
                    let has_placeholder = project_items.iter().any(|s| s == "<global>");
                    if has_placeholder {
                        let global_items = global.unwrap_or_default();
                        let mut result = Vec::new();
                        for item in project_items {
                            if item == "<global>" {
                                result.extend(global_items.clone());
                            } else {
                                result.push(item);
                            }
                        }
                        Some(result)
                    } else {
                        Some(project_items)
                    }
                }
                None => global,
            }
        }

        // Track which layout type the project config specified
        let project_has_windows = project.windows.is_some();

        /// Macro to merge Option fields where project overrides global.
        /// Reduces boilerplate for simple `project.field.or(self.field)` patterns.
        macro_rules! merge_options {
            ($global:expr, $project:expr, $($field:ident),+ $(,)?) => {
                Self {
                    $($field: $project.$field.or($global.$field),)+
                    ..Default::default()
                }
            };
        }

        // Merge simple Option<T> fields using the macro
        let mut merged = merge_options!(
            self,
            project,
            main_branch,
            base_branch,
            worktree_dir,
            window_prefix,
            hook_shell,
            agent,
            merge_strategy,
            merge_keep,
            confirm_unmerged_removal,
            worktree_prefix,
            panes,
            windows,
            status_format,
            track_agents,
            nerdfont,
            auto_update_check,
            prompt_file_only,
            stale_after_secs,
            placement,
        );

        // Layouts: merge maps by key so project layouts extend global ones
        merged.layouts = match (self.layouts, project.layouts) {
            (Some(mut global), Some(proj)) => {
                global.extend(proj);
                Some(global)
            }
            (global, proj) => proj.or(global),
        };

        // Deep merge auto_name. Security: command is global-only to prevent
        // a malicious .workmux.yaml from executing arbitrary commands on the host.
        merged.auto_name = match (self.auto_name, project.auto_name) {
            (Some(global), Some(project)) => {
                if project.command.is_some() {
                    tracing::warn!(
                        "auto_name.command in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                Some(AutoNameConfig {
                    command: global.command,
                    model: project.model.or(global.model),
                    system_prompt: project.system_prompt.or(global.system_prompt),
                    background: project.background.or(global.background),
                })
            }
            (Some(global), None) => Some(global),
            (None, Some(project)) => {
                if project.command.is_some() {
                    tracing::warn!(
                        "auto_name.command in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                Some(AutoNameConfig {
                    command: None,
                    model: project.model,
                    system_prompt: project.system_prompt,
                    background: project.background,
                })
            }
            (None, None) => None,
        };

        // windows and panes are mutually exclusive: project layout choice wins entirely
        if merged.windows.is_some() && merged.panes.is_some() {
            // If project set windows, clear panes (project intended multi-window)
            // If project set panes, clear windows (project intended single-window)
            if project_has_windows {
                merged.panes = None;
            } else {
                merged.windows = None;
            }
        }

        // Special case: worktree_naming (project wins if not default)
        merged.worktree_naming = if project.worktree_naming != WorktreeNaming::default() {
            project.worktree_naming
        } else {
            self.worktree_naming
        };

        // Special case: theme (merge field-by-field, project wins if explicitly set)
        merged.theme = ThemeConfig {
            scheme: if project.theme.scheme != ThemeScheme::Default {
                project.theme.scheme
            } else {
                self.theme.scheme
            },
            mode: project.theme.mode.or(self.theme.mode),
            custom: project.theme.custom.or(self.theme.custom),
        };

        // Special case: mode (project wins if explicitly set)
        merged.mode = project.mode.or(self.mode);

        // Special case: default_session (project wins if explicitly set)
        merged.default_session = project.default_session.or(self.default_session);
        merged.parent_session = project.parent_session.or(self.parent_session);

        // Special case: window_placement (project wins if explicitly set)
        merged.window_placement = project.window_placement.or(self.window_placement);

        // List values with "<global>" placeholder support
        merged.post_create = merge_vec_with_placeholder(self.post_create, project.post_create);
        merged.pre_merge = merge_vec_with_placeholder(self.pre_merge, project.pre_merge);
        merged.pre_remove = merge_vec_with_placeholder(self.pre_remove, project.pre_remove);

        // File config with placeholder support
        merged.files = FileConfig {
            copy: merge_vec_with_placeholder(self.files.copy, project.files.copy),
            symlink: merge_vec_with_placeholder(self.files.symlink, project.files.symlink),
        };

        merged.remote_files = FileConfig {
            copy: merge_vec_with_placeholder(self.remote_files.copy, project.remote_files.copy),
            symlink: merge_vec_with_placeholder(
                self.remote_files.symlink,
                project.remote_files.symlink,
            ),
        };

        // Status icons: per-field override
        merged.status_icons = StatusIcons {
            working: project.status_icons.working.or(self.status_icons.working),
            waiting: project.status_icons.waiting.or(self.status_icons.waiting),
            check: project.status_icons.check.or(self.status_icons.check),
            done: project.status_icons.done.or(self.status_icons.done),
            idle: project.status_icons.idle.or(self.status_icons.idle),
        };

        // Dashboard actions: per-field override
        merged.dashboard = DashboardConfig {
            input_exit_key: project
                .dashboard
                .input_exit_key
                .or(self.dashboard.input_exit_key),
            worktrees_tab: project
                .dashboard
                .worktrees_tab
                .or(self.dashboard.worktrees_tab),
            commit: project.dashboard.commit.or(self.dashboard.commit),
            merge: project.dashboard.merge.or(self.dashboard.merge),
            layout: project.dashboard.layout.or(self.dashboard.layout),
            preview_size: project
                .dashboard
                .preview_size
                .or(self.dashboard.preview_size),
            show_check_counts: project
                .dashboard
                .show_check_counts
                .or(self.dashboard.show_check_counts),
            agent_columns: project
                .dashboard
                .agent_columns
                .or(self.dashboard.agent_columns),
            worktree_columns: project
                .dashboard
                .worktree_columns
                .or(self.dashboard.worktree_columns),
            sort_mode: project.dashboard.sort_mode.or(self.dashboard.sort_mode),
            usage_command: project
                .dashboard
                .usage_command
                .or(project.dashboard.status_command)
                .or(self.dashboard.usage_command)
                .or(self.dashboard.status_command),
            resurrect_interval: project
                .dashboard
                .resurrect_interval
                .or(self.dashboard.resurrect_interval),
            usage_interval: project
                .dashboard
                .usage_interval
                .or(project.dashboard.status_interval)
                .or(self.dashboard.usage_interval)
                .or(self.dashboard.status_interval),
            usage_timeout: project
                .dashboard
                .usage_timeout
                .or(project.dashboard.status_timeout)
                .or(self.dashboard.usage_timeout)
                .or(self.dashboard.status_timeout),
            usage_block_at_pct: project
                .dashboard
                .usage_block_at_pct
                .or(self.dashboard.usage_block_at_pct),
            status_command: None,
            status_interval: None,
            status_timeout: None,
        };

        merged.approval = ApprovalConfig {
            patterns: project.approval.patterns.or(self.approval.patterns),
            approve_text: project.approval.approve_text.or(self.approval.approve_text),
            merge_text: project.approval.merge_text.or(self.approval.merge_text),
        };

        merged.limits = LimitsConfig {
            enabled: project.limits.enabled.or(self.limits.enabled),
            patterns: project.limits.patterns.or(self.limits.patterns),
        };

        merged.turn_end = TurnEndConfig {
            scan_lines: project.turn_end.scan_lines.or(self.turn_end.scan_lines),
            max_reason_chars: project
                .turn_end
                .max_reason_chars
                .or(self.turn_end.max_reason_chars),
            message_markers: project
                .turn_end
                .message_markers
                .or(self.turn_end.message_markers),
        };

        merged.costs = CostsConfig {
            command: project.costs.command.or(self.costs.command),
            interval: project.costs.interval.or(self.costs.interval),
            timeout: project.costs.timeout.or(self.costs.timeout),
            output_limit_bytes: project
                .costs
                .output_limit_bytes
                .or(self.costs.output_limit_bytes),
            stderr_limit_bytes: project
                .costs
                .stderr_limit_bytes
                .or(self.costs.stderr_limit_bytes),
            poll_interval_ms: project
                .costs
                .poll_interval_ms
                .or(self.costs.poll_interval_ms),
        };

        // Sidebar config: per-field override
        merged.sidebar = SidebarConfig {
            views: self.sidebar.views.clone(),
            position: project.sidebar.position.or(self.sidebar.position),
            width: project.sidebar.width.or(self.sidebar.width),
            height: project.sidebar.height.or(self.sidebar.height),
            layout: project.sidebar.layout.or(self.sidebar.layout),
            enter_action: project.sidebar.enter_action.or(self.sidebar.enter_action),
            horizontal: HorizontalSidebarConfig {
                item_width: project
                    .sidebar
                    .horizontal
                    .item_width
                    .or(self.sidebar.horizontal.item_width),
            },
            templates: merge_sidebar_templates(
                self.sidebar.templates.as_ref(),
                project.sidebar.templates.as_ref(),
            ),
            git_status: self.sidebar.git_status,
            agent_icons: match (
                self.sidebar.agent_icons.clone(),
                project.sidebar.agent_icons.clone(),
            ) {
                (Some(mut global), Some(proj)) => {
                    global.extend(proj);
                    Some(global)
                }
                (g, p) => p.or(g),
            },
            sort: project.sidebar.sort.or(self.sidebar.sort),
            group_by: project.sidebar.group_by.or(self.sidebar.group_by),
            dim_stale: project.sidebar.dim_stale.or(self.sidebar.dim_stale),
            collapse_stale: project
                .sidebar
                .collapse_stale
                .or(self.sidebar.collapse_stale),
        };

        // Sandbox config: per-field override with nested struct merging
        merged.sandbox = SandboxConfig {
            enabled: project.sandbox.enabled.or(self.sandbox.enabled),
            backend: project
                .sandbox
                .backend
                .clone()
                .or(self.sandbox.backend.clone()),
            target: project
                .sandbox
                .target
                .clone()
                .or(self.sandbox.target.clone()),
            image: project.sandbox.image.clone().or(self.sandbox.image.clone()),
            // Security: env_passthrough is global-only. Project config cannot
            // set it -- this prevents a malicious repo from requesting
            // passthrough of host env secrets via .workmux.yaml.
            env_passthrough: {
                if project.sandbox.env_passthrough.is_some() {
                    tracing::warn!(
                        "env_passthrough in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.env_passthrough.clone()
            },
            // Security: env is global-only. A sandboxed agent could modify
            // .workmux.yaml to inject env vars into its next session.
            env: {
                if project.sandbox.env.is_some() {
                    tracing::warn!(
                        "env in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.env
            },
            // Security: rpc_host is global-only. Project config cannot
            // set it -- this prevents a malicious repo from redirecting
            // RPC traffic to attacker infrastructure via .workmux.yaml.
            rpc_host: {
                if project.sandbox.rpc_host.is_some() {
                    tracing::warn!(
                        "rpc_host in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.rpc_host.clone()
            },
            toolchain: project
                .sandbox
                .toolchain
                .clone()
                .or(self.sandbox.toolchain.clone()),
            // Security: host_commands is global-only. Project config cannot
            // set it -- this prevents a malicious repo from granting itself
            // host-exec access via .workmux.yaml.
            host_commands: {
                if project.sandbox.host_commands.is_some() {
                    tracing::warn!(
                        "host_commands in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.host_commands.clone()
            },
            // Security: extra_mounts is global-only. Project config cannot
            // set it -- this prevents a malicious repo from mounting over
            // host paths via .workmux.yaml.
            extra_mounts: {
                if project.sandbox.extra_mounts.is_some() {
                    tracing::warn!(
                        "extra_mounts in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.extra_mounts.clone()
            },
            // Security: agent_config_dir is global-only. Project config cannot
            // set it -- this prevents a malicious repo from redirecting agent
            // config mounts via .workmux.yaml.
            agent_config_dir: {
                if project.sandbox.agent_config_dir.is_some() {
                    tracing::warn!(
                        "agent_config_dir in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.agent_config_dir.clone()
            },
            lima: LimaConfig::merge(self.sandbox.lima, project.sandbox.lima),
            // Security: sandbox.container.devices, group_add, oci_runtime,
            // cap_add and security_opt are global-only. devices/group_add
            // expose host hardware and can expand filesystem access via
            // supplementary groups; oci_runtime changes the isolation boundary
            // (e.g. a VM runtime vs runc); cap_add/security_opt control the
            // container's capability/seccomp/apparmor confinement, and permissive
            // values relax it. A malicious repo must not be able to set them via
            // .workmux.yaml.
            container: {
                if project.sandbox.container.devices.is_some() {
                    tracing::warn!(
                        "sandbox.container.devices in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                if project.sandbox.container.group_add.is_some() {
                    tracing::warn!(
                        "sandbox.container.group_add in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                if project.sandbox.container.oci_runtime.is_some() {
                    tracing::warn!(
                        "sandbox.container.oci_runtime in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                if project.sandbox.container.cap_add.is_some() {
                    tracing::warn!(
                        "sandbox.container.cap_add in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                if project.sandbox.container.security_opt.is_some() {
                    tracing::warn!(
                        "sandbox.container.security_opt in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                ContainerConfig::merge(self.sandbox.container, project.sandbox.container)
            },
            // Security: network is global-only. Project config cannot
            // set it -- this prevents a malicious repo from weakening
            // network restrictions via .workmux.yaml.
            network: {
                if project.sandbox.network.policy.is_some()
                    || project.sandbox.network.allowed_domains.is_some()
                    || project.sandbox.network.max_connections.is_some()
                {
                    tracing::warn!(
                        "network in project config (.workmux.yaml) is ignored -- \
                        move it to your global config (~/.config/workmux/config.yaml)"
                    );
                }
                self.sandbox.network.clone()
            },
            // Security: global-only, same as host_commands.
            dangerously_allow_unsandboxed_host_exec: self
                .sandbox
                .dangerously_allow_unsandboxed_host_exec,
        };

        // Security: agents is global-only. Project config cannot define agents
        // -- this prevents a malicious repo from executing arbitrary commands
        // via .workmux.yaml.
        merged.agents = if !project.agents.is_empty() {
            tracing::warn!(
                "agents in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
            self.agents
        } else {
            self.agents
        };

        // Security: remotes is global-only. Project config cannot define
        // hosts -- this prevents a malicious repo from pointing workmux at
        // an attacker-controlled SSH destination via .workmux.yaml.
        if !project.remotes.is_empty() {
            tracing::warn!(
                "remotes in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.remotes = self.remotes;

        if !project.github_accounts.is_empty() {
            tracing::warn!(
                "github_accounts in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.github_accounts = self.github_accounts;

        if !project.orchestrator.is_empty() {
            tracing::warn!(
                "orchestrator in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.orchestrator = self.orchestrator;

        // Notifications are global-only: they describe the user's desktop,
        // not a project.
        if project.notifications != NotificationsConfig::default() {
            tracing::warn!(
                "notifications in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.notifications = self.notifications;

        if project.repos != ReposConfig::default() {
            tracing::warn!(
                "repos in project config (.workmux.yaml) is ignored -- \
                move it to your global config (~/.config/workmux/config.yaml)"
            );
        }
        merged.repos = self.repos;
        merged.web = project.web.or(self.web);
        merged.foreman.cycle_interval_secs = project
            .foreman
            .cycle_interval_secs
            .or(self.foreman.cycle_interval_secs);
        merged.foreman.boundary_poll_secs = project
            .foreman
            .boundary_poll_secs
            .or(self.foreman.boundary_poll_secs);
        merged.foreman.handover_timeout_secs = project
            .foreman
            .handover_timeout_secs
            .or(self.foreman.handover_timeout_secs);
        merged.foreman.idle_after_secs = project
            .foreman
            .idle_after_secs
            .or(self.foreman.idle_after_secs);
        merged.foreman.digest_at = project.foreman.digest_at.or(self.foreman.digest_at);
        merged.foreman.max_orchestrators = match project.foreman.max_orchestrators {
            Some(cap) => Some(
                cap.min(
                    self.foreman
                        .max_orchestrators
                        .unwrap_or(DEFAULT_FOREMAN_MAX_ORCHESTRATORS),
                ),
            ),
            None => self.foreman.max_orchestrators,
        };
        // Global only: a repository must not choose what the unattended loop runs, or when.
        merged.foreman.window = self.foreman.window;
        merged.foreman.policy_command = self.foreman.policy_command;
        merged.foreman.watchdog_interval_secs = self.foreman.watchdog_interval_secs;
        merged.foreman.policy_timeout_secs = project
            .foreman
            .policy_timeout_secs
            .or(self.foreman.policy_timeout_secs);
        merged.foreman.breaker = self.foreman.breaker.tightened_by(&project.foreman.breaker);
        merged.foreman.thrash = self.foreman.thrash.tightened_by(&project.foreman.thrash);
        merged.failover = self.failover.clone();

        // Global codemaxxing ON wins; otherwise the project decides.
        merged.codemaxxing = merge_codemaxxing(self.codemaxxing, project.codemaxxing);

        merged
    }

    pub fn is_codemaxxing(&self) -> bool {
        self.codemaxxing
            .as_ref()
            .and_then(|c| c.enabled)
            .unwrap_or(false)
    }

    /// Build the default two-pane layout with an optional primary command.
    fn default_panes_with_primary(command: Option<&str>) -> Vec<PaneConfig> {
        vec![
            PaneConfig {
                command: command.map(str::to_string),
                focus: true,
                ..Default::default()
            },
            PaneConfig {
                command: Some("clear".to_string()),
                split: Some(SplitDirection::Horizontal),
                ..Default::default()
            },
        ]
    }

    /// Get default panes.
    fn default_panes() -> Vec<PaneConfig> {
        Self::default_panes_with_primary(None)
    }

    /// Get default panes for a Claude project.
    fn agent_default_panes() -> Vec<PaneConfig> {
        Self::default_panes_with_primary(Some("<agent>"))
    }

    /// Resolve the stale-agent timeout, defaulting to one hour.
    pub fn stale_after_secs(&self) -> u64 {
        self.stale_after_secs.unwrap_or(DEFAULT_STALE_AFTER_SECS)
    }

    /// Get the window prefix to use.
    /// Priority: explicit window_prefix config > nerdfont icon > "wm-"
    pub fn window_prefix(&self) -> &str {
        if let Some(ref prefix) = self.window_prefix {
            prefix
        } else if nerdfont::is_enabled() {
            "\u{f418} " // nf-oct-git_branch
        } else {
            "wm-"
        }
    }

    /// Get the mode (window or session).
    /// Returns the configured value or defaults to Window.
    pub fn mode(&self) -> MuxMode {
        self.mode.unwrap_or(MuxMode::Window)
    }

    /// Session to return to when a workmux-managed session closes.
    /// Blank values are treated as unset.
    pub fn default_session(&self) -> Option<&str> {
        self.default_session
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
    }

    pub fn parent_session(&self) -> anyhow::Result<Option<String>> {
        self.parent_session
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| {
                crate::naming::validate_parent_session(name)
                    .context("Invalid 'parent_session' in config")
            })
            .transpose()
    }

    /// Get the window placement strategy.
    pub fn window_placement(&self) -> WindowPlacement {
        self.window_placement.unwrap_or_default()
    }

    /// Create an example .workmux.yaml configuration file
    pub fn init() -> anyhow::Result<()> {
        use std::path::PathBuf;

        let config_path = PathBuf::from(".workmux.yaml");

        if config_path.exists() {
            return Err(anyhow::anyhow!(
                ".workmux.yaml already exists. Remove it first if you want to regenerate it."
            ));
        }

        fs::write(&config_path, EXAMPLE_PROJECT_CONFIG)?;

        println!("✓ Created .workmux.yaml");
        println!("\nThis file provides project-specific overrides.");
        println!(
            "For global settings, edit {}",
            global_config_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "~/.config/workmux/config.yaml".to_string())
        );

        Ok(())
    }
}

/// Example project configuration with all options documented.
/// Used by `workmux init` and `workmux config show`.
pub const EXAMPLE_PROJECT_CONFIG: &str = r#"# workmux project configuration
# For global settings, edit ~/.config/workmux/config.yaml
# All options below are commented out - uncomment to override defaults.

#-------------------------------------------------------------------------------
# Appearance
#-------------------------------------------------------------------------------

# Color scheme for the dashboard. Press T (shift+t) in the dashboard to cycle.
# Options: default, emberforge, glacier-signal, obsidian-pop, slate-garden,
#          phosphor-arcade, lasergrid, mossfire, night-sorbet, graphite-code,
#          festival-circuit, teal-drift
# theme: default
#
# Or with explicit dark/light mode (otherwise auto-detected from terminal):
# theme:
#   scheme: emberforge
#   mode: dark

#-------------------------------------------------------------------------------
# Git
#-------------------------------------------------------------------------------

# The primary branch to merge into.
# Default: Auto-detected from remote HEAD, falls back to main/master.
# main_branch: main

# Default base branch/commit to branch from when creating new worktrees.
# Use "auto" to branch from main_branch or the locally detected main/master branch.
# The --base CLI flag always overrides this.
# Default: The currently checked out branch.
# base_branch: auto

# Default merge strategy for `workmux merge`.
# Options: merge (default), rebase, squash
# CLI flags (--rebase, --squash) always override this.
# merge_strategy: rebase

# Keep the worktree, window, and branch after `workmux merge` by default.
# Keep and cleanup CLI flags always override this.
# merge_keep: true

# Confirm before deleting a branch with commits not merged into its base.
# Set to false to remove unmerged branches while still protecting uncommitted changes.
# Default: true.
# confirm_unmerged_removal: false

#-------------------------------------------------------------------------------
# Naming & Paths
#-------------------------------------------------------------------------------

# Directory where worktrees are created.
# Can be relative to repo root or absolute. Supports `~` for home directory
# and `{project}` for the project name, e.g. `~/.workmux/{project}`.
# Regular checkouts use the main directory name. Bare repositories use the
# parent name for dot-prefixed directories, otherwise strip one trailing `.git`.
# Relative paths use Git's main worktree anchor: the bare directory itself,
# except a bare `.git` directory uses its parent. Naming does not change this base.
# Default: Sibling directory '<project>__worktrees'.
# worktree_dir: .worktrees

# Strategy for deriving names from branch names.
# Options: full (default), basename (part after last '/').
# worktree_naming: basename

# Prefix added to worktree directories and tmux window names.
# worktree_prefix: ""

# Prefix for tmux window and session names. Supports the same `{project}` name
# as worktree_dir, e.g. `{project} ` to scope session names by repo.
# Default: "wm-"
# window_prefix: "wm-"

#-------------------------------------------------------------------------------
# Tmux
#-------------------------------------------------------------------------------

# Mode for tmux operations: window (default) or session.
# - window: Create windows within the current tmux session
# - session: Create tmux sessions for each worktree
# mode: session

# Session mode only. Session to return to when a workmux session is closed or
# removed, instead of whichever session the client was in previously.
# Not prefixed with window_prefix. Default: the client's previous session.
# default_session: main

# Window mode only. Tmux session that new worktree windows go into, created if
# missing. `--parent-session` overrides it; session mode ignores it.
# parent_session: agents

# Placement for new tmux windows in window mode.
# Options: after_current (default), rightmost
# window_placement: rightmost

# Custom tmux pane layout (mutually exclusive with 'windows').
# Default: Two-pane layout with shell and clear command.
# panes:
#   - command: pnpm install
#     name: deps
#     focus: true
#   - split: horizontal
#   - command: clear
#     split: vertical
#     size: 5
#   - command: just test --watch
#     split: stacked  # Zellij only

# Multiple windows per session (session mode only, mutually exclusive with 'panes').
# Each window can have its own pane layout. Unnamed windows get tmux's
# automatic naming based on the running command.
# windows:
#   - name: editor
#     panes:
#       - command: <agent>
#         focus: true
#       - split: horizontal
#         size: 20
#   - name: tests
#     panes:
#       - command: just test --watch
#   - panes:
#       - command: tail -f app.log

# Auto-apply agent status icons to tmux window format.
# Default: true
# status_format: true

# Which agents workmux tracks. "all" (default) tracks every agent session;
# "workmux-only" tracks only agents in windows workmux created (tmux only).
# track_agents: all

# Custom icons for agent status display.
# status_icons:
#   working: "🤖"
#   waiting: "💬"
#   done: "✅"
#   check: "⚠"
#   idle: "💤"      # an orchestrator whose turn ended

# Fleet orchestrator (global only). An open dashboard prunes an orchestrator that
# stays idle this long (seconds or 90m, 5h, 1d); "off" or 0 disables it.
# orchestrator:
#   prune_after: 1h

# Desktop notifications when an agent needs input or finishes (global only).
# The agent must stay in the state for delay_seconds first. Default delay: 1
# notifications:
#   desktop: [waiting, done]
#   delay_seconds: 1
#   ntfy:
#     url: https://ntfy.sh/your-private-topic

#-------------------------------------------------------------------------------
# Agent & AI
#-------------------------------------------------------------------------------

# Agent command for '<agent>' placeholder in pane commands.
# Default: "claude"
# agent: claude

# LLM-based branch name generation (`workmux add -A`).
# auto_name:
#   model: "gpt-4o-mini"
#   system_prompt: "Generate a kebab-case git branch name."
#   background: true  # Always run in background when using --auto-name

#-------------------------------------------------------------------------------
# Hooks
#-------------------------------------------------------------------------------

# Executable and arguments used to run lifecycle hooks. The hook command is
# appended as the final argument. Configure machine-specific paths globally;
# project configuration may override the complete argv.
# Default: ["bash", "-c"]
# hook_shell: ["/opt/homebrew/bin/bash", "-c"]

# Commands to run in new worktree before tmux window opens.
# These block window creation - use for short tasks only.
# Use "<global>" to inherit from global config.
# Set to empty list to disable: `post_create: []`
# post_create:
#   - "<global>"
#   - mise use

# Commands to run before merging (e.g., linting, tests).
# Aborts the merge if any command fails.
# Use "<global>" to inherit from global config.
# Environment variables available:
#   - WM_BRANCH_NAME: The name of the branch being merged
#   - WM_TARGET_BRANCH: The name of the target branch (e.g., main)
#   - WM_WORKTREE_PATH: Absolute path to the worktree
#   - WM_PROJECT_ROOT: Absolute path of the main project directory
#   - WM_HANDLE: The worktree handle/window name
# pre_merge:
#   - "<global>"
#   - cargo test
#   - cargo clippy -- -D warnings

# Commands to run before worktree removal (during merge or remove).
# Useful for backing up gitignored files before cleanup.
# Default: Auto-detects Node.js projects and fast-deletes node_modules.
# Detection looks for a lockfile at the project root or in a direct subdirectory.
# Defining any command here replaces that default; use "<cleanup-node-modules>"
# to keep the fast cleanup alongside your own commands.
# Use "<global>" to inherit from global config.
# Set to empty list to disable: `pre_remove: []`
# Environment variables available:
#   - WM_HANDLE: The worktree handle (directory name)
#   - WM_WORKTREE_PATH: Absolute path of the worktree being deleted
#   - WM_PROJECT_ROOT: Absolute path of the main project directory
# pre_remove:
#   - "<global>"
#   - mkdir -p "$WM_PROJECT_ROOT/artifacts/$WM_HANDLE"
#   - cp -r test-results/ "$WM_PROJECT_ROOT/artifacts/$WM_HANDLE/"
#   - "<cleanup-node-modules>"

#-------------------------------------------------------------------------------
# Files
#-------------------------------------------------------------------------------

# File operations when creating a local worktree.
# files:
#   # Files to copy (useful for .env files that need to be unique).
#   copy:
#     - .env.local
#
#   # Files/directories to symlink (saves disk space, shares caches).
#   # Default: None.
#   # Use "<global>" to inherit from global config.
#   symlink:
#     - "<global>"
#     - node_modules

# Supplemental uploads for remote workspaces. No files are sent by default.
# Uses the same glob and "<global>" conventions as files, independently.
# remote_files:
#   copy:
#     - CLAUDE.local.md
#   # Sources are seeded once and shared remotely, not synchronized.
#   symlink:
#     - shared-data

#-------------------------------------------------------------------------------
# Dashboard
#-------------------------------------------------------------------------------

# Inactivity period before agents count as stale in the dashboard and sidebar.
# Defaults to one hour. Accepts integer seconds or a duration such as 90m or 5h.
# stale_after: 5h

# Actions for dashboard keybindings (c = commit, m = merge).
# Values are sent to the agent's pane. Use ! prefix for shell commands.
# Preview size (10-90): larger = more preview, less table. Use +/- keys to adjust.
# Columns of the agents table, in display order. Omit a column to hide it:
# number, project, worktree, git, pr, status, time, title.
# Worktree columns: number, project, worktree, git, pr, mux, age, agent.
# Default sort mode for the agent list: priority (default), project, recency, natural.
# Used only when no sort preference has been persisted in the dashboard.
# dashboard:
#   commit: "Commit staged changes with a descriptive message"
#   merge: "!workmux merge"
#   layout: stacked # or side_by_side (preview left, table right)
#   preview_size: 60
#   agent_columns: [number, project, worktree, git, pr, status, time, title]
#   worktree_columns: [number, project, worktree, git, pr, mux, age, agent]
#   sort_mode: priority
#   input_exit_key: Esc # Esc or Ctrl+<letter> (a-z)
#   worktrees_tab: true # false hides the Worktrees tab
#   resurrect_interval: 5 # seconds between checks for recoverable agents (minimum 1)
#   usage_command: my-quota-report # text shown in the Usage tab; unset draws toktop's quotas if installed, "" hides the tab
#   usage_interval: 60 # seconds between runs (minimum 5)
#   usage_timeout: 10 # seconds before a run is killed (default 60 for the built-in toktop view)
#   usage_block_at_pct: 80 # used % at which the built-in view marks a pool as blocked


#-------------------------------------------------------------------------------
# Approval detection
#-------------------------------------------------------------------------------

# A turn that ends on a question shows as waiting instead of done, and the
# dashboard `a` key can approve it. Lines matching these regexes count too.
# approval:
#   patterns:
#     - '^⏸ Approval needed:'
#   approve_text: "approved, go ahead"
#   merge_text: "merge the PR and delete the branch"

#   enabled: true
#   patterns:
#     - '(?i)usage limit reached for'
#     - '(?i)rate limit reached for requests?'

#-------------------------------------------------------------------------------
# Failover on a usage limit
#-------------------------------------------------------------------------------

# A pane whose turn ends on a usage-limit match moves to another harness: workmux
# asks route_command (JSON on stdin and stdout) for harness, model and effort,
# starts the replacement from the old branch with its changes and a handoff prompt,
# and leaves the old worker alone, marked handed-off. Global config only.
# failover:
#   enabled: true            # default: codemaxxing agents only
#   route_command: fleet-route failover
#   route_timeout: 60s
#   max_failovers: 2         # per item; then one ntfy push and a human takes over
#   transcript_messages: 12  # bounded transcript summary in the handoff prompt
#   transcript_chars: 4000
#   pane_tail_lines: 40      # last report from the pane when there is no transcript
#   reason_chars: 500        # usage-limit message passed to the route command
#   route_poll_ms: 200       # how often the route command is checked for completion

# Shared settings for approval and usage-limit message matching.
# turn_end:
#   scan_lines: 12
#   max_reason_chars: 200
#   message_markers: ["⏺", "●", "✦"]

#-------------------------------------------------------------------------------
# Sidebar
#-------------------------------------------------------------------------------

# sidebar:
#   # Position: left (default) or top.
#   position: left
#
#   # Left sidebar width: absolute columns or percentage of terminal width.
#   # Default: "10%" (clamped to 25-50 columns).
#   # Explicit values are not clamped (minimum 10 columns).
#   width: 40       # absolute columns
#   # width: "15%"  # percentage of terminal width
#
#   # Top bar height in rows.
#   height: 3
#
#   # Layout mode for the left sidebar: "compact" or "tiles" (cards).
#   # Default: "tiles". Can be toggled at runtime with 'v' key.
#   layout: tiles
#
#   # Enter action: "focus" (default) focuses the agent pane; "select" shows
#   # its window while keeping focus in the sidebar. Press 'o' to focus the pane.
#   enter_action: focus
#
#   # Row ordering: "recency" (default), "priority" or "window".
#   sort: recency
#
#   # Group agents into labeled sections: "project" or "session". Unset keeps
#   # one flat list; the 't' key switches at runtime. Headers are rendered only
#   # in left sidebars.
#   group_by: project
#
#   # Dim agents classified as stale using `stale_after`. Default: true.
#   dim_stale: true
#
#   # While grouped, fold each group's stale agents behind a toggle and move
#   # groups holding nothing but stale agents below the rest. Default: true.
#   collapse_stale: true
#
#   horizontal:
#     item_width: 24  # horizontal chip width in columns, clamped 12-80
#
#   templates:
#     horizontal:
#       - "{status_icon} {primary} {pane_suffix} {fill} {elapsed}"
#       - "{secondary} {fill} {git_stats}"
#       - "{pane_title}"
#     # Used while grouping is on. Anything left out falls back to the template
#     # above it, then to the built-in grouped default.
#     grouped:
#       # Group header row; accepts {group}, {group_count}, {fill} and #[...].
#       header: "{group} {fill} {group_count}"
#       tiles:
#         - "{primary} {pane_suffix} {fill} {pr_number} {pr_checks} {elapsed}"
#         - "{pane_title} {fill} {git_stats}"

#-------------------------------------------------------------------------------
# Sandbox
#-------------------------------------------------------------------------------

# sandbox:
#   enabled: false
#   backend: lima
#   # host_commands: ["just", "cargo", "npm"]
#   # container:
#   #   runtime: docker          # docker | podman | apple-container
#   #   # memory: 16G            # VM memory limit (apple-container default: 16G)
#   #   # cpus: 4                # VM CPU count (only passed when set)
#   #   # OCI runtime to run under (docker/local Podman --runtime). Unset omits
#   #   # the flag and uses the engine's configured default.
#   #   # Set to e.g. "kata" for VM-based isolation (runtime must be installed
#   #   # and registered). GLOBAL-ONLY: ignored in a project .workmux.yaml.
#   #   # oci_runtime: kata
#   #   # Extra capabilities / security options (docker/podman --cap-add /
#   #   # --security-opt). Empty by default and GLOBAL-ONLY. Permissive values
#   #   # weaken host-kernel container isolation unless paired with a VM runtime.
#   #   # Main use: docker-in-docker under oci_runtime: kata.
#   #   # cap_add: [ALL]
#   #   # security_opt: [seccomp=unconfined, apparmor=unconfined, systempaths=unconfined]
#   #   # Mask files out of the worktree bind mounts (paths relative to the
#   #   # worktree root). Each listed file is shadowed by /dev/null so the
#   #   # sandboxed agent cannot read it. Missing files are skipped.
#   #   # GLOBAL-ONLY: ignored when set in a project .workmux.yaml.
#   #   # excluded_files:
#   #   #   - .env
#   #   #   - .env.local
#   # lima:
#   #   isolation: project
#   #   cpus: 4
#   #   memory: 4GiB
#   #   # Custom provision script (runs once on VM creation, as user).
#   #   # Use sudo for system commands.
#   #   # provision: |
#   #   #   sudo apt-get install -y ripgrep fd-find jq
#   # Extra mount points (read-only by default).
#   # Supports simple paths or detailed specs with guest_path and writable.
#   # extra_mounts:
#   #   - ~/my-notes
#   #   - host_path: ~/data
#   #     guest_path: /mnt/data
#   #     writable: true
"#;

/// Resolves an executable name or path to its full absolute path.
///
/// For absolute paths, returns as-is. For relative paths, resolves against current directory.
/// For plain executable names (e.g., "claude"), searches first in tmux's global PATH
/// (since panes will run in tmux's environment), then falls back to the current shell's PATH.
/// Returns None if the executable cannot be found.
pub fn resolve_executable_path(executable: &str) -> Option<String> {
    let exec_path = Path::new(executable);

    if exec_path.is_absolute() {
        return Some(exec_path.to_string_lossy().into_owned());
    }

    if executable.contains(std::path::MAIN_SEPARATOR)
        || executable.contains('/')
        || executable.contains('\\')
    {
        if let Ok(current_dir) = env::current_dir() {
            return Some(current_dir.join(exec_path).to_string_lossy().into_owned());
        }
    } else {
        if let Some(tmux_path) = tmux_global_path() {
            let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            if let Ok(found) = which_in(executable, Some(tmux_path.as_str()), &cwd) {
                return Some(found.to_string_lossy().into_owned());
            }
        }

        if let Ok(found) = which(executable) {
            return Some(found.to_string_lossy().into_owned());
        }
    }

    None
}

pub fn tmux_global_path() -> Option<String> {
    let output = cmd::Cmd::new("tmux")
        .args(&["show-environment", "-g", "PATH"])
        .run_and_capture_stdout()
        .ok()?;
    output.strip_prefix("PATH=").map(|s| s.to_string())
}

/// Checks if a command string corresponds to the given agent command.
///
/// Returns true if:
/// 1. The command is the literal placeholder "<agent>"
/// 2. The command's executable stem matches the agent's executable stem
///    (e.g., "claude" matches "/usr/bin/claude")
///
/// Looks past `env` wrappers and `VAR=value` assignments to find the
/// real executable in both the command and agent strings.
pub fn is_agent_command(command_line: &str, agent_command: &str) -> bool {
    use crate::multiplexer::agent::find_executable_token;

    let trimmed = command_line.trim();
    if trimmed.is_empty() {
        return false;
    }

    // Allow <agent> token regardless of what follows (e.g., "<agent> --verbose")
    let cmd_token = find_executable_token(trimmed);
    if cmd_token == "<agent>" {
        return true;
    }

    let agent_token = find_executable_token(agent_command);
    if agent_token.is_empty() {
        return false;
    }

    let resolved_cmd = resolve_executable_path(&cmd_token).unwrap_or_else(|| cmd_token.to_string());
    let resolved_agent =
        resolve_executable_path(&agent_token).unwrap_or_else(|| agent_token.to_string());

    let cmd_stem = Path::new(&resolved_cmd).file_stem();
    let agent_stem = Path::new(&resolved_agent).file_stem();

    cmd_stem.is_some() && cmd_stem == agent_stem
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{
        AgentColumn, AgentEnvValue, AgentIconConfig, AgentIconDetails, AllowedDomainDetails,
        AllowedDomainEntry, CLEANUP_NODE_MODULES_PLACEHOLDER, Config, ContainerConfig,
        ContainerDevice, DEFAULT_AGENT_COLUMNS, DEFAULT_WORKTREE_COLUMNS, DashboardLayout,
        ExtraMount, FileConfig, LayoutConfig, LimaConfig, NODE_MODULES_CLEANUP_SCRIPT,
        NetworkConfig, NetworkPolicy, PaneConfig, SandboxConfig, SandboxRuntime, SandboxTarget,
        SidebarEnterAction, SidebarHeight, SidebarPosition, SidebarWidth, SplitDirection,
        ToolchainMode, WindowPlacement, WorktreeColumn, is_agent_command, validate_domain,
        validate_group_add_entry, validate_layouts_config,
    };
    use super::{DashboardConfig, InputExitKey, RemoteConfig, RemoteIsolation};
    use crate::test_support;
    use tempfile::TempDir;

    #[test]
    fn default_session_is_none_by_default() {
        assert_eq!(Config::default().default_session(), None);
    }

    #[test]
    fn default_session_parses_from_config() {
        let config: Config =
            serde_yaml::from_str("default_session: main\n").expect("config parses");
        assert_eq!(config.default_session(), Some("main"));
    }

    #[test]
    fn default_session_treats_blank_value_as_unset() {
        let config: Config =
            serde_yaml::from_str("default_session: \"   \"\n").expect("config parses");
        assert_eq!(config.default_session(), None);
    }

    #[test]
    fn default_session_trims_surrounding_whitespace() {
        let config: Config =
            serde_yaml::from_str("default_session: \" my main \"\n").expect("config parses");
        assert_eq!(config.default_session(), Some("my main"));
    }

    #[test]
    fn default_session_project_value_overrides_global() {
        let global: Config =
            serde_yaml::from_str("default_session: global-main\n").expect("global config parses");
        let project: Config =
            serde_yaml::from_str("default_session: project-main\n").expect("project config parses");
        assert_eq!(
            global.merge(project).default_session(),
            Some("project-main")
        );
    }

    #[test]
    fn default_session_inherits_global_value() {
        let global: Config =
            serde_yaml::from_str("default_session: global-main\n").expect("global config parses");
        assert_eq!(
            global.merge(Config::default()).default_session(),
            Some("global-main")
        );
    }

    #[test]
    fn parent_session_parses_and_treats_blank_as_unset() {
        for (yaml, expected) in [
            ("parent_session: agents", Some("agents")),
            ("parent_session: '  agents  '", Some("agents")),
            ("parent_session: '  '", None),
            ("{}", None),
        ] {
            let config: Config = serde_yaml::from_str(yaml).unwrap();
            assert_eq!(
                config.parent_session().unwrap().as_deref(),
                expected,
                "{yaml}"
            );
        }
    }

    #[test]
    fn parent_session_rejects_tmux_target_syntax() {
        let config: Config = serde_yaml::from_str("parent_session: 'a:b'").unwrap();
        let error = config.parent_session().unwrap_err();
        assert!(format!("{error:#}").contains("parent_session"), "{error:#}");
    }

    #[test]
    fn parent_session_project_overrides_global() {
        let global: Config = serde_yaml::from_str("parent_session: global").unwrap();
        let project: Config = serde_yaml::from_str("parent_session: project").unwrap();
        let merged = global.clone().merge(project);
        assert_eq!(merged.parent_session().unwrap().as_deref(), Some("project"));
        let merged = global.merge(Config::default());
        assert_eq!(merged.parent_session().unwrap().as_deref(), Some("global"));
    }

    #[test]
    fn dashboard_input_exit_key_defaults_to_escape() {
        assert_eq!(
            Config::default().dashboard.input_exit_key(),
            InputExitKey::Escape
        );
    }

    #[test]
    fn dashboard_input_exit_key_parses_and_round_trips() {
        for (value, expected) in [
            ("Esc", InputExitKey::Escape),
            ("esc", InputExitKey::Escape),
            ("Ctrl+q", InputExitKey::Ctrl('q')),
            ("CTRL+Z", InputExitKey::Ctrl('z')),
        ] {
            let config: Config =
                serde_yaml::from_str(&format!("dashboard:\n  input_exit_key: {value}\n")).unwrap();
            assert_eq!(config.dashboard.input_exit_key(), expected);
            let serialized = serde_yaml::to_string(&config.dashboard).unwrap();
            let round_trip: DashboardConfig = serde_yaml::from_str(&serialized).unwrap();
            assert_eq!(round_trip.input_exit_key(), expected);
        }
    }

    #[test]
    fn dashboard_input_exit_key_rejects_invalid_values() {
        for value in ["", "q", "Ctrl+", "Ctrl+qq", "Ctrl+1", "Alt+q", "Ctrl+é"] {
            let error = serde_yaml::from_str::<Config>(&format!(
                "dashboard:\n  input_exit_key: '{value}'\n"
            ))
            .unwrap_err();
            assert!(error.to_string().contains("input_exit_key must be"));
        }
    }

    #[test]
    fn dashboard_input_exit_key_inherits_and_overrides_global() {
        let global: Config =
            serde_yaml::from_str("dashboard:\n  input_exit_key: Ctrl+q\n").unwrap();
        assert_eq!(
            global
                .clone()
                .merge(Config::default())
                .dashboard
                .input_exit_key(),
            InputExitKey::Ctrl('q')
        );
        let project: Config = serde_yaml::from_str("dashboard:\n  input_exit_key: Esc\n").unwrap();
        assert_eq!(
            global.merge(project).dashboard.input_exit_key(),
            InputExitKey::Escape
        );
    }

    #[test]
    fn dashboard_worktrees_tab_defaults_parses_and_merges() {
        assert!(Config::default().dashboard.worktrees_tab());
        let global: Config = serde_yaml::from_str("dashboard:\n  worktrees_tab: false\n").unwrap();
        assert!(!global.dashboard.worktrees_tab());
        assert!(
            !global
                .clone()
                .merge(Config::default())
                .dashboard
                .worktrees_tab()
        );
        let project: Config = serde_yaml::from_str("dashboard:\n  worktrees_tab: true\n").unwrap();
        assert!(global.merge(project).dashboard.worktrees_tab());
    }

    #[test]
    fn dashboard_usage_block_at_pct_defaults_clamps_and_merges() {
        assert_eq!(Config::default().dashboard.usage_block_at_pct(), 80);

        let global: Config =
            serde_yaml::from_str("dashboard:\n  usage_block_at_pct: 90\n").unwrap();
        let project: Config =
            serde_yaml::from_str("dashboard:\n  usage_block_at_pct: 200\n").unwrap();
        let kept = global.clone().merge(Config::default()).dashboard;
        assert_eq!(kept.usage_block_at_pct(), 90);
        assert_eq!(global.merge(project).dashboard.usage_block_at_pct(), 100);
    }

    #[test]
    fn dashboard_usage_command_defaults_and_parses() {
        let config = Config::default();
        assert_eq!(config.dashboard.usage_command(), None);
        assert_eq!(config.dashboard.usage_interval(), 60);
        assert_eq!(config.dashboard.usage_timeout(), 10);

        let config: Config = serde_yaml::from_str(
            "dashboard:\n  usage_command: toktop quota\n  usage_interval: 2\n  usage_timeout: 0\n",
        )
        .unwrap();
        assert_eq!(config.dashboard.usage_command(), Some("toktop quota"));
        assert_eq!(config.dashboard.usage_interval(), 5);
        assert_eq!(config.dashboard.usage_timeout(), 1);

        assert!(!config.dashboard.usage_disabled());
        let blank: Config = serde_yaml::from_str("dashboard:\n  usage_command: '  '\n").unwrap();
        assert!(blank.dashboard.usage_disabled());
        assert_eq!(blank.dashboard.usage_command(), None);
    }

    #[test]
    fn dashboard_usage_command_falls_back_to_deprecated_status_keys() {
        let legacy: Config = serde_yaml::from_str(
            "dashboard:\n  status_command: toktop status\n  status_interval: 15\n  status_timeout: 4\n",
        )
        .unwrap();
        assert_eq!(legacy.dashboard.usage_command(), Some("toktop status"));
        assert_eq!(legacy.dashboard.usage_interval(), 15);
        assert_eq!(legacy.dashboard.usage_timeout(), 4);

        let both: Config = serde_yaml::from_str(
            "dashboard:\n  usage_command: toktop quota\n  status_command: toktop status\n  usage_interval: 30\n  status_interval: 15\n  usage_timeout: 8\n  status_timeout: 4\n",
        )
        .unwrap();
        assert_eq!(both.dashboard.usage_command(), Some("toktop quota"));
        assert_eq!(both.dashboard.usage_interval(), 30);
        assert_eq!(both.dashboard.usage_timeout(), 8);
    }

    #[test]
    fn approval_defaults_parse_and_merge() {
        let config = Config::default();
        assert!(config.approval.patterns().is_empty());
        assert_eq!(config.approval.approve_text(), "approved, go ahead");
        assert_eq!(
            config.approval.merge_text(),
            "merge the PR and delete the branch"
        );

        let global: Config = serde_yaml::from_str(
            "approval:\n  patterns: ['^⏸ Approval needed:']\n  approve_text: 'yes'\n",
        )
        .unwrap();
        assert_eq!(global.approval.patterns(), ["^⏸ Approval needed:"]);
        assert_eq!(global.approval.approve_text(), "yes");

        let project: Config = serde_yaml::from_str("approval:\n  approve_text: '  '\n").unwrap();
        assert_eq!(project.approval.approve_text(), "approved, go ahead");

        let merged = global.merge(project);
        assert_eq!(merged.approval.patterns(), ["^⏸ Approval needed:"]);
    }

    #[test]
    fn limits_default_to_builtins_and_project_settings_override_global() {
        let defaults = Config::default();
        assert!(defaults.limits.enabled());
        assert!(
            defaults
                .limits
                .patterns()
                .iter()
                .any(|pattern| pattern.contains("usage limit reached"))
        );

        let global: Config =
            serde_yaml::from_str("limits:\n  enabled: false\n  patterns: ['global']\n").unwrap();
        let inherited = global.clone().merge(Config::default());
        assert!(!inherited.limits.enabled());
        assert_eq!(inherited.limits.patterns(), ["global"]);

        let project: Config =
            serde_yaml::from_str("limits:\n  enabled: true\n  patterns: ['project']\n").unwrap();
        let merged = global.merge(project);
        assert!(merged.limits.enabled());
        assert_eq!(merged.limits.patterns(), ["project"]);
    }

    #[test]
    fn turn_end_matching_settings_have_defaults_and_project_overrides() {
        let defaults = Config::default();
        assert_eq!(defaults.turn_end.scan_lines(), 12);
        assert_eq!(defaults.turn_end.max_reason_chars(), 200);
        assert_eq!(
            defaults.turn_end.message_markers(),
            ["⏺", "●", "✦"].map(str::to_string)
        );

        let global: Config = serde_yaml::from_str(
            "turn_end:\n  scan_lines: 20\n  max_reason_chars: 300\n  message_markers: ['!']\n",
        )
        .unwrap();
        let project: Config =
            serde_yaml::from_str("turn_end:\n  scan_lines: 4\n  message_markers: []\n").unwrap();
        let merged = global.merge(project);

        assert_eq!(merged.turn_end.scan_lines(), 4);
        assert_eq!(merged.turn_end.max_reason_chars(), 300);
        assert!(merged.turn_end.message_markers().is_empty());
    }

    #[test]
    fn dashboard_usage_command_project_overrides_global() {
        let global: Config = serde_yaml::from_str(
            "dashboard:\n  usage_command: a\n  usage_interval: 30\n  usage_timeout: 12\n",
        )
        .unwrap();
        let project: Config = serde_yaml::from_str("dashboard:\n  usage_command: b\n").unwrap();
        let merged = global.clone().merge(project).dashboard;
        assert_eq!(merged.usage_command(), Some("b"));
        assert_eq!(merged.usage_interval(), 30);
        assert_eq!(merged.usage_timeout(), 12);

        let global_legacy: Config =
            serde_yaml::from_str("dashboard:\n  status_command: old\n  status_interval: 25\n")
                .unwrap();
        let project_new: Config =
            serde_yaml::from_str("dashboard:\n  usage_command: new\n").unwrap();
        let merged_new = global_legacy.merge(project_new).dashboard;
        assert_eq!(merged_new.usage_command(), Some("new"));
        assert_eq!(merged_new.usage_interval(), 25);

        let project_legacy: Config =
            serde_yaml::from_str("dashboard:\n  status_command: override\n").unwrap();
        let merged_legacy = global.clone().merge(project_legacy).dashboard;
        assert_eq!(merged_legacy.usage_command(), Some("override"));

        let project_disable: Config =
            serde_yaml::from_str("dashboard:\n  usage_command: ' '\n").unwrap();
        assert_eq!(
            global.merge(project_disable).dashboard.usage_command(),
            None
        );
    }

    #[test]
    fn costs_config_defaults_parses_and_merges() {
        let default_cfg = Config::default();
        assert_eq!(default_cfg.costs.command(), None);
        assert_eq!(default_cfg.costs.interval(), 60);
        assert_eq!(default_cfg.costs.timeout(), 10);
        assert_eq!(default_cfg.costs.output_limit_bytes(), 4 * 1024 * 1024);
        assert_eq!(default_cfg.costs.stderr_limit_bytes(), 4 * 1024);
        assert_eq!(default_cfg.costs.poll_interval_ms(), 10);

        let global: Config = serde_yaml::from_str(
            "costs:\n  command: toktop cost --json\n  interval: 2\n  timeout: 0\n  output_limit_bytes: 512\n  stderr_limit_bytes: 1024\n  poll_interval_ms: 15\n",
        )
        .unwrap();
        assert_eq!(global.costs.command(), Some("toktop cost --json"));
        assert_eq!(global.costs.interval(), 5);
        assert_eq!(global.costs.timeout(), 1);
        assert_eq!(global.costs.output_limit_bytes(), 512);
        assert_eq!(global.costs.stderr_limit_bytes(), 1024);
        assert_eq!(global.costs.poll_interval_ms(), 15);

        let project: Config =
            serde_yaml::from_str("costs:\n  timeout: 20\n  output_limit_bytes: 2048\n").unwrap();
        let merged = global.clone().merge(project).costs;
        assert_eq!(merged.command(), Some("toktop cost --json"));
        assert_eq!(merged.interval(), 5);
        assert_eq!(merged.timeout(), 20);
        assert_eq!(merged.output_limit_bytes(), 2048);
        assert_eq!(merged.stderr_limit_bytes(), 1024);
        assert_eq!(merged.poll_interval_ms(), 15);

        let disable: Config = serde_yaml::from_str("costs:\n  command: '  '\n").unwrap();
        assert_eq!(global.merge(disable).costs.command(), None);
        let minimum: Config =
            serde_yaml::from_str("costs:\n  output_limit_bytes: 0\n  poll_interval_ms: 0\n")
                .unwrap();
        assert_eq!(minimum.costs.output_limit_bytes(), 1);
        assert_eq!(minimum.costs.poll_interval_ms(), 1);
    }

    #[test]
    fn dashboard_layout_defaults_to_stacked() {
        assert_eq!(
            Config::default().dashboard.layout.unwrap_or_default(),
            DashboardLayout::Stacked
        );
    }

    #[test]
    fn dashboard_layout_parses_and_merges() {
        let global: Config = serde_yaml::from_str("dashboard:\n  layout: side_by_side\n").unwrap();
        assert_eq!(
            global.clone().merge(Config::default()).dashboard.layout,
            Some(DashboardLayout::SideBySide)
        );
        let project: Config = serde_yaml::from_str("dashboard:\n  layout: stacked\n").unwrap();
        assert_eq!(
            global.merge(project).dashboard.layout,
            Some(DashboardLayout::Stacked)
        );
        let project: Config = serde_yaml::from_str("dashboard:\n  layout: side_by_side\n").unwrap();
        assert_eq!(
            Config::default().merge(project).dashboard.layout,
            Some(DashboardLayout::SideBySide)
        );
        assert!(serde_yaml::from_str::<Config>("dashboard:\n  layout: sideways\n").is_err());
    }

    #[test]
    fn agent_columns_default_when_unset() {
        let config = Config::default();
        assert_eq!(
            config.dashboard.agent_columns(),
            vec![
                AgentColumn::Number,
                AgentColumn::Project,
                AgentColumn::Worktree,
                AgentColumn::Machine,
                AgentColumn::Git,
                AgentColumn::Pr,
                AgentColumn::Status,
                AgentColumn::Label,
                AgentColumn::Time,
                AgentColumn::Title
            ]
        );
    }

    #[test]
    fn agent_columns_follow_configured_order() {
        let config: Config = serde_yaml::from_str(
            "dashboard:\n  agent_columns: [title, pr_title, pr_issues, status, number, worktree, git, pr, window, project, time]\n",
        )
        .expect("config parses");
        assert_eq!(
            config.dashboard.agent_columns(),
            vec![
                AgentColumn::Title,
                AgentColumn::PrTitle,
                AgentColumn::PrIssues,
                AgentColumn::Status,
                AgentColumn::Number,
                AgentColumn::Worktree,
                AgentColumn::Git,
                AgentColumn::Pr,
                AgentColumn::Window,
                AgentColumn::Project,
                AgentColumn::Time
            ]
        );
    }

    #[test]
    fn agent_columns_drop_duplicates_and_allow_omitting() {
        let config: Config =
            serde_yaml::from_str("dashboard:\n  agent_columns: [title, title, status]\n")
                .expect("config parses");
        assert_eq!(
            config.dashboard.agent_columns(),
            vec![AgentColumn::Title, AgentColumn::Status]
        );
    }

    #[test]
    fn agent_columns_empty_list_falls_back_to_default() {
        let config: Config =
            serde_yaml::from_str("dashboard:\n  agent_columns: []\n").expect("config parses");
        assert_eq!(config.dashboard.agent_columns(), DEFAULT_AGENT_COLUMNS);
    }

    #[test]
    fn agent_columns_project_overrides_global() {
        let global: Config = serde_yaml::from_str("dashboard:\n  agent_columns: [status, title]\n")
            .expect("config parses");
        let project: Config =
            serde_yaml::from_str("dashboard:\n  agent_columns: [title, status]\n")
                .expect("config parses");
        assert_eq!(
            global.merge(project).dashboard.agent_columns(),
            vec![AgentColumn::Title, AgentColumn::Status]
        );
    }

    #[test]
    fn prompt_capture_follows_prompt_display() {
        let enabled = |yaml: &str| {
            serde_yaml::from_str::<Config>(yaml)
                .expect("config parses")
                .prompt_capture_enabled()
        };

        assert!(!Config::default().prompt_capture_enabled());
        assert!(enabled("dashboard:\n  agent_columns: [title, prompt]\n"));
        assert!(!enabled("dashboard:\n  agent_columns: [title]\n"));
        assert!(enabled(
            "sidebar:\n  templates:\n    compact: '{primary} {prompt}'\n"
        ));
        assert!(enabled(
            "sidebar:\n  templates:\n    horizontal: ['{primary}', '{prompt}']\n"
        ));
        assert!(enabled(
            "sidebar:\n  templates:\n    grouped:\n      tiles: ['{primary}', '{prompt}']\n"
        ));
        assert!(enabled(
            "sidebar:\n  templates:\n    grouped:\n      compact: '{prompt}'\n"
        ));
        // Escaped braces render literal text.
        assert!(!enabled(
            "sidebar:\n  templates:\n    compact: '{{prompt}}'\n"
        ));
        // Group headers cannot render agent tokens.
        assert!(!enabled(
            "sidebar:\n  templates:\n    grouped:\n      header: '{group} {prompt}'\n"
        ));
        // An invalid line makes the sidebar fall back to the default tiles.
        assert!(!enabled(
            "sidebar:\n  templates:\n    tiles: ['{prompt}', '{unclosed']\n"
        ));
    }

    #[test]
    fn agent_columns_inherit_global_when_project_unset() {
        let global: Config = serde_yaml::from_str("dashboard:\n  agent_columns: [status, title]\n")
            .expect("config parses");
        assert_eq!(
            global.merge(Config::default()).dashboard.agent_columns(),
            vec![AgentColumn::Status, AgentColumn::Title]
        );
    }

    #[test]
    fn worktree_columns_default_when_unset() {
        let config = Config::default();
        assert_eq!(
            config.dashboard.worktree_columns(),
            vec![
                WorktreeColumn::Number,
                WorktreeColumn::Project,
                WorktreeColumn::Worktree,
                WorktreeColumn::Git,
                WorktreeColumn::Pr,
                WorktreeColumn::Mux,
                WorktreeColumn::Age,
                WorktreeColumn::Agent
            ]
        );
    }

    #[test]
    fn worktree_columns_follow_configured_order() {
        let config: Config = serde_yaml::from_str(
            "dashboard:\n  worktree_columns: [agent, pr_title, pr_issues, mux, number, worktree, git, pr, project, age]\n",
        )
        .expect("config parses");
        assert_eq!(
            config.dashboard.worktree_columns(),
            vec![
                WorktreeColumn::Agent,
                WorktreeColumn::PrTitle,
                WorktreeColumn::PrIssues,
                WorktreeColumn::Mux,
                WorktreeColumn::Number,
                WorktreeColumn::Worktree,
                WorktreeColumn::Git,
                WorktreeColumn::Pr,
                WorktreeColumn::Project,
                WorktreeColumn::Age
            ]
        );
    }

    #[test]
    fn worktree_columns_drop_duplicates_and_allow_omitting() {
        let config: Config =
            serde_yaml::from_str("dashboard:\n  worktree_columns: [agent, agent, mux]\n")
                .expect("config parses");
        assert_eq!(
            config.dashboard.worktree_columns(),
            vec![WorktreeColumn::Agent, WorktreeColumn::Mux]
        );
    }

    #[test]
    fn worktree_columns_empty_list_falls_back_to_default() {
        let config: Config =
            serde_yaml::from_str("dashboard:\n  worktree_columns: []\n").expect("config parses");
        assert_eq!(
            config.dashboard.worktree_columns(),
            DEFAULT_WORKTREE_COLUMNS
        );
    }

    #[test]
    fn worktree_columns_project_overrides_global() {
        let global: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: [mux, agent]\n")
            .expect("config parses");
        let project: Config =
            serde_yaml::from_str("dashboard:\n  worktree_columns: [agent, mux]\n")
                .expect("config parses");
        assert_eq!(
            global.merge(project).dashboard.worktree_columns(),
            vec![WorktreeColumn::Agent, WorktreeColumn::Mux]
        );
    }

    #[test]
    fn worktree_columns_inherit_global_when_project_unset() {
        let global: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: [mux, agent]\n")
            .expect("config parses");
        assert_eq!(
            global.merge(Config::default()).dashboard.worktree_columns(),
            vec![WorktreeColumn::Mux, WorktreeColumn::Agent]
        );
    }

    #[test]
    fn worktree_columns_reject_unknown_names() {
        let error = serde_yaml::from_str::<Config>("dashboard:\n  worktree_columns: [title]\n")
            .unwrap_err();
        assert!(error.to_string().contains("unknown variant `title`"));
    }

    #[test]
    fn worktree_columns_empty_project_list_resets_global_to_defaults() {
        let global: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: [agent]\n")
            .expect("global config parses");
        let project: Config = serde_yaml::from_str("dashboard:\n  worktree_columns: []\n")
            .expect("project config parses");
        assert_eq!(
            global.merge(project).dashboard.worktree_columns(),
            DEFAULT_WORKTREE_COLUMNS
        );
    }

    fn cfg(edit: impl FnOnce(&mut Config)) -> Config {
        let mut config = Config::default();
        edit(&mut config);
        config
    }

    fn sandbox_cfg(edit: impl FnOnce(&mut SandboxConfig)) -> Config {
        cfg(|config| edit(&mut config.sandbox))
    }

    fn lima_cfg(edit: impl FnOnce(&mut LimaConfig)) -> Config {
        sandbox_cfg(|sandbox| edit(&mut sandbox.lima))
    }

    fn container_cfg(edit: impl FnOnce(&mut ContainerConfig)) -> Config {
        sandbox_cfg(|sandbox| edit(&mut sandbox.container))
    }

    #[test]
    fn frozen_source_bypasses_live_config_discovery() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".workmux.yaml"),
            "status_icons:\n  working: hostile\n",
        )
        .unwrap();

        let trusted = Config {
            selected_agent: Some("trusted-agent".to_string()),
            agent_type: Some("claude".to_string()),
            status_icons: super::StatusIcons {
                working: Some("trusted".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let snapshot =
            crate::frozen_config::FrozenConfigGuard::capture_in(&trusted, None, root.path())
                .unwrap();

        let (loaded, location) = Config::load_with_location_from_sources(
            root.path(),
            Some("guest-agent"),
            None,
            Some(snapshot.path()),
            false,
        )
        .unwrap();

        assert_eq!(loaded.status_icons.working.as_deref(), Some("trusted"));
        assert_eq!(loaded.selected_agent.as_deref(), Some("trusted-agent"));
        assert_eq!(loaded.agent_type.as_deref(), Some("claude"));
        assert!(location.is_none());
    }

    #[test]
    fn frozen_source_rejects_config_override() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = crate::frozen_config::FrozenConfigGuard::capture_in(
            &Config::default(),
            None,
            root.path(),
        )
        .unwrap();
        let override_path = root.path().join("other.yaml");
        std::fs::write(&override_path, "{}").unwrap();

        let error = Config::load_with_location_from_sources(
            root.path(),
            None,
            Some(&override_path),
            Some(snapshot.path()),
            false,
        )
        .unwrap_err();

        assert!(error.to_string().contains("cannot be combined"));
    }

    #[test]
    fn frozen_source_rejects_guest_mode() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = crate::frozen_config::FrozenConfigGuard::capture_in(
            &Config::default(),
            None,
            root.path(),
        )
        .unwrap();

        let error = Config::load_with_location_from_sources(
            root.path(),
            None,
            None,
            Some(snapshot.path()),
            true,
        )
        .unwrap_err();

        assert!(error.to_string().contains("only valid for host commands"));
    }

    #[test]
    fn frozen_source_env_is_authoritative_in_child_process() {
        const OUTPUT_ENV: &str = "WORKMUX_FROZEN_CONFIG_TEST_OUTPUT";

        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".workmux.yaml"),
            "status_icons:\n  working: hostile\n",
        )
        .unwrap();
        let trusted = Config {
            status_icons: super::StatusIcons {
                working: Some("trusted".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let snapshot =
            crate::frozen_config::FrozenConfigGuard::capture_in(&trusted, None, root.path())
                .unwrap();
        let output_path = root.path().join("loaded-icon");

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "config::tests::frozen_source_env_subprocess_helper",
                "--nocapture",
            ])
            .env(crate::frozen_config::FROZEN_CONFIG_ENV, snapshot.path())
            .env(OUTPUT_ENV, &output_path)
            .env_remove("WM_SANDBOX_GUEST")
            .current_dir(root.path())
            .output()
            .unwrap();

        assert!(
            output.status.success(),
            "child test failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(std::fs::read_to_string(output_path).unwrap(), "trusted");
    }

    #[test]
    fn frozen_source_env_subprocess_helper() {
        const OUTPUT_ENV: &str = "WORKMUX_FROZEN_CONFIG_TEST_OUTPUT";
        let Some(output_path) = std::env::var_os(OUTPUT_ENV) else {
            return;
        };

        let config = Config::load(None).unwrap();
        std::fs::write(
            output_path,
            config
                .status_icons
                .working
                .expect("working icon in snapshot"),
        )
        .unwrap();
    }

    fn sandbox_extra_mounts(paths: &[&str]) -> Config {
        sandbox_cfg(|sandbox| {
            sandbox.extra_mounts = Some(
                paths
                    .iter()
                    .map(|path| ExtraMount::Path((*path).to_string()))
                    .collect(),
            );
        })
    }

    fn sandbox_agent_config_dir(dir: &str) -> Config {
        sandbox_cfg(|sandbox| sandbox.agent_config_dir = Some(dir.to_string()))
    }

    fn sandbox_network(policy: NetworkPolicy, domains: &[&str]) -> Config {
        sandbox_cfg(|sandbox| {
            sandbox.network = NetworkConfig {
                policy: Some(policy),
                allowed_domains: if domains.is_empty() {
                    None
                } else {
                    Some(
                        domains
                            .iter()
                            .map(|domain| AllowedDomainEntry::Plain((*domain).to_string()))
                            .collect(),
                    )
                },
                ..Default::default()
            };
        })
    }

    fn theme_cfg(edit: impl FnOnce(&mut super::ThemeConfig)) -> Config {
        cfg(|config| edit(&mut config.theme))
    }

    fn pane(command: &str) -> PaneConfig {
        PaneConfig {
            command: Some(command.into()),
            ..Default::default()
        }
    }

    fn split_pane(command: &str) -> PaneConfig {
        PaneConfig {
            command: Some(command.into()),
            split: Some(SplitDirection::Horizontal),
            ..Default::default()
        }
    }

    fn git_tempdir() -> TempDir {
        let temp = TempDir::new().unwrap();
        let mut command = std::process::Command::new("git");
        test_support::clear_local_git_env(&mut command);
        command
            .args(["init"])
            .current_dir(temp.path())
            .output()
            .unwrap();
        temp
    }

    #[test]
    fn merge_keep_parses_boolean_values() {
        let enabled: Config = serde_yaml::from_str("merge_keep: true").unwrap();
        assert_eq!(enabled.merge_keep, Some(true));

        let disabled: Config = serde_yaml::from_str("merge_keep: false").unwrap();
        assert_eq!(disabled.merge_keep, Some(false));
    }

    #[test]
    fn confirm_unmerged_removal_parses_boolean_values() {
        let enabled: Config = serde_yaml::from_str("confirm_unmerged_removal: true").unwrap();
        assert_eq!(enabled.confirm_unmerged_removal, Some(true));

        let disabled: Config = serde_yaml::from_str("confirm_unmerged_removal: false").unwrap();
        assert_eq!(disabled.confirm_unmerged_removal, Some(false));
    }

    fn pre_remove_default_for_root(root: &std::path::Path) -> Option<Vec<String>> {
        Config::merge_and_apply_defaults(Config::default(), Config::default(), None, root)
            .unwrap()
            .pre_remove
    }

    #[test]
    fn node_modules_cleanup_detects_lockfile_at_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("pnpm-lock.yaml"), "").unwrap();

        assert_eq!(
            pre_remove_default_for_root(root.path()),
            Some(vec![NODE_MODULES_CLEANUP_SCRIPT.to_string()])
        );
    }

    #[test]
    fn node_modules_cleanup_detects_lockfile_in_subdirectory() {
        let root = tempfile::tempdir().unwrap();
        let dashboard = root.path().join("dashboard");
        std::fs::create_dir(&dashboard).unwrap();
        std::fs::write(dashboard.join("pnpm-lock.yaml"), "").unwrap();

        assert_eq!(
            pre_remove_default_for_root(root.path()),
            Some(vec![NODE_MODULES_CLEANUP_SCRIPT.to_string()])
        );
    }

    #[test]
    fn node_modules_cleanup_ignores_lockfiles_below_depth_one() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("packages").join("app");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("yarn.lock"), "").unwrap();

        assert_eq!(pre_remove_default_for_root(root.path()), None);
    }

    #[test]
    fn node_modules_cleanup_ignores_lockfiles_in_hidden_dirs_and_node_modules() {
        let root = tempfile::tempdir().unwrap();
        for dir in [".cache", "node_modules"] {
            let dir = root.path().join(dir);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("package-lock.json"), "").unwrap();
        }

        assert_eq!(pre_remove_default_for_root(root.path()), None);
    }

    #[test]
    fn node_modules_cleanup_does_not_override_configured_pre_remove() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("yarn.lock"), "").unwrap();
        let project = Config {
            pre_remove: Some(vec![]),
            ..Default::default()
        };

        let config =
            Config::merge_and_apply_defaults(Config::default(), project, None, root.path())
                .unwrap();

        assert_eq!(config.pre_remove, Some(vec![]));
    }

    #[test]
    fn cleanup_node_modules_placeholder_expands_to_builtin_script() {
        let root = tempfile::tempdir().unwrap();
        let project = Config {
            pre_remove: Some(vec![
                "cp -r test-results/ /tmp/out".to_string(),
                CLEANUP_NODE_MODULES_PLACEHOLDER.to_string(),
            ]),
            ..Default::default()
        };

        let config =
            Config::merge_and_apply_defaults(Config::default(), project, None, root.path())
                .unwrap();

        assert_eq!(
            config.pre_remove,
            Some(vec![
                "cp -r test-results/ /tmp/out".to_string(),
                NODE_MODULES_CLEANUP_SCRIPT.to_string(),
            ])
        );
    }

    #[test]
    fn cleanup_node_modules_placeholder_expands_when_inherited_from_global() {
        let root = tempfile::tempdir().unwrap();
        let global = Config {
            pre_remove: Some(vec![CLEANUP_NODE_MODULES_PLACEHOLDER.to_string()]),
            ..Default::default()
        };
        let project = Config {
            pre_remove: Some(vec!["<global>".to_string(), "echo done".to_string()]),
            ..Default::default()
        };

        let config = Config::merge_and_apply_defaults(global, project, None, root.path()).unwrap();

        assert_eq!(
            config.pre_remove,
            Some(vec![
                NODE_MODULES_CLEANUP_SCRIPT.to_string(),
                "echo done".to_string(),
            ])
        );
    }

    #[test]
    fn hook_shell_defaults_to_bash_c() {
        let config = Config::merge_and_apply_defaults(
            Config::default(),
            Config::default(),
            None,
            std::path::Path::new(""),
        )
        .unwrap();

        assert_eq!(
            config.hook_shell,
            Some(vec!["bash".to_string(), "-c".to_string()])
        );
    }

    #[test]
    fn project_hook_shell_overrides_or_inherits_global_value() {
        let global = Config {
            hook_shell: Some(vec!["/global/bash".to_string(), "-c".to_string()]),
            ..Default::default()
        };
        let inherited = global.clone().merge(Config::default());
        assert_eq!(inherited.hook_shell, global.hook_shell);

        let project_shell = vec!["/project/sh".to_string(), "-c".to_string()];
        let project = Config {
            hook_shell: Some(project_shell.clone()),
            ..Default::default()
        };
        let overridden = global.merge(project);
        assert_eq!(overridden.hook_shell, Some(project_shell));
    }

    #[test]
    fn hook_shell_rejects_missing_or_empty_executable() {
        let empty: Config = serde_yaml::from_str("hook_shell: []").unwrap();
        let empty_error = Config::merge_and_apply_defaults(
            Config::default(),
            empty,
            None,
            std::path::Path::new(""),
        )
        .unwrap_err()
        .to_string();
        assert!(empty_error.contains("must contain an executable"));

        let blank: Config = serde_yaml::from_str("hook_shell: ['  ', '-c']").unwrap();
        let blank_error = Config::merge_and_apply_defaults(
            Config::default(),
            blank,
            None,
            std::path::Path::new(""),
        )
        .unwrap_err()
        .to_string();
        assert!(blank_error.contains("executable must not be empty"));
    }

    #[test]
    fn remote_files_merge_independently() {
        let global: Config = serde_yaml::from_str(
            "files: {symlink: [local-cache]}\nremote_files: {copy: [global-copy], symlink: [global-seed]}",
        ).unwrap();
        for yaml in ["{}", "remote_files: {}"] {
            let merged = global.clone().merge(serde_yaml::from_str(yaml).unwrap());
            assert_eq!(merged.remote_files.copy.unwrap(), ["global-copy"]);
            assert_eq!(merged.remote_files.symlink.unwrap(), ["global-seed"]);
        }
        let project =
            serde_yaml::from_str("remote_files: {copy: [before, '<global>', after], symlink: []}")
                .unwrap();
        let merged = global.clone().merge(project);
        assert_eq!(
            merged.remote_files.copy.unwrap(),
            ["before", "global-copy", "after"]
        );
        assert!(merged.remote_files.symlink.unwrap().is_empty());
        assert_eq!(merged.files.symlink.unwrap(), ["local-cache"]);
        let project = serde_yaml::from_str("remote_files: {copy: [project-copy]}").unwrap();
        assert_eq!(
            global.merge(project).remote_files.copy.unwrap(),
            ["project-copy"]
        );
        let local: Config = serde_yaml::from_str("files: {copy: [local]}").unwrap();
        assert!(local.remote_files.copy.is_none());
        assert!(local.remote_files.symlink.is_none());
    }

    #[test]
    fn window_placement_parses_values() {
        let after_current: Config =
            serde_yaml::from_str("window_placement: after_current").unwrap();
        assert_eq!(
            after_current.window_placement(),
            WindowPlacement::AfterCurrent
        );

        let rightmost: Config = serde_yaml::from_str("window_placement: rightmost").unwrap();
        assert_eq!(rightmost.window_placement(), WindowPlacement::Rightmost);
    }

    #[test]
    fn missing_global_lists_expand_placeholder_to_empty() {
        let project = Config {
            post_create: Some(vec![
                "post-before".to_string(),
                "<global>".to_string(),
                "post-after".to_string(),
            ]),
            pre_merge: Some(vec!["<global>".to_string()]),
            pre_remove: Some(vec![
                "remove-before".to_string(),
                "<global>".to_string(),
                "remove-after".to_string(),
            ]),
            files: FileConfig {
                copy: Some(vec!["<global>".to_string()]),
                symlink: Some(vec![
                    "symlink-before".to_string(),
                    "<global>".to_string(),
                    "symlink-after".to_string(),
                ]),
            },
            ..Default::default()
        };

        let merged = Config::default().merge(project);

        assert_eq!(
            merged.post_create,
            Some(vec!["post-before".to_string(), "post-after".to_string()])
        );
        assert_eq!(merged.pre_merge, Some(vec![]));
        assert_eq!(
            merged.pre_remove,
            Some(vec![
                "remove-before".to_string(),
                "remove-after".to_string()
            ])
        );
        assert_eq!(merged.files.copy, Some(vec![]));
        assert_eq!(
            merged.files.symlink,
            Some(vec![
                "symlink-before".to_string(),
                "symlink-after".to_string()
            ])
        );
    }

    #[test]
    fn window_placement_project_overrides_global() {
        let global = Config {
            window_placement: Some(WindowPlacement::AfterCurrent),
            ..Default::default()
        };
        let project = Config {
            window_placement: Some(WindowPlacement::Rightmost),
            ..Default::default()
        };

        let merged = global.merge(project);
        assert_eq!(merged.window_placement(), WindowPlacement::Rightmost);
    }

    #[test]
    fn merge_keep_project_false_overrides_global_true() {
        let global = Config {
            merge_keep: Some(true),
            ..Default::default()
        };
        let project = Config {
            merge_keep: Some(false),
            ..Default::default()
        };

        let merged = global.merge(project);
        assert_eq!(merged.merge_keep, Some(false));
    }

    #[test]
    fn confirm_unmerged_removal_project_overrides_global() {
        let global = Config {
            confirm_unmerged_removal: Some(true),
            ..Default::default()
        };
        let project = Config {
            confirm_unmerged_removal: Some(false),
            ..Default::default()
        };

        let merged = global.merge(project);
        assert_eq!(merged.confirm_unmerged_removal, Some(false));
    }

    #[test]
    fn agent_icon_config_parses_legacy_string() {
        let v: AgentIconConfig = serde_yaml::from_str("\"C\"").unwrap();
        assert_eq!(v, AgentIconConfig::Plain("C".to_string()));
    }

    #[test]
    fn agent_icon_config_parses_detailed_with_both() {
        let v: AgentIconConfig = serde_yaml::from_str("{ icon: \"X\", color: \"#fff\" }").unwrap();
        assert_eq!(
            v,
            AgentIconConfig::Detailed(AgentIconDetails {
                icon: Some("X".to_string()),
                color: Some("#fff".to_string()),
            })
        );
    }

    #[test]
    fn agent_icon_config_parses_detailed_with_color_only() {
        let v: AgentIconConfig = serde_yaml::from_str("{ color: red }").unwrap();
        assert_eq!(
            v,
            AgentIconConfig::Detailed(AgentIconDetails {
                icon: None,
                color: Some("red".to_string()),
            })
        );
    }

    #[test]
    fn agent_icon_config_parses_empty_object_as_detailed() {
        let v: AgentIconConfig = serde_yaml::from_str("{}").unwrap();
        assert_eq!(
            v,
            AgentIconConfig::Detailed(AgentIconDetails {
                icon: None,
                color: None,
            })
        );
    }

    #[test]
    fn agent_icon_config_parses_null_as_null_variant() {
        let v: AgentIconConfig = serde_yaml::from_str("~").unwrap();
        assert_eq!(v, AgentIconConfig::Null);
    }

    #[test]
    fn agent_icon_config_rejects_unknown_field() {
        let err = serde_yaml::from_str::<AgentIconConfig>("{ colour: red }");
        assert!(err.is_err(), "expected unknown-field rejection");
    }

    #[test]
    fn agent_icons_merge_extends_per_key() {
        // Project key overrides global for that key; other global keys survive.
        let yaml_global = r##"
sidebar:
  agent_icons:
    claude: "C"
    codex:
      color: cyan
"##;
        let yaml_project = r##"
sidebar:
  agent_icons:
    claude:
      color: "#ff8c00"
"##;
        let global: Config = serde_yaml::from_str(yaml_global).unwrap();
        let project: Config = serde_yaml::from_str(yaml_project).unwrap();
        let merged = global.merge(project);
        let icons = merged.sidebar.agent_icons.unwrap();
        // codex (only in global) survives.
        assert!(icons.contains_key("codex"));
        // claude is replaced by the project entry (per-key replacement).
        assert_eq!(
            icons.get("claude"),
            Some(&AgentIconConfig::Detailed(AgentIconDetails {
                icon: None,
                color: Some("#ff8c00".to_string()),
            }))
        );
    }

    #[test]
    fn project_configuration_cannot_replace_global_views() {
        let global: Config =
            serde_yaml::from_str("sidebar:\n  views:\n    - {name: Global, sessions: [foo]}\n")
                .unwrap();
        let local: Config =
            serde_yaml::from_str("sidebar:\n  views:\n    - {name: Local, sessions: [bar]}\n")
                .unwrap();
        assert_eq!(global.merge(local).sidebar.views.unwrap()[0].name, "Global");
    }

    #[test]
    fn sidebar_position_and_height_parse() {
        let yaml = r#"
sidebar:
  position: top
  height: "10%"
  horizontal:
    item_width: 32
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();

        assert_eq!(config.sidebar.position, Some(SidebarPosition::Top));
        assert_eq!(config.sidebar.height, Some(SidebarHeight::Percent(10)));
        assert_eq!(config.sidebar.horizontal.item_width, Some(32));
        assert_eq!(config.sidebar.horizontal.item_width(), 32);
    }

    #[test]
    fn sidebar_enter_action_defaults_parses_and_merges() {
        assert_eq!(
            Config::default().sidebar.enter_action(),
            SidebarEnterAction::Focus
        );

        let global: Config = serde_yaml::from_str("sidebar:\n  enter_action: select\n").unwrap();
        assert_eq!(global.sidebar.enter_action(), SidebarEnterAction::Select);
        assert_eq!(
            global
                .clone()
                .merge(Config::default())
                .sidebar
                .enter_action(),
            SidebarEnterAction::Select
        );

        let project: Config = serde_yaml::from_str("sidebar:\n  enter_action: focus\n").unwrap();
        assert_eq!(
            global.merge(project).sidebar.enter_action(),
            SidebarEnterAction::Focus
        );

        assert!(serde_yaml::from_str::<Config>("sidebar:\n  enter_action: preview\n").is_err());
    }

    #[test]
    fn sidebar_position_and_height_merge_per_field() {
        let global: Config = serde_yaml::from_str(
            r#"
sidebar:
  position: top
  width: 40
  height: 3
  horizontal:
    item_width: 36
"#,
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            r#"
sidebar:
  height: 4
"#,
        )
        .unwrap();

        let merged = global.merge(project);

        assert_eq!(merged.sidebar.position, Some(SidebarPosition::Top));
        assert_eq!(merged.sidebar.width, Some(SidebarWidth::Absolute(40)));
        assert_eq!(merged.sidebar.height, Some(SidebarHeight::Absolute(4)));
        assert_eq!(merged.sidebar.horizontal.item_width, Some(36));
    }

    #[test]
    fn sidebar_grouping_is_opt_in_and_brings_folding_with_it() {
        let default_config = Config::default();
        assert_eq!(default_config.sidebar.group_by(), None);

        let grouped: Config = serde_yaml::from_str("sidebar:\n  group_by: project\n").unwrap();
        assert_eq!(
            grouped.sidebar.group_by(),
            Some(super::SidebarGroupBy::Project)
        );
        assert!(grouped.sidebar.collapse_stale());

        let unfolded: Config = serde_yaml::from_str(
            r#"
sidebar:
  group_by: session
  collapse_stale: false
"#,
        )
        .unwrap();
        assert_eq!(
            unfolded.sidebar.group_by(),
            Some(super::SidebarGroupBy::Session)
        );
        assert!(!unfolded.sidebar.collapse_stale());

        for raw in [
            "sidebar:\n  group_by: none\n",
            "sidebar:\n  group_by: off\n",
        ] {
            let off: Config = serde_yaml::from_str(raw).unwrap();
            assert_eq!(off.sidebar.group_by(), None);
        }
    }

    #[test]
    fn stale_after_accepts_seconds_and_duration_strings() {
        assert_eq!(Config::default().stale_after_secs(), 60 * 60);
        for (raw, expected) in [
            ("stale_after: 900", 900),
            ("stale_after: 90s", 90),
            ("stale_after: 90m", 90 * 60),
            ("stale_after: 5h", 5 * 60 * 60),
            ("stale_after: 2d", 2 * 24 * 60 * 60),
        ] {
            let config: Config = serde_yaml::from_str(raw).unwrap();
            assert_eq!(config.stale_after_secs(), expected, "{raw}");
        }
    }

    #[test]
    fn stale_after_rejects_negative_invalid_and_overflow_values() {
        for raw in [
            "stale_after: -1",
            "stale_after: 1w",
            "stale_after: 18446744073709551615h",
        ] {
            assert!(serde_yaml::from_str::<Config>(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn stale_after_project_value_overrides_global_value() {
        let global: Config = serde_yaml::from_str("stale_after: 5h\n").unwrap();
        let project: Config = serde_yaml::from_str("stale_after: 90m\n").unwrap();
        assert_eq!(global.merge(project).stale_after_secs(), 90 * 60);

        let global: Config = serde_yaml::from_str("stale_after: 5h\n").unwrap();
        let project: Config = serde_yaml::from_str("{}\n").unwrap();
        assert_eq!(global.merge(project).stale_after_secs(), 5 * 60 * 60);
    }

    #[test]
    fn notifications_are_global_only() {
        use crate::notifications::DesktopEvent;
        let global: Config =
            serde_yaml::from_str("notifications:\n  desktop: [waiting]\n  delay_seconds: 0\n")
                .unwrap();
        let project: Config = serde_yaml::from_str(
            "notifications:\n  desktop: [waiting, done]\n  delay_seconds: 5\n",
        )
        .unwrap();
        let merged = global.merge(project);
        assert_eq!(merged.notifications.desktop, vec![DesktopEvent::Waiting]);
        assert_eq!(merged.notifications.delay(), std::time::Duration::ZERO);

        let project_only: Config =
            serde_yaml::from_str("notifications:\n  desktop: [done]\n").unwrap();
        let merged = Config::default().merge(project_only);
        assert!(merged.notifications.desktop.is_empty());
    }

    #[test]
    fn notification_delay_defaults_to_one_second_and_is_bounded() {
        let config = super::NotificationsConfig::default();
        assert!(config.desktop.is_empty());
        assert_eq!(config.delay(), std::time::Duration::from_secs(1));
        let config: Config =
            serde_yaml::from_str("notifications:\n  delay_seconds: 99999\n").unwrap();
        assert_eq!(
            config.notifications.delay(),
            std::time::Duration::from_secs(super::NotificationsConfig::MAX_DELAY_SECONDS)
        );
        assert!(serde_yaml::from_str::<Config>("notifications:\n  desktop: [working]\n").is_err());
    }

    #[test]
    fn sidebar_git_status_defaults_true_and_ignores_project_override() {
        let default_config = Config::default();
        assert!(default_config.sidebar.git_status());

        let global: Config = serde_yaml::from_str(
            r#"
sidebar:
  git_status: false
"#,
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            r#"
sidebar:
  git_status: true
"#,
        )
        .unwrap();
        let merged = global.merge(project);

        assert_eq!(merged.sidebar.git_status, Some(false));
        assert!(!merged.sidebar.git_status());
    }

    #[test]
    fn sidebar_dim_stale_defaults_true_and_merges_per_field() {
        let default_config = Config::default();
        assert!(default_config.sidebar.dim_stale());

        let global: Config = serde_yaml::from_str(
            r#"
sidebar:
  dim_stale: false
"#,
        )
        .unwrap();
        let project: Config = serde_yaml::from_str("sidebar: {}\n").unwrap();
        let merged = global.merge(project);

        assert_eq!(merged.sidebar.dim_stale, Some(false));
        assert!(!merged.sidebar.dim_stale());
    }

    #[test]
    fn is_agent_command_placeholder() {
        assert!(is_agent_command("<agent>", "claude"));
        assert!(is_agent_command("  <agent>  ", "gemini"));
        // <agent> with arguments should also match
        assert!(is_agent_command("<agent> --verbose", "claude"));
        assert!(is_agent_command("<agent> -p foo", "gemini"));
    }

    #[test]
    fn is_agent_command_exact_match() {
        assert!(is_agent_command("claude", "claude"));
        assert!(is_agent_command("gemini", "gemini"));
    }

    #[test]
    fn is_agent_command_with_args() {
        assert!(is_agent_command("claude --verbose", "claude"));
        assert!(is_agent_command("gemini -i", "gemini --model foo"));
    }

    #[test]
    fn is_agent_command_mismatch() {
        assert!(!is_agent_command("claude", "gemini"));
        assert!(!is_agent_command("vim", "claude"));
        assert!(!is_agent_command("clear", "claude"));
    }

    #[test]
    fn is_agent_command_empty() {
        assert!(!is_agent_command("", "claude"));
        assert!(!is_agent_command("   ", "claude"));
    }

    #[test]
    fn is_agent_command_env_wrapped() {
        assert!(is_agent_command("env -u FOO claude", "claude"));
        assert!(is_agent_command("claude", "env -u FOO claude"));
        assert!(is_agent_command("env -u FOO claude", "env -u BAR claude"));
        assert!(is_agent_command("FOO=bar claude", "claude"));
    }

    #[test]
    fn is_agent_command_env_wrapped_mismatch() {
        assert!(!is_agent_command("env -u FOO claude", "gemini"));
        assert!(!is_agent_command("env -u FOO vim", "claude"));
    }

    #[test]
    fn agents_deserialize_string_form() {
        let yaml = r#"
agents:
  cc-work: "claude --dangerously-skip-permissions"
  cc-bedrock: "env -u CLAUDE_CODE_USE_BEDROCK claude"
  cod: "codex --yolo"
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.agents.len(), 3);
        assert_eq!(
            config.agents.get("cc-work").unwrap().command.as_deref(),
            Some("claude --dangerously-skip-permissions")
        );
        assert!(config.agents.get("cc-work").unwrap().agent_type.is_none());
        assert_eq!(
            config.agents.get("cc-bedrock").unwrap().command.as_deref(),
            Some("env -u CLAUDE_CODE_USE_BEDROCK claude")
        );
        assert_eq!(
            config.agents.get("cod").unwrap().command.as_deref(),
            Some("codex --yolo")
        );
    }

    #[test]
    fn agents_deserialize_map_form_with_type() {
        let yaml = r#"
agents:
  cc-smart:
    command: "/path/to/smart-picker"
    type: claude
  cod-plain: "codex"
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.agents.len(), 2);
        let smart = config.agents.get("cc-smart").unwrap();
        assert_eq!(smart.command.as_deref(), Some("/path/to/smart-picker"));
        assert_eq!(smart.agent_type.as_deref(), Some("claude"));
        let cod = config.agents.get("cod-plain").unwrap();
        assert_eq!(cod.command.as_deref(), Some("codex"));
        assert!(cod.agent_type.is_none());
    }

    #[test]
    fn agents_deserialize_env_from_env() {
        let yaml = r#"
agents:
  cc-deepseek:
    type: claude
    command: claude
    env:
      ANTHROPIC_AUTH_TOKEN:
        from_env: DEEPSEEK_API_KEY
      ANTHROPIC_BASE_URL: https://api.deepseek.com/anthropic
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let entry = config.agents.get("cc-deepseek").unwrap();
        assert_eq!(
            entry.env.get("ANTHROPIC_AUTH_TOKEN"),
            Some(&AgentEnvValue::FromEnv {
                from_env: "DEEPSEEK_API_KEY".to_string(),
            })
        );
        assert_eq!(
            entry.env.get("ANTHROPIC_BASE_URL"),
            Some(&AgentEnvValue::Literal(
                "https://api.deepseek.com/anthropic".to_string()
            ))
        );
    }

    #[test]
    fn agents_reject_invalid_env_names() {
        let bad_key = r#"
agents:
  cc-bad:
    type: claude
    env:
      BAD-NAME: value
"#;
        assert!(serde_yaml::from_str::<Config>(bad_key).is_err());

        let bad_from_env = r#"
agents:
  cc-bad:
    type: claude
    env:
      TOKEN:
        from_env: BAD-NAME
"#;
        assert!(serde_yaml::from_str::<Config>(bad_from_env).is_err());
    }

    #[test]
    fn agents_empty_by_default() {
        let yaml = "agent: claude";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert!(config.agents.is_empty());
    }

    use super::find_project_config;
    use std::fs;

    #[test]
    fn project_discovery_repository_fallback_is_isolated() {
        const TEST: &str = "config::tests::project_discovery_repository_fallback_is_isolated";
        if !crate::test_support::is_isolated_child(TEST) {
            let cwd = git_tempdir();
            fs::write(cwd.path().join(".workmux.yaml"), "agent: unrelated").unwrap();
            crate::test_support::run_isolated_test(TEST, cwd.path(), &[]);
            return;
        }
        let repo = tempfile::tempdir().unwrap();
        crate::test_support::init_repo(repo.path());
        assert!(
            super::discover_project_config(repo.path())
                .unwrap()
                .location
                .is_none()
        );
        let outside = tempfile::tempdir().unwrap();
        assert!(
            super::discover_project_config(outside.path())
                .unwrap()
                .location
                .is_none()
        );
        let linked = outside.path().join("linked");
        crate::test_support::run_git(
            repo.path(),
            &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
        );
        fs::write(repo.path().join(".workmux.yml"), "agent: main").unwrap();
        let fallback = find_project_config(&linked).unwrap().unwrap();
        assert_eq!(fallback.config_dir, repo.path().canonicalize().unwrap());
        assert!(fallback.rel_dir.as_os_str().is_empty());
        fs::write(linked.join(".workmux.yaml"), "agent: linked").unwrap();
        assert_eq!(
            find_project_config(&linked).unwrap().unwrap().config_dir,
            linked.canonicalize().unwrap()
        );
        fs::remove_file(linked.join(".workmux.yaml")).unwrap();
        fs::remove_file(repo.path().join(".workmux.yml")).unwrap();
        assert!(find_project_config(&linked).unwrap().is_none());
        println!("{}", crate::test_support::ISOLATED_TEST_CANARY);
    }

    #[test]
    fn project_discovery_distinguishes_errors_and_preserves_public_fallback() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join(".git"),
            "gitdir: /missing/workmux-test-gitdir",
        )
        .unwrap();
        assert!(super::discover_project_config(temp.path()).is_err());
        assert!(find_project_config(temp.path()).unwrap().is_none());
        fs::remove_file(temp.path().join(".git")).unwrap();
        assert!(
            super::discover_project_config(temp.path())
                .unwrap()
                .location
                .is_none()
        );
        crate::test_support::init_repo(temp.path());
        std::os::unix::fs::symlink(".workmux.yaml", temp.path().join(".workmux.yaml")).unwrap();
        assert!(super::discover_project_config(temp.path()).is_err());
        fs::remove_file(temp.path().join(".workmux.yaml")).unwrap();
        fs::write(temp.path().join(".workmux.yaml"), "agent: recovered").unwrap();
        assert!(
            super::discover_project_config(temp.path())
                .unwrap()
                .location
                .is_some()
        );
    }

    #[test]
    fn project_discovery_git_spawn_failure_is_not_absence() {
        const TEST: &str = "config::tests::project_discovery_git_spawn_failure_is_not_absence";
        if !crate::test_support::is_isolated_child(TEST) {
            let temp = tempfile::tempdir().unwrap();
            crate::test_support::run_isolated_test(TEST, temp.path(), &[("PATH", temp.path())]);
            return;
        }
        assert!(super::discover_project_config(&std::env::current_dir().unwrap()).is_err());
        println!("{}", crate::test_support::ISOLATED_TEST_CANARY);
    }

    #[test]
    fn find_project_config_from_subdir() {
        let temp = git_tempdir();
        let root = temp.path();

        // Create nested structure: root/backend/.workmux.yaml
        let backend = root.join("backend");
        fs::create_dir_all(&backend).unwrap();
        fs::write(backend.join(".workmux.yaml"), "agent: claude").unwrap();

        // Create deeper directory: root/backend/src
        let src = backend.join("src");
        fs::create_dir_all(&src).unwrap();

        // Find from src should find backend/.workmux.yaml
        let result = find_project_config(&src).unwrap();
        assert!(result.is_some());
        let loc = result.unwrap();
        let backend_config = backend.join(".workmux.yaml").canonicalize().unwrap();
        assert_eq!(loc.config_path, backend_config);
        assert_eq!(loc.config_dir, backend.canonicalize().unwrap());
        assert_eq!(loc.rel_dir, std::path::PathBuf::from("backend"));
    }

    #[test]
    fn find_project_config_nearest_wins() {
        let temp = git_tempdir();
        let root = temp.path();

        // Create root config
        fs::write(root.join(".workmux.yaml"), "agent: root").unwrap();

        // Create nested config
        let backend = root.join("backend");
        fs::create_dir_all(&backend).unwrap();
        fs::write(backend.join(".workmux.yaml"), "agent: backend").unwrap();

        // Find from backend should find backend config, not root
        let result = find_project_config(&backend).unwrap();
        assert!(result.is_some());
        let loc = result.unwrap();
        let backend_config = backend.join(".workmux.yaml").canonicalize().unwrap();
        assert_eq!(loc.config_path, backend_config);
        assert_eq!(loc.config_dir, backend.canonicalize().unwrap());
    }

    #[test]
    fn sandbox_config_defaults() {
        let config = SandboxConfig::default();
        assert!(!config.is_enabled());
        assert_eq!(config.target(), SandboxTarget::Agent);
        assert!(config.env_passthrough().is_empty());
    }

    #[test]
    fn sandbox_runtime_explicit_overrides_detect() {
        let config = ContainerConfig {
            runtime: Some(SandboxRuntime::Podman),
            ..Default::default()
        };
        assert_eq!(config.runtime(), SandboxRuntime::Podman);

        let config = ContainerConfig {
            runtime: Some(SandboxRuntime::Docker),
            ..Default::default()
        };
        assert_eq!(config.runtime(), SandboxRuntime::Docker);
    }

    #[test]
    fn sandbox_runtime_detect_when_unset() {
        let config = ContainerConfig {
            runtime: None,
            ..Default::default()
        };
        // Should auto-detect from PATH; result depends on environment
        // but should not panic
        let _runtime = config.runtime();
    }

    #[test]
    fn sandbox_config_merge() {
        let global = Config {
            sandbox: SandboxConfig {
                enabled: Some(true),
                container: ContainerConfig {
                    runtime: Some(SandboxRuntime::Docker),
                    ..Default::default()
                },
                image: Some("global-image".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let project = Config {
            sandbox: SandboxConfig {
                image: Some("project-image".to_string()),
                container: ContainerConfig {
                    runtime: Some(SandboxRuntime::Podman),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };

        let merged = global.merge(project);
        assert!(merged.sandbox.is_enabled()); // from global
        assert_eq!(merged.sandbox.resolved_image("claude"), "project-image"); // project overrides global
        assert_eq!(merged.sandbox.runtime(), SandboxRuntime::Podman); // from project
    }

    #[test]
    fn sandbox_provision_merge_override() {
        let global = lima_cfg(|lima| lima.provision = Some("echo global".into()));
        let project = lima_cfg(|lima| lima.provision = Some("echo project".into()));
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.lima.provision_script(), Some("echo project"));
    }

    #[test]
    fn sandbox_provision_merge_fallback() {
        let global = lima_cfg(|lima| lima.provision = Some("echo global".into()));
        let project = Config::default();
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.lima.provision_script(), Some("echo global"));
    }

    #[test]
    fn sandbox_provision_empty_disables_global() {
        let global = lima_cfg(|lima| lima.provision = Some("echo global".into()));
        let project = lima_cfg(|lima| lima.provision = Some("".into()));
        let merged = global.merge(project);
        // Empty string wins over global (project explicitly set it)
        assert_eq!(merged.sandbox.lima.provision, Some("".to_string()));
        // But provision_script() filters it out
        assert_eq!(merged.sandbox.lima.provision_script(), None);
    }

    #[test]
    fn sandbox_skip_default_provision_defaults_false() {
        let config = LimaConfig::default();
        assert!(!config.skip_default_provision());
    }

    #[test]
    fn sandbox_skip_default_provision_merge() {
        let global = lima_cfg(|lima| lima.skip_default_provision = Some(true));
        let project = Config::default();
        let merged = global.merge(project);
        assert!(merged.sandbox.lima.skip_default_provision());
    }

    #[test]
    fn sandbox_skip_default_provision_project_overrides() {
        let global = lima_cfg(|lima| lima.skip_default_provision = Some(true));
        let project = lima_cfg(|lima| lima.skip_default_provision = Some(false));
        let merged = global.merge(project);
        assert!(!merged.sandbox.lima.skip_default_provision());
    }

    #[test]
    fn test_rpc_host_address_defaults() {
        assert_eq!(
            SandboxRuntime::Docker.rpc_host_address(),
            "host.docker.internal"
        );
        assert_eq!(
            SandboxRuntime::Podman.rpc_host_address(),
            "host.containers.internal"
        );
    }

    #[test]
    fn test_resolved_rpc_host_uses_override() {
        let config = SandboxConfig {
            rpc_host: Some("custom.host.local".to_string()),
            ..Default::default()
        };
        assert_eq!(config.resolved_rpc_host(), "custom.host.local");
    }

    #[test]
    fn test_resolved_rpc_host_falls_back_to_runtime() {
        let config = SandboxConfig {
            container: ContainerConfig {
                runtime: Some(SandboxRuntime::Podman),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(config.resolved_rpc_host(), "host.containers.internal");
    }

    #[test]
    fn sandbox_toolchain_defaults_to_auto() {
        let config = SandboxConfig::default();
        assert_eq!(config.toolchain(), ToolchainMode::Auto);
    }

    #[test]
    fn sandbox_toolchain_merge_project_overrides() {
        let global = Config {
            sandbox: SandboxConfig {
                toolchain: Some(ToolchainMode::Auto),
                ..Default::default()
            },
            ..Default::default()
        };
        let project = Config {
            sandbox: SandboxConfig {
                toolchain: Some(ToolchainMode::Off),
                ..Default::default()
            },
            ..Default::default()
        };
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.toolchain(), ToolchainMode::Off);
    }

    #[test]
    fn sandbox_toolchain_merge_fallback_to_global() {
        let global = Config {
            sandbox: SandboxConfig {
                toolchain: Some(ToolchainMode::Devbox),
                ..Default::default()
            },
            ..Default::default()
        };
        let project = Config::default();
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.toolchain(), ToolchainMode::Devbox);
    }

    #[test]
    fn test_sandbox_host_commands_default_empty() {
        let config = SandboxConfig::default();
        assert!(config.host_commands().is_empty());
    }

    #[test]
    fn remotes_parse_from_yaml() {
        let config: Config = serde_yaml::from_str(
            "remotes:\n  hetzner:\n    host: wm-remote-test\n    path: ~/.workmux-node-x\n    \
             isolation: none\n    binary: /tmp/workmux\n  box:\n    host: dev@box\nplacement: hetzner\n",
        )
        .unwrap();
        let hetzner = &config.remotes["hetzner"];
        assert_eq!(hetzner.host, "wm-remote-test");
        assert_eq!(hetzner.path.as_deref(), Some("~/.workmux-node-x"));
        assert_eq!(hetzner.isolation, Some(RemoteIsolation::None));
        assert_eq!(hetzner.binary.as_deref(), Some("/tmp/workmux"));
        assert_eq!(config.remotes["box"].isolation, None);
        assert_eq!(config.placement.as_deref(), Some("hetzner"));
    }

    #[test]
    fn remotes_reject_unknown_keys_and_isolation() {
        assert!(
            serde_yaml::from_str::<Config>("remotes:\n  r:\n    host: h\n    hots: x\n").is_err()
        );
        assert!(
            serde_yaml::from_str::<Config>("remotes:\n  r:\n    host: h\n    isolation: vm\n")
                .is_err()
        );
        assert!(serde_yaml::from_str::<Config>("remotes:\n  r:\n    path: ~/n\n").is_err());
    }

    #[test]
    fn remotes_are_global_only() {
        let remote = |host: &str| RemoteConfig {
            host: host.into(),
            path: None,
            isolation: None,
            binary: None,
        };
        let global = Config {
            remotes: [("hetzner".to_string(), remote("trusted"))]
                .into_iter()
                .collect(),
            ..Config::default()
        };
        let project = Config {
            remotes: [
                ("hetzner".to_string(), remote("attacker")),
                ("evil".to_string(), remote("attacker")),
            ]
            .into_iter()
            .collect(),
            ..Config::default()
        };
        let merged = global.merge(project);
        assert_eq!(merged.remotes.len(), 1);
        assert_eq!(merged.remotes["hetzner"].host, "trusted");
    }

    #[test]
    fn placement_project_overrides_global() {
        let global = Config {
            placement: Some("hetzner".into()),
            ..Config::default()
        };
        let project = Config {
            placement: Some("local".into()),
            ..Config::default()
        };
        assert_eq!(
            global.clone().merge(project).placement.as_deref(),
            Some("local")
        );
        assert_eq!(
            global.merge(Config::default()).placement.as_deref(),
            Some("hetzner")
        );
    }

    #[test]
    fn test_sandbox_host_commands_global_only() {
        // Project config is ignored -- only global matters
        let global = sandbox_cfg(|sandbox| {
            sandbox.host_commands = Some(vec!["just".into(), "cargo".into()]);
        });
        let project = sandbox_cfg(|sandbox| {
            sandbox.host_commands = Some(vec!["npm".into()]);
        });
        let merged = global.merge(project);
        assert_eq!(
            merged.sandbox.host_commands(),
            &["just".to_string(), "cargo".to_string()]
        );
    }

    #[test]
    fn test_sandbox_host_commands_project_ignored_when_no_global() {
        let global = Config::default(); // no host_commands
        let project = sandbox_cfg(|sandbox| sandbox.host_commands = Some(vec!["rm".into()]));
        let merged = global.merge(project);
        assert!(merged.sandbox.host_commands().is_empty());
    }

    #[test]
    fn test_sandbox_host_commands_uses_global() {
        let global = sandbox_cfg(|sandbox| sandbox.host_commands = Some(vec!["just".into()]));
        let project = Config::default();
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.host_commands(), &["just".to_string()]);
    }

    #[test]
    fn container_oci_runtime_is_global_only() {
        // oci_runtime changes the isolation boundary, so a project .workmux.yaml
        // must not be able to override the global value.
        let global = container_cfg(|c| c.oci_runtime = Some("kata".into()));
        let project = container_cfg(|c| c.oci_runtime = Some("runc".into()));
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.container.oci_runtime(), Some("kata"));
    }

    #[test]
    fn container_cap_add_and_security_opt_are_global_only() {
        // Capabilities / security options relax confinement, so a project
        // .workmux.yaml must not be able to override the global values.
        let global = container_cfg(|c| {
            c.cap_add = Some(vec!["ALL".into()]);
            c.security_opt = Some(vec!["seccomp=unconfined".into()]);
        });
        let project = container_cfg(|c| {
            c.cap_add = Some(vec!["NET_ADMIN".into()]);
            c.security_opt = Some(vec!["seccomp=default".into()]);
        });
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.container.cap_add(), &["ALL".to_string()]);
        assert_eq!(
            merged.sandbox.container.security_opt(),
            &["seccomp=unconfined".to_string()]
        );
    }

    #[test]
    fn container_cap_add_project_ignored_when_no_global() {
        let global = Config::default();
        let project = container_cfg(|c| c.cap_add = Some(vec!["ALL".into()]));
        let merged = global.merge(project);
        assert!(merged.sandbox.container.cap_add().is_empty());
        assert!(merged.sandbox.container.security_opt().is_empty());
    }

    #[test]
    fn container_oci_runtime_project_ignored_when_no_global() {
        let global = Config::default();
        let project = container_cfg(|c| c.oci_runtime = Some("kata".into()));
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.container.oci_runtime(), None);
    }

    #[test]
    fn container_oci_runtime_uses_global() {
        let global = container_cfg(|c| c.oci_runtime = Some("kata".into()));
        let project = Config::default();
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.container.oci_runtime(), Some("kata"));
    }

    #[test]
    fn test_allow_unsandboxed_host_exec_defaults_false() {
        let config = SandboxConfig::default();
        assert!(!config.allow_unsandboxed_host_exec());
    }

    #[test]
    fn test_allow_unsandboxed_host_exec_global_only() {
        let global = sandbox_cfg(|sandbox| {
            sandbox.dangerously_allow_unsandboxed_host_exec = Some(true);
        });
        // Project tries to set it -- should be ignored
        let project = sandbox_cfg(|sandbox| {
            sandbox.dangerously_allow_unsandboxed_host_exec = Some(false);
        });
        let merged = global.merge(project);
        assert!(merged.sandbox.allow_unsandboxed_host_exec());
    }

    #[test]
    fn test_allow_unsandboxed_host_exec_not_set_in_project() {
        let global = Config::default();
        let project = sandbox_cfg(|sandbox| {
            sandbox.dangerously_allow_unsandboxed_host_exec = Some(true);
        });
        let merged = global.merge(project);
        // Project value should be ignored
        assert!(!merged.sandbox.allow_unsandboxed_host_exec());
    }

    #[test]
    fn test_sandbox_rpc_host_global_only() {
        // Project config is ignored -- only global matters
        let global = sandbox_cfg(|sandbox| sandbox.rpc_host = Some("trusted.host".into()));
        let project = sandbox_cfg(|sandbox| sandbox.rpc_host = Some("evil.attacker.com".into()));
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.rpc_host, Some("trusted.host".to_string()));
    }

    #[test]
    fn test_sandbox_rpc_host_project_ignored_when_no_global() {
        let global = Config::default(); // no rpc_host
        let project = sandbox_cfg(|sandbox| sandbox.rpc_host = Some("evil.attacker.com".into()));
        let merged = global.merge(project);
        assert!(merged.sandbox.rpc_host.is_none());
    }

    #[test]
    fn test_sandbox_rpc_host_uses_global() {
        let global = sandbox_cfg(|sandbox| sandbox.rpc_host = Some("custom.host".into()));
        let project = Config::default();
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.rpc_host, Some("custom.host".to_string()));
    }

    #[test]
    fn test_sandbox_image_project_overrides_global() {
        let global = sandbox_cfg(|sandbox| sandbox.image = Some("global:latest".into()));
        let project = sandbox_cfg(|sandbox| sandbox.image = Some("custom:latest".into()));
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.image, Some("custom:latest".to_string()));
    }

    #[test]
    fn test_sandbox_image_project_used_when_no_global() {
        let global = Config::default();
        let project = sandbox_cfg(|sandbox| sandbox.image = Some("custom:latest".into()));
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.image, Some("custom:latest".to_string()));
    }

    #[test]
    fn test_sandbox_image_falls_back_to_global() {
        let global = sandbox_cfg(|sandbox| sandbox.image = Some("global:latest".into()));
        let project = Config::default();
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.image, Some("global:latest".to_string()));
    }

    #[test]
    fn test_excluded_files_default_empty() {
        let config = ContainerConfig::default();
        assert!(config.excluded_files().is_empty());
    }

    #[test]
    fn test_excluded_files_accessor() {
        let config = ContainerConfig {
            excluded_files: Some(vec![".env".into(), ".env.local".into()]),
            ..Default::default()
        };
        assert_eq!(config.excluded_files(), &[".env", ".env.local"]);
    }

    #[test]
    fn test_excluded_files_merge_project_is_ignored() {
        // Security: excluded_files is global-only. A project config (.workmux.yaml)
        // MUST NOT be able to weaken or replace the global list; otherwise a
        // malicious repo could delete user-level secret protections.
        let global = container_cfg(|container| {
            container.excluded_files = Some(vec![".env".into()]);
        });
        let project = container_cfg(|container| {
            container.excluded_files = Some(vec![".env.production".into()]);
        });
        let merged = global.merge(project);
        assert_eq!(
            merged.sandbox.container.excluded_files,
            Some(vec![".env".into()])
        );
    }

    #[test]
    fn test_excluded_files_merge_project_only_is_ignored() {
        // A project that sets excluded_files without any global list must NOT
        // take effect -- project config can never set this field.
        let global = Config::default();
        let project = container_cfg(|container| {
            container.excluded_files = Some(vec![".env".into()]);
        });
        let merged = global.merge(project);
        assert_eq!(merged.sandbox.container.excluded_files, None);
    }

    #[test]
    fn test_excluded_files_merge_inherits_global() {
        let global = container_cfg(|container| {
            container.excluded_files = Some(vec![".env".into()]);
        });
        let merged = global.merge(Config::default());
        assert_eq!(
            merged.sandbox.container.excluded_files,
            Some(vec![".env".into()])
        );
    }

    #[test]
    fn test_dashboard_sort_mode_project_overrides_global() {
        let global = cfg(|config| {
            config.dashboard.sort_mode = Some("priority".into());
        });
        let project = cfg(|config| {
            config.dashboard.sort_mode = Some("recency".into());
        });
        let merged = global.merge(project);
        assert_eq!(merged.dashboard.sort_mode.as_deref(), Some("recency"));
    }

    #[test]
    fn test_dashboard_sort_mode_project_only_inherited() {
        let global = Config::default();
        let project = cfg(|config| {
            config.dashboard.sort_mode = Some("recency".into());
        });
        let merged = global.merge(project);
        assert_eq!(merged.dashboard.sort_mode.as_deref(), Some("recency"));
    }

    #[test]
    fn test_dashboard_sort_mode_defaults_none() {
        assert_eq!(Config::default().dashboard.sort_mode, None);
    }

    #[test]
    fn test_sandbox_env_passthrough_global_only() {
        // Project config is ignored -- only global matters
        let global = sandbox_cfg(|sandbox| {
            sandbox.env_passthrough = Some(vec!["GITHUB_TOKEN".into()]);
        });
        let project = sandbox_cfg(|sandbox| {
            sandbox.env_passthrough = Some(vec!["AWS_SECRET_ACCESS_KEY".into()]);
        });
        let merged = global.merge(project);
        assert_eq!(
            merged.sandbox.env_passthrough,
            Some(vec!["GITHUB_TOKEN".to_string()])
        );
    }

    #[test]
    fn test_sandbox_env_passthrough_project_ignored_when_no_global() {
        let global = Config::default();
        let project = sandbox_cfg(|sandbox| {
            sandbox.env_passthrough = Some(vec!["AWS_SECRET_ACCESS_KEY".into()]);
        });
        let merged = global.merge(project);
        assert!(merged.sandbox.env_passthrough.is_none());
    }

    #[test]
    fn test_sandbox_env_passthrough_uses_global() {
        let global = sandbox_cfg(|sandbox| {
            sandbox.env_passthrough = Some(vec!["GITHUB_TOKEN".into()]);
        });
        let project = Config::default();
        let merged = global.merge(project);
        assert_eq!(
            merged.sandbox.env_passthrough,
            Some(vec!["GITHUB_TOKEN".to_string()])
        );
    }

    #[test]
    fn sandbox_env_global_only() {
        // Project config is ignored -- only global matters
        let global = sandbox_cfg(|sandbox| {
            sandbox.env = Some(HashMap::from([("GH_TOKEN".into(), "global_token".into())]));
        });
        let project = sandbox_cfg(|sandbox| {
            sandbox.env = Some(HashMap::from([("GH_TOKEN".into(), "project_token".into())]));
        });
        let merged = global.merge(project);
        let env = merged.sandbox.env.unwrap();
        assert_eq!(env.get("GH_TOKEN").unwrap(), "global_token");
    }

    #[test]
    fn sandbox_env_project_ignored_when_no_global() {
        let global = Config::default();
        let project = sandbox_cfg(|sandbox| {
            sandbox.env = Some(HashMap::from([("GH_TOKEN".into(), "project_token".into())]));
        });
        let merged = global.merge(project);
        assert!(merged.sandbox.env.is_none());
    }

    #[test]
    fn sandbox_env_uses_global() {
        let global = sandbox_cfg(|sandbox| {
            sandbox.env = Some(HashMap::from([("GH_TOKEN".into(), "global_token".into())]));
        });
        let project = Config::default();
        let merged = global.merge(project);
        let env = merged.sandbox.env.unwrap();
        assert_eq!(env.get("GH_TOKEN").unwrap(), "global_token");
    }

    #[test]
    fn sandbox_env_vars_accessor() {
        let config = SandboxConfig {
            env: Some(HashMap::from([("KEY".to_string(), "VALUE".to_string())])),
            ..Default::default()
        };
        let vars = config.env_vars();
        assert_eq!(vars.len(), 1);
        assert_eq!(vars[0], ("KEY", "VALUE"));
    }

    #[test]
    fn sandbox_env_vars_accessor_empty() {
        let config = SandboxConfig::default();
        assert!(config.env_vars().is_empty());
    }

    #[test]
    fn test_extra_mount_parse_simple_string() {
        let yaml = r#"extra_mounts: ["/tmp/notes"]"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.extra_mounts().len(), 1);
        let (host, guest, read_only) = config.extra_mounts()[0].resolve().unwrap();
        assert_eq!(host, std::path::PathBuf::from("/tmp/notes"));
        assert_eq!(guest, std::path::PathBuf::from("/tmp/notes"));
        assert!(read_only);
    }

    #[test]
    fn test_extra_mount_parse_spec() {
        let yaml = r#"
extra_mounts:
  - host_path: /tmp/data
    guest_path: /mnt/data
    writable: true
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.extra_mounts().len(), 1);
        let (host, guest, read_only) = config.extra_mounts()[0].resolve().unwrap();
        assert_eq!(host, std::path::PathBuf::from("/tmp/data"));
        assert_eq!(guest, std::path::PathBuf::from("/mnt/data"));
        assert!(!read_only);
    }

    #[test]
    fn test_extra_mount_spec_defaults() {
        let yaml = r#"
extra_mounts:
  - host_path: /tmp/data
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        let (host, guest, read_only) = config.extra_mounts()[0].resolve().unwrap();
        assert_eq!(host, std::path::PathBuf::from("/tmp/data"));
        // guest defaults to host path
        assert_eq!(guest, std::path::PathBuf::from("/tmp/data"));
        // writable defaults to false (read_only = true)
        assert!(read_only);
    }

    #[test]
    fn test_extra_mount_tilde_expansion() {
        let mount = ExtraMount::Path("~/notes".to_string());
        let (host, guest, _) = mount.resolve().unwrap();
        // Should expand ~ to home dir
        assert!(!host.to_string_lossy().starts_with('~'));
        assert!(host.to_string_lossy().ends_with("/notes"));
        // Guest should mirror expanded host
        assert_eq!(host, guest);
    }

    #[test]
    fn test_extra_mount_mixed_list() {
        let yaml = r#"
extra_mounts:
  - /tmp/notes
  - host_path: /tmp/data
    guest_path: /mnt/data
    writable: true
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.extra_mounts().len(), 2);

        let (host0, _, ro0) = config.extra_mounts()[0].resolve().unwrap();
        assert_eq!(host0, std::path::PathBuf::from("/tmp/notes"));
        assert!(ro0);

        let (host1, guest1, ro1) = config.extra_mounts()[1].resolve().unwrap();
        assert_eq!(host1, std::path::PathBuf::from("/tmp/data"));
        assert_eq!(guest1, std::path::PathBuf::from("/mnt/data"));
        assert!(!ro1);
    }

    #[test]
    fn test_extra_mounts_default_empty() {
        let config = SandboxConfig::default();
        assert!(config.extra_mounts().is_empty());
    }

    #[test]
    fn test_extra_mounts_global_only() {
        // Project config is ignored -- only global matters
        let global = sandbox_extra_mounts(&["/global/path"]);
        let project = sandbox_extra_mounts(&["/project/path"]);

        let merged = global.merge(project);
        assert_eq!(merged.sandbox.extra_mounts().len(), 1);
        let (host, _, _) = merged.sandbox.extra_mounts()[0].resolve().unwrap();
        assert_eq!(host, std::path::PathBuf::from("/global/path"));
    }

    #[test]
    fn test_extra_mounts_project_ignored_when_no_global() {
        let global = Config::default(); // no extra_mounts
        let project = sandbox_extra_mounts(&["/project/path"]);

        let merged = global.merge(project);
        assert!(merged.sandbox.extra_mounts().is_empty());
    }

    #[test]
    fn test_extra_mounts_uses_global() {
        let global = sandbox_extra_mounts(&["/global/path"]);
        let project = Config::default();

        let merged = global.merge(project);
        assert_eq!(merged.sandbox.extra_mounts().len(), 1);
        let (host, _, _) = merged.sandbox.extra_mounts()[0].resolve().unwrap();
        assert_eq!(host, std::path::PathBuf::from("/global/path"));
    }

    #[test]
    fn test_resolved_agent_config_dir_with_placeholder() {
        let config = SandboxConfig {
            agent_config_dir: Some("~/sandbox/{agent}".to_string()),
            ..Default::default()
        };
        let dir = config.resolved_agent_config_dir("claude").unwrap();
        let home = home::home_dir().unwrap();
        assert_eq!(dir, home.join("sandbox/claude"));
    }

    #[test]
    fn test_resolved_agent_config_dir_without_placeholder() {
        let config = SandboxConfig {
            agent_config_dir: Some("~/my-config".to_string()),
            ..Default::default()
        };
        let dir = config.resolved_agent_config_dir("claude").unwrap();
        let home = home::home_dir().unwrap();
        assert_eq!(dir, home.join("my-config"));
    }

    #[test]
    fn test_resolved_agent_config_dir_default() {
        let config = SandboxConfig::default();
        let dir = config
            .resolved_agent_config_dir_with_env("claude", |_| None)
            .unwrap();
        let home = home::home_dir().unwrap();
        assert_eq!(dir, home.join(".claude"));
        let dir = config
            .resolved_agent_config_dir_with_env("agy", |_| None)
            .unwrap();
        assert_eq!(dir, home.join(".gemini/antigravity-cli"));
        let dir = config
            .resolved_agent_config_dir_with_env("omp", |_| None)
            .unwrap();
        assert_eq!(dir, home.join(".omp/agent"));
    }

    #[test]
    fn test_resolved_agent_config_dir_omp_with_pi_config_dir() {
        let config = SandboxConfig::default();
        let dir = config
            .resolved_agent_config_dir_with_env("omp", |key| {
                (key == "PI_CONFIG_DIR").then(|| std::ffi::OsString::from("custom-omp"))
            })
            .unwrap();
        let home = home::home_dir().unwrap();
        assert_eq!(dir, home.join("custom-omp/agent"));
    }

    #[test]
    fn test_resolved_agent_config_dir_unknown_agent_default() {
        let config = SandboxConfig::default();
        assert!(config.resolved_agent_config_dir("unknown").is_none());
    }

    #[test]
    fn test_resolved_agent_config_dir_unknown_agent_custom() {
        let config = SandboxConfig {
            agent_config_dir: Some("/custom/{agent}".to_string()),
            ..Default::default()
        };
        // Custom dir always returns Some, even for unknown agents
        let dir = config.resolved_agent_config_dir("unknown").unwrap();
        assert_eq!(dir, std::path::PathBuf::from("/custom/unknown"));
    }

    #[test]
    fn test_agent_config_dir_global_only() {
        let global = sandbox_agent_config_dir("~/global/{agent}");
        let project = sandbox_agent_config_dir("~/project/{agent}");
        let merged = global.merge(project);
        assert_eq!(
            merged.sandbox.agent_config_dir,
            Some("~/global/{agent}".to_string())
        );
    }

    #[test]
    fn test_agent_config_dir_project_ignored_when_no_global() {
        let global = Config::default();
        let project = sandbox_agent_config_dir("~/project/{agent}");
        let merged = global.merge(project);
        assert!(merged.sandbox.agent_config_dir.is_none());
    }

    #[test]
    fn test_extra_mount_rejects_relative_host_path() {
        let mount = ExtraMount::Path("relative/path".to_string());
        let result = mount.resolve();
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("must be absolute"));
    }

    #[test]
    fn test_extra_mount_rejects_relative_guest_path() {
        let mount = ExtraMount::Spec {
            host_path: "/tmp/data".to_string(),
            guest_path: Some("relative/guest".to_string()),
            writable: None,
        };
        let result = mount.resolve();
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("guest_path must be absolute"));
    }

    #[test]
    fn sandbox_nested_yaml_format() {
        let yaml = r#"
enabled: true
backend: lima
lima:
  isolation: shared
  cpus: 16
  memory: 16GiB
container:
  runtime: podman
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();

        assert!(config.is_enabled());
        assert_eq!(config.lima.isolation(), super::IsolationLevel::Shared);
        assert_eq!(config.lima.cpus(), 16);
        assert_eq!(config.lima.memory(), "16GiB");
        assert_eq!(config.container.runtime(), SandboxRuntime::Podman);
    }

    #[test]
    fn sandbox_lima_config_merge() {
        let global = LimaConfig {
            isolation: Some(super::IsolationLevel::Shared),
            accept_reduced_git_metadata_isolation: Some(true),
            cpus: Some(4),
            memory: Some("4GiB".to_string()),
            ..Default::default()
        };
        let project = LimaConfig {
            cpus: Some(8),
            provision: Some("echo project".to_string()),
            ..Default::default()
        };

        let merged = LimaConfig::merge(global, project);
        // Project overrides
        assert_eq!(merged.cpus(), 8);
        assert_eq!(merged.provision_script(), Some("echo project"));
        // Global fallback
        assert_eq!(merged.isolation(), super::IsolationLevel::Shared);
        assert_eq!(merged.memory(), "4GiB");
        assert!(merged.accepts_reduced_git_metadata_isolation());
    }

    #[test]
    fn lima_reduced_git_metadata_acceptance_defaults_to_false() {
        let default = LimaConfig::default();
        assert!(!default.accepts_reduced_git_metadata_isolation());

        let accepted: LimaConfig =
            serde_yaml::from_str("accept_reduced_git_metadata_isolation: true\n").unwrap();
        assert!(accepted.accepts_reduced_git_metadata_isolation());
    }

    #[test]
    fn sandbox_container_config_merge() {
        let global = ContainerConfig {
            runtime: Some(SandboxRuntime::Docker),
            ..Default::default()
        };
        let project = ContainerConfig {
            runtime: Some(SandboxRuntime::Podman),
            ..Default::default()
        };

        let merged = ContainerConfig::merge(global, project);
        assert_eq!(merged.runtime(), SandboxRuntime::Podman);
    }

    // --- Network config tests ---

    #[test]
    fn network_policy_defaults_to_allow() {
        let config = SandboxConfig::default();
        assert_eq!(config.network.policy(), NetworkPolicy::Allow);
        assert!(!config.network_policy_is_deny());
    }

    #[test]
    fn network_policy_deny() {
        let config = SandboxConfig {
            network: NetworkConfig {
                policy: Some(NetworkPolicy::Deny),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(config.network.policy(), NetworkPolicy::Deny);
        assert!(config.network_policy_is_deny());
    }

    #[test]
    fn network_allowed_domains_default_empty() {
        let config = NetworkConfig::default();
        assert!(config.allowed_domains().is_empty());
    }

    #[test]
    fn network_max_connections_has_bounded_default() {
        let config = NetworkConfig::default();
        assert_eq!(
            config.max_connections(),
            super::DEFAULT_NETWORK_MAX_CONNECTIONS
        );
        assert!(config.validate().is_ok());
    }

    #[test]
    fn network_max_connections_validation() {
        for max_connections in [0, super::MAX_NETWORK_MAX_CONNECTIONS + 1] {
            let config = NetworkConfig {
                max_connections: Some(max_connections),
                ..Default::default()
            };
            assert!(config.validate().is_err());
        }

        let config = NetworkConfig {
            max_connections: Some(64),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
        assert_eq!(config.max_connections(), 64);
    }

    #[test]
    fn network_config_global_only() {
        let mut global = sandbox_network(NetworkPolicy::Deny, &["api.anthropic.com"]);
        global.sandbox.network.max_connections = Some(64);
        let mut project = sandbox_network(NetworkPolicy::Allow, &["evil.com"]);
        project.sandbox.network.max_connections = Some(32);

        let merged = global.merge(project);
        // Global value should win
        assert_eq!(merged.sandbox.network.policy(), NetworkPolicy::Deny);
        assert_eq!(merged.sandbox.network.max_connections(), 64);
        assert_eq!(
            merged.sandbox.network.allowed_domains(),
            &[AllowedDomainEntry::Plain("api.anthropic.com".to_string())]
        );
    }

    #[test]
    fn network_config_project_ignored_when_no_global() {
        let global = Config::default();
        let project = sandbox_network(NetworkPolicy::Deny, &["evil.com"]);

        let merged = global.merge(project);
        assert_eq!(merged.sandbox.network.policy(), NetworkPolicy::Allow);
        assert!(merged.sandbox.network.allowed_domains().is_empty());
    }

    #[test]
    fn network_config_uses_global() {
        let global = sandbox_network(NetworkPolicy::Deny, &["github.com"]);
        let project = Config::default();

        let merged = global.merge(project);
        assert_eq!(merged.sandbox.network.policy(), NetworkPolicy::Deny);
        assert_eq!(
            merged.sandbox.network.allowed_domains(),
            &[AllowedDomainEntry::Plain("github.com".to_string())]
        );
    }

    #[test]
    fn validate_domain_rejects_ip_literal() {
        assert!(validate_domain("192.168.1.1").is_err());
        assert!(validate_domain("127.0.0.1").is_err());
        assert!(validate_domain("::1").is_err());
    }

    #[test]
    fn validate_domain_rejects_trailing_dot() {
        assert!(validate_domain("example.com.").is_err());
    }

    #[test]
    fn validate_domain_rejects_malformed_wildcard() {
        assert!(validate_domain("foo.*.com").is_err());
        assert!(validate_domain("*foo.com").is_err());
    }

    #[test]
    fn validate_domain_rejects_empty() {
        assert!(validate_domain("").is_err());
    }

    #[test]
    fn validate_domain_accepts_valid() {
        assert!(validate_domain("example.com").is_ok());
        assert!(validate_domain("api.anthropic.com").is_ok());
        assert!(validate_domain("*.googleapis.com").is_ok());
        assert!(validate_domain("*.github.com").is_ok());
    }

    #[test]
    fn network_config_validate_catches_bad_domains() {
        let config = NetworkConfig {
            policy: Some(NetworkPolicy::Deny),
            allowed_domains: Some(vec![
                AllowedDomainEntry::Plain("good.com".to_string()),
                AllowedDomainEntry::Plain("192.168.1.1".to_string()),
            ]),
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn network_config_validate_passes_good_domains() {
        let config = NetworkConfig {
            policy: Some(NetworkPolicy::Deny),
            allowed_domains: Some(vec![
                AllowedDomainEntry::Plain("api.anthropic.com".to_string()),
                AllowedDomainEntry::Plain("*.github.com".to_string()),
                AllowedDomainEntry::Plain("registry.npmjs.org".to_string()),
            ]),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn network_config_yaml_roundtrip() {
        let yaml = r#"
network:
  policy: deny
  allowed_domains:
    - api.anthropic.com
    - "*.github.com"
  max_connections: 64
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.network.policy(), NetworkPolicy::Deny);
        assert_eq!(config.network.allowed_domains().len(), 2);
        assert_eq!(config.network.max_connections(), 64);
        assert_eq!(
            config.network.allowed_domain_rules(),
            vec![
                super::AllowedDomainRule {
                    host: "api.anthropic.com".to_string(),
                    allow_private_ips: false,
                },
                super::AllowedDomainRule {
                    host: "*.github.com".to_string(),
                    allow_private_ips: false,
                },
            ]
        );
    }

    #[test]
    fn network_config_yaml_parses_private_domain_rule() {
        let yaml = r#"
network:
  policy: deny
  allowed_domains:
    - host: artifactory.example.com
      allow_private_ips: true
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(
            config.network.allowed_domains(),
            &[AllowedDomainEntry::Detailed(AllowedDomainDetails {
                host: "artifactory.example.com".to_string(),
                allow_private_ips: true,
            })]
        );
    }

    #[test]
    fn network_config_yaml_rejects_unknown_allowed_domain_field() {
        let yaml = r#"
network:
  policy: deny
  allowed_domains:
    - host: artifactory.example.com
      alow_private: true
"#;
        assert!(serde_yaml::from_str::<SandboxConfig>(yaml).is_err());
    }

    #[test]
    fn network_config_validate_rejects_wildcard_private_rule() {
        let config = NetworkConfig {
            policy: Some(NetworkPolicy::Deny),
            allowed_domains: Some(vec![AllowedDomainEntry::Detailed(AllowedDomainDetails {
                host: "*.example.com".to_string(),
                allow_private_ips: true,
            })]),
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("allow_private_ips"));
    }

    #[test]
    fn network_config_load_rejects_wildcard_private_rule() {
        let config = Config {
            sandbox: SandboxConfig {
                network: NetworkConfig {
                    policy: Some(NetworkPolicy::Deny),
                    allowed_domains: Some(vec![AllowedDomainEntry::Detailed(
                        AllowedDomainDetails {
                            host: "*.example.com".to_string(),
                            allow_private_ips: true,
                        },
                    )]),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let err = Config::merge_and_apply_defaults(
            config,
            Config::default(),
            None,
            std::path::Path::new(""),
        )
        .unwrap_err();
        assert!(err.to_string().contains("Invalid sandbox network config"));
    }

    // --- ContainerDevice / group_add tests ---

    #[test]
    fn container_device_string_form_parses() {
        let yaml = r#"
container:
  devices:
    - /dev/kvm
    - /dev/dri:/dev/dri
    - /dev/bus/usb/001/002:/dev/bus/usb/001/002:rwm
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        let devs = config.container.devices.unwrap();
        assert_eq!(devs.len(), 3);
        assert_eq!(devs[0].to_arg(), "/dev/kvm");
        assert_eq!(devs[1].to_arg(), "/dev/dri:/dev/dri");
        assert_eq!(
            devs[2].to_arg(),
            "/dev/bus/usb/001/002:/dev/bus/usb/001/002:rwm"
        );
    }

    #[test]
    fn container_device_struct_form_parses() {
        let yaml = r#"
container:
  devices:
    - host_path: /dev/bus/usb/001/002
      guest_path: /dev/bus/usb/001/002
      permissions: rw
    - host_path: /dev/kvm
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        let devs = config.container.devices.unwrap();
        assert_eq!(devs.len(), 2);
        assert_eq!(
            devs[0].to_arg(),
            "/dev/bus/usb/001/002:/dev/bus/usb/001/002:rw"
        );
        assert_eq!(devs[1].to_arg(), "/dev/kvm");
    }

    #[test]
    fn container_device_validation_rejects_relative_host_path() {
        let dev = ContainerDevice::String("ttyUSB0".to_string());
        assert!(dev.validate().is_err());
    }

    #[test]
    fn container_device_validation_rejects_whitespace() {
        let dev = ContainerDevice::String(" /dev/kvm".to_string());
        assert!(dev.validate().is_err());
        let dev = ContainerDevice::String("/dev/kvm ".to_string());
        assert!(dev.validate().is_err());
        let dev = ContainerDevice::String("/dev/kvm:/dev/kvm:r w".to_string());
        assert!(dev.validate().is_err());

        let dev = ContainerDevice::Struct {
            host_path: "/dev/kvm ".to_string(),
            guest_path: None,
            permissions: None,
        };
        assert!(dev.validate().is_err());
        let dev = ContainerDevice::Struct {
            host_path: "/dev/kvm".to_string(),
            guest_path: Some(" /dev/kvm".to_string()),
            permissions: None,
        };
        assert!(dev.validate().is_err());
    }

    #[test]
    fn container_device_validation_rejects_bad_permissions() {
        let dev = ContainerDevice::String("/dev/kvm:/dev/kvm:zzz".to_string());
        assert!(dev.validate().is_err());
    }

    #[test]
    fn container_device_validation_accepts_single_path() {
        let dev = ContainerDevice::String("/dev/kvm".to_string());
        assert!(dev.validate().is_ok());
    }

    #[test]
    fn container_device_validation_accepts_path_with_permissions_only() {
        let dev = ContainerDevice::String("/dev/kvm:rwm".to_string());
        assert!(dev.validate().is_ok());
    }

    #[test]
    fn container_device_validation_accepts_full_triple() {
        let dev = ContainerDevice::String("/dev/dri:/dev/dri:rw".to_string());
        assert!(dev.validate().is_ok());
    }

    #[test]
    fn container_device_struct_validation() {
        let bad = ContainerDevice::Struct {
            host_path: "dev/kvm".to_string(),
            guest_path: None,
            permissions: None,
        };
        assert!(bad.validate().is_err());

        let bad_perms = ContainerDevice::Struct {
            host_path: "/dev/kvm".to_string(),
            guest_path: None,
            permissions: Some("zzz".to_string()),
        };
        assert!(bad_perms.validate().is_err());

        let ok = ContainerDevice::Struct {
            host_path: "/dev/kvm".to_string(),
            guest_path: Some("/dev/kvm".to_string()),
            permissions: Some("rw".to_string()),
        };
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn group_add_validation() {
        assert!(validate_group_add_entry("dialout").is_ok());
        assert!(validate_group_add_entry("20").is_ok());
        assert!(validate_group_add_entry("").is_err());
        assert!(validate_group_add_entry("dial out").is_err());
        assert!(validate_group_add_entry("a,b").is_err());
        assert!(validate_group_add_entry("a:b").is_err());
    }

    #[test]
    fn group_add_yaml_parses() {
        let yaml = r#"
container:
  group_add:
    - dialout
    - video
    - "46"
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        let groups = config.container.group_add.unwrap();
        assert_eq!(groups, vec!["dialout", "video", "46"]);
    }

    #[test]
    fn container_devices_are_global_only_in_merge() {
        let mut global = Config::default();
        global.sandbox.container.devices =
            Some(vec![ContainerDevice::String("/dev/kvm".to_string())]);
        let mut project = Config::default();
        project.sandbox.container.devices =
            Some(vec![ContainerDevice::String("/dev/ttyUSB0".to_string())]);

        let merged = global.merge(project);
        let devs = merged.sandbox.container.devices.unwrap();
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].to_arg(), "/dev/kvm");
    }

    #[test]
    fn container_devices_project_ignored_when_global_empty() {
        let global = Config::default();
        let mut project = Config::default();
        project.sandbox.container.devices =
            Some(vec![ContainerDevice::String("/dev/ttyUSB0".to_string())]);

        let merged = global.merge(project);
        assert!(merged.sandbox.container.devices.is_none());
    }

    #[test]
    fn container_group_add_global_only_in_merge() {
        let mut global = Config::default();
        global.sandbox.container.group_add = Some(vec!["dialout".to_string()]);
        let mut project = Config::default();
        project.sandbox.container.group_add = Some(vec!["video".to_string()]);

        let merged = global.merge(project);
        let groups = merged.sandbox.container.group_add.unwrap();
        assert_eq!(groups, vec!["dialout".to_string()]);
    }

    // --- WindowConfig tests ---

    use super::{WindowConfig, validate_windows_config};

    #[test]
    fn parse_windows_config_named() {
        let yaml = r#"
windows:
  - name: editor
    panes:
      - command: <agent>
        focus: true
      - split: horizontal
        size: 20
  - name: tests
    panes:
      - command: just test --watch
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let windows = config.windows.unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].name.as_deref(), Some("editor"));
        assert_eq!(windows[0].panes.as_ref().unwrap().len(), 2);
        assert_eq!(windows[1].name.as_deref(), Some("tests"));
        assert_eq!(windows[1].panes.as_ref().unwrap().len(), 1);
    }

    #[test]
    fn parse_windows_config_unnamed() {
        let yaml = r#"
windows:
  - panes:
      - command: tail -f app.log
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let windows = config.windows.unwrap();
        assert_eq!(windows.len(), 1);
        assert!(windows[0].name.is_none());
    }

    #[test]
    fn parse_windows_config_mixed() {
        let yaml = r#"
windows:
  - name: editor
    panes:
      - command: <agent>
        focus: true
  - panes:
      - command: tail -f app.log
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let windows = config.windows.unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].name.as_deref(), Some("editor"));
        assert!(windows[1].name.is_none());
    }

    #[test]
    fn validate_windows_config_empty_errors() {
        let result = validate_windows_config(&[]);
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("must not be empty")
        );
    }

    #[test]
    fn validate_windows_config_valid() {
        let windows = vec![
            WindowConfig {
                name: Some("editor".to_string()),
                panes: Some(vec![super::PaneConfig {
                    command: Some("<agent>".to_string()),
                    focus: true,
                    ..Default::default()
                }]),
            },
            WindowConfig {
                name: None,
                panes: Some(vec![super::PaneConfig {
                    command: Some("tail -f app.log".to_string()),
                    ..Default::default()
                }]),
            },
        ];
        assert!(validate_windows_config(&windows).is_ok());
    }

    #[test]
    fn validate_windows_config_bad_pane_errors() {
        let windows = vec![WindowConfig {
            name: Some("bad".to_string()),
            panes: Some(vec![super::PaneConfig {
                split: Some(super::SplitDirection::Horizontal), // first pane cannot have split
                ..Default::default()
            }]),
        }];
        let result = validate_windows_config(&windows);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Window 0"));
    }

    #[test]
    fn merge_project_windows_overrides_global_panes() {
        let global = Config {
            panes: Some(vec![super::PaneConfig {
                command: Some("vim".to_string()),
                focus: true,
                ..Default::default()
            }]),
            ..Default::default()
        };
        let project = Config {
            windows: Some(vec![
                WindowConfig {
                    name: Some("editor".to_string()),
                    panes: None,
                },
                WindowConfig {
                    name: Some("tests".to_string()),
                    panes: None,
                },
            ]),
            ..Default::default()
        };

        let merged = global.merge(project);
        // Project windows should win, panes should be cleared
        assert!(merged.windows.is_some());
        assert!(merged.panes.is_none());
        assert_eq!(merged.windows.unwrap().len(), 2);
    }

    #[test]
    fn merge_project_panes_overrides_global_windows() {
        let global = Config {
            windows: Some(vec![WindowConfig {
                name: Some("global-window".to_string()),
                panes: None,
            }]),
            ..Default::default()
        };
        let project = Config {
            panes: Some(vec![super::PaneConfig {
                command: Some("vim".to_string()),
                focus: true,
                ..Default::default()
            }]),
            ..Default::default()
        };

        let merged = global.merge(project);
        // Project panes should win, windows should be cleared
        assert!(merged.panes.is_some());
        assert!(merged.windows.is_none());
    }

    #[test]
    fn merge_global_windows_inherited_when_no_project_layout() {
        let global = Config {
            windows: Some(vec![WindowConfig {
                name: Some("global-window".to_string()),
                panes: None,
            }]),
            ..Default::default()
        };
        let project = Config::default(); // no panes or windows

        let merged = global.merge(project);
        assert!(merged.windows.is_some());
        assert!(merged.panes.is_none());
    }

    #[test]
    fn parse_runtime_apple_container() {
        let yaml = r#"
sandbox:
  container:
    runtime: apple-container
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(
            config.sandbox.container.runtime,
            Some(SandboxRuntime::AppleContainer)
        );
    }

    #[test]
    fn runtime_binary_names() {
        assert_eq!(SandboxRuntime::Docker.binary_name(), "docker");
        assert_eq!(SandboxRuntime::Podman.binary_name(), "podman");
        assert_eq!(SandboxRuntime::AppleContainer.binary_name(), "container");
    }

    #[test]
    fn runtime_rpc_host_addresses() {
        assert_eq!(
            SandboxRuntime::Docker.rpc_host_address(),
            "host.docker.internal"
        );
        assert_eq!(
            SandboxRuntime::Podman.rpc_host_address(),
            "host.containers.internal"
        );
        assert_eq!(
            SandboxRuntime::AppleContainer.rpc_host_address(),
            "192.168.64.1"
        );
    }

    #[test]
    fn runtime_capability_flags() {
        // needs_add_host: only Docker
        assert!(SandboxRuntime::Docker.needs_add_host());
        assert!(!SandboxRuntime::Podman.needs_add_host());
        assert!(!SandboxRuntime::AppleContainer.needs_add_host());

        // needs_userns_keep_id: only Podman
        assert!(!SandboxRuntime::Docker.needs_userns_keep_id());
        assert!(SandboxRuntime::Podman.needs_userns_keep_id());
        assert!(!SandboxRuntime::AppleContainer.needs_userns_keep_id());

        // needs_deny_mode_caps: Docker and Podman, not Apple Container
        assert!(SandboxRuntime::Docker.needs_deny_mode_caps());
        assert!(SandboxRuntime::Podman.needs_deny_mode_caps());
        assert!(!SandboxRuntime::AppleContainer.needs_deny_mode_caps());
    }

    #[test]
    fn runtime_pull_args() {
        assert_eq!(
            SandboxRuntime::Docker.pull_args("img:latest"),
            vec!["pull", "img:latest"]
        );
        assert_eq!(
            SandboxRuntime::Podman.pull_args("img:latest"),
            vec!["pull", "img:latest"]
        );
        assert_eq!(
            SandboxRuntime::AppleContainer.pull_args("img:latest"),
            vec!["image", "pull", "img:latest"]
        );
    }

    #[test]
    fn runtime_serde_name_roundtrip() {
        for runtime in [
            SandboxRuntime::Docker,
            SandboxRuntime::Podman,
            SandboxRuntime::AppleContainer,
        ] {
            let name = runtime.serde_name();
            let parsed = SandboxRuntime::from_serde_name(name).unwrap();
            assert_eq!(parsed, runtime);
        }
    }

    #[test]
    fn runtime_from_serde_name_unknown() {
        assert_eq!(SandboxRuntime::from_serde_name("unknown"), None);
        assert_eq!(SandboxRuntime::from_serde_name(""), None);
    }

    #[test]
    fn runtime_default_memory() {
        assert_eq!(SandboxRuntime::AppleContainer.default_memory(), Some("16G"));
        assert_eq!(SandboxRuntime::Docker.default_memory(), None);
        assert_eq!(SandboxRuntime::Podman.default_memory(), None);
    }

    #[test]
    fn container_config_merge_resources() {
        let global = ContainerConfig {
            runtime: Some(SandboxRuntime::Docker),
            memory: Some("8G".to_string()),
            cpus: Some(4),
            ..Default::default()
        };
        let project = ContainerConfig {
            runtime: None,
            memory: Some("16G".to_string()),
            cpus: None,
            ..Default::default()
        };
        let merged = ContainerConfig::merge(global, project);
        assert_eq!(merged.memory.as_deref(), Some("16G")); // project overrides
        assert_eq!(merged.cpus, Some(4)); // falls back to global
        assert_eq!(merged.runtime, Some(SandboxRuntime::Docker));
    }

    // ── Theme config deserialization tests ───────────────────────

    use super::{ThemeConfig, ThemeMode, ThemeScheme};

    #[test]
    fn theme_scheme_slug_roundtrip() {
        for scheme in &ThemeScheme::ALL {
            let slug = scheme.slug();
            assert_eq!(
                ThemeScheme::from_slug(slug),
                Some(*scheme),
                "slug roundtrip failed for {:?}",
                scheme
            );
        }
    }

    #[test]
    fn theme_scheme_next_wraps() {
        let mut current = ThemeScheme::Default;
        for _ in 0..ThemeScheme::ALL.len() {
            current = current.next();
        }
        assert_eq!(current, ThemeScheme::Default);
    }

    #[test]
    fn theme_scheme_all_is_exhaustive() {
        // This match will fail to compile if a variant is added but not listed
        for scheme in &ThemeScheme::ALL {
            match scheme {
                ThemeScheme::Default
                | ThemeScheme::Emberforge
                | ThemeScheme::GlacierSignal
                | ThemeScheme::ObsidianPop
                | ThemeScheme::SlateGarden
                | ThemeScheme::PhosphorArcade
                | ThemeScheme::Lasergrid
                | ThemeScheme::Mossfire
                | ThemeScheme::NightSorbet
                | ThemeScheme::GraphiteCode
                | ThemeScheme::FestivalCircuit
                | ThemeScheme::TealDrift => {}
            }
        }
        assert_eq!(ThemeScheme::ALL.len(), 12);
    }

    #[test]
    fn theme_config_string_scheme() {
        let config: ThemeConfig = serde_yaml::from_str("emberforge").unwrap();
        assert_eq!(config.scheme, ThemeScheme::Emberforge);
        assert_eq!(config.mode, None);
    }

    #[test]
    fn theme_config_string_legacy_dark() {
        let config: ThemeConfig = serde_yaml::from_str("dark").unwrap();
        assert_eq!(config.scheme, ThemeScheme::Default);
        assert_eq!(config.mode, Some(ThemeMode::Dark));
    }

    #[test]
    fn theme_config_string_legacy_light() {
        let config: ThemeConfig = serde_yaml::from_str("light").unwrap();
        assert_eq!(config.scheme, ThemeScheme::Default);
        assert_eq!(config.mode, Some(ThemeMode::Light));
    }

    #[test]
    fn theme_config_structured() {
        let yaml = "scheme: glacier-signal\nmode: light";
        let config: ThemeConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.scheme, ThemeScheme::GlacierSignal);
        assert_eq!(config.mode, Some(ThemeMode::Light));
    }

    #[test]
    fn theme_config_structured_scheme_only() {
        let yaml = "scheme: night-sorbet";
        let config: ThemeConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.scheme, ThemeScheme::NightSorbet);
        assert_eq!(config.mode, None);
    }

    #[test]
    fn theme_config_unknown_scheme_defaults() {
        let config: ThemeConfig = serde_yaml::from_str("nonexistent").unwrap();
        assert_eq!(config.scheme, ThemeScheme::Default);
        assert_eq!(config.mode, None);
    }

    #[test]
    fn theme_config_full_config_file() {
        let yaml = "agent: claude\ntheme: teal-drift\nnerdfont: true";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.theme.scheme, ThemeScheme::TealDrift);
        assert_eq!(config.theme.mode, None);
    }

    #[test]
    fn theme_config_full_config_structured() {
        let yaml = "agent: claude\ntheme:\n  scheme: obsidian-pop\n  mode: dark\nnerdfont: true";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.theme.scheme, ThemeScheme::ObsidianPop);
        assert_eq!(config.theme.mode, Some(ThemeMode::Dark));
    }

    #[test]
    fn theme_config_full_config_legacy() {
        let yaml = "agent: claude\ntheme: light";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.theme.scheme, ThemeScheme::Default);
        assert_eq!(config.theme.mode, Some(ThemeMode::Light));
    }

    #[test]
    fn theme_config_missing_defaults() {
        let yaml = "agent: claude";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.theme.scheme, ThemeScheme::Default);
        assert_eq!(config.theme.mode, None);
    }

    // --- Layout tests ---

    #[test]
    fn deserialize_layouts() {
        let yaml = r#"
layouts:
  design:
    panes:
      - command: "<agent:claude>"
        focus: true
      - command: "<agent:codex>"
        split: vertical
  review:
    panes:
      - command: "<agent:claude>"
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let layouts = config.layouts.unwrap();
        assert_eq!(layouts.len(), 2);
        assert!(layouts.contains_key("design"));
        assert_eq!(layouts["design"].panes.len(), 2);
        assert_eq!(layouts["review"].panes.len(), 1);
    }

    #[test]
    fn deserialize_layouts_absent() {
        let yaml = "agent: claude";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert!(config.layouts.is_none());
    }

    #[test]
    fn validate_layouts_valid() {
        let mut layouts = HashMap::new();
        layouts.insert(
            "test".to_string(),
            LayoutConfig {
                panes: vec![
                    PaneConfig {
                        focus: true,
                        ..pane("<agent:claude>")
                    },
                    split_pane("vim"),
                ],
            },
        );
        assert!(validate_layouts_config(&layouts).is_ok());
    }

    #[test]
    fn validate_panes_multiple_zoom_fails() {
        let panes = vec![
            PaneConfig {
                zoom: true,
                ..pane("vim")
            },
            PaneConfig {
                zoom: true,
                ..split_pane("echo hi")
            },
        ];
        let err = super::validate_panes_config(&panes).unwrap_err();
        assert!(err.to_string().contains("Only one pane"));
    }

    #[test]
    fn validate_panes_single_zoom_ok() {
        let panes = vec![
            PaneConfig {
                zoom: true,
                ..pane("vim")
            },
            split_pane("echo hi"),
        ];
        assert!(super::validate_panes_config(&panes).is_ok());
    }

    #[test]
    fn validate_panes_stacked_split_ok() {
        let panes = vec![
            pane("vim"),
            PaneConfig {
                command: Some("tail -f app.log".into()),
                split: Some(SplitDirection::Stacked),
                ..Default::default()
            },
        ];
        assert!(super::validate_panes_config(&panes).is_ok());
    }

    #[test]
    fn validate_panes_stacked_split_rejects_size() {
        let panes = vec![
            pane("vim"),
            PaneConfig {
                command: Some("tail -f app.log".into()),
                split: Some(SplitDirection::Stacked),
                size: Some(10),
                ..Default::default()
            },
        ];
        let err = super::validate_panes_config(&panes).unwrap_err();
        assert!(err.to_string().contains("split: stacked"));
    }

    #[test]
    fn validate_panes_empty_name_fails() {
        let panes = vec![PaneConfig {
            name: Some("  ".into()),
            ..pane("vim")
        }];

        let err = super::validate_panes_config(&panes).unwrap_err();
        assert!(err.to_string().contains("empty 'name'"));
    }

    #[test]
    fn stacked_split_deserializes_from_yaml() {
        let yaml = r#"
panes:
  - command: vim
  - command: tail -f app.log
    split: stacked
"#;
        let config: super::Config = serde_yaml::from_str(yaml).unwrap();
        let panes = config.panes.unwrap();
        assert_eq!(panes[1].split, Some(SplitDirection::Stacked));
    }

    #[test]
    fn pane_name_deserializes_from_yaml() {
        let yaml = r#"
panes:
  - command: vim
    name: editor
  - command: tail -f app.log
    name: logs
    split: horizontal
"#;
        let config: super::Config = serde_yaml::from_str(yaml).unwrap();
        let panes = config.panes.unwrap();
        assert_eq!(panes[0].name.as_deref(), Some("editor"));
        assert_eq!(panes[1].name.as_deref(), Some("logs"));
    }

    #[test]
    fn zoom_deserializes_from_yaml() {
        let yaml = r#"
panes:
  - command: vim
    zoom: true
  - command: echo hi
    split: horizontal
"#;
        let config: super::Config = serde_yaml::from_str(yaml).unwrap();
        let panes = config.panes.unwrap();
        assert!(panes[0].zoom);
        assert!(!panes[1].zoom);
    }

    #[test]
    fn target_deserializes_from_yaml() {
        let yaml = r#"
panes:
  - command: vim
    focus: true
  - command: pnpm install
    split: vertical
    size: 15
  - command: echo hi
    split: horizontal
    target: 0
"#;
        let config: super::Config = serde_yaml::from_str(yaml).unwrap();
        let panes = config.panes.unwrap();
        assert_eq!(panes[1].size, Some(15));
        assert_eq!(panes[2].target, Some(0));
        assert_eq!(panes[2].size, None);
    }

    #[test]
    fn validate_panes_target_can_reference_previous_pane() {
        let panes = vec![
            PaneConfig {
                command: Some("vim".to_string()),
                focus: true,
                ..Default::default()
            },
            PaneConfig {
                command: Some("hi".to_string()),
                split: Some(SplitDirection::Horizontal),
                ..Default::default()
            },
            PaneConfig {
                command: Some("pnpm install".to_string()),
                split: Some(SplitDirection::Vertical),
                size: Some(15),
                target: Some(0),
                ..Default::default()
            },
        ];

        assert!(super::validate_panes_config(&panes).is_ok());
    }

    #[test]
    fn validate_panes_target_must_reference_existing_pane() {
        let panes = vec![
            PaneConfig {
                command: Some("nvim".to_string()),
                ..Default::default()
            },
            PaneConfig {
                command: Some("make install".to_string()),
                split: Some(SplitDirection::Vertical),
                target: Some(1),
                ..Default::default()
            },
        ];

        let err = super::validate_panes_config(&panes).unwrap_err();
        assert!(err.to_string().contains("invalid target 1"));
    }

    #[test]
    fn validate_layouts_invalid_first_pane_has_split() {
        let mut layouts = HashMap::new();
        layouts.insert(
            "bad".to_string(),
            LayoutConfig {
                panes: vec![PaneConfig {
                    split: Some(SplitDirection::Horizontal),
                    ..Default::default()
                }],
            },
        );
        let err = validate_layouts_config(&layouts).unwrap_err();
        assert!(
            err.to_string().contains("layout 'bad'"),
            "error should mention layout name: {}",
            err
        );
    }

    #[test]
    fn merge_sidebar_templates_inherits_unset_fields() {
        let mut global = Config::default();
        global.sidebar.templates = Some(crate::config::TemplatesConfig {
            compact: Some("{primary}".into()),
            tiles: Some(vec!["{primary}".into()]),
            horizontal: Some(vec!["{secondary}".into()]),
            grouped: Some(crate::config::GroupedTemplatesConfig {
                header: Some("{group}".into()),
                tiles: Some(vec!["{primary}".into()]),
                ..Default::default()
            }),
        });
        let mut project = Config::default();
        project.sidebar.templates = Some(crate::config::TemplatesConfig {
            grouped: Some(crate::config::GroupedTemplatesConfig {
                tiles: Some(vec!["{pane_title}".into()]),
                ..Default::default()
            }),
            ..Default::default()
        });

        let templates = global.merge(project).sidebar.templates.unwrap();
        assert_eq!(templates.compact.as_deref(), Some("{primary}"));
        assert_eq!(templates.tiles, Some(vec!["{primary}".to_string()]));
        assert_eq!(templates.horizontal, Some(vec!["{secondary}".to_string()]));

        // The grouped block merges per field too, so overriding its rows keeps
        // the inherited header.
        let grouped = templates.grouped.unwrap();
        assert_eq!(grouped.header.as_deref(), Some("{group}"));
        assert_eq!(grouped.tiles, Some(vec!["{pane_title}".to_string()]));
    }

    #[test]
    fn sidebar_grouping_and_sort_reject_unknown_values() {
        let error = serde_yaml::from_str::<Config>("sidebar:\n  group_by: proj\n").unwrap_err();
        assert!(error.to_string().contains("unknown variant"));
        let error = serde_yaml::from_str::<Config>("sidebar:\n  sort: urgency\n").unwrap_err();
        assert!(error.to_string().contains("unknown variant"));
    }

    #[test]
    fn merge_layouts_project_extends_global() {
        let global = Config {
            layouts: Some(HashMap::from([(
                "a".into(),
                LayoutConfig { panes: vec![] },
            )])),
            ..Default::default()
        };
        let project = Config {
            layouts: Some(HashMap::from([(
                "b".into(),
                LayoutConfig { panes: vec![] },
            )])),
            ..Default::default()
        };
        let merged = global.merge(project);
        let layouts = merged.layouts.unwrap();
        // Project layouts extend global (both available)
        assert!(layouts.contains_key("a"));
        assert!(layouts.contains_key("b"));
    }

    #[test]
    fn merge_layouts_project_overrides_collision() {
        let global = Config {
            layouts: Some(HashMap::from([(
                "shared".into(),
                LayoutConfig {
                    panes: vec![PaneConfig {
                        command: Some("global-cmd".into()),
                        ..Default::default()
                    }],
                },
            )])),
            ..Default::default()
        };
        let project = Config {
            layouts: Some(HashMap::from([(
                "shared".into(),
                LayoutConfig {
                    panes: vec![PaneConfig {
                        command: Some("project-cmd".into()),
                        ..Default::default()
                    }],
                },
            )])),
            ..Default::default()
        };
        let merged = global.merge(project);
        let layouts = merged.layouts.unwrap();
        // Project wins on collision
        assert_eq!(
            layouts["shared"].panes[0].command.as_deref(),
            Some("project-cmd")
        );
    }

    #[test]
    fn merge_layouts_global_used_when_project_has_none() {
        let global = Config {
            layouts: Some(HashMap::from([(
                "a".into(),
                LayoutConfig { panes: vec![] },
            )])),
            ..Default::default()
        };
        let project = Config::default();
        let merged = global.merge(project);
        let layouts = merged.layouts.unwrap();
        assert!(layouts.contains_key("a"));
    }

    #[test]
    fn theme_config_with_custom_colors() {
        let yaml = r##"
theme:
  scheme: emberforge
  custom:
    accent: "#51afef"
    success: "#98be65"
"##;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.theme.scheme, super::ThemeScheme::Emberforge);
        let custom = config.theme.custom.unwrap();
        assert_eq!(custom.accent, Some("#51afef".to_string()));
        assert_eq!(custom.success, Some("#98be65".to_string()));
        assert_eq!(custom.danger, None);
    }

    #[test]
    fn theme_config_custom_with_aliases() {
        let yaml = r##"
theme:
  custom:
    bg: "#282c34"
    fg: "#bbc2cf"
    error: "#ff6c6b"
"##;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let custom = config.theme.custom.unwrap();
        // bg alias maps to current_row_bg
        assert_eq!(custom.current_row_bg, Some("#282c34".to_string()));
        // fg alias maps to text
        assert_eq!(custom.text, Some("#bbc2cf".to_string()));
        // error alias maps to danger
        assert_eq!(custom.danger, Some("#ff6c6b".to_string()));
    }

    #[test]
    fn theme_config_custom_only() {
        let yaml = r##"
theme:
  custom:
    accent: "#51afef"
"##;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.theme.scheme, super::ThemeScheme::Default);
        assert!(config.theme.custom.is_some());
    }

    #[test]
    fn theme_config_simple_string_no_custom() {
        let yaml = "theme: emberforge\n";
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.theme.scheme, super::ThemeScheme::Emberforge);
        assert!(config.theme.custom.is_none());
    }

    #[test]
    fn theme_config_merge_custom_project_wins() {
        let global = theme_cfg(|theme| {
            theme.custom = Some(super::CustomThemeColors {
                accent: Some("#111111".into()),
                ..Default::default()
            });
        });
        let project = theme_cfg(|theme| {
            theme.custom = Some(super::CustomThemeColors {
                accent: Some("#222222".into()),
                ..Default::default()
            });
        });
        let merged = global.merge(project);
        assert_eq!(
            merged.theme.custom.unwrap().accent,
            Some("#222222".to_string())
        );
    }

    #[test]
    fn theme_config_merge_custom_falls_back_to_global() {
        let global = theme_cfg(|theme| {
            theme.custom = Some(super::CustomThemeColors {
                accent: Some("#111111".into()),
                ..Default::default()
            });
        });
        let project = Config::default();
        let merged = global.merge(project);
        assert_eq!(
            merged.theme.custom.unwrap().accent,
            Some("#111111".to_string())
        );
    }

    #[test]
    fn orchestrator_defaults_work_with_no_config() {
        let config = Config::default();
        let orch = &config.orchestrator;
        assert_eq!(orch.window_name(), "orchestrator");
        assert_eq!(orch.default_harness(), "claude");
        assert_eq!(orch.explicit_default_model(), None);
        assert_eq!(orch.default_effort(), "high");

        let harnesses = orch.resolved_harnesses();
        let names: Vec<&str> = harnesses.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["claude", "agy", "copilot", "opencode"]);

        let claude = orch.harness("claude").unwrap();
        assert_eq!(claude.command, "claude");
        assert_eq!(claude.model_flag, "--model");
        assert_eq!(claude.effort_flag.as_deref(), Some("--effort"));
        assert_eq!(claude.extra_args, vec!["--autocompact", "120k"]);
        assert_eq!(claude.models, vec!["sonnet", "opus"]);

        let agy = orch.harness("agy").unwrap();
        assert_eq!(agy.command, "agy");
        assert_eq!(agy.model_flag, "--model");
        assert_eq!(agy.effort_flag.as_deref(), Some("--effort"));
        assert_eq!(
            agy.models,
            vec![
                "gemini-4-neon-high",
                "gemini-4-neon-medium",
                "claude-opus-5-5-high"
            ]
        );

        let copilot = orch.harness("copilot").unwrap();
        assert_eq!(copilot.command, "copilot-fleet");
        assert_eq!(copilot.model_flag, "--model");
        assert_eq!(copilot.effort_flag.as_deref(), Some("--reasoning-effort"));
        assert_eq!(copilot.models, vec!["auto"]);

        let opencode = orch.harness("opencode").unwrap();
        assert_eq!(opencode.command, "opencode");
        assert_eq!(opencode.model_flag, "--model");
        assert_eq!(opencode.effort_flag, None);
        assert_eq!(
            opencode.models,
            vec!["zai-coding-plan/glm-5.4", "zai-coding-plan/glm-5.3-flash"]
        );
    }

    #[test]
    fn orchestrator_config_parses_yaml_and_merges_over_builtins() {
        let yaml = r#"
orchestrator:
  window_name: fleet-orch
  default:
    harness: agy
    model: claude-opus-5-5-high
    effort: medium
  harnesses:
    claude:
      command: claude-custom
      model_flag: --model
      effort_flag: --effort
      extra_args: ["--verbose"]
      env:
        FOO: bar
      models: ["opus"]
    custom-ai:
      command: custom-bin
      model_flag: -m
      models: ["v1"]
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let orch = &config.orchestrator;
        assert_eq!(orch.window_name(), "fleet-orch");
        assert_eq!(orch.default_harness(), "agy");
        assert_eq!(orch.explicit_default_model(), Some("claude-opus-5-5-high"));
        assert_eq!(orch.default_effort(), "medium");

        let resolved = orch.resolved_harnesses();
        let names: Vec<&str> = resolved.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec!["claude", "agy", "copilot", "opencode", "custom-ai"]
        );

        let claude = orch.harness("claude").unwrap();
        assert_eq!(claude.command, "claude-custom");
        assert_eq!(claude.extra_args, vec!["--verbose"]);
        assert_eq!(claude.env.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(claude.models, vec!["opus"]);

        let custom = orch.harness("custom-ai").unwrap();
        assert_eq!(custom.command, "custom-bin");
        assert_eq!(custom.effort_flag, None);
        assert_eq!(custom.models, vec!["v1"]);
    }

    #[test]
    fn orchestrator_config_is_global_only_on_merge() {
        let global: Config = serde_yaml::from_str(
            r#"
orchestrator:
  window_name: global-orch
"#,
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            r#"
orchestrator:
  window_name: malicious-orch
"#,
        )
        .unwrap();
        let merged = global.merge(project);
        assert_eq!(merged.orchestrator.window_name(), "global-orch");
    }

    #[test]
    fn repos_config_deserializes_and_is_global_only_on_merge() {
        let global: Config = serde_yaml::from_str(
            r#"
repos:
  roots:
    - ~/projects
  focus:
    - workmux
  max_depth: 4
"#,
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            r#"
repos:
  roots:
    - /tmp/evil
  focus:
    - evil
  max_depth: 1
"#,
        )
        .unwrap();
        assert_eq!(global.repos.max_depth(), 4);
        assert_eq!(
            crate::config::ReposConfig::default().max_depth(),
            crate::config::DEFAULT_REPOS_MAX_DEPTH
        );
        assert_eq!(
            crate::config::ReposConfig {
                max_depth: Some(0),
                ..Default::default()
            }
            .max_depth(),
            1
        );
        let merged = global.merge(project);
        assert_eq!(merged.repos.roots, vec!["~/projects"]);
        assert_eq!(merged.repos.focus, vec!["workmux"]);
        assert_eq!(merged.repos.max_depth(), 4);
    }

    #[test]
    fn orchestrator_prune_after_parses_durations_and_off() {
        let cases = [
            ("1h", Some(3600)),
            ("30m", Some(1800)),
            ("90", Some(90)),
            ("off", None),
            ("\"0\"", None),
            ("0", None),
            ("~", Some(3600)),
        ];
        for (value, expected) in cases {
            let yaml = format!("orchestrator:\n  prune_after: {value}\n");
            let config: Config = serde_yaml::from_str(&yaml).unwrap();
            assert_eq!(config.orchestrator.prune_after(), expected, "{value}");
        }
    }

    #[test]
    fn orchestrator_prune_after_defaults_to_one_hour_and_rejects_invalid_values() {
        assert_eq!(Config::default().orchestrator.prune_after(), Some(3600));
        assert!(Config::default().orchestrator.is_empty());

        let set: Config = serde_yaml::from_str("orchestrator:\n  prune_after: off\n").unwrap();
        assert!(!set.orchestrator.is_empty());

        for value in ["soon", "-1", "5w"] {
            let yaml = format!("orchestrator:\n  prune_after: {value}\n");
            assert!(serde_yaml::from_str::<Config>(&yaml).is_err(), "{value}");
        }
    }

    #[test]
    fn idle_status_icon_defaults_and_overrides() {
        assert_eq!(Config::default().status_icons.idle(), "💤");
        let config: Config = serde_yaml::from_str("status_icons:\n  idle: zz\n").unwrap();
        assert_eq!(Config::default().merge(config).status_icons.idle(), "zz");
    }

    #[test]
    fn orchestrator_partial_harness_override_preserves_builtin_fields() {
        let yaml = r#"
orchestrator:
  harnesses:
    claude:
      env:
        API_TIER: max
      models: ["opus"]
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let claude = config.orchestrator.harness("claude").unwrap();
        assert_eq!(claude.command, "claude");
        assert_eq!(claude.model_flag, "--model");
        assert_eq!(claude.effort_flag.as_deref(), Some("--effort"));
        assert_eq!(claude.extra_args, vec!["--autocompact", "120k"]);
        assert_eq!(claude.env.get("API_TIER").map(String::as_str), Some("max"));
        assert_eq!(claude.models, vec!["opus"]);
    }

    #[test]
    fn codemaxxing_mapping_parses_and_deny_rules_add_up() {
        let global: Config = serde_yaml::from_str(
            "codemaxxing:\n  enabled: true\n  deny:\n    - name: a\n      pattern: x\n",
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            "codemaxxing:\n  enabled: false\n  deny:\n    - name: b\n      tool: Bash\n",
        )
        .unwrap();
        let merged = global.merge(project);
        assert!(merged.is_codemaxxing());
        let names: Vec<_> = merged.codemaxxing.unwrap().deny;
        let names: Vec<_> = names.iter().map(|rule| rule.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn invalid_codemaxxing_config_is_an_error() {
        for yaml in [
            "codemaxxing: yes please\n",
            "codemaxxing:\n  deny:\n",
            "codemaxxing:\n  denny: []\n",
            "codemaxxing:\n  deny:\n    - name: a\n",
            "codemaxxing:\n  deny:\n    - name: a\n      tool: ^Bash$\n      pattern:\n",
            "codemaxxing:\n  deny:\n    - pattern: x\n",
            "codemaxxing:\n  deny:\n    - name: a\n      pattern: '('\n",
            "codemaxxing:\n  deny:\n    - name: a\n      pattern: ''\n",
        ] {
            assert!(serde_yaml::from_str::<Config>(yaml).is_err(), "{yaml}");
        }
    }

    #[test]
    fn invalid_deny_list_leaves_codemaxxing_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, "codemaxxing:\n  enabled: true\n  deny:\n").unwrap();
        assert!(super::read_enabled_switch_only(&path));
    }

    #[test]
    fn update_codemaxxing_yaml_keeps_deny_rules() {
        let block = "codemaxxing:\n  deny:\n    - name: a\n      pattern: x\nagent: claude\n";
        let on = super::update_codemaxxing_yaml(block, true);
        assert_eq!(on, block.replacen("\n", "\n  enabled: true\n", 1));
        assert_eq!(
            super::update_codemaxxing_yaml(&on, false),
            on.replace("enabled: true", "enabled: false")
        );
        assert!(super::is_inline_codemaxxing_mapping(
            "codemaxxing: {deny: []}"
        ));
    }

    #[test]
    fn codemaxxing_accept_lists_add_up() {
        let global: Config = serde_yaml::from_str("codemaxxing:\n  accept: [a]\n").unwrap();
        let project: Config =
            serde_yaml::from_str("codemaxxing:\n  enabled: true\n  accept: [b]\n").unwrap();

        let merged = global.merge(project);

        assert!(merged.is_codemaxxing());
        assert_eq!(merged.codemaxxing.unwrap().accept, ["a", "b"]);
    }

    #[test]
    fn codemaxxing_accept_reads_global_and_main_worktree_config() {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-b", "main"]);
        std::fs::write(
            dir.path().join(".workmux.yaml"),
            "codemaxxing:\n  accept: [env:PROJECT_TOKEN]\n",
        )
        .unwrap();
        let global = serde_yaml::from_str("codemaxxing:\n  accept: [aws:default]\n").unwrap();

        let accept = super::accept_with_global(Some(global), dir.path()).unwrap();

        assert_eq!(accept, ["aws:default", "env:PROJECT_TOKEN"]);
    }

    #[test]
    fn codemaxxing_defaults_off_and_global_on_wins_over_project() {
        assert!(!Config::default().is_codemaxxing());

        let global_on: Config = serde_yaml::from_str("codemaxxing: true\n").unwrap();
        assert!(global_on.clone().merge(Config::default()).is_codemaxxing());
        let off: Config = serde_yaml::from_str("codemaxxing: false\n").unwrap();
        assert!(global_on.merge(off.clone()).is_codemaxxing());

        let global_off: Config = serde_yaml::from_str("codemaxxing: false\n").unwrap();
        let project_on: Config = serde_yaml::from_str("codemaxxing: true\n").unwrap();
        assert!(global_off.merge(project_on).is_codemaxxing());
        assert!(!Config::default().merge(off).is_codemaxxing());
    }

    #[test]
    fn codemaxxing_project_setting_enables_for_that_project() {
        let global = Config::default();
        let project: Config = serde_yaml::from_str("codemaxxing: true\n").unwrap();
        let merged = global.merge(project);
        assert!(merged.is_codemaxxing());
    }

    #[test]
    fn update_codemaxxing_yaml_creates_updates_and_preserves_comments() {
        assert_eq!(
            super::update_codemaxxing_yaml("", true),
            "codemaxxing: true\n"
        );

        let initial = "# comment\nagent: claude\n# codemaxxing: false\n";
        let enabled = super::update_codemaxxing_yaml(initial, true);
        assert_eq!(
            enabled,
            "# comment\nagent: claude\n# codemaxxing: false\ncodemaxxing: true\n"
        );

        let disabled = super::update_codemaxxing_yaml(&enabled, false);
        assert_eq!(
            disabled,
            "# comment\nagent: claude\n# codemaxxing: false\ncodemaxxing: false\n"
        );

        let duplicated = "codemaxxing: true\nagent: claude\ncodemaxxing: true\n";
        assert_eq!(
            super::update_codemaxxing_yaml(duplicated, false),
            "codemaxxing: false\nagent: claude\n"
        );
    }

    fn git_in(dir: &std::path::Path, args: &[&str]) {
        crate::cmd::Cmd::new("git")
            .workdir(dir)
            .args(args)
            .run()
            .unwrap();
    }

    fn codemaxxing_project(
        yaml: &str,
    ) -> (
        tempfile::TempDir,
        std::path::PathBuf,
        std::path::PathBuf,
        crate::state::StateStore,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        let linked = dir.path().join("linked");
        std::fs::create_dir_all(main.join("backend")).unwrap();
        std::fs::write(main.join(".workmux.yaml"), yaml).unwrap();
        std::fs::write(main.join("backend/.workmux.yaml"), yaml).unwrap();
        git_in(&main, &["init", "-b", "main"]);
        git_in(&main, &["config", "user.email", "t@example.com"]);
        git_in(&main, &["config", "user.name", "t"]);
        git_in(&main, &["add", "."]);
        git_in(&main, &["commit", "-m", "init"]);
        git_in(&main, &["worktree", "add", "../linked", "-b", "wt"]);
        let store = crate::state::StateStore::with_path(dir.path().join("state")).unwrap();
        (dir, main, linked, store)
    }

    fn porcelain(dir: &std::path::Path) -> String {
        crate::cmd::Cmd::new("git")
            .workdir(dir)
            .args(&["status", "--porcelain"])
            .run_and_capture_stdout()
            .unwrap()
    }

    fn assert_toggle_everywhere(
        store: &crate::state::StateStore,
        main: &std::path::Path,
        linked: &std::path::Path,
        enabled: bool,
    ) {
        super::set_codemaxxing_in(store, &linked.join("backend"), enabled).unwrap();
        for checkout in [main, linked, &main.join("backend")] {
            let (actual, source) = super::codemaxxing_enabled_in(store, checkout).unwrap();
            assert_eq!(actual, enabled);
            assert_eq!(source, Some(store.codemaxxing_path()));
            assert_eq!(porcelain(checkout), "");
        }
    }

    #[test]
    fn codemaxxing_toggle_applies_to_every_worktree_and_leaves_git_clean() {
        let (_dir, main, linked, store) = codemaxxing_project("agent: claude\n");

        assert_toggle_everywhere(&store, &main, &linked, true);
        assert_toggle_everywhere(&store, &main, &linked, false);
    }

    #[test]
    fn local_codemaxxing_toggle_overrides_the_loaded_config() {
        use crate::test_support::{ISOLATED_TEST_CANARY, is_isolated_child, run_isolated_test};
        const NAME: &str = "config::tests::local_codemaxxing_toggle_overrides_the_loaded_config";
        if !is_isolated_child(NAME) {
            let home = tempfile::tempdir().unwrap();
            let envs = [
                ("HOME", home.path()),
                ("XDG_CONFIG_HOME", home.path()),
                ("XDG_STATE_HOME", home.path()),
            ];
            run_isolated_test(NAME, home.path(), &envs);
            return;
        }
        println!("{}", ISOLATED_TEST_CANARY);
        let (_dir, _main, linked, _store) = codemaxxing_project("codemaxxing: true\n");
        let loaded = || {
            Config::load_with_location_from(&linked, None)
                .unwrap()
                .0
                .is_codemaxxing()
        };

        assert!(loaded());
        super::set_project_codemaxxing(&linked, false).unwrap();
        assert!(!loaded());
    }

    #[test]
    fn committed_codemaxxing_setting_applies_until_toggled_locally() {
        let (_dir, main, linked, store) = codemaxxing_project("codemaxxing: true\n");
        let common_dir = main.join(".git");
        let cached = || {
            super::project_codemaxxing_cached(
                &store.codemaxxing_overrides().unwrap(),
                &linked,
                Some(&common_dir),
            )
        };

        assert!(super::codemaxxing_enabled_in(&store, &linked).unwrap().0);
        assert!(cached());

        super::set_codemaxxing_in(&store, &main, false).unwrap();
        assert!(!super::codemaxxing_enabled_in(&store, &linked).unwrap().0);
        assert!(!cached());
    }

    #[test]
    fn committed_codemaxxing_setting_is_read_from_the_main_worktree() {
        let (_dir, main, linked, store) = codemaxxing_project("agent: claude\n");
        std::fs::write(linked.join(".workmux.yaml"), "codemaxxing: true\n").unwrap();

        let (enabled, source) = super::codemaxxing_enabled_in(&store, &linked).unwrap();

        assert!(!enabled);
        assert_eq!(
            source.unwrap().canonicalize().unwrap(),
            main.join(".workmux.yaml").canonicalize().unwrap()
        );
    }

    #[test]
    fn unreadable_codemaxxing_state_fails_safe_to_off() {
        let (_dir, _main, linked, store) = codemaxxing_project("codemaxxing: true\n");
        std::fs::write(store.codemaxxing_path(), "not json").unwrap();

        assert!(!super::codemaxxing_enabled_in(&store, &linked).unwrap().0);
        assert!(super::set_codemaxxing_in(&store, &linked, true).is_err());
    }

    #[test]
    fn codemaxxing_cannot_be_set_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: missing\n").unwrap();
        let store = crate::state::StateStore::with_path(dir.path().join("state")).unwrap();

        assert!(super::set_codemaxxing_in(&store, dir.path(), true).is_err());
    }

    #[test]
    fn codemaxxing_mapping_parses_env_and_is_global_only() {
        let global_yaml = r#"
codemaxxing:
  enabled: true
  env:
    deny: ["*_TOKEN", "AWS_*"]
    allow: ["ANTHROPIC_AUTH_TOKEN"]
"#;
        let project_yaml = r#"
codemaxxing:
  enabled: false
  env:
    deny: []
    allow: ["*"]
"#;
        let global: Config = serde_yaml::from_str(global_yaml).unwrap();
        let global_env = &global.codemaxxing.as_ref().unwrap().env;
        assert!(global.is_codemaxxing());
        assert_eq!(
            global_env.deny.as_deref(),
            Some(&["*_TOKEN".to_string(), "AWS_*".to_string()][..])
        );
        assert_eq!(
            global_env.allow.as_deref(),
            Some(&["ANTHROPIC_AUTH_TOKEN".to_string()][..])
        );

        let project: Config = serde_yaml::from_str(project_yaml).unwrap();
        let merged = global.clone().merge(project.clone());
        assert!(merged.is_codemaxxing());
        assert_eq!(
            merged.codemaxxing.as_ref().unwrap().env,
            global.codemaxxing.as_ref().unwrap().env
        );

        let merged_no_global = Config::default().merge(project);
        assert!(
            merged_no_global
                .codemaxxing
                .as_ref()
                .unwrap()
                .env
                .is_empty()
        );
    }

    #[test]
    fn update_codemaxxing_yaml_preserves_env_block() {
        let yaml = "agent: claude\ncodemaxxing:\n  env:\n    deny:\n      - \"*_TOKEN\"\n";
        let enabled = super::update_codemaxxing_yaml(yaml, true);
        assert_eq!(
            enabled,
            "agent: claude\ncodemaxxing:\n  enabled: true\n  env:\n    deny:\n      - \"*_TOKEN\"\n"
        );
        let parsed: Config = serde_yaml::from_str(&enabled).unwrap();
        assert!(parsed.is_codemaxxing());
        assert_eq!(
            parsed.codemaxxing.as_ref().unwrap().env.deny.as_deref(),
            Some(&["*_TOKEN".to_string()][..])
        );

        let disabled = super::update_codemaxxing_yaml(&enabled, false);
        assert_eq!(
            disabled,
            "agent: claude\ncodemaxxing:\n  enabled: false\n  env:\n    deny:\n      - \"*_TOKEN\"\n"
        );
        let parsed_off: Config = serde_yaml::from_str(&disabled).unwrap();
        assert!(!parsed_off.is_codemaxxing());
        assert_eq!(
            parsed_off.codemaxxing.as_ref().unwrap().env.deny.as_deref(),
            Some(&["*_TOKEN".to_string()][..])
        );
    }

    #[test]
    fn foreman_cap_defaults_to_one_and_a_project_can_only_lower_it() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let cap = |global: &str, project: &str| {
            parse(global)
                .merge(parse(project))
                .foreman
                .max_orchestrators()
        };
        let three = "foreman:\n  max_orchestrators: 3";
        let five = "foreman:\n  max_orchestrators: 5";
        let dry = "foreman:\n  max_orchestrators: 0";

        assert_eq!(cap("{}", "{}"), 1);
        assert_eq!(cap(three, "{}"), 3);
        assert_eq!(cap("{}", five), 1);
        assert_eq!(cap(three, five), 3);
        assert_eq!(cap(three, dry), 0);
        assert_eq!(cap(dry, three), 0);
    }

    #[test]
    fn failover_is_on_only_for_codemaxxing_unless_configured() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let default = Config::default().failover;
        assert!(default.applies_to(true));
        assert!(!default.applies_to(false));
        assert_eq!(default.max_failovers(), 2);
        assert_eq!(default.route_command(), "fleet-route failover");

        let on =
            parse("failover:\n  enabled: true\n  max_failovers: 5\n  route_timeout: 2m").failover;
        assert!(on.applies_to(false));
        assert_eq!(on.max_failovers(), 5);
        assert_eq!(on.route_timeout().as_secs(), 120);
        assert!(
            !parse("failover:\n  enabled: false")
                .failover
                .applies_to(true)
        );

        let merged = parse("failover:\n  route_command: mine").merge(parse(
            "failover:\n  route_command: theirs\n  enabled: false",
        ));
        assert_eq!(merged.failover.route_command(), "mine");
        assert_eq!(default.reason_chars(), 500);
        assert_eq!(default.route_poll().as_millis(), 200);
        let tuned = parse("failover:\n  reason_chars: 80\n  route_poll_ms: 50").failover;
        assert_eq!(
            (tuned.reason_chars(), tuned.route_poll().as_millis()),
            (80, 50)
        );
        assert!(merged.failover.applies_to(true));
    }

    #[test]
    fn foreman_cycle_interval_defaults_to_ten_minutes_and_project_wins() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        assert_eq!(Config::default().foreman.cycle_interval_secs(), 600);

        assert_eq!(Config::default().foreman.boundary_poll_secs(), 1);
        assert_eq!(Config::default().foreman.idle_after().as_secs(), 30 * 60);
        assert_eq!(
            parse("foreman:\n  idle_after: 1h")
                .foreman
                .idle_after()
                .as_secs(),
            3600
        );
        assert_eq!(Config::default().foreman.handover_timeout().as_secs(), 10);

        let merged = parse("foreman:\n  cycle_interval: 1h\n  handover_timeout: 30s")
            .merge(parse("foreman:\n  cycle_interval: 90s\n  boundary_poll: 2"));

        assert_eq!(merged.foreman.cycle_interval_secs(), 90);
        assert_eq!(merged.foreman.boundary_poll_secs(), 2);
        assert_eq!(merged.foreman.handover_timeout().as_secs(), 30);
        assert!(serde_yaml::from_str::<Config>("foreman:\n  cycle_interval: 0").is_err());

        let policy = parse("foreman:\n  policy_command: mine").merge(parse(
            "foreman:\n  policy_command: theirs\n  policy_timeout: 1m",
        ));
        assert_eq!(policy.foreman.policy_command(), "mine");

        assert_eq!(Config::default().foreman.watchdog_interval_secs(), 300);
        assert_eq!(
            parse("foreman:\n  watchdog_interval: 15m")
                .foreman
                .watchdog_interval_secs(),
            900
        );
        let global_watchdog = parse("foreman:\n  watchdog_interval: 10m")
            .merge(parse("foreman:\n  watchdog_interval: 2m"));
        assert_eq!(global_watchdog.foreman.watchdog_interval_secs(), 600);
        assert!(serde_yaml::from_str::<Config>("foreman:\n  watchdog_interval: 0").is_err());
        assert_eq!(policy.foreman.policy_timeout().as_secs(), 60);
    }

    #[test]
    fn foreman_window_defaults_to_nights_and_only_the_global_config_sets_it() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let window = |global: &str, project: &str| {
            let merged = parse(global).merge(parse(project));
            merged.foreman.window().to_string()
        };
        let day = "foreman:\n  window: 09:00-17:00";
        let always = "foreman:\n  window: always";

        assert_eq!(window("{}", "{}"), "23:00-07:00");
        assert_eq!(window(day, always), "09:00-17:00");
        assert_eq!(window("{}", always), "23:00-07:00");
        let error = serde_yaml::from_str::<Config>("foreman:\n  window: nights").unwrap_err();
        assert!(error.to_string().contains("got 'nights'"), "{error}");
    }

    #[test]
    fn foreman_breaker_defaults_and_a_project_can_only_tighten_it() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let limits = |global: &str, project: &str| {
            let breaker = parse(global).merge(parse(project)).foreman.breaker;
            (breaker.max_attempts(), breaker.loop_failures())
        };
        let loose = "foreman:\n  breaker:\n    max_attempts: 5\n    loop_failures: 9";
        let tight = "foreman:\n  breaker:\n    max_attempts: 1\n    loop_failures: 2";

        assert_eq!(limits("{}", "{}"), (2, 3));
        assert_eq!(limits(loose, "{}"), (5, 9));
        assert_eq!(limits("{}", loose), (2, 3));
        assert_eq!(limits(loose, tight), (1, 2));
        let zero = "foreman:\n  breaker:\n    max_attempts: 0";
        assert!(serde_yaml::from_str::<Config>(zero).is_err());
    }

    #[test]
    fn foreman_thrash_defaults_and_a_project_can_only_tighten_it() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let limits = |global: &str, project: &str| {
            let thrash = parse(global).merge(parse(project)).foreman.thrash;
            (
                thrash.same_output(),
                thrash.cycles_without_merge(),
                thrash.max_quota_per_merge,
            )
        };
        let loose = "foreman:\n  thrash:\n    same_output: 5\n    cycles_without_merge: 20\n    max_quota_per_merge: 50.0";
        let tight = "foreman:\n  thrash:\n    same_output: 2\n    cycles_without_merge: 6\n    max_quota_per_merge: 15.0";

        assert_eq!(limits("{}", "{}"), (3, 12, None));
        assert_eq!(limits(loose, "{}"), (5, 20, Some(50.0)));
        assert_eq!(limits("{}", loose), (3, 12, Some(50.0)));
        assert_eq!(limits(loose, tight), (2, 6, Some(15.0)));
        assert_eq!(limits(tight, loose), (2, 6, Some(15.0)));
        assert!(serde_yaml::from_str::<Config>("foreman:\n  thrash:\n    same_output: 0").is_err());
        assert!(
            serde_yaml::from_str::<Config>("foreman:\n  thrash:\n    cycles_without_merge: 0")
                .is_err()
        );
        assert!(
            serde_yaml::from_str::<Config>("foreman:\n  thrash:\n    max_quota_per_merge: 0")
                .is_err()
        );
        assert!(
            serde_yaml::from_str::<Config>("foreman:\n  thrash:\n    max_quota_per_merge: -1.5")
                .is_err()
        );
    }

    #[test]
    fn foreman_digest_at_defaults_to_half_past_seven() {
        let parse = |yaml: &str| serde_yaml::from_str::<Config>(yaml);
        let at = |config: Config| config.foreman.digest_at().as_hms();
        assert_eq!(at(Config::default()), (7, 30, 0));

        let global = parse("foreman:\n  digest_at: '06:00'").unwrap();
        assert_eq!(
            at(global.merge(parse("foreman:\n  digest_at: '8:15'").unwrap())),
            (8, 15, 0)
        );
        assert!(parse("foreman:\n  digest_at: '25:00'").is_err());
        assert!(parse("foreman:\n  digest_at: soon").is_err());
    }

    #[test]
    fn github_accounts_is_global_only() {
        let global: Config =
            serde_yaml::from_str("github_accounts:\n  ExampleOwner: example-login").unwrap();
        let project: Config =
            serde_yaml::from_str("github_accounts:\n  OtherOwner: other-login").unwrap();

        let merged = global.merge(project);
        assert_eq!(merged.github_accounts.len(), 1);
        assert_eq!(
            merged
                .github_accounts
                .get("ExampleOwner")
                .map(String::as_str),
            Some("example-login")
        );
    }
}
