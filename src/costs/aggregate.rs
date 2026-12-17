use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use clap::ValueEnum;
use serde::Serialize;

use crate::multiplexer::AgentStatus;

use super::ledger::{RunRecord, RunUsage, canonical_ledger_path};
use super::parse::{normalize_harness, parse_iso8601_secs};
use super::source::{CostEntry, CostReport, CostWindow};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum GroupBy {
    #[default]
    #[value(name = "run")]
    Run,
    #[value(name = "task")]
    Task,
    #[value(name = "project")]
    Project,
    #[value(name = "agent")]
    Agent,
    #[value(name = "model")]
    Model,
    #[value(name = "effort")]
    Effort,
}

impl GroupBy {
    pub fn next(self) -> Self {
        match self {
            GroupBy::Run => GroupBy::Task,
            GroupBy::Task => GroupBy::Project,
            GroupBy::Project => GroupBy::Agent,
            GroupBy::Agent => GroupBy::Model,
            GroupBy::Model => GroupBy::Effort,
            GroupBy::Effort => GroupBy::Run,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            GroupBy::Run => "runs",
            GroupBy::Task => "task",
            GroupBy::Project => "project",
            GroupBy::Agent => "agent",
            GroupBy::Model => "model",
            GroupBy::Effort => "effort",
        }
    }

