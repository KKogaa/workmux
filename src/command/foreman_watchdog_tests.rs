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
        start_server: &|_| bail!("must not start server"),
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
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: None,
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

    let server_up = Cell::new(false);
    let started_server = Cell::new(0);
    let resurrect_calls = Cell::new(0);
    let restarted = RefCell::new(Vec::<String>::new());
    let pushes = RefCell::new(Vec::<(String, String)>::new());

    let deps = WatchdogDeps {
        server_running: &|| Ok(server_up.get()),
        start_server: &|_| {
            started_server.set(started_server.get() + 1);
            server_up.set(true);
            Ok(())
        },
        resurrect: &|| {
            assert!(server_up.get());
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
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: None,
    };

    let report = run_with(state_dir, &deps).unwrap();
    assert_eq!(started_server.get(), 1);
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
        start_server: &|_| bail!("must not start server"),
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
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: None,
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
        start_server: &|_| bail!("must not start server"),
        resurrect: &|| bail!("must not resurrect"),
        window_live: &|_| Ok(true),
        restart: &|_, _| bail!("must not restart"),
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: None,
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
        start_server: &|_| bail!("must not start server"),
        resurrect: &|| bail!("must not resurrect"),
        window_live: &|_| Ok(false),
        restart: &|_, _| Ok(RestartOutcome::Skipped),
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: None,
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
    let server_up = Cell::new(false);
    let should_fail = Cell::new(true);
    let deps = WatchdogDeps {
        server_running: &|| Ok(server_up.get()),
        start_server: &|_| {
            if !should_fail.get() {
                server_up.set(true);
            }
            Ok(())
        },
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
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: None,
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
    server_up.set(false);
    assert!(run_with(state_dir, &deps).is_err());
    assert_eq!(pushes.borrow().len(), 3);
}

#[test]
fn server_still_down_after_resurrect_fails_without_claiming_restored() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    let (store, _) = seed_repo(state_dir, "alpha", State::Running, 1);

    let pushes = RefCell::new(Vec::<(String, String)>::new());
    let deps = WatchdogDeps {
        server_running: &|| Ok(false),
        start_server: &|_| Ok(()),
        resurrect: &|| Ok(()),
        window_live: &|_| Ok(false),
        restart: &|_, _| bail!("must not restart when server is down"),
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: None,
    };

    let err = run_with(state_dir, &deps).unwrap_err();
    assert!(err.to_string().contains("still not running"));
    assert_eq!(pushes.borrow().len(), 1);
    assert!(pushes.borrow()[0].0.contains("failed"));
    assert!(store.decisions().unwrap().is_empty());
}

#[test]
fn held_watchdog_lock_exits_quietly_without_double_logging_or_pushing() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    let (store, _) = seed_repo(state_dir, "alpha", State::Running, 2);
    let _held = try_lock_watchdog(state_dir).unwrap().unwrap();

    let pushes = RefCell::new(Vec::<(String, String)>::new());
    let deps = WatchdogDeps {
        server_running: &|| bail!("must not probe server while locked"),
        start_server: &|_| bail!("must not start server while locked"),
        resurrect: &|| bail!("must not resurrect while locked"),
        window_live: &|_| bail!("must not check window while locked"),
        restart: &|_, _| bail!("must not restart while locked"),
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: None,
    };

    let report = run_with(state_dir, &deps).unwrap();
    assert!(!report.acted());
    assert!(pushes.borrow().is_empty());
    assert!(store.decisions().unwrap().is_empty());
}

#[test]
fn unwritable_state_dir_deduplicates_failure_push_via_fallback() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    seed_repo(state_dir, "alpha", State::Running, 1);
    fs::create_dir(state_dir.join("foreman").join("watchdog.lock")).unwrap();
    fs::create_dir(state_dir.join("foreman").join("watchdog.json")).unwrap();
    let fallback = tmp.path().join("fallback").join("watchdog.json");

    let pushes = RefCell::new(Vec::<(String, String)>::new());
    let deps = WatchdogDeps {
        server_running: &|| Ok(false),
        start_server: &|_| Ok(()),
        resurrect: &|| Ok(()),
        window_live: &|_| Ok(false),
        restart: &|_, _| Ok(RestartOutcome::Restarted),
        notify: &|title, msg| {
            pushes
                .borrow_mut()
                .push((title.to_string(), msg.to_string()))
        },
        stopped_bots: &|| Ok(Vec::new()),
        restart_bot: &|_| bail!("must not restart a bot"),
        home: Path::new("/home"),
        fallback_state: Some(&fallback),
    };

    assert!(run_with(state_dir, &deps).is_err());
    assert_eq!(pushes.borrow().len(), 1);
    assert!(fallback.exists());

    assert!(run_with(state_dir, &deps).is_err());
    assert_eq!(pushes.borrow().len(), 1);
}

