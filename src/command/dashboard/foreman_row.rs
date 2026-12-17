//! What the dashboard's read-only foreman row shows.

use std::collections::HashSet;

use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::command::foreman_policy::sleeping;
use crate::command::foreman_store::{Action, Record, State, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForemanRow {
    Unreadable,
    Status(ForemanStatus),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForemanStatus {
    pub objective: String,
    pub state: ForemanState,
    pub cycle: u64,
    pub live_orchestrators: usize,
    pub max_orchestrators: Option<u32>,
    pub parked: usize,
    pub last_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForemanState {
    Running,
    Paused,
    OutsideWindow,
    PausedByPolicy { until: String },
    Stopped,
}

impl std::fmt::Display for ForemanState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Running => f.write_str("running"),
            Self::Paused => f.write_str("paused"),
            Self::OutsideWindow => f.write_str("outside window"),
            Self::PausedByPolicy { until } => write!(f, "paused by policy until {until}"),
            Self::Stopped => f.write_str("stopped"),
        }
    }
}

/// The orchestrator cap is absent from the record until foreman enforces one.
#[derive(Deserialize)]
struct Cap {
    config: CapConfig,
}

#[derive(Deserialize)]
struct CapConfig {
    max_orchestrators: Option<u32>,
}

/// `None` when foreman has never run for the repository.
pub fn read(store: &Store, running_panes: &HashSet<&str>) -> Option<ForemanRow> {
    match status(store, running_panes) {
        Ok(status) => status.map(ForemanRow::Status),
        Err(error) => {
            tracing::debug!(%error, "unreadable foreman record");
            Some(ForemanRow::Unreadable)
        }
    }
}

fn status(store: &Store, running_panes: &HashSet<&str>) -> Result<Option<ForemanStatus>> {
    let Some(value) = store.load_as::<Value>()? else {
        return Ok(None);
    };
    let record = Record::deserialize(&value)?;
    let cap = Cap::deserialize(&value)?;
    let state = state(&record, store.loop_alive()?);
    Ok(Some(ForemanStatus {
        state,
        cycle: record.cycle,
        live_orchestrators: record
            .in_flight
            .iter()
            .filter(|flight| running_panes.contains(flight.pane_id.as_str()))
            .count(),
        max_orchestrators: cap.config.max_orchestrators,
        parked: record.parked.len(),
        last_reason: record.last_decision.map(|decision| decision.reason),
        objective: record.objective,
    }))
}

fn state(record: &Record, loop_alive: bool) -> ForemanState {
    match record.state {
        State::Stopped => return ForemanState::Stopped,
        State::Paused => return ForemanState::Paused,
        State::Running if !loop_alive => return ForemanState::Stopped,
        State::Running => {}
    }
    if let Some(pause) = record.paused_until.as_ref().filter(|pause| sleeping(pause)) {
        return ForemanState::PausedByPolicy {
            until: pause.until.clone(),
        };
    }
    match &record.last_decision {
        Some(decision) if decision.action == Action::OutsideWindow => ForemanState::OutsideWindow,
        _ => ForemanState::Running,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn record(state: &str, action: &str) -> Value {
        json!({
            "v": 1,
            "loop_id": "loop",
            "repo": "/repo",
            "objective": "ship it",
            "config": {"cycle_interval_secs": 600, "boundary_poll_secs": 1},
            "cycle": 4,
            "state": state,
            "paused_at": null,
            "started_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "last_decision": {
                "time": "2026-01-01T00:00:00Z",
                "cycle": 4,
                "state": state,
                "action": action,
                "item": null,
                "reason": "backlog empty"
            },
            "window": null,
            "parked": ["o/r#1", "o/r#2"]
        })
    }

    fn flight(pane_id: &str) -> Value {
        json!({"item": "o/r#3", "window": "w", "pane_id": pane_id, "started_at": "2026-01-01T00:00:00Z"})
    }

    fn store(record: &str) -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("record.json"), record).unwrap();
        let store = Store::at(dir.path().to_path_buf());
        (dir, store)
    }

    fn shown(record: Value, alive: bool) -> ForemanStatus {
        let (_dir, store) = store(&record.to_string());
        let _loop = alive.then(|| store.lock_loop().unwrap());
        match read(&store, &HashSet::from(["%1"])) {
            Some(ForemanRow::Status(status)) => status,
            other => panic!("expected a status, got {other:?}"),
        }
    }

    #[test]
    fn a_record_without_the_optional_fields_is_shown() {
        assert_eq!(
            shown(record("running", "tick"), true),
            ForemanStatus {
                objective: "ship it".into(),
                state: ForemanState::Running,
                cycle: 4,
                live_orchestrators: 0,
                max_orchestrators: None,
                parked: 2,
                last_reason: Some("backlog empty".into()),
            }
        );
    }

    #[test]
    fn only_orchestrators_in_running_panes_are_live() {
        let mut value = record("running", "dispatch");
        value["in_flight"] = json!([flight("%1"), flight("%2")]);
        value["config"]["max_orchestrators"] = json!(3);
        let status = shown(value, true);
        assert_eq!(status.live_orchestrators, 1);
        assert_eq!(status.max_orchestrators, Some(3));
    }

    #[test]
    fn state_reflects_the_record_and_the_loop() {
        let state = |name, action, alive| shown(record(name, action), alive).state;
        assert_eq!(state("paused", "paused", true), ForemanState::Paused);
        assert_eq!(state("stopped", "stopped", false), ForemanState::Stopped);
        assert_eq!(state("running", "tick", false), ForemanState::Stopped);
        assert_eq!(
            state("running", "outside-window", true),
            ForemanState::OutsideWindow
        );
    }

    #[test]
    fn a_policy_pause_is_shown_until_it_ends() {
        let paused = |until: &str| {
            let mut value = record("running", "pause_until");
            value["paused_until"] = json!({"until": until, "reason": "quota"});
            shown(value, true).state
        };
        assert_eq!(
            paused("9999-01-01T00:00:00Z").to_string(),
            "paused by policy until 9999-01-01T00:00:00Z"
        );
        assert_eq!(paused("2000-01-01T00:00:00Z"), ForemanState::Running);
    }

    #[test]
    fn no_record_means_no_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().join("never-started"));
        assert_eq!(read(&store, &HashSet::new()), None);
    }

    #[test]
    fn a_corrupt_record_is_reported() {
        let (_dir, store) = store("{not json");
        assert_eq!(read(&store, &HashSet::new()), Some(ForemanRow::Unreadable));
    }
}
