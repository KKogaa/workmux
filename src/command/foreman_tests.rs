use std::fs;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use tempfile::TempDir;

use super::*;
use crate::command::foreman_store::{Decision, Lock};

const HOUR: u64 = 3600;
const FAST: Duration = Duration::from_millis(5);

fn setup() -> (TempDir, Store) {
    let dir = TempDir::new().unwrap();
    let store = Store::for_repo(dir.path(), Path::new("/work/repo"));
    (dir, store)
}

fn request(objective: Option<&str>) -> StartRequest<'static> {
    StartRequest {
        repo: Path::new("/work/repo"),
        objective: objective.map(String::from),
        config: ForemanConfig {
            cycle_interval_secs: Some(HOUR),
            ..ForemanConfig::default()
        },
    }
}

fn window() -> Window {
    Window {
        name: WINDOW_NAME.to_string(),
        session: Some("main".to_string()),
        pane_id: "%7".to_string(),
    }
}

fn start_fake(store: &Store, objective: Option<&str>) -> Result<(String, Lock)> {
    let (sender, receiver) = mpsc::channel();
    let message = start(
        store,
        request(objective),
        || Ok(Vec::new()),
        || {
            sender.send(store.lock_loop()?)?;
            Ok(window())
        },
    )?;
    Ok((message, receiver.recv()?))
}

fn start_loop(store: &Store) -> JoinHandle<Result<()>> {
    let mut handle = None;
    start(
        store,
        request(Some("ship it")),
        || Ok(Vec::new()),
        || {
            let loop_store = Store::at(store.dir().to_path_buf());
            handle = Some(thread::spawn(move || serve(&loop_store, FAST, None)));
            Ok(window())
        },
    )
    .unwrap();
    handle.unwrap()
}

fn actions(store: &Store) -> Vec<Action> {
    let decisions = store.decisions().unwrap();
    decisions.iter().map(|d| d.action).collect()
}

fn wait_for_action(store: &Store, action: Action) {
    let seen = (0..2000).any(|_| {
        thread::sleep(FAST);
        actions(store).contains(&action)
    });
    assert!(seen, "no {action} decision");
}

fn record(store: &Store) -> Record {
    store.load().unwrap().unwrap()
}

#[test]
fn start_creates_the_record_and_logs_start() {
    let (_dir, store) = setup();

    let (message, _alive) = start_fake(&store, Some("ship it")).unwrap();

    assert!(message.contains("'foreman'"), "{message}");
    let record = record(&store);
    assert_eq!(record.objective, "ship it");
    assert_eq!(record.config.cycle_interval_secs, HOUR);
    assert_eq!((record.cycle, record.state), (0, State::Running));
    assert_eq!(record.loop_id.len(), 36);
    assert_eq!(record.last_decision.unwrap().action, Action::Start);
    assert_eq!(actions(&store), [Action::Start]);
}

#[test]
fn start_refuses_while_the_loop_is_alive_and_names_the_window() {
    let (_dir, store) = setup();
    let (_, _alive) = start_fake(&store, Some("ship it")).unwrap();

    let error = start_fake(&store, None).err().unwrap().to_string();

    assert!(
        error.contains("'foreman' (session main, pane %7)"),
        "{error}"
    );
    assert_eq!(actions(&store), [Action::Start]);
}

#[test]
fn start_refuses_and_lists_exposed_items() {
    let (_dir, store) = setup();

    let error = start(
        &store,
        request(Some("ship it")),
        || Ok(vec!["env:FAKE_TOKEN".to_string(), "gh:fake".to_string()]),
        || panic!("no window when the audit fails"),
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("env:FAKE_TOKEN\n  gh:fake"), "{error}");
    assert!(store.load().unwrap().is_none());
    assert!(actions(&store).is_empty());
}

#[test]
fn first_start_needs_an_objective() {
    let (_dir, store) = setup();

    let error = start_fake(&store, None).err().unwrap().to_string();

    assert!(error.contains("--objective"), "{error}");
}

#[test]
fn start_fails_when_the_state_dir_is_not_writable() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("occupied");
    fs::write(&file, "").unwrap();
    let store = Store::at(file.join("state"));

    let error = start_fake(&store, Some("ship it"))
        .err()
        .unwrap()
        .to_string();

    assert!(error.contains("is not writable"), "{error}");
}

#[test]
fn a_cycle_appends_exactly_one_line_and_keeps_earlier_ones() {
    let (_dir, store) = setup();
    let (_, _alive) = start_fake(&store, Some("ship it")).unwrap();
    let log = store.dir().join("decisions.jsonl");
    let before = fs::read_to_string(&log).unwrap();

    boundary(&store, true).unwrap();

    let after = fs::read_to_string(&log).unwrap();
    let added = after.strip_prefix(&before).unwrap();
    assert_eq!(added.lines().count(), 1);
    let line: serde_json::Value = serde_json::from_str(added).unwrap();
    assert_eq!(line["action"], "tick");
    assert_eq!(line["cycle"], 1);
    assert_eq!(line["state"], "running");
    assert!(line["item"].is_null());
    assert!(line["time"].is_string() && line["reason"].is_string());
}

