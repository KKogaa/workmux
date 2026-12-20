use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::command::foreman_policy::{is_owned, sleeping};
use crate::command::foreman_store::{Record, State, Store};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForemanRow {
    Unreadable,
    /// No record, yet an orchestrator or worker is live in the repo.
    Unmanaged,
    Status(ForemanStatus),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForemanStatus {
    pub objective: String,
    pub state: ForemanState,
    pub cycle: u64,
    pub live_orchestrators: usize,
    pub max_orchestrators: Option<u32>,
    pub parked: Vec<String>,
    pub last_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForemanState {
    Running,
    Paused,
    OutsideWindow,
    PausedByPolicy {
        until: String,
    },
    Stopping,
    Stopped,
    /// The record says the loop runs, but no process holds it.
    Dead,
}

impl std::fmt::Display for ForemanState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Running => f.write_str("running"),
            Self::Paused => f.write_str("paused"),
            Self::OutsideWindow => f.write_str("outside window"),
            Self::PausedByPolicy { until } => write!(f, "paused by policy until {until}"),
            Self::Stopping => f.write_str("stopping"),
            Self::Stopped => f.write_str("stopped"),
            Self::Dead => f.write_str("dead"),
        }
    }
}

#[derive(Deserialize)]
struct Cap {
    config: CapConfig,
}

#[derive(Deserialize)]
struct CapConfig {
    max_orchestrators: Option<u32>,
}

/// A running orchestrator window.
pub struct RunningWindow<'a> {
    pub name: &'a str,
    pub pane_id: &'a str,
}

pub fn read(
    store: &Store,
    running: &[RunningWindow<'_>],
    loop_of: impl Fn(&str) -> Option<String>,
) -> Option<ForemanRow> {
    match status(store, running, loop_of) {
        Ok(status) => status.map(ForemanRow::Status),
        Err(error) => {
            tracing::debug!(%error, "unreadable foreman record");
            Some(ForemanRow::Unreadable)
        }
    }
}

fn status(
    store: &Store,
    running: &[RunningWindow<'_>],
    loop_of: impl Fn(&str) -> Option<String>,
) -> Result<Option<ForemanStatus>> {
    let Some(value) = store.load_as::<Value>()? else {
        return Ok(None);
    };
    let record = Record::deserialize(&value)?;
    let cap = Cap::deserialize(&value)?;
    let state = state(&record, store.loop_alive()?);
    Ok(Some(ForemanStatus {
        state,
        cycle: record.cycle,
        live_orchestrators: running
            .iter()
            .filter(|window| is_owned(&record, window.name, loop_of(window.pane_id).as_deref()))
            .count(),
        max_orchestrators: cap.config.max_orchestrators,
        parked: record.parked.clone(),
        last_reason: record.last_decision.map(|decision| decision.reason),
        objective: record.objective,
    }))
}

fn state(record: &Record, loop_alive: bool) -> ForemanState {
    match record.state {
        State::Stopped if loop_alive => return ForemanState::Stopping,
        State::Stopped => return ForemanState::Stopped,
        _ if !loop_alive => return ForemanState::Dead,
        State::Paused => return ForemanState::Paused,
        State::Running => {}
    }
    if let Some(pause) = record.paused_until.as_ref().filter(|pause| sleeping(pause)) {
        return ForemanState::PausedByPolicy {
            until: pause.until.clone(),
        };
    }
    match record.logged_window_opening {
        Some(_) => ForemanState::OutsideWindow,
        None => ForemanState::Running,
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

    fn window<'a>(name: &'a str, pane_id: &'a str) -> RunningWindow<'a> {
        RunningWindow { name, pane_id }
    }

    fn shown(record: Value, alive: bool) -> ForemanStatus {
        let (_dir, store) = store(&record.to_string());
        let _loop = alive.then(|| store.lock_loop().unwrap());
        let running = [
            window("w", "%1"),
            window("merged", "%2"),
            window("orchestrator", "%3"),
        ];
        let loop_of = |pane: &str| (pane == "%2").then(|| "loop".to_string());
        match read(&store, &running, loop_of) {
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
                live_orchestrators: 1,
                max_orchestrators: None,
                parked: vec!["o/r#1".into(), "o/r#2".into()],
                last_reason: Some("backlog empty".into()),
            }
        );
    }

    #[test]
    fn the_row_counts_what_the_cap_counts() {
        let mut value = record("running", "dispatch");
        value["in_flight"] = json!([flight("%1")]);
        value["config"]["max_orchestrators"] = json!(3);
        let status = shown(value, true);
        assert_eq!(status.live_orchestrators, 2);
        assert_eq!(status.max_orchestrators, Some(3));
    }

    #[test]
    fn state_reflects_the_record_and_the_loop() {
        let state = |name, action, alive| shown(record(name, action), alive).state;
        assert_eq!(state("paused", "paused", true), ForemanState::Paused);
        assert_eq!(state("paused", "paused", false), ForemanState::Dead);
        assert_eq!(state("stopped", "stopped", false), ForemanState::Stopped);
        assert_eq!(state("stopped", "stopped", true), ForemanState::Stopping);
        assert_eq!(state("running", "tick", false), ForemanState::Dead);
        let mut closed = record("running", "start");
        closed["logged_window_opening"] = json!("2026-01-01 23:00");
        assert_eq!(shown(closed, true).state, ForemanState::OutsideWindow);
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
        assert_eq!(read(&store, &[], |_| None), None);
    }

    #[test]
    fn a_corrupt_record_is_reported() {
        let (_dir, store) = store("{not json");
        assert_eq!(read(&store, &[], |_| None), Some(ForemanRow::Unreadable));
    }
}
