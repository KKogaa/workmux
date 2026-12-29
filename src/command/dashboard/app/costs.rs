use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use ratatui::widgets::TableState;

use crate::costs::{
    CostReport, CostSummary, CostView, CostWindow, GroupBy, GroupCostRow, RunCostRow, RunRecord,
    TokenTotals, UnassignedCost, aggregate_costs, canonical_ledger_path, load_ledger_with_backfill,
    now_unix_secs, run_cost_command,
};
use crate::multiplexer::AgentStatus;

use super::App;
use super::types::AppEvent;
use super::usage::format_local_hhmmss;

pub struct CostsFetchResult {
    pub window: CostWindow,
    pub runs: Vec<RunRecord>,
    pub report: Result<CostReport, String>,
}

struct CachedReport {
    report: CostReport,
    clock: String,
    fetched_at: Instant,
}

pub struct CostsState {
    pub group_by: GroupBy,
    pub window: CostWindow,
    pub runs: Vec<RunRecord>,
    pub has_loaded: bool,
    pub last_error: Option<String>,
    pub view: CostView,
    pub table_state: TableState,
    pub selected_key: Option<String>,
    pub detail_scroll: usize,
    pub detail_line_count: usize,
    pub detail_viewport_height: u16,
    cached_reports: HashMap<CostWindow, CachedReport>,
    last_run_by_window: HashMap<CostWindow, Instant>,
    is_running: Arc<AtomicBool>,
    pending_refresh: bool,
}

impl Default for CostsState {
    fn default() -> Self {
        Self {
            group_by: GroupBy::Run,
            window: CostWindow::Month,
            runs: Vec::new(),
            has_loaded: false,
            last_error: None,
            view: CostView {
                runs: Vec::new(),
                groups: Vec::new(),
                total_runs: 0,
                total_tokens: TokenTotals::default(),
                total_cost: CostSummary::Known(0.0),
                unassigned: UnassignedCost::default(),
            },
            table_state: TableState::default(),
            selected_key: None,
            detail_scroll: 0,
            detail_line_count: 0,
            detail_viewport_height: 0,
            cached_reports: HashMap::new(),
            last_run_by_window: HashMap::new(),
            is_running: Arc::new(AtomicBool::new(false)),
            pending_refresh: false,
        }
    }
}

impl CostsState {
    pub fn is_running(&self) -> bool {
        self.is_running.load(Ordering::Relaxed)
    }

    pub fn last_updated(&self) -> Option<(&str, Instant)> {
        self.cached_reports
            .get(&self.window)
            .map(|entry| (entry.clock.as_str(), entry.fetched_at))
    }

    pub fn has_cached_report(&self) -> bool {
        self.cached_reports.contains_key(&self.window)
    }

    pub fn row_count(&self) -> usize {
        if self.group_by == GroupBy::Run {
            self.view.runs.len()
        } else {
            self.view.groups.len()
        }
    }

    pub fn selected_run(&self) -> Option<&RunCostRow> {
        if self.group_by != GroupBy::Run {
            return None;
        }
        self.table_state
            .selected()
            .and_then(|idx| self.view.runs.get(idx))
    }

    pub fn selected_group(&self) -> Option<&GroupCostRow> {
        if self.group_by == GroupBy::Run {
            return None;
        }
        self.table_state
            .selected()
            .and_then(|idx| self.view.groups.get(idx))
    }

    pub fn row_key(&self, index: usize) -> Option<String> {
        if self.group_by == GroupBy::Run {
            self.view.runs.get(index).map(|row| row.id.clone())
        } else {
            self.view.groups.get(index).map(|row| row.key.clone())
        }
    }

    pub fn select_row(&mut self, index: usize) {
        let count = self.row_count();
        if count == 0 {
            self.table_state.select(None);
            self.selected_key = None;
            self.detail_scroll = 0;
            return;
        }
        let clamped = index.min(count - 1);
        let new_key = self.row_key(clamped);
        if new_key != self.selected_key {
            self.detail_scroll = 0;
        }
        self.table_state.select(Some(clamped));
        self.selected_key = new_key;
    }

    pub fn move_next(&mut self) {
        let count = self.row_count();
        if count == 0 {
            return;
        }
        let next = match self.table_state.selected() {
            Some(idx) if idx + 1 < count => idx + 1,
            _ => 0,
        };
        self.select_row(next);
    }

    pub fn move_previous(&mut self) {
        let count = self.row_count();
        if count == 0 {
            return;
        }
        let prev = match self.table_state.selected() {
            Some(0) | None => count - 1,
            Some(idx) => idx - 1,
        };
        self.select_row(prev);
    }

    pub fn scroll_detail_up(&mut self, lines: usize) {
        self.detail_scroll = self.detail_scroll.saturating_sub(lines);
    }

