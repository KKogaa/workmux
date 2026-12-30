use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

use crate::git::GitStatus;
use crate::github::{BranchQueryOutcome, PrListEntry};
use crate::workflow::types::WorktreeInfo;

use super::super::diff::DiffView;

pub enum AppEvent {
    UsageOutput(Result<String, String>),
    UsageQuota(Result<Vec<super::quota::QuotaPool>, String>),
    CostsData(super::costs::CostsFetchResult),
    /// With the time it was read, because it can wait while the dashboard is busy.
    Terminal(crossterm::event::Event, std::time::Instant),
    GitStatus(PathBuf, GitStatus),
    GithubStatus(PathBuf, BranchQueryOutcome),
    WorktreeList(Vec<WorktreeInfo>),
    WorktreeLog(PathBuf, String),
    RemoveWorktreeResult(
        PathBuf,
        Result<crate::workflow::types::RemoveResult, String>,
    ),
    AddWorktreeResult(Result<String, String>),
    AddWorktreePrList(u64, Result<Vec<PrListEntry>, String>),
    ResurrectPlan(u64, Vec<crate::workflow::resurrect::ResurrectCandidate>),
    ResurrectProgress(usize, usize, String),
    ResurrectComplete(Vec<crate::workflow::resurrect::ResurrectItemOutcome>),
    SweepProgressUpdate(usize, usize, String),
    WebPanel(super::super::web_panel::WebPanelResult),
    Bots(Result<super::super::bots::Loaded, String>),
    BotJob(String, super::super::foreman_panel::ForemanResult),
    /// A change to a chat bot's trigger ended: the bot's id, the trigger's, and what happened.
    TriggerJob(String, String, Result<Option<&'static str>, String>),
    BotForm(Result<super::bot_form::Saved, super::bot_form::FormError>),
    BotFormRepos(Vec<PathBuf>, Result<Vec<super::bot_form::RepoRow>, String>),
    BotRemoved(
        String,
        Result<super::bot_form::Saved, super::bot_form::FormError>,
    ),
    SweepComplete(Result<SweepOutcome, String>),
    RemotePreview(String, Result<String, String>),
    ChatStarted(super::chat::ChatId, Result<super::chat::ChatReady, String>),
    RemoteDiff(
        String,
        bool,
        Result<crate::remote::agents::CachedDiff, String>,
    ),
    BrokerConnected,
    BrokerDisconnected,
    BrokerEvent(crate::events::EventEnvelope),
    BrokerResyncRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepOutcome {
    pub completed: usize,
    pub scheduled: usize,
}

use clap::ValueEnum;
use ratatui::layout::Rect;

/// Which tab is active in the dashboard
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DashboardTab {
    #[default]
    Agents,
    Graph,
    Bots,
    Worktrees,
    Usage,
    Costs,
    Chat,
}

impl DashboardTab {
    pub fn next(self, has_usage: bool, has_costs: bool, has_chat: bool) -> Self {
        let after_costs = if has_chat {
            DashboardTab::Chat
        } else {
            DashboardTab::Agents
        };
        let after_usage = if has_costs {
            DashboardTab::Costs
        } else {
            after_costs
        };
        match self {
            DashboardTab::Agents => DashboardTab::Graph,
            DashboardTab::Graph => DashboardTab::Bots,
            DashboardTab::Bots => DashboardTab::Worktrees,
            DashboardTab::Worktrees if has_usage => DashboardTab::Usage,
            DashboardTab::Worktrees => after_usage,
            DashboardTab::Usage => after_usage,
            DashboardTab::Costs => after_costs,
            DashboardTab::Chat => DashboardTab::Agents,
        }
    }

    /// Like `next`, but skips Worktrees when that tab is hidden.
    pub fn next_visible(
        self,
        has_worktrees: bool,
        has_usage: bool,
        has_costs: bool,
        has_chat: bool,
    ) -> Self {
        let next = self.next(has_usage, has_costs, has_chat);
        if next == DashboardTab::Worktrees && !has_worktrees {
            next.next(has_usage, has_costs, has_chat)
        } else {
            next
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            DashboardTab::Agents => "Agents",
            DashboardTab::Graph => "Graph",
            DashboardTab::Bots => "Bots",
            DashboardTab::Worktrees => "Worktrees",
            DashboardTab::Usage => "Usage",
            DashboardTab::Costs => "Costs",
            DashboardTab::Chat => "Chat",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MouseRowId {
    Agent(String),
    Recoverable(crate::workflow::resurrect::RecoverableKey),
    Worktree(PathBuf),
    Cost(usize),
    Bot(super::super::bots::NodeId),
}

#[derive(Debug, Clone)]
pub struct MouseRowClick {
    pub id: MouseRowId,
    pub at: Instant,
}

#[derive(Debug, Default, PartialEq)]
pub enum ViewMode {
    #[default]
    Dashboard,
    Diff(Box<DiffView>),
}

pub struct SweepCandidate {
    pub handle: String,
    pub path: PathBuf,
    pub reason: SweepReason,
    pub is_dirty: bool,
    pub selected: bool,
}

#[derive(Clone)]
pub enum SweepReason {
    PrMerged,
    PrClosed,
    UpstreamGone,
    MergedLocally,
}

impl SweepReason {
    pub fn label(&self) -> &'static str {
        match self {
            SweepReason::PrMerged => "PR merged",
            SweepReason::PrClosed => "PR closed",
            SweepReason::UpstreamGone => "upstream gone",
            SweepReason::MergedLocally => "merged locally",
        }
    }
}

pub struct SweepState {
    pub candidates: Vec<SweepCandidate>,
    pub cursor: usize,
}

pub struct ResurrectProgress {
    pub current: usize,
    pub total: usize,
    pub label: String,
}

pub struct SweepProgress {
    pub total: usize,
    pub current: usize,
    pub handle: String,
}

pub struct ProjectEntry {
    pub name: String,
    pub path: PathBuf,
}

pub struct ProjectPicker {
    pub projects: Vec<ProjectEntry>,
    pub cursor: usize,
    pub filter: String,
    pub current_name: Option<String>,
}

impl ProjectPicker {
    pub fn filtered(&self) -> Vec<usize> {
        if self.filter.is_empty() {
            return (0..self.projects.len()).collect();
        }
        let lower = self.filter.to_lowercase();
        self.projects
            .iter()
            .enumerate()
            .filter(|(_, p)| p.name.to_lowercase().contains(&lower))
            .map(|(i, _)| i)
            .collect()
    }
}

pub struct BaseBranchPicker {
    pub branches: Vec<String>,
    pub cursor: usize,
    pub filter: String,
    pub current_base: Option<String>,
    pub worktree_branch: String,
    pub repo_path: PathBuf,
}

impl BaseBranchPicker {
    pub fn filtered(&self) -> Vec<usize> {
        if self.filter.is_empty() {
            return (0..self.branches.len()).collect();
        }
        let lower = self.filter.to_lowercase();
        self.branches
            .iter()
            .enumerate()
            .filter(|(_, b)| b.to_lowercase().contains(&lower))
            .map(|(i, _)| i)
            .collect()
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum AddWorktreeMode {
    #[default]
    Branch,
    Pr,
}

pub enum PrListState {
    Loading,
    Loaded { prs: Vec<PrListEntry> },
    Error { message: String },
}

pub struct AddWorktreeState {
    pub branches: Vec<String>,
    pub occupied_branches: std::collections::HashSet<String>,
    pub cursor: usize,
    pub filter: String,
    pub tab_prefix: Option<String>,
    pub base_branch: String,
    pub editing_base: bool,
    pub base_filter: String,
    pub base_tab_prefix: Option<String>,
    pub repo_path: PathBuf,
    pub mode: AddWorktreeMode,
    pub pr_list: Option<PrListState>,
    pub pr_request_counter: u64,
}

pub struct BranchCompletion {
    pub branch: String,
    pub picker_cursor: Option<usize>,
}

pub fn cycle_branch_completion(
    branches: &[String],
    tab_prefix: &mut Option<String>,
    filter: &mut String,
    exclude_branches: Option<&HashSet<String>>,
) -> Option<BranchCompletion> {
    if tab_prefix.is_none() {
        *tab_prefix = Some(filter.clone());
    }

    let prefix = tab_prefix.as_deref().unwrap_or(filter.as_str());
    let lower = prefix.to_lowercase();

    let candidates: Vec<usize> = branches
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            fuzzy_match(&lower, &b.to_lowercase())
                && exclude_branches.is_none_or(|ex| !ex.contains(*b))
        })
        .map(|(i, _)| i)
        .collect();
    if candidates.is_empty() {
        return None;
    }

    let current_pos = candidates.iter().position(|&idx| branches[idx] == *filter);

    let next = match current_pos {
        Some(pos) => (pos + 1) % candidates.len(),
        None => 0,
    };

    let branch = branches[candidates[next]].clone();
    Some(BranchCompletion {
        branch,
        picker_cursor: exclude_branches.map(|_| next + 1),
    })
}

pub enum AddWorktreeJob {
    CreateBranch {
        name: String,
        base_branch: Option<String>,
    },
    CheckoutPr {
        pr_number: u32,
    },
}

pub fn fuzzy_match(query: &str, target: &str) -> bool {
    let mut target_chars = target.chars();
    for qc in query.chars() {
        if !target_chars.any(|tc| tc == qc) {
            return false;
        }
    }
    true
}

impl AddWorktreeState {
    pub fn filtered(&self) -> Vec<usize> {
        let text = self.tab_prefix.as_deref().unwrap_or(&self.filter);
        let matches: Vec<usize> = if text.is_empty() {
            (0..self.branches.len()).collect()
        } else {
            let lower = text.to_lowercase();
            self.branches
                .iter()
                .enumerate()
                .filter(|(_, b)| fuzzy_match(&lower, &b.to_lowercase()))
                .map(|(i, _)| i)
                .collect()
        };

        let mut available: Vec<usize> = Vec::new();
        let mut occupied: Vec<usize> = Vec::new();
        for idx in matches {
            if self.occupied_branches.contains(&self.branches[idx]) {
                occupied.push(idx);
            } else {
                available.push(idx);
            }
        }
        available.extend(occupied);
        available
    }

    pub fn selectable_count(&self) -> usize {
        let filtered = self.filtered();
        filtered
            .iter()
            .take_while(|&&idx| !self.occupied_branches.contains(&self.branches[idx]))
            .count()
    }

    pub fn detected_pr_number(&self) -> Option<u32> {
        let text = self.filter.trim();
        let digits = text.strip_prefix('#').unwrap_or(text);
        if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            digits.parse().ok()
        } else {
            None
        }
    }

    pub fn filtered_prs(&self) -> Vec<usize> {
        let prs = match &self.pr_list {
            Some(PrListState::Loaded { prs, .. }) => prs,
            _ => return Vec::new(),
        };
        if self.filter.is_empty() {
            return (0..prs.len()).collect();
        }
        let lower = self.filter.to_lowercase();
        prs.iter()
            .enumerate()
            .filter(|(_, pr)| {
                fuzzy_match(&lower, &pr.title.to_lowercase())
                    || fuzzy_match(&lower, &pr.head_ref_name.to_lowercase())
                    || pr.number.to_string().contains(&lower)
                    || fuzzy_match(&lower, &pr.author.to_lowercase())
            })
            .map(|(i, _)| i)
            .collect()
    }
}

pub struct PaletteCommand {
    pub label: &'static str,
    pub key_hint: &'static str,
    pub action: super::super::actions::Action,
}

pub struct CommandPaletteState {
    pub commands: Vec<PaletteCommand>,
    pub filter: String,
    pub cursor: usize,
}

impl CommandPaletteState {
    pub fn move_next(&mut self) {
        let count = self.filtered().len();
        if count > 0 {
            self.cursor = (self.cursor + 1).min(count - 1);
        }
    }

    pub fn move_previous(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn push_filter_char(&mut self, c: char) {
        self.filter.push(c);
        self.cursor = 0;
    }

    pub fn delete_char(&mut self) {
        self.filter.pop();
        self.cursor = 0;
    }

    pub fn delete_word(&mut self) {
        let trimmed = self.filter.trim_end();
        if let Some(pos) = trimmed.rfind(' ') {
            self.filter.truncate(pos + 1);
        } else {
            self.filter.clear();
        }
        self.cursor = 0;
    }

    pub fn clear_filter(&mut self) {
        self.filter.clear();
        self.cursor = 0;
    }

    pub fn selected_action(&self) -> Option<super::super::actions::Action> {
        self.filtered()
            .get(self.cursor)
            .map(|&idx| self.commands[idx].action.clone())
    }

    pub fn filtered(&self) -> Vec<usize> {
        if self.filter.is_empty() {
            return (0..self.commands.len()).collect();
        }
        let query = self.filter.to_lowercase();
        let mut scored: Vec<(usize, i32)> = self
            .commands
            .iter()
            .enumerate()
            .filter_map(|(i, cmd)| {
                let target = cmd.label.to_lowercase();
                fuzzy_score(&query, &target).map(|score| (i, score))
            })
            .collect();
        scored.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
        scored.into_iter().map(|(i, _)| i).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowContextKind {
    Agent,
    Worktree,
}

pub struct RowContextMenu {
    pub kind: RowContextKind,
    pub commands: Vec<PaletteCommand>,
    pub cursor: usize,
    pub column: u16,
    pub row: u16,
}

impl RowContextMenu {
    pub fn move_next(&mut self) {
        if !self.commands.is_empty() {
            self.cursor = (self.cursor + 1).min(self.commands.len() - 1);
        }
    }

    pub fn move_previous(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn selected_action(&self) -> Option<super::super::actions::Action> {
        self.commands
            .get(self.cursor)
            .map(|command| command.action.clone())
    }

    pub fn action_for_hint(&self, hint: &str) -> Option<super::super::actions::Action> {
        self.commands
            .iter()
            .find(|command| command.key_hint == hint)
            .map(|command| command.action.clone())
    }

    pub fn area(&self, terminal: Rect) -> Rect {
        let content_width = self
            .commands
            .iter()
            .map(|command| 4 + command.label.len() + command.key_hint.len())
            .max()
            .unwrap_or(20);
        let width = (content_width as u16 + 2).clamp(24, 48).min(terminal.width);
        let height = (self.commands.len() as u16 + 2).min(terminal.height);
        let x = self
            .column
            .min(terminal.right().saturating_sub(width))
            .max(terminal.x);
        let y = self
            .row
            .min(terminal.bottom().saturating_sub(height))
            .max(terminal.y);
        Rect::new(x, y, width, height)
    }

    pub fn item_at(&self, terminal: Rect, column: u16, row: u16) -> Option<usize> {
        let area = self.area(terminal);
        let inner = Rect::new(
            area.x.saturating_add(1),
            area.y.saturating_add(1),
            area.width.saturating_sub(2),
            area.height.saturating_sub(2),
        );
        if column < inner.x || column >= inner.right() || row < inner.y || row >= inner.bottom() {
            return None;
        }
        let index = usize::from(row - inner.y);
        (index < self.commands.len()).then_some(index)
    }
}

fn fuzzy_score(query: &str, target: &str) -> Option<i32> {
    if target.starts_with(query) {
        return Some(1000 + query.len() as i32);
    }
    let words: Vec<&str> = target.split_whitespace().collect();
    for word in &words {
        if word.starts_with(query) {
            return Some(800 + query.len() as i32);
        }
    }
    if target.contains(query) {
        return Some(500 + query.len() as i32);
    }
    let mut target_chars = target.chars().peekable();
    let mut score = 0i32;
    let mut matched = 0;
    let mut prev_matched = false;
    for qc in query.chars() {
        let mut found = false;
        for tc in target_chars.by_ref() {
            if tc == qc {
                matched += 1;
                if prev_matched {
                    score += 5;
                }
                prev_matched = true;
                found = true;
                break;
            }
            prev_matched = false;
        }
        if !found {
            return None;
        }
    }
    if matched == query.len() {
        Some(score + matched as i32)
    } else {
        None
    }
}

pub struct RemovePlan {
    pub handle: String,
    pub path: PathBuf,
    pub is_dirty: bool,
    pub is_unmerged: bool,
    pub keep_branch: bool,
    pub force_armed: bool,
}

#[derive(Default)]
pub struct WorktreeRemovals {
    pending: HashSet<PathBuf>,
    completed: HashSet<PathBuf>,
}

impl WorktreeRemovals {
    pub fn contains(&self, path: &std::path::Path) -> bool {
        self.pending.contains(path)
    }

    pub fn start(&mut self, path: PathBuf) -> bool {
        self.pending.insert(path)
    }

    pub fn finish(&mut self, path: &std::path::Path, removed: bool) {
        self.pending.remove(path);
        if removed {
            self.completed.insert(path.to_path_buf());
        }
    }

    pub fn filter_snapshot(&mut self, worktrees: &mut Vec<WorktreeInfo>) {
        self.completed
            .retain(|path| worktrees.iter().any(|wt| wt.path == *path));
        worktrees.retain(|wt| !self.completed.contains(&wt.path));
    }
}

#[cfg(test)]
mod removal_tests {
    use super::*;

    fn worktree(path: &str) -> WorktreeInfo {
        WorktreeInfo {
            repo_key: "/repo/.git".into(),
            handle: "feature".into(),
            branch: "feature".into(),
            path: path.into(),
            is_main: false,
            mode: crate::config::MuxMode::Window,
            has_mux_window: false,
            has_unmerged: false,
            pr_info: None,
            agent_status: None,
            created_at: None,
            base_branch: None,
        }
    }

    #[test]
    fn removal_tracks_paths_and_rejects_duplicates() {
        let mut state = WorktreeRemovals::default();
        let first = PathBuf::from("/repo-a/feature");
        let second = PathBuf::from("/repo-b/feature");
        assert!(state.start(first.clone()));
        assert!(!state.start(first.clone()));
        assert!(state.start(second.clone()));
        state.finish(&first, false);
        assert!(!state.contains(&first));
        assert!(state.contains(&second));
        assert!(state.start(first));
    }

    #[test]
    fn completed_removal_suppresses_stale_snapshots_until_absent() {
        let mut state = WorktreeRemovals::default();
        let wt = worktree("/repo/feature");
        state.start(wt.path.clone());
        state.finish(&wt.path, true);
        let mut stale = vec![wt.clone()];
        state.filter_snapshot(&mut stale);
        assert!(stale.is_empty());
        state.filter_snapshot(&mut Vec::new());
        let mut recreated = vec![wt];
        state.filter_snapshot(&mut recreated);
        assert_eq!(recreated.len(), 1);
    }

    #[test]
    fn failed_or_scheduled_removal_keeps_the_row() {
        let mut state = WorktreeRemovals::default();
        let wt = worktree("/repo/feature");
        state.start(wt.path.clone());
        state.finish(&wt.path, false);
        let mut snapshot = vec![wt];
        state.filter_snapshot(&mut snapshot);
        assert_eq!(snapshot.len(), 1);
        assert!(!state.contains(&snapshot[0].path));
    }

    #[test]
    fn dashboard_tab_cycles_with_and_without_usage_and_costs_tabs() {
        assert_eq!(
            DashboardTab::Agents.next(false, false, false),
            DashboardTab::Graph
        );
        assert_eq!(
            DashboardTab::Graph.next(false, false, false),
            DashboardTab::Bots
        );
        assert_eq!(
            DashboardTab::Bots.next(false, false, false),
            DashboardTab::Worktrees
        );
        assert_eq!(
            DashboardTab::Worktrees.next(false, false, false),
            DashboardTab::Agents
        );
        assert_eq!(
            DashboardTab::Usage.next(false, false, false),
            DashboardTab::Agents
        );
        assert_eq!(
            DashboardTab::Agents.next_visible(false, false, false, false),
            DashboardTab::Graph
        );
        assert_eq!(
            DashboardTab::Bots.next_visible(false, true, true, false),
            DashboardTab::Usage
        );
        assert_eq!(
            DashboardTab::Bots.next_visible(false, false, true, false),
            DashboardTab::Costs
        );
        assert_eq!(
            DashboardTab::Bots.next_visible(true, false, false, false),
            DashboardTab::Worktrees
        );
        assert_eq!(
            DashboardTab::Costs.next(false, false, false),
            DashboardTab::Agents
        );

        assert_eq!(
            DashboardTab::Worktrees.next(true, false, false),
            DashboardTab::Usage
        );
        assert_eq!(
            DashboardTab::Usage.next(true, false, false),
            DashboardTab::Agents
        );

        assert_eq!(
            DashboardTab::Worktrees.next(false, true, false),
            DashboardTab::Costs
        );
        assert_eq!(
            DashboardTab::Costs.next(false, true, false),
            DashboardTab::Agents
        );

        assert_eq!(
            DashboardTab::Worktrees.next(true, true, false),
            DashboardTab::Usage
        );
        assert_eq!(
            DashboardTab::Usage.next(true, true, false),
            DashboardTab::Costs
        );
        assert_eq!(
            DashboardTab::Costs.next(true, true, false),
            DashboardTab::Agents
        );

        assert_eq!(
            DashboardTab::Costs.next(true, true, true),
            DashboardTab::Chat
        );
        assert_eq!(
            DashboardTab::Chat.next(true, true, true),
            DashboardTab::Agents
        );
        assert_eq!(
            DashboardTab::Usage.next(true, false, true),
            DashboardTab::Chat
        );
        assert_eq!(
            DashboardTab::Worktrees.next(false, false, true),
            DashboardTab::Chat
        );
    }
}