    pub fn column_header(self) -> &'static str {
        match self {
            GroupBy::Run => "Run",
            GroupBy::Task => "Task",
            GroupBy::Project => "Project",
            GroupBy::Agent => "Agent",
            GroupBy::Model => "Model",
            GroupBy::Effort => "Effort",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct TokenTotals {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl TokenTotals {
    pub fn total(self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    pub fn cache_total(self) -> u64 {
        self.cache_read.saturating_add(self.cache_write)
    }

    pub fn add(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CostAccumulator {
    known_usd: f64,
    priced_count: usize,
    unpriced_count: usize,
}

impl CostAccumulator {
    pub fn add_entry(&mut self, cost_usd: Option<f64>) {
        match cost_usd {
            Some(usd) => {
                self.known_usd += usd;
                self.priced_count += 1;
            }
            None => {
                self.unpriced_count += 1;
            }
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.known_usd += other.known_usd;
        self.priced_count += other.priced_count;
        self.unpriced_count += other.unpriced_count;
    }

    pub fn finish(self) -> CostSummary {
        if self.unpriced_count == 0 {
            CostSummary::Known(self.known_usd)
        } else if self.priced_count == 0 {
            CostSummary::Unknown
        } else {
            CostSummary::Partial(self.known_usd)
        }
    }

    pub fn finish_average(self, total_runs: usize, unpriced_runs: usize) -> CostSummary {
        if total_runs == 0 {
            return CostSummary::Known(0.0);
        }
        if self.unpriced_count == 0 {
            return CostSummary::Known(self.known_usd / total_runs as f64);
        }
        let priced_runs = total_runs.saturating_sub(unpriced_runs);
        if self.priced_count == 0 || priced_runs == 0 {
            CostSummary::Unknown
        } else {
            CostSummary::Partial(self.known_usd / priced_runs as f64)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CostSummary {
    Known(f64),
    Partial(f64),
    Unknown,
}

impl CostSummary {
    pub fn cost_usd(self) -> Option<f64> {
        match self {
            CostSummary::Known(usd) | CostSummary::Partial(usd) => Some(usd),
            CostSummary::Unknown => None,
        }
    }

    pub fn has_unknown_price(self) -> bool {
        !matches!(self, CostSummary::Known(_))
    }

    pub fn format_display(self) -> String {
        match self {
            CostSummary::Known(usd) => format_usd(usd),
            CostSummary::Partial(usd) => format!("{}+", format_usd(usd)),
            CostSummary::Unknown => "n/a".to_string(),
        }
    }

    fn sort_key(self, tokens: u64) -> (u8, i64, u64) {
        match self {
            CostSummary::Known(usd) | CostSummary::Partial(usd) if usd > 0.0 => {
                (0, -((usd * 1_000_000.0).round() as i64), u64::MAX - tokens)
            }
            CostSummary::Unknown => (1, 0, u64::MAX - tokens),
            CostSummary::Known(_) | CostSummary::Partial(_) => (2, 0, u64::MAX - tokens),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SubagentBreakdown {
    pub name: String,
    pub is_main: bool,
    pub sessions: u64,
    pub tokens: TokenTotals,
    pub cost_usd: Option<f64>,
    pub has_unknown_price: bool,
    #[serde(skip_serializing)]
    pub cost: CostSummary,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunCostRow {
    pub id: String,
    pub project: String,
    pub branch: String,
    pub worktree_path: PathBuf,
    pub agent: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub label: Option<String>,
    pub agent_command: Option<String>,
    pub status: String,
    pub is_live: bool,
    pub started_at: u64,
    pub ended_at: Option<u64>,
    pub duration_secs: u64,
    pub sessions: u64,
    pub tokens: TokenTotals,
    pub cost_usd: Option<f64>,
    pub has_unknown_price: bool,
    #[serde(skip_serializing)]
    pub cost: CostSummary,
    #[serde(skip_serializing)]
    cost_acc: CostAccumulator,
    #[serde(skip_serializing)]
    shares_unassigned: bool,
    pub subagents: Vec<SubagentBreakdown>,
}

#[derive(Debug, Clone)]
pub struct GroupRunRef {
    pub project: String,
    pub branch: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub tokens: TokenTotals,
    pub cost: CostSummary,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupCostRow {
    pub key: String,
    pub runs: usize,
    pub sessions: u64,
    pub tokens: TokenTotals,
    pub cost_usd: Option<f64>,
    pub avg_cost_usd: Option<f64>,
    pub has_unknown_price: bool,
    #[serde(skip_serializing)]
    pub total_cost: CostSummary,
    #[serde(skip_serializing)]
    pub avg_cost: CostSummary,
    pub subagents: Vec<SubagentBreakdown>,
    #[serde(skip_serializing)]
    pub top_runs: Vec<GroupRunRef>,
}

#[derive(Debug, Clone)]
pub struct CostView {
    pub runs: Vec<RunCostRow>,
    pub groups: Vec<GroupCostRow>,
    pub total_runs: usize,
    pub total_tokens: TokenTotals,
    pub total_cost: CostSummary,
    pub unassigned: UnassignedCost,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnassignedCost {
    pub entries: usize,
    pub sessions: u64,
    pub tokens: TokenTotals,
    pub cost_usd: Option<f64>,
    pub has_unknown_price: bool,
    #[serde(skip_serializing)]
    cost_acc: CostAccumulator,
}

impl Default for UnassignedCost {
    fn default() -> Self {
        Self {
            entries: 0,
            sessions: 0,
            tokens: TokenTotals::default(),
            cost_usd: Some(0.0),
            has_unknown_price: false,
            cost_acc: CostAccumulator::default(),
        }
    }
}

struct PreparedEntry {
    canon_cwd: PathBuf,
    first_at: Option<u64>,
    last_at: Option<u64>,
}

enum EntryMatch {
    Unmatched,
    Matched(usize),
    Ambiguous(Vec<usize>),
}

#[derive(Default)]
struct UnassignedAcc {
    entries: usize,
    sessions: u64,
    tokens: TokenTotals,
    cost_acc: CostAccumulator,
}

impl UnassignedAcc {
    fn add_entry(&mut self, entry: &CostEntry) {
        self.entries += 1;
        self.sessions = self.sessions.saturating_add(entry.sessions);
        self.tokens.add(entry_tokens(entry));
        self.cost_acc.add_entry(entry.cost_usd);
    }

    fn finish(self) -> UnassignedCost {
        let cost = self.cost_acc.finish();
        UnassignedCost {
            entries: self.entries,
            sessions: self.sessions,
            tokens: self.tokens,
            cost_usd: cost.cost_usd(),
            has_unknown_price: cost.has_unknown_price(),
            cost_acc: self.cost_acc,
        }
    }
}

#[derive(Default)]
struct SubagentAcc {
    is_main: bool,
    sessions: u64,
    tokens: TokenTotals,
    cost: CostAccumulator,
    models: BTreeSet<String>,
}

impl SubagentAcc {
    fn add_entry(&mut self, entry: &CostEntry) {
        self.sessions = self.sessions.saturating_add(entry.sessions);
        self.tokens.add(entry_tokens(entry));
        self.cost.add_entry(entry.cost_usd);
        if let Some(model) = entry.model.as_deref().filter(|m| !m.trim().is_empty()) {
            self.models.insert(model.to_string());
        }
    }

    fn merge(&mut self, other: &SubagentBreakdown) {
        self.is_main = self.is_main || other.is_main;
        self.sessions = self.sessions.saturating_add(other.sessions);
        self.tokens.add(other.tokens);
        match other.cost {
            CostSummary::Known(usd) => {
                if other.tokens.total() > 0 || usd > 0.0 || other.sessions > 0 {
                    self.cost.add_entry(Some(usd));
                }
            }
            CostSummary::Partial(usd) => {
                self.cost.add_entry(Some(usd));
                self.cost.add_entry(None);
            }
            CostSummary::Unknown => {
                self.cost.add_entry(None);
            }
        }
        for model in &other.models {
            self.models.insert(model.clone());
        }
    }

    fn finish(self, name: String) -> SubagentBreakdown {
        let cost = self.cost.finish();
        SubagentBreakdown {
            name,
            is_main: self.is_main,
            sessions: self.sessions,
            tokens: self.tokens,
            cost_usd: cost.cost_usd(),
            has_unknown_price: cost.has_unknown_price(),
            cost,
            models: self.models.into_iter().collect(),
        }
    }
}

/// The ids of the runs descending from `root`, which need not have a run itself.
pub fn runs_under(runs: &[RunRecord], root: &str) -> HashSet<String> {
    let parents: HashMap<&str, &str> = runs
        .iter()
        .filter_map(|run| Some((run.id.as_str(), run.parent_run_id.as_deref()?)))
        .collect();
    runs.iter()
        .filter(|run| {
            std::iter::successors(run.parent_run_id.as_deref(), |id| parents.get(id).copied())
                .take(runs.len())
                .any(|id| id == root)
        })
        .map(|run| run.id.clone())
        .collect()
}

pub fn aggregate_costs(
    runs: &[RunRecord],
    report: Option<&CostReport>,
    live_statuses: &HashMap<PathBuf, AgentStatus>,
    window: CostWindow,
    group_by: GroupBy,
    now: u64,
) -> CostView {
    aggregate_costs_of(runs, None, report, live_statuses, window, group_by, now)
}

/// [`aggregate_costs`] listing and totalling only the runs in `only`. Every run still
/// takes part in matching usage, so no run is charged with another's.
pub fn aggregate_costs_of(
    runs: &[RunRecord],
    only: Option<&HashSet<String>>,
    report: Option<&CostReport>,
    live_statuses: &HashMap<PathBuf, AgentStatus>,
    window: CostWindow,
    group_by: GroupBy,
    now: u64,
) -> CostView {
    let selected = |idx: usize| only.is_none_or(|ids| ids.contains(&runs[idx].id));
    let norm_paths: Vec<PathBuf> = runs
        .iter()
        .map(|run| canonical_ledger_path(&run.worktree_path))
        .collect();
    let unique_paths: Vec<&PathBuf> = collect_unique_paths(&norm_paths);

    let mut entries_by_run: Vec<Vec<&CostEntry>> = vec![Vec::new(); runs.len()];
    let mut unassigned_acc = UnassignedAcc::default();
    let mut shares_unassigned = vec![false; runs.len()];
    if let Some(report) = report {
        for entry in &report.entries {
            let prepared = prepare_entry(entry);
            match match_entry_to_run(&prepared, runs, &norm_paths, &unique_paths) {
                EntryMatch::Matched(run_idx) => entries_by_run[run_idx].push(entry),
                EntryMatch::Ambiguous(candidates) => {
                    if candidates.iter().all(|&idx| selected(idx)) {
                        unassigned_acc.add_entry(entry);
                    }
                    candidates
                        .into_iter()
                        .for_each(|idx| shares_unassigned[idx] = true);
                }
                EntryMatch::Unmatched => {}
            }
        }
    }

    let cutoff = window.duration_secs().map(|secs| now.saturating_sub(secs));
    let mut run_rows = Vec::new();
    let mut total_tokens = TokenTotals::default();
    let mut total_cost_acc = CostAccumulator::default();

    for (idx, run) in runs.iter().enumerate() {
        let matched = &entries_by_run[idx];
        if !selected(idx) || !run_in_window(run, matched.len(), cutoff) {
            continue;
        }
        let recorded = run.usage.as_ref().filter(|_| !shares_unassigned[idx]);
        let mut row = build_run_row(
            run,
            &norm_paths[idx],
            matched,
            recorded.filter(|_| matched.is_empty()),
            report.is_some(),
            live_statuses,
            now,
        );
        row.shares_unassigned = shares_unassigned[idx];
        total_tokens.add(row.tokens);
        total_cost_acc.merge(row.cost_acc);
        run_rows.push(row);
    }

    let unassigned = unassigned_acc.finish();
    total_tokens.add(unassigned.tokens);
    total_cost_acc.merge(unassigned.cost_acc);

    run_rows.sort_by(|a, b| {
        a.cost
            .sort_key(a.tokens.total())
            .cmp(&b.cost.sort_key(b.tokens.total()))
            .then_with(|| b.started_at.cmp(&a.started_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    let groups = if group_by == GroupBy::Run {
        Vec::new()
    } else {
        build_group_rows(&run_rows, group_by)
    };

    CostView {
        total_runs: run_rows.len(),
        total_tokens,
        total_cost: total_cost_acc.finish(),
        unassigned,
        runs: run_rows,
        groups,
    }
}

fn collect_unique_paths(paths: &[PathBuf]) -> Vec<&PathBuf> {
    let mut seen = BTreeSet::new();
    let mut unique = Vec::new();
    for path in paths {
        if seen.insert(path) {
            unique.push(path);
        }
    }
    unique
}

fn prepare_entry(entry: &CostEntry) -> PreparedEntry {
    PreparedEntry {
        canon_cwd: canonical_ledger_path(&entry.cwd),
        first_at: entry.first_at.as_deref().and_then(parse_iso8601_secs),
        last_at: entry.last_at.as_deref().and_then(parse_iso8601_secs),
    }
}

fn match_entry_to_run(
    prepared: &PreparedEntry,
    runs: &[RunRecord],
    norm_paths: &[PathBuf],
    unique_paths: &[&PathBuf],
) -> EntryMatch {
    let deepest_path = unique_paths
        .iter()
        .copied()
        .filter(|wt| prepared.canon_cwd.starts_with(wt))
        .max_by_key(|wt| wt.components().count());
    let Some(deepest_path) = deepest_path else {
        return EntryMatch::Unmatched;
    };

    let candidates: Vec<usize> = runs
        .iter()
        .enumerate()
        .filter(|(idx, _)| norm_paths[*idx] == *deepest_path)
        .filter_map(|(idx, run)| entry_time_overlap(prepared, run).map(|_| idx))
        .collect();
    match candidates.as_slice() {
        [] => EntryMatch::Unmatched,
        [run_idx] => EntryMatch::Matched(*run_idx),
        _ => EntryMatch::Ambiguous(candidates),
    }
}

pub(super) fn run_usages(runs: &[RunRecord], report: &CostReport) -> HashMap<String, RunUsage> {
    let view = aggregate_costs(
        runs,
        Some(report),
        &HashMap::new(),
        CostWindow::All,
        GroupBy::Run,
        0,
    );
    view.runs
        .into_iter()
        .filter(|row| !row.shares_unassigned && !row.subagents.is_empty())
        .map(|row| {
            let usage = RunUsage {
                input: row.tokens.input,
                output: row.tokens.output,
                cache_read: row.tokens.cache_read,
                cache_write: row.tokens.cache_write,
                cost_usd: row.cost_usd,
                price_known: !row.has_unknown_price,
            };
            (row.id, usage)
        })
        .collect()
}

fn entry_time_overlap(prepared: &PreparedEntry, run: &RunRecord) -> Option<u64> {
    let entry_start = prepared.first_at.or(prepared.last_at);
    let entry_end = prepared.last_at.or(prepared.first_at);
    let (Some(e_start), Some(e_end)) = (entry_start, entry_end) else {
        return Some(0);
    };
    let (e_start, e_end) = if e_start <= e_end {
        (e_start, e_end)
    } else {
        (e_end, e_start)
    };
    let run_start = run.started_at;
    let run_end = run.ended_at.unwrap_or(u64::MAX);
    if e_end < run_start || e_start > run_end {
        return None;
    }
    let overlap_start = e_start.max(run_start);
    let overlap_end = e_end.min(run_end);
    Some(overlap_end.saturating_sub(overlap_start).saturating_add(1))
}

fn run_in_window(run: &RunRecord, matched_entries: usize, cutoff: Option<u64>) -> bool {
    let Some(cutoff) = cutoff else {
        return true;
    };
    if matched_entries > 0 || run.ended_at.is_none() || run.started_at >= cutoff {
        return true;
    }
    run.ended_at.is_some_and(|end| end >= cutoff)
}

fn entry_tokens(entry: &CostEntry) -> TokenTotals {
    TokenTotals {
        input: entry.input,
        output: entry.output,
        cache_read: entry.cache_read,
        cache_write: entry.cache_write,
    }
}

fn usage_tokens(usage: &RunUsage) -> TokenTotals {
    TokenTotals {
        input: usage.input,
        output: usage.output,
        cache_read: usage.cache_read,
        cache_write: usage.cache_write,
    }
}

fn add_usage_cost(cost_acc: &mut CostAccumulator, usage: &RunUsage) {
    if let Some(usd) = usage.cost_usd {
        cost_acc.add_entry(Some(usd));
    }
    if !usage.price_known {
        cost_acc.add_entry(None);
    }
}

fn build_run_row(
    run: &RunRecord,
    canon_path: &Path,
    matched: &[&CostEntry],
    recorded: Option<&RunUsage>,
    has_cost_report: bool,
    live_statuses: &HashMap<PathBuf, AgentStatus>,
    now: u64,
) -> RunCostRow {
    let mut tokens = TokenTotals::default();
    let mut cost_acc = CostAccumulator::default();
    if let Some(usage) = recorded {
        tokens.add(usage_tokens(usage));
        add_usage_cost(&mut cost_acc, usage);
    } else if !has_cost_report {
        cost_acc.add_entry(None);
    }
    let mut sessions = 0u64;
    let mut subagent_map: BTreeMap<String, SubagentAcc> = BTreeMap::new();

    for entry in matched {
        tokens.add(entry_tokens(entry));
        cost_acc.add_entry(entry.cost_usd);
        sessions = sessions.saturating_add(entry.sessions);

        let is_main = entry
            .subagent
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty);
        let key = if is_main {
            "main".to_string()
        } else {
            entry
                .subagent
                .as_deref()
                .unwrap_or("main")
                .trim()
                .to_string()
        };
        let acc = subagent_map.entry(key).or_default();
        acc.is_main = acc.is_main || is_main;
        acc.add_entry(entry);
    }

    let subagents = finish_subagents(subagent_map);
    let cost = cost_acc.finish();
    let live_status = (run.ended_at.is_none())
        .then(|| find_live_status(live_statuses, canon_path))
        .flatten();
    let is_live = run.ended_at.is_none();
    let status = resolve_run_status(live_status, run.last_status.as_deref(), is_live);
    let duration_secs = run.ended_at.unwrap_or(now).saturating_sub(run.started_at);

    let dominant_entry = matched
        .iter()
        .copied()
        .max_by_key(|entry| (entry.subagent.is_none(), entry_tokens(entry).total()));
    let harness = run.harness.clone().or_else(|| {
        dominant_entry
            .and_then(|e| e.harness.as_deref())
            .and_then(|h| normalize_harness(h).or_else(|| Some(h.to_string())))
    });
    let model = run.model.clone().or_else(|| {
        dominant_entry
            .and_then(|e| e.model.as_deref())
            .filter(|m| !m.trim().is_empty())
            .map(str::to_string)
    });

    RunCostRow {
        id: run.id.clone(),
        project: run.project.clone(),
        branch: run.branch.clone(),
        worktree_path: canon_path.to_path_buf(),
        agent: run.agent.clone(),
        harness,
        model,
        effort: run.effort.clone(),
        label: run.label.clone(),
        agent_command: run.agent_command.clone(),
        status,
        is_live,
        started_at: run.started_at,
        ended_at: run.ended_at,
        duration_secs,
        sessions,
        tokens,
        cost_usd: cost.cost_usd(),
        has_unknown_price: cost.has_unknown_price(),
        cost,
        cost_acc,
        shares_unassigned: false,
        subagents,
    }
}

fn find_live_status(
    live_statuses: &HashMap<PathBuf, AgentStatus>,
    worktree_path: &Path,
) -> Option<AgentStatus> {
    if let Some(status) = live_statuses.get(worktree_path) {
        return Some(*status);
    }
    live_statuses
        .iter()
        .filter(|(agent_path, _)| agent_path.starts_with(worktree_path))
        .max_by_key(|(agent_path, _)| agent_path.components().count())
        .map(|(_, status)| *status)
}

fn resolve_run_status(
    live: Option<AgentStatus>,
    last_status: Option<&str>,
    is_live: bool,
) -> String {
    if let Some(status) = live {
        return status.name().to_string();
    }
    if let Some(status) = last_status.filter(|s| !s.trim().is_empty()) {
        return status.to_string();
    }
    if is_live {
        "live".to_string()
    } else {
        "ended".to_string()
    }
}

fn finish_subagents(map: BTreeMap<String, SubagentAcc>) -> Vec<SubagentBreakdown> {
    let mut list: Vec<SubagentBreakdown> = map
        .into_iter()
        .map(|(name, acc)| acc.finish(name))
        .collect();
    list.sort_by(|a, b| {
        b.is_main
            .cmp(&a.is_main)
            .then_with(|| {
                a.cost
                    .sort_key(a.tokens.total())
                    .cmp(&b.cost.sort_key(b.tokens.total()))
            })
            .then_with(|| a.name.cmp(&b.name))
    });
    list
}

fn group_key_for(run: &RunCostRow, group_by: GroupBy) -> String {
    match group_by {
        GroupBy::Run => run.id.clone(),
        GroupBy::Task => run.branch.clone(),
        GroupBy::Project => run.project.clone(),
        GroupBy::Agent => run.agent.clone().unwrap_or_else(|| "unknown".to_string()),
        GroupBy::Model => run.model.clone().unwrap_or_else(|| "unknown".to_string()),
        GroupBy::Effort => run.effort.clone().unwrap_or_else(|| "unknown".to_string()),
    }
}

#[derive(Default)]
struct GroupAcc {
    run_count: usize,
    unpriced_runs: usize,
    sessions: u64,
    tokens: TokenTotals,
    cost_acc: CostAccumulator,
    subagents: BTreeMap<String, SubagentAcc>,
    top_runs: Vec<GroupRunRef>,
}

fn build_group_rows(runs: &[RunCostRow], group_by: GroupBy) -> Vec<GroupCostRow> {
    let mut grouped: BTreeMap<String, GroupAcc> = BTreeMap::new();

    for run in runs {
        let key = group_key_for(run, group_by);
        let acc = grouped.entry(key).or_default();
        acc.run_count += 1;
        if run.cost == CostSummary::Unknown {
            acc.unpriced_runs += 1;
        }
        acc.sessions = acc.sessions.saturating_add(run.sessions);
        acc.tokens.add(run.tokens);
        acc.cost_acc.merge(run.cost_acc);
        merge_subagents(&mut acc.subagents, &run.subagents);
        if acc.top_runs.len() < 8 {
            acc.top_runs.push(GroupRunRef {
                project: run.project.clone(),
                branch: run.branch.clone(),
                agent: run.agent.clone(),
                model: run.model.clone(),
                tokens: run.tokens,
                cost: run.cost,
            });
        }
    }

    let mut rows: Vec<GroupCostRow> = grouped
        .into_iter()
        .map(|(key, acc)| {
            let total_cost = acc.cost_acc.finish();
            let avg_cost = acc
                .cost_acc
                .finish_average(acc.run_count, acc.unpriced_runs);
            GroupCostRow {
                key,
                runs: acc.run_count,
                sessions: acc.sessions,
                tokens: acc.tokens,
                cost_usd: total_cost.cost_usd(),
                avg_cost_usd: avg_cost.cost_usd(),
                has_unknown_price: total_cost.has_unknown_price(),
                total_cost,
                avg_cost,
                subagents: finish_subagents(acc.subagents),
                top_runs: acc.top_runs,
            }
        })
        .collect();

    rows.sort_by(|a, b| {
        a.total_cost
            .sort_key(a.tokens.total())
            .cmp(&b.total_cost.sort_key(b.tokens.total()))
            .then_with(|| b.runs.cmp(&a.runs))
            .then_with(|| a.key.cmp(&b.key))
    });
    rows
}

fn merge_subagents(aggregate: &mut BTreeMap<String, SubagentAcc>, subagents: &[SubagentBreakdown]) {
    for subagent in subagents {
        aggregate
            .entry(subagent.name.clone())
            .or_default()
            .merge(subagent);
    }
}

pub fn format_usd(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

pub fn format_tokens_compact(count: u64) -> String {
    if count >= 1_000_000_000 {
        format!("{:.1}B", count as f64 / 1_000_000_000.0)
    } else if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 100_000 {
        format!("{}k", count / 1_000)
    } else if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

pub fn format_tokens_triple(tokens: &TokenTotals) -> String {
    if tokens.total() == 0 {
        return "0".to_string();
    }
    format!(
        "{}/{}/{}",
        format_tokens_compact(tokens.input),
        format_tokens_compact(tokens.output),
        format_tokens_compact(tokens.cache_total()),
    )
}

pub fn format_duration_compact(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3_600 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m{s:02}s")
        }
    } else if secs < 86_400 {
        let h = secs / 3_600;
        let m = (secs % 3_600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h{m:02}m")
        }
    } else {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3_600;
        if h == 0 {
            format!("{d}d")
        } else {
            format!("{d}d{h}h")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_run(
        id: &str,
        project: &str,
        branch: &str,
        path: &str,
        meta: (Option<&str>, Option<&str>, Option<&str>, Option<&str>),
        times: (u64, Option<u64>),
    ) -> RunRecord {
        let (agent, harness, model, effort) = meta;
        let (started_at, ended_at) = times;
        RunRecord {
            id: id.into(),
            parent_run_id: None,
            project: project.into(),
            repo: None,
            worktree_path: PathBuf::from(path),
            branch: branch.into(),
            handle: Some(branch.into()),
            label: None,
            agent_command: None,
            harness: harness.map(str::to_string),
            model: model.map(str::to_string),
            effort: effort.map(str::to_string),
            agent: agent.map(str::to_string),
            workmux_version: None,
            started_at,
            ended_at,
            last_status: Some("done".into()),
            end_source: None,
            usage: None,
        }
    }

    fn make_entry(
        cwd: &str,
        meta: (Option<&str>, Option<&str>, Option<&str>),
        times: (Option<&str>, Option<&str>),
        tokens: (u64, u64, u64),
        cost_usd: Option<f64>,
    ) -> CostEntry {
        let (harness, model, subagent) = meta;
        let (first_at, last_at) = times;
        let (input, output, cache_read) = tokens;
        CostEntry {
            cwd: PathBuf::from(cwd),
            harness: harness.map(str::to_string),
            model: model.map(str::to_string),
            subagent: subagent.map(str::to_string),
            sessions: 1,
            first_at: first_at.map(str::to_string),
            last_at: last_at.map(str::to_string),
            input,
            output,
            cache_read,
            cache_write: 0,
            cost_usd,
        }
    }

    #[test]
    fn joins_by_canonical_prefix_and_time_range_on_reused_path() {
        let runs = vec![
            make_run(
                "r1",
                "app",
                "feat-1",
                "/repos/app__worktrees/shared",
                (
                    Some("developer"),
                    Some("claude-code"),
                    Some("sonnet"),
                    Some("medium"),
                ),
                (1_700_000_000, Some(1_700_001_000)),
            ),
            make_run(
                "r2",
                "app",
                "feat-2",
                "/repos/app__worktrees/shared",
                (
                    Some("reviewer"),
                    Some("claude-code"),
                    Some("opus"),
                    Some("high"),
                ),
                (1_700_002_000, Some(1_700_003_000)),
            ),
            make_run(
                "r-parent",
                "app",
                "main",
                "/repos/app",
                (
                    Some("developer"),
                    Some("claude-code"),
                    Some("sonnet"),
                    Some("medium"),
                ),
                (1_700_000_000, Some(1_700_005_000)),
            ),
            make_run(
                "r-nested",
                "app",
                "nested",
                "/repos/app/worktrees/nested",
                (
                    Some("developer"),
                    Some("claude-code"),
                    Some("sonnet"),
                    Some("medium"),
                ),
                (1_700_000_000, Some(1_700_005_000)),
            ),
        ];

        let report = CostReport {
            schema_version: 1,
            entries: vec![
                make_entry(
                    "/repos/app__worktrees/shared/src",
                    (Some("claude-code"), Some("claude-sonnet-5-5"), None),
                    (Some("2023-11-14T22:15:00Z"), Some("2023-11-14T22:25:00Z")),
                    (1000, 500, 200),
                    Some(1.50),
                ),
                make_entry(
                    "/repos/app__worktrees/shared",
                    (
                        Some("claude-code"),
                        Some("claude-opus-5-5"),
                        Some("Explore"),
                    ),
                    (Some("2023-11-14T22:50:00Z"), Some("2023-11-14T22:55:00Z")),
                    (3000, 1000, 0),
                    Some(4.00),
                ),
                make_entry(
                    "/repos/app/worktrees/nested/pkg",
                    (Some("claude-code"), Some("claude-sonnet-5-5"), None),
                    (Some("2023-11-14T22:20:00Z"), Some("2023-11-14T22:21:00Z")),
                    (200, 100, 0),
                    Some(0.50),
                ),
                make_entry(
                    "/repos/app__worktrees/shared",
                    (Some("claude-code"), Some("claude-sonnet-5-5"), None),
                    (Some("2023-11-14T21:00:00Z"), Some("2023-11-14T21:05:00Z")),
                    (9999, 9999, 0),
                    Some(99.00),
                ),
            ],
        };

        let view = aggregate_costs(
            &runs,
            Some(&report),
            &HashMap::new(),
            CostWindow::All,
            GroupBy::Run,
            1_700_005_000,
        );

        let by_id: HashMap<&str, &RunCostRow> =
            view.runs.iter().map(|r| (r.id.as_str(), r)).collect();
        assert_eq!(by_id["r1"].cost, CostSummary::Known(1.50));
        assert_eq!(by_id["r1"].tokens.input, 1000);
        assert_eq!(by_id["r2"].cost, CostSummary::Known(4.00));
        assert_eq!(by_id["r2"].subagents.len(), 1);
        assert_eq!(by_id["r2"].subagents[0].name, "Explore");
        assert_eq!(by_id["r-nested"].cost, CostSummary::Known(0.50));
        assert_eq!(by_id["r-parent"].cost, CostSummary::Known(0.0));
        assert_eq!(by_id["r-parent"].tokens.total(), 0);
        assert_eq!(view.unassigned.entries, 0);

        assert_eq!(view.runs[0].id, "r2");
        assert_eq!(view.runs[1].id, "r1");
        assert_eq!(view.runs[2].id, "r-nested");
        assert_eq!(view.runs[3].id, "r-parent");
    }

    #[test]
    fn keeps_usage_spanning_reused_worktree_runs_unassigned() {
        let runs = vec![
            make_run(
                "r1",
                "app",
                "feat-1",
                "/repos/app__worktrees/shared",
                (Some("developer"), Some("claude-code"), Some("sonnet"), None),
                (1_700_000_000, Some(1_700_000_200)),
            ),
            make_run(
                "r2",
                "app",
                "feat-2",
                "/repos/app__worktrees/shared",
                (Some("developer"), Some("claude-code"), Some("sonnet"), None),
                (1_700_000_300, Some(1_700_000_500)),
            ),
        ];
        let report = CostReport {
            schema_version: 1,
            entries: vec![make_entry(
                "/repos/app__worktrees/shared",
                (Some("claude-code"), Some("sonnet"), None),
                (Some("2023-11-14T22:15:00Z"), Some("2023-11-14T22:20:00Z")),
                (1000, 500, 200),
                Some(1.50),
            )],
        };

        let view = aggregate_costs(
            &runs,
            Some(&report),
            &HashMap::new(),
            CostWindow::All,
            GroupBy::Run,
            1_700_000_500,
        );

        assert!(view.runs.iter().all(|run| run.tokens.total() == 0));
        assert_eq!(view.unassigned.entries, 1);
        assert_eq!(view.unassigned.tokens.input, 1000);
        assert_eq!(view.unassigned.cost_usd, Some(1.50));
        assert_eq!(view.total_tokens.input, 1000);
        assert_eq!(view.total_cost, CostSummary::Known(1.50));
        let serialized = serde_json::to_value(&view.unassigned).unwrap();
        assert_eq!(serialized["entries"], 1);
        assert_eq!(serialized["tokens"]["input"], 1000);
        assert_eq!(serialized["cost_usd"], 1.50);
    }

    #[test]
    fn grouping_computes_totals_averages_unknown_prices_and_zero_usage() {
        let runs = vec![
            make_run(
                "r1",
                "proj-a",
                "task-1",
                "/w/1",
                (
                    Some("developer"),
                    Some("claude-code"),
                    Some("sonnet"),
                    Some("medium"),
                ),
                (1000, Some(1200)),
            ),
            make_run(
                "r2",
                "proj-a",
                "task-2",
                "/w/2",
                (
                    Some("developer"),
                    Some("claude-code"),
                    Some("sonnet"),
                    Some("medium"),
                ),
                (1000, Some(1300)),
            ),
            make_run(
                "r3",
                "proj-b",
                "task-3",
                "/w/3",
                (
                    Some("reviewer"),
                    Some("opencode"),
                    Some("glm-5.4"),
                    Some("high"),
                ),
                (1000, Some(1400)),
            ),
            make_run(
                "r4",
                "proj-b",
                "task-4",
                "/w/4",
                (Some("tech-lead"), Some("claude-code"), Some("opus"), None),
                (1000, Some(1500)),
            ),
        ];

        let report = CostReport {
            schema_version: 1,
            entries: vec![
                make_entry(
                    "/w/1",
                    (Some("claude-code"), Some("sonnet"), None),
                    (None, None),
                    (1000, 500, 0),
                    Some(2.00),
                ),
                make_entry(
                    "/w/1",
                    (Some("claude-code"), Some("sonnet"), Some("reviewer")),
                    (None, None),
                    (200, 100, 0),
                    Some(0.40),
                ),
                make_entry(
                    "/w/2",
                    (Some("claude-code"), Some("sonnet"), None),
                    (None, None),
                    (500, 500, 0),
                    Some(1.60),
                ),
                make_entry(
                    "/w/3",
                    (Some("opencode"), Some("glm-5.4"), None),
                    (None, None),
                    (4000, 1000, 0),
                    None,
                ),
            ],
        };

        let by_agent = aggregate_costs(
            &runs,
            Some(&report),
            &HashMap::new(),
            CostWindow::All,
            GroupBy::Agent,
            2000,
        );
        assert_eq!(by_agent.groups.len(), 3);

        assert_eq!(by_agent.groups[0].key, "developer");
        assert_eq!(by_agent.groups[0].runs, 2);
        assert_eq!(by_agent.groups[0].total_cost, CostSummary::Known(4.00));
        assert_eq!(by_agent.groups[0].avg_cost, CostSummary::Known(2.00));
        assert_eq!(by_agent.groups[0].tokens.input, 1700);
        assert_eq!(by_agent.groups[0].subagents.len(), 2);
        assert_eq!(by_agent.groups[0].subagents[0].name, "main");
        assert_eq!(by_agent.groups[0].subagents[1].name, "reviewer");

        assert_eq!(by_agent.groups[1].key, "reviewer");
        assert_eq!(by_agent.groups[1].total_cost, CostSummary::Unknown);
        assert_eq!(by_agent.groups[1].avg_cost, CostSummary::Unknown);
        assert_eq!(by_agent.groups[1].total_cost.format_display(), "n/a");
        assert_eq!(by_agent.groups[1].cost_usd, None);

        assert_eq!(by_agent.groups[2].key, "tech-lead");
        assert_eq!(by_agent.groups[2].tokens.total(), 0);
        assert_eq!(by_agent.groups[2].total_cost, CostSummary::Known(0.0));
        assert_eq!(format_tokens_triple(&by_agent.groups[2].tokens), "0");

        let by_effort = aggregate_costs(
            &runs,
            Some(&report),
            &HashMap::new(),
            CostWindow::All,
            GroupBy::Effort,
            2000,
        );
        assert!(
            by_effort
                .groups
                .iter()
                .any(|g| g.key == "unknown" && g.runs == 1)
        );
    }

    #[test]
    fn missing_cost_report_shows_unknown_price_without_usage() {
        let runs = vec![make_run(
            "r1",
            "project",
            "task",
            "/w/1",
            (Some("developer"), None, None, None),
            (1000, Some(1100)),
        )];
        let view = aggregate_costs(
            &runs,
            None,
            &HashMap::new(),
            CostWindow::All,
            GroupBy::Run,
            1200,
        );

        assert_eq!(view.runs[0].tokens.total(), 0);
        assert_eq!(view.runs[0].cost, CostSummary::Unknown);
        assert_eq!(view.total_cost, CostSummary::Unknown);
    }

    #[test]
    fn group_by_cycles_all_six_dimensions() {
        let mut g = GroupBy::Run;
        let mut seen = Vec::new();
        for _ in 0..6 {
            seen.push(g);
            g = g.next();
        }
        assert_eq!(
            seen,
            vec![
                GroupBy::Run,
                GroupBy::Task,
                GroupBy::Project,
                GroupBy::Agent,
                GroupBy::Model,
                GroupBy::Effort,
            ]
        );
        assert_eq!(g, GroupBy::Run);
    }

    fn recorded_run(path: &str, cost_usd: Option<f64>, price_known: bool) -> RunRecord {
        let meta = (None, None, None, None);
        let mut run = make_run(path, "app", "feat", path, meta, (100, Some(200)));
        run.usage = Some(RunUsage {
            input: 1,
            output: 2,
            cache_read: 3,
            cache_write: 4,
            cost_usd,
            price_known,
        });
        run
    }

    fn view_of(runs: &[RunRecord], report: Option<&CostReport>) -> CostView {
        let live = HashMap::new();
        aggregate_costs(runs, report, &live, CostWindow::All, GroupBy::Run, 300)
    }

    #[test]
    fn recorded_usage_fills_runs_the_report_no_longer_has() {
        let runs = [
            recorded_run("/a", Some(1.25), true),
            recorded_run("/b", None, false),
        ];

        let view = view_of(&runs, None);

        assert_eq!(view.total_tokens.total(), 20);
        assert_eq!(view.total_cost, CostSummary::Partial(1.25));
    }

    #[test]
    fn recorded_usage_is_not_added_to_an_unassigned_entry() {
        let mut second = recorded_run("/a", None, false);
        second.id = "second".into();
        second.usage = None;
        second.started_at = 201;
        second.ended_at = None;
        let runs = [recorded_run("/a", Some(1.25), true), second];
        let report = CostReport {
            schema_version: 1,
            entries: vec![make_entry(
                "/a",
                (None, None, None),
                (None, None),
                (1, 2, 3),
                Some(2.0),
            )],
        };

        let view = view_of(&runs, Some(&report));

        assert_eq!(view.total_cost, CostSummary::Known(2.0));
    }
}