    pub fn scroll_detail_down(&mut self, lines: usize) {
        let max_scroll = self
            .detail_line_count
            .saturating_sub(self.detail_viewport_height as usize);
        self.detail_scroll = self.detail_scroll.saturating_add(lines).min(max_scroll);
    }

    pub fn apply_result(
        &mut self,
        result: CostsFetchResult,
        live_statuses: &HashMap<PathBuf, AgentStatus>,
        now: u64,
    ) -> bool {
        self.has_loaded = true;
        self.runs = result.runs;
        match result.report {
            Ok(report) => {
                self.cached_reports.insert(
                    result.window,
                    CachedReport {
                        report,
                        clock: format_local_hhmmss(SystemTime::now()),
                        fetched_at: Instant::now(),
                    },
                );
                if result.window == self.window {
                    self.last_error = None;
                }
            }
            Err(err) => {
                if result.window == self.window {
                    self.last_error = Some(err);
                }
            }
        }
        self.recompute(live_statuses, now);
        std::mem::take(&mut self.pending_refresh)
    }

    pub fn recompute(&mut self, live_statuses: &HashMap<PathBuf, AgentStatus>, now: u64) {
        let report = self
            .cached_reports
            .get(&self.window)
            .map(|cached| &cached.report);
        self.view = aggregate_costs(
            &self.runs,
            report,
            live_statuses,
            self.window,
            self.group_by,
            now,
        );
        self.restore_selection();
    }

    fn restore_selection(&mut self) {
        let count = self.row_count();
        if count == 0 {
            self.table_state.select(None);
            self.selected_key = None;
            self.detail_scroll = 0;
            return;
        }
        let matched = self.selected_key.as_deref().and_then(|key| {
            if self.group_by == GroupBy::Run {
                self.view.runs.iter().position(|row| row.id == key)
            } else {
                self.view.groups.iter().position(|row| row.key == key)
            }
        });
        let idx = matched.unwrap_or_else(|| {
            self.table_state
                .selected()
                .map(|prev| prev.min(count - 1))
                .unwrap_or(0)
        });
        self.table_state.select(Some(idx));
        self.selected_key = self.row_key(idx);
    }

    fn is_due(&self, window: CostWindow, interval: Duration) -> bool {
        self.last_run_by_window
            .get(&window)
            .is_none_or(|at| at.elapsed() >= interval)
    }
}

impl App {
    pub fn has_costs_tab(&self) -> bool {
        self.config.costs.command().is_some()
    }

    pub(super) fn maybe_spawn_costs_fetch(&mut self) {
        if !self.has_costs_tab() {
            return;
        }
        let interval = Duration::from_secs(self.config.costs.interval());
        if self.costs.is_due(self.costs.window, interval) {
            self.spawn_costs_fetch();
        }
    }

    pub fn refresh_costs_now(&mut self) {
        self.spawn_costs_fetch();
    }

    pub fn costs_next(&mut self) {
        self.costs.move_next();
    }

    pub fn costs_previous(&mut self) {
        self.costs.move_previous();
    }

    pub fn select_costs_row(&mut self, index: usize) {
        self.costs.select_row(index);
    }

    pub fn cycle_costs_group_by(&mut self) {
        self.costs.group_by = self.costs.group_by.next();
        self.costs.selected_key = None;
        self.costs.detail_scroll = 0;
        let live = self.live_status_map();
        self.costs.recompute(&live, now_unix_secs());
    }

    pub fn cycle_costs_window(&mut self) {
        self.costs.window = self.costs.window.next_dashboard();
        self.costs.last_error = None;
        self.costs.detail_scroll = 0;
        let live = self.live_status_map();
        self.costs.recompute(&live, now_unix_secs());
        self.maybe_spawn_costs_fetch();
    }

    pub(super) fn apply_costs_event(&mut self, result: CostsFetchResult) {
        let live = self.live_status_map();
        let should_refetch = self.costs.apply_result(result, &live, now_unix_secs());
        if should_refetch {
            self.spawn_costs_fetch();
        }
    }

    pub(super) fn refresh_costs_live_statuses(&mut self) {
        if !self.has_costs_tab() || !self.costs.has_loaded {
            return;
        }
        let live = self.live_status_map();
        self.costs.recompute(&live, now_unix_secs());
    }

    fn live_status_map(&self) -> HashMap<PathBuf, AgentStatus> {
        let mut map = HashMap::new();
        for agent in &self.all_agents {
            if agent.remote.is_some() {
                continue;
            }
            if let Some(status) = agent.status {
                let root = crate::workflow::find_worktree_root(&agent.path)
                    .unwrap_or_else(|| agent.path.clone());
                map.insert(canonical_ledger_path(&root), status);
            }
        }
        map
    }