fn bot(state_dir: &Path, name: &str) -> Bot {
    let repo = state_dir.join("repos").join(name);
    fs::create_dir_all(&repo).unwrap();
    crate::test_support::init_repo(&repo);
    let repos = [repo.to_str().unwrap().to_string()];
    BotStore::new(state_dir)
        .create(name, "Keep it green", &repos, Default::default())
        .unwrap()
}

#[test]
fn stopped_bots_come_back_with_or_without_foremen() {
    for with_foreman in [false, true] {
        let tmp = TempDir::new().unwrap();
        let state_dir = tmp.path();
        let triage = bot(state_dir, "triage");
        let broken = bot(state_dir, "broken");
        let foreman = with_foreman.then(|| seed_repo(state_dir, "alpha", State::Running, 5));
        let server_up = Cell::new(false);
        let started_in = RefCell::new(Vec::new());
        let bots = RefCell::new(vec![triage.clone()]);

        let deps = WatchdogDeps {
            server_running: &|| Ok(server_up.get()),
            start_server: &|cwd| {
                started_in.borrow_mut().push(cwd.to_path_buf());
                server_up.set(true);
                Ok(())
            },
            resurrect: &|| Ok(()),
            window_live: &|_| Ok(false),
            restart: &|_, _| Ok(RestartOutcome::Restarted),
            stopped_bots: &|| Ok(bots.borrow().clone()),
            restart_bot: &|bot| {
                if bot.name == "broken" {
                    bail!("no window");
                }
                Ok(())
            },
            home: Path::new("/home"),
            notify: &|_, _| {},
            fallback_state: None,
        };

        let report = run_with(state_dir, &deps).unwrap();
        let cwd = foreman.map_or(PathBuf::from("/home"), |(_, repo)| repo);
        assert_eq!(*started_in.borrow(), [cwd]);
        assert_eq!(report.restarted_bots, ["triage"]);
        assert_eq!(report.restarted.len(), usize::from(with_foreman));
        assert!(report.summary().ends_with("restarted bot: triage"));

        bots.borrow_mut().insert(0, broken);
        let error = run_with(state_dir, &deps).unwrap_err().to_string();
        assert!(error.contains("broken: no window"), "{error}");
    }
}

#[test]
fn a_bot_that_keeps_failing_does_not_hide_a_foreman_that_fails() {
    let tmp = TempDir::new().unwrap();
    let state_dir = tmp.path();
    let broken = bot(state_dir, "broken");
    seed_repo(state_dir, "alpha", State::Running, 5);
    let pushes = RefCell::new(Vec::<String>::new());
    let bot_works = Cell::new(false);
    let foreman_works = Cell::new(true);
    let deps = WatchdogDeps {
        server_running: &|| Ok(true),
        start_server: &|_| bail!("must not start a server"),
        resurrect: &|| bail!("must not resurrect"),
        window_live: &|_| Ok(false),
        restart: &|_, _| {
            if !foreman_works.get() {
                bail!("no foreman window");
            }
            Ok(RestartOutcome::Skipped)
        },
        stopped_bots: &|| Ok(vec![broken.clone()]),
        restart_bot: &|_| {
            if !bot_works.get() {
                bail!("no bot window");
            }
            Ok(())
        },
        home: Path::new("/home"),
        notify: &|title, _| pushes.borrow_mut().push(title.to_string()),
        fallback_state: None,
    };
    let tick = || run_with(state_dir, &deps).is_ok();

    assert!(!tick());
    assert!(!tick());
    assert_eq!(*pushes.borrow(), ["bot updates did not restart"]);

    foreman_works.set(false);
    assert!(!tick());
    assert!(!tick());
    assert_eq!(pushes.borrow().len(), 2);
    assert_eq!(pushes.borrow()[1], "foreman watchdog failed");

    foreman_works.set(true);
    bot_works.set(true);
    assert!(tick());
    bot_works.set(false);
    assert!(!tick());
    let last_two = ["foreman watchdog", "bot updates did not restart"];
    assert_eq!(pushes.borrow()[2..], last_two);
}
