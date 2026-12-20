use std::collections::BTreeSet;
use std::fs;

use tempfile::TempDir;

use super::*;
use crate::command::foreman_store::{
    Action, ConfigSnapshot, Decision, Lock, Record, SCHEMA_VERSION, now,
};

fn record(repo: &Path, state: State, cycle: u64) -> Record {
    let ts = now().unwrap();
    Record {
        v: SCHEMA_VERSION,
        loop_id: format!("loop-{}", repo.display()),
        repo: repo.to_path_buf(),
        objective: "ship".to_string(),
        config: ConfigSnapshot {
            cycle_interval_secs: 600,
            boundary_poll_secs: 1,
            max_orchestrators: None,
        },
        cycle,
        state,
        paused_at: None,
        started_at: ts.clone(),
        updated_at: ts,
        last_decision: None,
        window: None,
        policy_state: Default::default(),
        attempts: Default::default(),
        parked: Vec::new(),
        in_flight: Vec::new(),
        breaker: Default::default(),
        paused_until: None,
        logged_window_opening: None,
        policy_errors: 0,
    }
}

fn seed(state_dir: &Path, name: &str, state: State, alive: bool) -> (PathBuf, Option<Lock>) {
    let repo = state_dir.join("repos").join(name);
    fs::create_dir_all(&repo).unwrap();
    let store = Store::for_repo(state_dir, &repo);
    store.ensure_writable().unwrap();
    let mut seeded = record(&repo, state, 7);
    seeded.last_decision = Some(Decision {
        time: "2026-01-02T03:04:05Z".to_string(),
        cycle: 7,
        state,
        action: Action::Idle,
        item: None,
        reason: "backlog empty".to_string(),
    });
    store.save(&seeded).unwrap();
    let lock = alive.then(|| store.lock_loop().unwrap());
    (repo, lock)
}

fn rows_of(state_dir: &Path, agents: &[PathBuf], live: bool) -> Vec<Row> {
    let repos: BTreeSet<PathBuf> = agents.iter().cloned().collect();
    rows(state_dir, &repos, &|_| Ok(live)).unwrap()
}

fn state_of(rows: &[Row], repo: &Path) -> RowState {
    rows.iter().find(|r| r.repo == repo).unwrap().state
}

#[test]
fn every_record_gets_a_row_with_state_cycle_window_and_last_decision() {
    let tmp = TempDir::new().unwrap();
    let (running, _a) = seed(tmp.path(), "a", State::Running, true);
    let (paused, _b) = seed(tmp.path(), "b", State::Paused, true);
    let (stopped, _c) = seed(tmp.path(), "c", State::Stopped, false);

    let rows = rows_of(tmp.path(), &[], true);

    assert_eq!(rows.len(), 3);
    assert_eq!(state_of(&rows, &running), RowState::Running);
    assert_eq!(state_of(&rows, &paused), RowState::Paused);
    assert_eq!(state_of(&rows, &stopped), RowState::Stopped);
    let row = rows.iter().find(|r| r.repo == running).unwrap();
    assert!(row.window_live);
    assert_eq!(row.cycle, Some(7));
    assert_eq!(
        row.last_decision,
        Some(LastDecision {
            time: "2026-01-02T03:04:05Z".to_string(),
            action: "idle".to_string()
        })
    );
    assert!(row.line().contains("running"));
    assert!(row.line().contains("window live"));
    assert!(row.line().contains("cycle 7"));
    assert!(row.line().contains("last idle at 2026-01-02T03:04:05Z"));
}

#[test]
fn a_window_that_is_gone_is_not_live() {
    let tmp = TempDir::new().unwrap();
    let (repo, _lock) = seed(tmp.path(), "a", State::Running, true);
    let rows = rows_of(tmp.path(), &[], false);
    assert!(!rows.iter().find(|r| r.repo == repo).unwrap().window_live);
}

#[test]
fn a_repo_with_agents_and_no_record_was_never_started() {
    let tmp = TempDir::new().unwrap();
    let (known, _lock) = seed(tmp.path(), "known", State::Running, true);
    let bare = tmp.path().join("repos").join("bare");

    let rows = rows_of(tmp.path(), &[bare.clone(), known.clone()], true);

    assert_eq!(rows.len(), 2);
    let row = rows.iter().find(|r| r.repo == bare).unwrap();
    assert_eq!(row.state, RowState::NeverStarted);
    assert!(row.orchestrator_without_foreman);
    assert!(row.line().contains("never started"));
    assert!(row.line().contains("orchestrator without foreman"));
    let managed = rows.iter().find(|r| r.repo == known).unwrap();
    assert!(!managed.orchestrator_without_foreman);
}

#[test]
fn a_running_record_without_a_loop_process_is_dead() {
    let tmp = TempDir::new().unwrap();
    let (running, _) = seed(tmp.path(), "r", State::Running, false);
    let (paused, _) = seed(tmp.path(), "p", State::Paused, false);

    let rows = rows_of(tmp.path(), &[], true);

    assert_eq!(state_of(&rows, &running), RowState::Dead);
    assert_eq!(state_of(&rows, &paused), RowState::Dead);
    assert!(!rows.iter().any(|r| r.window_live));
}

#[test]
fn nothing_to_show_prints_the_plain_sentence() {
    let tmp = TempDir::new().unwrap();
    let rows = rows_of(tmp.path(), &[], true);
    assert!(rows.is_empty());
    assert_eq!(
        report(&rows, false).unwrap(),
        "no foreman and no orchestrators"
    );
    assert_eq!(report(&rows, true).unwrap(), "[]");
}

#[test]
fn json_carries_the_same_rows() {
    let tmp = TempDir::new().unwrap();
    let (_dead, _) = seed(tmp.path(), "d", State::Running, false);
    let bare = tmp.path().join("repos").join("bare");

    let rows = rows_of(tmp.path(), &[bare], true);
    let json: serde_json::Value = serde_json::from_str(&report(&rows, true).unwrap()).unwrap();

    let states: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["never_started", "dead"]);
    assert_eq!(json[0]["orchestrator_without_foreman"], true);
    assert_eq!(json[1]["cycle"], 7);
    assert_eq!(json[1]["last_decision"]["action"], "idle");
}
