use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use anyhow::bail;
use tempfile::TempDir;

use super::*;
use crate::command::foreman_store::{ConfigSnapshot, SCHEMA_VERSION, Window, now};

fn make_record(repo: &Path, state: State, cycle: u64) -> Record {
    let ts = now().unwrap();
    Record {
        v: SCHEMA_VERSION,
        loop_id: format!("loop-{}", repo_label(repo)),
        repo: repo.to_path_buf(),
        objective: format!("objective for {}", repo_label(repo)),
        config: ConfigSnapshot {
            cycle_interval_secs: 600,
            boundary_poll_secs: 1,
            max_orchestrators: Some(1),
        },
        cycle,
        state,
        paused_at: (state == State::Paused).then(|| ts.clone()),
        started_at: ts.clone(),
        updated_at: ts,
        last_decision: None,
        window: Some(Window {
            name: "foreman".to_string(),
            session: Some("main".to_string()),
            pane_id: "%1".to_string(),
        }),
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

fn seed_repo(state_dir: &Path, name: &str, state: State, cycle: u64) -> (Store, PathBuf) {
    let repo = state_dir.join("repos").join(name);
    fs::create_dir_all(&repo).unwrap();
    let store = Store::for_repo(state_dir, &repo);
    store.ensure_writable().unwrap();
    store.save(&make_record(&repo, state, cycle)).unwrap();
    (store, repo)
}

#[test]
fn noop_when_no_records_or_all_paused_or_stopped() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    let checked_server = Cell::new(false);
    let resurrected = Cell::new(false);
    let restarted = RefCell::new(Vec::<PathBuf>::new());
    let pushes = RefCell::new(Vec::<(String, String)>::new());

    let deps = WatchdogDeps {
        server_running: &|| {
            checked_server.set(true);
            Ok(false)
        },
        resurrect: &|| {
            resurrected.set(true);
            Ok(())
        },
        window_live: &|_| Ok(false),
        restart: &|_, record| {
            restarted.borrow_mut().push(record.repo.clone());
            Ok(RestartOutcome::Restarted)
        },
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
    };

    let report = run_with(state_dir, &deps).unwrap();
    assert!(!report.acted());
    assert!(!checked_server.get());
    assert!(!resurrected.get());
    assert!(restarted.borrow().is_empty());
    assert!(pushes.borrow().is_empty());

    let (paused_store, _) = seed_repo(state_dir, "paused-repo", State::Paused, 3);
    let (stopped_store, _) = seed_repo(state_dir, "stopped-repo", State::Stopped, 4);

    let report = run_with(state_dir, &deps).unwrap();
    assert!(!report.acted());
    assert!(!checked_server.get());
    assert!(!resurrected.get());
    assert!(restarted.borrow().is_empty());
    assert!(pushes.borrow().is_empty());
    assert!(paused_store.decisions().unwrap().is_empty());
    assert!(stopped_store.decisions().unwrap().is_empty());
}

#[test]
fn restores_server_once_and_restarts_running_foremen() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    let (store_a, _) = seed_repo(state_dir, "alpha", State::Running, 5);
    let (store_b, _) = seed_repo(state_dir, "beta", State::Running, 2);
    let (store_paused, _) = seed_repo(state_dir, "gamma", State::Paused, 1);

    let resurrect_calls = Cell::new(0);
    let restarted = RefCell::new(Vec::<String>::new());
    let pushes = RefCell::new(Vec::<(String, String)>::new());

    let deps = WatchdogDeps {
        server_running: &|| Ok(false),
        resurrect: &|| {
            resurrect_calls.set(resurrect_calls.get() + 1);
            Ok(())
        },
        window_live: &|_| Ok(false),
        restart: &|_, record| {
            restarted.borrow_mut().push(repo_label(&record.repo));
            Ok(RestartOutcome::Restarted)
        },
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
    };

    let report = run_with(state_dir, &deps).unwrap();
    assert_eq!(resurrect_calls.get(), 1);
    assert!(report.restored_server);
    assert_eq!(report.restarted.len(), 2);
    assert!(report.restarted.contains(&"alpha".to_string()));
    assert!(report.restarted.contains(&"beta".to_string()));

    let pushes = pushes.borrow();
    assert_eq!(pushes.len(), 1);
    assert!(pushes[0].1.contains("tmux server restored"));
    assert!(pushes[0].1.contains("alpha"));
    assert!(pushes[0].1.contains("beta"));

    assert_eq!(
        store_a.decisions().unwrap().last().unwrap().action,
        Action::Watchdog
    );
    assert_eq!(
        store_b.decisions().unwrap().last().unwrap().action,
        Action::Watchdog
    );
    assert!(store_paused.decisions().unwrap().is_empty());
}

