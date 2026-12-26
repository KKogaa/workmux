use std::fs;
use std::path::Path;
use std::time::Duration;

use tempfile::TempDir;

use super::*;
use crate::command::foreman_store::{ConfigSnapshot, InFlight, SCHEMA_VERSION, State, now};

fn git(dir: &Path, args: &[&str]) {
    let output = crate::git::unattended_git(Some(dir))
        .unwrap()
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn repo_with_two_trees() -> (TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old");
    fs::create_dir_all(&old).unwrap();
    git(&old, &["init", "-q", "-b", "main"]);
    fs::write(old.join("a.txt"), "one\n").unwrap();
    fs::write(old.join("b.bin"), [0u8, 1, 2, 3]).unwrap();
    git(&old, &["add", "."]);
    git(&old, &["commit", "-q", "-m", "init"]);
    let new = dir.path().join("new");
    git(
        &old,
        &["worktree", "add", "-q", "-b", "next", new.to_str().unwrap()],
    );
    (dir, old, new)
}

#[test]
fn uncommitted_and_untracked_changes_are_copied_and_the_old_tree_is_untouched() {
    let (_dir, old, new) = repo_with_two_trees();
    fs::write(old.join("a.txt"), "one\ntwo\n").unwrap();
    fs::write(old.join("b.bin"), [9u8, 8, 7]).unwrap();
    git(&old, &["add", "b.bin"]);
    fs::create_dir_all(old.join("sub")).unwrap();
    fs::write(old.join("sub/new.txt"), "fresh\n").unwrap();
    let before = status(&old);

    carry_changes(&old, &new).unwrap();

    assert_eq!(fs::read_to_string(new.join("a.txt")).unwrap(), "one\ntwo\n");
    assert_eq!(fs::read(new.join("b.bin")).unwrap(), [9u8, 8, 7]);
    assert_eq!(
        fs::read_to_string(new.join("sub/new.txt")).unwrap(),
        "fresh\n"
    );
    assert_eq!(status(&old), before);
    assert_eq!(fs::read_to_string(old.join("a.txt")).unwrap(), "one\ntwo\n");
}

#[test]
fn a_clean_old_tree_carries_nothing() {
    let (_dir, old, new) = repo_with_two_trees();
    carry_changes(&old, &new).unwrap();
    assert!(status(&new).is_empty());
}

fn status(dir: &Path) -> String {
    let output = crate::git::unattended_git(Some(dir))
        .unwrap()
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

fn record_with_flight() -> Record {
    let ts = now().unwrap();
    Record {
        v: SCHEMA_VERSION,
        loop_id: "loop".to_string(),
        repo: PathBuf::from("/r"),
        objective: "ship".to_string(),
        config: ConfigSnapshot {
            cycle_interval_secs: 600,
            boundary_poll_secs: 1,
            max_orchestrators: None,
        },
        cycle: 4,
        state: State::Running,
        paused_at: None,
        started_at: ts.clone(),
        updated_at: ts.clone(),
        last_decision: None,
        window: None,
        policy_state: Default::default(),
        attempts: Default::default(),
        parked: Vec::new(),
        in_flight: vec![InFlight {
            item: "o/r#7".to_string(),
            window: "orch-1".to_string(),
            pane_id: "%2".to_string(),
            started_at: ts,
            restored_at: None,
            prompt_file: None,
            orchestrator_id: Some("orch-id".to_string()),
            harness: Some("claude".to_string()),
            model: Some("opus".to_string()),
            effort: None,
            death_counted: true,
            launched_cycle: 4,
            ..InFlight::default()
        }],
        breaker: Default::default(),
        paused_until: None,
        logged_window_opening: None,
        policy_errors: 0,
    }
}

fn store() -> (TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    store.ensure_writable().unwrap();
    (dir, store)
}

#[test]
fn the_in_flight_entry_moves_to_the_new_orchestrator_and_the_log_says_failover() {
    let (_dir, store) = store();
    let mut record = record_with_flight();
    let launched = Launched {
        window: "orch-2".to_string(),
        pane_id: "%9".to_string(),
        orchestrator_id: None,
        harness: Some("codex".to_string()),
        model: Some("gpt".to_string()),
        effort: Some("high".to_string()),
    };

    move_in_flight(
        &store,
        &mut record,
        0,
        &launched,
        PathBuf::from("/p.md"),
        "o/r#7".to_string(),
    )
    .unwrap();

    let flight = &record.in_flight[0];
    assert_eq!(flight.item, "o/r#7");
    assert_eq!(
        (flight.pane_id.as_str(), flight.window.as_str()),
        ("%9", "orch-2")
    );
    assert_eq!(flight.harness.as_deref(), Some("codex"));
    assert_eq!(flight.model.as_deref(), Some("gpt"));
    assert_eq!(flight.effort.as_deref(), Some("high"));
    assert_eq!(flight.orchestrator_id.as_deref(), Some("orch-id"));
    assert_eq!(flight.launched_cycle, record.cycle);
    assert!(flight.restored_at.is_none());
    assert!(!flight.death_counted);
    let last = record.last_decision.unwrap();
    assert_eq!(last.action, Action::Failover);
    assert_eq!(last.item.as_deref(), Some("o/r#7"));
    assert!(last.reason.contains("claude opus -> codex gpt"));
}

#[test]
fn the_foreman_pauses_until_the_earliest_reset() {
    let (_dir, store) = store();
    let mut record = record_with_flight();
    hold_until(
        &store,
        &mut record,
        "o/r#7".to_string(),
        "2026-12-21T07:30:00Z",
        "every harness is out of quota",
    )
    .unwrap();
    assert_eq!(record.paused_until.unwrap().until, "2026-12-21T07:30:00Z");
    assert_eq!(record.last_decision.unwrap().action, Action::PauseUntil);
}

#[test]
fn a_route_answer_without_a_candidate_is_not_an_error_for_the_route_command_runner() {
    let policy = Policy::with(
        "cat >/dev/null; echo '{\"candidate\":null,\"resets\":[]}'".to_string(),
        Duration::from_secs(10),
    );
    let dir = tempfile::tempdir().unwrap();
    let (stdout, _) = policy
        .run(
            dir.path(),
            b"{}",
            FailoverConfig::default().route_poll(),
            || false,
        )
        .unwrap()
        .unwrap();
    assert!(
        failover::parse_route_answer(&stdout)
            .unwrap()
            .candidate
            .is_none()
    );
}

#[test]
fn a_branch_left_by_a_failed_attempt_is_not_reused() {
    let (_dir, old, _new) = repo_with_two_trees();
    assert_eq!(free_branch(&old, "fresh").unwrap(), "fresh");
    assert_eq!(free_branch(&old, "next").unwrap(), "next-2");
    git(&old, &["branch", "next-2"]);
    assert_eq!(free_branch(&old, "next").unwrap(), "next-3");
}

#[test]
fn the_failover_log_is_appended_under_the_state_dir() {
    let dir = tempfile::tempdir().unwrap();
    open_log(dir.path()).unwrap();
    assert!(dir.path().join("failover/failover.log").exists());
}