#[test]
fn pause_stops_cycles_until_resume() {
    let (_dir, store) = setup();
    let (_, _alive) = start_fake(&store, Some("ship it")).unwrap();

    pause(&store).unwrap();
    boundary(&store, true).unwrap();

    assert_eq!(record(&store).cycle, 0);
    assert_eq!(actions(&store), [Action::Start, Action::Paused]);
    let paused_at = record(&store).paused_at.unwrap();
    let shown = status(&store, Path::new("/work/repo")).unwrap();
    assert!(
        shown.contains(&format!("paused since {paused_at}")),
        "{shown}"
    );

    resume(&store).unwrap();
    boundary(&store, true).unwrap();

    assert_eq!(record(&store).cycle, 1);
    assert_eq!(record(&store).paused_at, None);
}

#[test]
fn stop_ends_the_running_loop() {
    let (_dir, store) = setup();
    let handle = start_loop(&store);
    wait_for_action(&store, Action::Tick);

    stop(&store, &ForemanConfig::default()).unwrap();

    handle.join().unwrap().unwrap();
    assert_eq!(record(&store).state, State::Stopped);
    assert_eq!(
        actions(&store),
        [Action::Start, Action::Tick, Action::Stopped]
    );
}

#[test]
fn start_after_a_crash_carries_on_from_the_logged_cycle() {
    let (_dir, store) = setup();
    let (_, alive) = start_fake(&store, Some("ship it")).unwrap();
    boundary(&store, true).unwrap();
    boundary(&store, true).unwrap();
    let loop_id = record(&store).loop_id;
    let mut stale = record(&store);
    stale.cycle = 1;
    store.save(&stale).unwrap();
    drop(alive);
    let shown = status(&store, Path::new("/work/repo")).unwrap();
    assert!(shown.contains("loop not running"), "{shown}");

    let (_, _alive) = start_fake(&store, None).unwrap();

    let record = record(&store);
    assert_eq!((record.cycle, record.objective.as_str()), (2, "ship it"));
    assert_eq!(record.loop_id, loop_id);
}

#[test]
fn a_paused_loop_stays_paused_after_recovery() {
    let (_dir, store) = setup();
    let (_, alive) = start_fake(&store, Some("ship it")).unwrap();
    pause(&store).unwrap();
    drop(alive);

    let (message, _alive) = start_fake(&store, None).unwrap();

    assert!(message.contains("still paused"), "{message}");
    assert_eq!(record(&store).state, State::Paused);
}

#[test]
fn a_partial_line_is_skipped_and_never_rewritten() {
    let (_dir, store) = setup();
    let (_, _alive) = start_fake(&store, Some("ship it")).unwrap();
    let log = store.dir().join("decisions.jsonl");
    let torn = format!("{}{{\"time\":", fs::read_to_string(&log).unwrap());
    fs::write(&log, &torn).unwrap();

    boundary(&store, true).unwrap();

    assert!(fs::read_to_string(&log).unwrap().starts_with(&torn));
    assert_eq!(actions(&store), [Action::Start, Action::Tick]);
}

#[test]
fn status_shows_only_the_last_five_decisions() {
    let (_dir, store) = setup();
    let (_, _alive) = start_fake(&store, Some("ship it")).unwrap();
    (0..6).for_each(|_| {
        boundary(&store, true).unwrap();
    });

    let shown = status(&store, Path::new("/work/repo")).unwrap();

    assert!(shown.contains("foreman: running"), "{shown}");
    assert!(shown.contains("cycle: 6"), "{shown}");
    let listed: Vec<&str> = shown.lines().filter(|l| l.starts_with("  ")).collect();
    assert_eq!(listed.len(), 5);
    assert!(listed[0].contains("cycle 2  tick"), "{shown}");
}

#[test]
fn actions_use_the_contract_names() {
    let names = [
        "start",
        "tick",
        "dispatch",
        "idle",
        "pause_until",
        "outside-window",
        "at-cap",
        "policy-error",
        "parked",
        "revived",
        "paused",
        "stopped",
    ];
    names.iter().for_each(|name| {
        let line = format!(
            r#"{{"time":"t","cycle":1,"state":"running","action":"{name}","item":null,"reason":"r"}}"#
        );
        let decision: Decision = serde_json::from_str(&line).unwrap();
        assert_eq!(decision.action.to_string(), *name);
    });
}

#[test]
fn each_repository_gets_its_own_state_dir() {
    let state = Path::new("/state");
    let first = Store::for_repo(state, Path::new("/a/repo"));
    let second = Store::for_repo(state, Path::new("/b/repo"));

    assert_ne!(first.dir(), second.dir());
}