#[test]
fn server_up_restarts_only_dead_foreman_and_logs_only_when_acted() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    let (store_dead, _) = seed_repo(state_dir, "dead-repo", State::Running, 7);
    let (store_live, _) = seed_repo(state_dir, "live-repo", State::Running, 9);
    let _live_lock = store_live.lock_loop().unwrap();

    let resurrect_calls = Cell::new(0);
    let restarted = RefCell::new(Vec::<String>::new());
    let pushes = RefCell::new(Vec::<(String, String)>::new());

    let deps = WatchdogDeps {
        server_running: &|| Ok(true),
        resurrect: &|| {
            resurrect_calls.set(resurrect_calls.get() + 1);
            Ok(())
        },
        window_live: &|record| Ok(repo_label(&record.repo) == "live-repo"),
        restart: &|_, record| {
            restarted.borrow_mut().push(repo_label(&record.repo));
            Ok(RestartOutcome::Restarted)
        },
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
    };

    let report = run_with(state_dir, &deps).unwrap();
    assert_eq!(resurrect_calls.get(), 0);
    assert!(!report.restored_server);
    assert_eq!(report.restarted, vec!["dead-repo"]);
    assert_eq!(restarted.borrow().as_slice(), &["dead-repo"]);

    let pushes = pushes.borrow();
    assert_eq!(pushes.len(), 1);
    assert!(pushes[0].1.contains("dead-repo"));
    assert!(!pushes[0].1.contains("live-repo"));

    let dead_decisions = store_dead.decisions().unwrap();
    assert_eq!(dead_decisions.len(), 1);
    assert_eq!(dead_decisions[0].action, Action::Watchdog);
    assert_eq!(store_dead.load().unwrap().unwrap().cycle, 7);
    assert_eq!(
        store_dead.load().unwrap().unwrap().loop_id,
        "loop-dead-repo"
    );
    assert!(store_live.decisions().unwrap().is_empty());
}

#[test]
fn server_up_and_all_alive_is_noop() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    let (store_live, _) = seed_repo(state_dir, "live-repo", State::Running, 4);
    let _live_lock = store_live.lock_loop().unwrap();

    let pushes = RefCell::new(Vec::<(String, String)>::new());
    let deps = WatchdogDeps {
        server_running: &|| Ok(true),
        resurrect: &|| bail!("must not resurrect"),
        window_live: &|_| Ok(true),
        restart: &|_, _| bail!("must not restart"),
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
    };

    let report = run_with(state_dir, &deps).unwrap();
    assert!(!report.acted());
    assert!(pushes.borrow().is_empty());
    assert!(store_live.decisions().unwrap().is_empty());
}

#[test]
fn overlapping_run_skips_when_already_restarted() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    let (store, _) = seed_repo(state_dir, "overlap-repo", State::Running, 3);

    let pushes = RefCell::new(Vec::<(String, String)>::new());
    let deps = WatchdogDeps {
        server_running: &|| Ok(true),
        resurrect: &|| bail!("must not resurrect"),
        window_live: &|_| Ok(false),
        restart: &|_, _| Ok(RestartOutcome::Skipped),
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
    };

    let report = run_with(state_dir, &deps).unwrap();
    assert!(!report.acted());
    assert!(pushes.borrow().is_empty());
    assert!(store.decisions().unwrap().is_empty());
}

#[test]
fn failure_pushes_once_per_streak_and_resets_after_recovery() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    seed_repo(state_dir, "alpha", State::Running, 1);

    let pushes = RefCell::new(Vec::<(String, String)>::new());
    let should_fail = Cell::new(true);
    let deps = WatchdogDeps {
        server_running: &|| Ok(false),
        resurrect: &|| {
            if should_fail.get() {
                bail!("tmux unavailable");
            }
            Ok(())
        },
        window_live: &|_| Ok(false),
        restart: &|_, _| Ok(RestartOutcome::Restarted),
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
    };

    assert!(run_with(state_dir, &deps).is_err());
    assert_eq!(pushes.borrow().len(), 1);
    assert!(pushes.borrow()[0].0.contains("failed"));

    assert!(run_with(state_dir, &deps).is_err());
    assert_eq!(pushes.borrow().len(), 1);

    should_fail.set(false);
    assert!(run_with(state_dir, &deps).is_ok());
    assert_eq!(pushes.borrow().len(), 2);
    assert_eq!(pushes.borrow()[1].0, "foreman watchdog");

    should_fail.set(true);
    assert!(run_with(state_dir, &deps).is_err());
    assert_eq!(pushes.borrow().len(), 3);
}
