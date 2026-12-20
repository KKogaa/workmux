//! One row per repository: what the foreman there is doing, or that none was ever started.

use std::collections::BTreeSet;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Serialize;

use crate::command::foreman_store::{Record, State, Store};
use crate::multiplexer::Multiplexer;
use crate::state::StateStore;

pub const NOTHING_TO_SHOW: &str = "no foreman and no orchestrators";
const UNMANAGED_FLAG: &str = "orchestrator without foreman";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowState {
    Running,
    Paused,
    Stopped,
    /// The record says the loop is running, but no process holds it.
    Dead,
    /// No record, yet a live orchestrator or worker works in the repo.
    NeverStarted,
}

impl fmt::Display for RowState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::Dead => "dead",
            Self::NeverStarted => "never started",
        })
    }
}

impl RowState {
    pub fn of(state: State, loop_alive: bool) -> Self {
        match (state, loop_alive) {
            (State::Stopped, _) => Self::Stopped,
            (_, false) => Self::Dead,
            (State::Paused, true) => Self::Paused,
            (State::Running, true) => Self::Running,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastDecision {
    pub time: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub repo: PathBuf,
    pub state: RowState,
    pub window_live: bool,
    pub cycle: Option<u64>,
    pub last_decision: Option<LastDecision>,
    pub orchestrator_without_foreman: bool,
}

impl Row {
    pub fn line(&self) -> String {
        let window = if self.window_live { "live" } else { "none" };
        let mut fields = vec![
            self.repo.display().to_string(),
            self.state.to_string(),
            format!("window {window}"),
        ];
        fields.extend(self.cycle.map(|cycle| format!("cycle {cycle}")));
        fields.extend(
            self.last_decision
                .as_ref()
                .map(|d| format!("last {} at {}", d.action, d.time)),
        );
        fields.extend(
            self.orchestrator_without_foreman
                .then(|| UNMANAGED_FLAG.to_string()),
        );
        fields.join("  ")
    }
}

pub fn report(rows: &[Row], json: bool) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(rows)?);
    }
    if rows.is_empty() {
        return Ok(NOTHING_TO_SHOW.to_string());
    }
    Ok(rows.iter().map(Row::line).collect::<Vec<_>>().join("\n"))
}

/// Repos where an agent is live, as the main worktree root.
pub fn agent_repos(
    mux: &dyn Multiplexer,
    roots: &mut HashMap<PathBuf, PathBuf>,
) -> Result<BTreeSet<PathBuf>> {
    let report = StateStore::open_read_only()?.load_reconciled_agent_report(mux)?;
    Ok(report
        .agents
        .iter()
        .filter(|agent| agent.remote.is_none())
        .map(|agent| {
            roots
                .entry(agent.path.clone())
                .or_insert_with(|| main_root(&agent.path))
                .clone()
        })
        .collect())
}

pub fn main_root(path: &Path) -> PathBuf {
    crate::git::get_main_worktree_root_in(Some(path)).unwrap_or_else(|_| path.to_path_buf())
}

fn row_of(
    store: &Store,
    record: &Record,
    window_live: &dyn Fn(&Record) -> Result<bool>,
) -> Result<Row> {
    let alive = store.loop_alive()?;
    Ok(Row {
        repo: record.repo.clone(),
        state: RowState::of(record.state, alive),
        window_live: alive && window_live(record)?,
        cycle: Some(record.cycle),
        last_decision: record.last_decision.as_ref().map(|d| LastDecision {
            time: d.time.clone(),
            action: d.action.to_string(),
        }),
        orchestrator_without_foreman: false,
    })
}

/// Every repo with a foreman record, plus every repo in `agent_repos` that has none.
pub fn rows(
    state_dir: &Path,
    agent_repos: &BTreeSet<PathBuf>,
    window_live: &dyn Fn(&Record) -> Result<bool>,
) -> Result<Vec<Row>> {
    let mut newest: BTreeMap<PathBuf, (String, Row)> = BTreeMap::new();
    for store in Store::all(state_dir)? {
        let Some(record) = store.load()? else {
            continue;
        };
        let row = row_of(&store, &record, window_live)?;
        let stamp = record.updated_at.to_string();
        let keep = newest
            .get(&record.repo)
            .is_none_or(|(seen, _)| stamp > *seen);
        if keep {
            newest.insert(record.repo, (stamp, row));
        }
    }
    let unmanaged: Vec<&PathBuf> = agent_repos
        .iter()
        .filter(|repo| !newest.contains_key(*repo))
        .collect();
    let mut rows: Vec<Row> = newest.into_values().map(|(_, row)| row).collect();
    rows.extend(
        unmanaged
            .into_iter()
            .map(|repo| Row {
                repo: repo.clone(),
                state: RowState::NeverStarted,
                window_live: false,
                cycle: None,
                last_decision: None,
                orchestrator_without_foreman: true,
            })
            .collect::<Vec<_>>(),
    );
    rows.sort_by(|a, b| a.repo.cmp(&b.repo));
    Ok(rows)
}

#[cfg(test)]
#[path = "foreman_overview_tests.rs"]
mod tests;
