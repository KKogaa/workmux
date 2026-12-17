pub mod aggregate;
pub mod events;
#[cfg(test)]
mod foreman_tests;
pub mod ledger;
pub mod parse;
pub mod source;

use std::collections::HashMap;
use std::path::PathBuf;

use crate::multiplexer::AgentStatus;
use crate::state::StateStore;

pub use aggregate::{
    CostSummary, CostView, GroupBy, GroupCostRow, RunCostRow, SubagentBreakdown, TokenTotals,
    UnassignedCost, aggregate_costs, aggregate_costs_of, format_duration_compact,
    format_tokens_compact, format_tokens_triple, format_usd, runs_under,
};
pub use events::record_status_event_at_best_effort;
pub use ledger::{
    RunLedger, RunRecord, RunStartInput, canonical_ledger_path, default_fleet_route_path,
    new_run_id, now_unix_secs, record_loop_orchestrator_end_best_effort,
    record_run_end_at_best_effort, record_run_end_best_effort, record_run_removed_best_effort,
    record_run_start_best_effort, record_run_status_at_best_effort,
    record_worktree_move_best_effort,
};
pub use parse::RunMetaOverrides;
pub use source::{CostReport, CostWindow, run_cost_command};

pub fn load_ledger_with_backfill() -> anyhow::Result<Vec<RunRecord>> {
    let ledger = RunLedger::open_default()?;
    let live_agents = match StateStore::open_read_only().and_then(|store| store.list_all_agents()) {
        Ok(agents) => agents,
        Err(error) => {
            tracing::warn!(%error, "failed to read live agents for cost ledger backfill");
            Vec::new()
        }
    };
    let fleet_path = default_fleet_route_path();
    ledger.backfill_once(&live_agents, fleet_path.as_deref())?;
    ledger.reconcile(now_unix_secs())?;
    ledger.load()
}

pub fn load_live_status_map() -> HashMap<PathBuf, AgentStatus> {
    let Ok(store) = StateStore::open_read_only() else {
        return HashMap::new();
    };
    let Ok(agents) = store.list_all_agents() else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for state in agents {
        if state.remote.is_some() {
            continue;
        }
        if let Some(status) = state.status {
            let root = crate::workflow::find_worktree_root(&state.workdir)
                .unwrap_or_else(|| state.workdir.clone());
            map.insert(canonical_ledger_path(&root), status);
        }
    }
    map
}