    fn spawn_costs_fetch(&mut self) {
        let Some(command) = self.config.costs.command() else {
            return;
        };
        if self
            .costs
            .is_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            self.costs.pending_refresh = true;
            return;
        }
        let window = self.costs.window;
        self.costs.last_run_by_window.insert(window, Instant::now());
        self.costs.pending_refresh = false;

        let command = command.to_string();
        let costs_config = self.config.costs.clone();
        let tx = self.event_tx.clone();
        let running = self.costs.is_running.clone();
        let last_runs = self.costs.runs.clone();
        std::thread::spawn(move || {
            struct ResetFlag(Arc<AtomicBool>);
            impl ResetFlag {
                fn clear(&self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            impl Drop for ResetFlag {
                fn drop(&mut self) {
                    self.clear();
                }
            }
            let _reset = ResetFlag(running);
            let runs = match load_ledger_with_backfill() {
                Ok(runs) => runs,
                Err(error) => {
                    _reset.clear();
                    let _ = tx.send(AppEvent::CostsData(CostsFetchResult {
                        window,
                        runs: last_runs,
                        report: Err(format!("failed to load run ledger: {error}")),
                    }));
                    return;
                }
            };
            let report = run_cost_command(&command, window, &costs_config);
            _reset.clear();
            let _ = tx.send(AppEvent::CostsData(CostsFetchResult {
                window,
                runs,
                report,
            }));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::costs::source::CostEntry;

    fn sample_runs() -> Vec<RunRecord> {
        vec![
            RunRecord {
                id: "r1".into(),
                parent_run_id: None,
                project: "workmux".into(),
                repo: None,
                worktree_path: PathBuf::from("/w/1"),
                branch: "feat/one".into(),
                handle: Some("feat-one".into()),
                label: Some("developer · sonnet/medium".into()),
                agent_command: None,
                harness: Some("claude-code".into()),
                model: Some("sonnet".into()),
                effort: Some("medium".into()),
                agent: Some("developer".into()),
                workmux_version: None,
                started_at: 1000,
                ended_at: Some(1300),
                last_status: Some("done".into()),
                spawned_by: None,
                bot: None,
                title: None,
                end_source: None,
                usage: None,
            },
            RunRecord {
                id: "r2".into(),
                parent_run_id: None,
                project: "workmux".into(),
                repo: None,
                worktree_path: PathBuf::from("/w/2"),
                branch: "feat/two".into(),
                handle: Some("feat-two".into()),
                label: Some("reviewer · opus/high".into()),
                agent_command: None,
                harness: Some("claude-code".into()),
                model: Some("opus".into()),
                effort: Some("high".into()),
                agent: Some("reviewer".into()),
                workmux_version: None,
                started_at: 1100,
                ended_at: Some(1500),
                last_status: Some("done".into()),
                spawned_by: None,
                bot: None,
                title: None,
                end_source: None,
                usage: None,
            },
        ]
    }

    fn sample_report() -> CostReport {
        CostReport {
            schema_version: 1,
            entries: vec![
                CostEntry {
                    cwd: PathBuf::from("/w/1"),
                    harness: Some("claude-code".into()),
                    model: Some("sonnet".into()),
                    subagent: None,
                    sessions: 1,
                    first_at: None,
                    last_at: None,
                    input: 1000,
                    output: 500,
                    cache_read: 0,
                    cache_write: 0,
                    cost_usd: Some(1.0),
                },
                CostEntry {
                    cwd: PathBuf::from("/w/2"),
                    harness: Some("claude-code".into()),
                    model: Some("opus".into()),
                    subagent: None,
                    sessions: 1,
                    first_at: None,
                    last_at: None,
                    input: 2000,
                    output: 1000,
                    cache_read: 0,
                    cache_write: 0,
                    cost_usd: Some(3.5),
                },
            ],
        }
    }

    #[test]
    fn preserves_last_good_report_on_error_and_tracks_selection() {
        let mut state = CostsState::default();
        state.apply_result(
            CostsFetchResult {
                window: CostWindow::Month,
                runs: sample_runs(),
                report: Ok(sample_report()),
            },
            &HashMap::new(),
            2000,
        );
        assert!(state.has_loaded);
        assert!(state.has_cached_report());
        assert_eq!(state.last_error, None);
        assert_eq!(state.row_count(), 2);
        assert_eq!(state.selected_run().unwrap().id, "r2");

        state.move_next();
        assert_eq!(state.selected_run().unwrap().id, "r1");

        state.apply_result(
            CostsFetchResult {
                window: CostWindow::Month,
                runs: sample_runs(),
                report: Err("timed out after 10s".into()),
            },
            &HashMap::new(),
            2100,
        );
        assert_eq!(state.last_error.as_deref(), Some("timed out after 10s"));
        assert_eq!(state.selected_run().unwrap().id, "r1");
        assert_eq!(state.view.total_cost, CostSummary::Known(4.5));
    }
}
