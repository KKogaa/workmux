use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use tempfile::TempDir;
use time::{Date, Month, PrimitiveDateTime};

use super::*;
use crate::command::foreman_policy::{Host, Idle, Launched, OrchestratorState, Running};
use crate::command::foreman_store::{Decision, InFlight, Lock, PolicyPause};
use crate::command::foreman_window::RunWindow;

const HOUR: u64 = 3600;
const FAST: Duration = Duration::from_millis(5);
const IDLE_AFTER: Duration = Duration::from_secs(30 * 60);
const IDLE: &str = r#"{"v":1,"action":"idle","reason":"backlog empty"}"#;

#[derive(Default)]
struct FakeHost {
    prompts: Mutex<Vec<String>>,
    fails: bool,
    pauses: Option<Store>,
    done: bool,
    released: Mutex<Vec<String>>,
    server_started_at: Option<i64>,
    running: Mutex<Vec<Running>>,
    cap: Option<usize>,
    unreadable_cap: bool,
    gone: Mutex<Vec<String>>,
    slow_start: bool,
    idle: Mutex<Vec<(u64, Idle)>>,
    prune_after: Option<u64>,
    closed: Mutex<Vec<String>>,
    linked: Mutex<Vec<Option<String>>>,
    relinked: Mutex<Vec<(String, String)>>,
    specs: Mutex<Vec<crate::command::foreman_policy::OrchestratorSpec>>,
    captures: Mutex<Option<String>>,
    claim_error: Mutex<Option<String>>,
    claimed_items: Mutex<Vec<String>>,
}

impl Host for FakeHost {
    fn state(&self, orchestrator: &InFlight) -> Result<OrchestratorState> {
        if let Some(store) = &self.pauses {
            pause(store)?;
        }
        if self.gone.lock().unwrap().contains(&orchestrator.pane_id) {
            return Ok(OrchestratorState::Gone);
        }
        Ok(if self.done {
            OrchestratorState::Done
        } else {
            OrchestratorState::Running
        })
    }

    fn release(&self, orchestrator: &InFlight) {
        self.released
            .lock()
            .unwrap()
            .push(orchestrator.item.clone());
    }

    fn server_started_at(&self) -> Result<i64> {
        self.server_started_at.context("no tmux server")
    }

    fn running(&self) -> Result<Vec<Running>> {
        Ok(self.running.lock().unwrap().clone())
    }

    fn max_orchestrators(&self) -> Result<usize> {
        if self.unreadable_cap {
            bail!("bad config");
        }
        Ok(self
            .cap
            .unwrap_or(ForemanConfig::default().max_orchestrators()))
    }

    fn idle(&self, secs: u64) -> Result<Vec<Idle>> {
        Ok(self
            .idle
            .lock()
            .unwrap()
            .iter()
            .filter(|(age, _)| *age >= secs)
            .map(|(_, idle)| idle.clone())
            .collect())
    }

    fn prune_after(&self) -> Option<u64> {
        self.prune_after
    }

    fn relink(&self, pane_id: &str, orchestrator_id: &str) -> Result<()> {
        self.relinked
            .lock()
            .unwrap()
            .push((pane_id.to_string(), orchestrator_id.to_string()));
        Ok(())
    }

    fn claim(&self, _: &str, item: &str) -> Result<crate::issue_owner::Claim> {
        self.claimed_items.lock().unwrap().push(item.to_string());
        if let Some(error) = self.claim_error.lock().unwrap().clone() {
            bail!("{error}");
        }
        Ok(crate::issue_owner::Claim::empty())
    }

    fn dispatch(
        &self,
        cycle: u64,
        _: &Path,
        loop_id: &str,
        prompt_file: &Path,
        orchestrator_id: Option<&str>,
        spec: &crate::command::foreman_policy::OrchestratorSpec,
    ) -> Result<Launched> {
        if self.fails {
            bail!("no harness");
        }
        self.prompts
            .lock()
            .unwrap()
            .push(fs::read_to_string(prompt_file)?);
        self.linked
            .lock()
            .unwrap()
            .push(orchestrator_id.map(String::from));
        self.specs.lock().unwrap().push(spec.clone());
        let window = format!("orchestrator-foreman-{cycle}");
        let pane_id = format!("%{cycle}");
        if !self.slow_start {
            self.running.lock().unwrap().push(Running {
                pane_id: pane_id.clone(),
                ..running(&window, Some(loop_id))
            });
        }
        Ok(Launched {
            window,
            pane_id,
            orchestrator_id: Some(orchestrator_id.map_or(format!("orch-{cycle}"), String::from)),
            harness: spec.harness.clone(),
            model: spec.model.clone(),
            effort: spec.effort.clone(),
        })
    }

    fn close(&self, orchestrator: &InFlight, _: &str) -> Result<()> {
        self.closed
            .lock()
            .unwrap()
            .push(orchestrator.window.clone());
        self.running
            .lock()
            .unwrap()
            .retain(|live| live.window != orchestrator.window);
        Ok(())
    }

    fn capture(&self, _: &InFlight) -> Result<Option<String>> {
        Ok(self.captures.lock().unwrap().clone())
    }
}

fn running(window: &str, loop_id: Option<&str>) -> Running {
    Running {
        window: window.to_string(),
        pane_id: "%0".to_string(),
        loop_id: loop_id.map(String::from),
        state: OrchestratorState::Running,
    }
}

fn capped(cap: usize) -> FakeHost {
    FakeHost {
        cap: Some(cap),
        ..FakeHost::default()
    }
}

fn policy(command: &str, timeout_secs: u64) -> Policy {
    Policy::new(&ForemanConfig {
        policy_command: Some(command.to_string()),
        policy_timeout_secs: Some(timeout_secs),
        ..ForemanConfig::default()
    })
}

fn answering(answer: &str) -> String {
    format!("cat <<'EOF'\n{answer}\nEOF")
}

fn local(day: u8, hour: u8, minute: u8) -> PrimitiveDateTime {
    let date = Date::from_calendar_date(2026, Month::January, day).unwrap();
    date.with_hms(hour, minute, 0).unwrap()
}

fn noon() -> PrimitiveDateTime {
    local(1, 12, 0)
}

fn night_boundary(store: &Store, at: PrimitiveDateTime, command: &str, host: &FakeHost) -> bool {
    let mut moved = record(store);
    moved.repo = "/".into();
    store.save(&moved).unwrap();
    let cycle = Cycle {
        policy: policy(command, 30),
        breaker: Default::default(),
        thrash: Default::default(),
        host,
        poll: FAST,
        idle_after: IDLE_AFTER,
        window: ForemanConfig::default().window(),
        clock: &move || at,
        codemaxxing_on: false,
    };
    matches!(boundary(store, true, &cycle).unwrap(), Boundary::Ran { .. })
}

fn run_cycle(store: &Store, command: &str, host: &FakeHost) -> Duration {
    let mut moved = record(store);
    moved.repo = "/".into();
    store.save(&moved).unwrap();
    let cycle = Cycle {
        policy: policy(command, 30),
        breaker: Default::default(),
        thrash: Default::default(),
        host,
        poll: FAST,
        idle_after: IDLE_AFTER,
        window: RunWindow::Always,
        clock: &noon,
        codemaxxing_on: false,
    };
    match boundary(store, true, &cycle).unwrap() {
        Boundary::Ran { next_in } => next_in,
        _ => Duration::ZERO,
    }
}

fn tick(store: &Store) {
    run_cycle(store, &answering(IDLE), &FakeHost::default());
}

fn started() -> (TempDir, Store, Lock) {
    let (dir, store) = setup();
    let (_, alive) = start_fake(&store, Some("ship it")).unwrap();
    (dir, store, alive)
}

fn last(store: &Store) -> Decision {
    store.decisions().unwrap().pop().unwrap()
}

fn dispatch(item: &str) -> String {
    answering(&format!(
        r#"{{"v":1,"action":"dispatch","item":"{item}","prompt":"do {item}","reason":"board: P0"}}"#
    ))
}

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
        StartRequest {
            repo: Path::new("/"),
            ..request(Some("ship it"))
        },
        || Ok(Vec::new()),
        || {
            let loop_store = Store::at(store.dir().to_path_buf());
            handle = Some(thread::spawn(move || {
                let cycle = Cycle {
                    policy: policy(&answering(IDLE), 30),
                    breaker: Default::default(),
                    thrash: Default::default(),
                    host: &FakeHost::default(),
                    poll: FAST,
                    idle_after: IDLE_AFTER,
                    window: RunWindow::Always,
                    clock: &noon,
                    codemaxxing_on: false,
                };
                serve(&loop_store, &cycle, None)
            }));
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
fn start_warns_and_logs_exposed_items_under_codemaxxing() {
    let (_dir, store) = setup();
    let (sender, receiver) = mpsc::channel();

    let (outcome, message) = start_with_mode(
        &store,
        request(Some("ship it")),
        || Ok(vec!["env:FAKE_TOKEN".to_string(), "gh:fake".to_string()]),
        || {
            sender.send(store.lock_loop()?)?;
            Ok(window())
        },
        false,
        true,
    )
    .unwrap();
    let _alive = receiver.recv().unwrap();

    assert_eq!(outcome, RestartOutcome::Restarted);
    assert!(message.contains("foreman started"), "{message}");
    let start_decision = store
        .decisions()
        .unwrap()
        .into_iter()
        .find(|d| d.action == Action::Start)
        .unwrap();
    assert_eq!(
        start_decision.reason,
        "new loop (audit warnings: env:FAKE_TOKEN, gh:fake)"
    );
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

    tick(&store);

    let after = fs::read_to_string(&log).unwrap();
    let added = after.strip_prefix(&before).unwrap();
    assert_eq!(added.lines().count(), 1);
    let line: serde_json::Value = serde_json::from_str(added).unwrap();
    assert_eq!(line["action"], "idle");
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
    tick(&store);

    assert_eq!(record(&store).cycle, 0);
    assert_eq!(actions(&store), [Action::Start, Action::Paused]);
    let paused_at = record(&store).paused_at.unwrap();
    let shown = status(&store, Path::new("/work/repo")).unwrap();
    assert!(
        shown.contains(&format!("paused since {paused_at}")),
        "{shown}"
    );

    resume(&store).unwrap();
    tick(&store);

    assert_eq!(record(&store).cycle, 1);
    assert_eq!(record(&store).paused_at, None);
}

#[test]
fn stop_ends_the_running_loop() {
    let (_dir, store) = setup();
    let handle = start_loop(&store);
    wait_for_action(&store, Action::Idle);

    stop(&store, &ForemanConfig::default()).unwrap();

    handle.join().unwrap().unwrap();
    assert_eq!(record(&store).state, State::Stopped);
    assert_eq!(
        actions(&store),
        [Action::Start, Action::Idle, Action::Stopped]
    );
}

fn thread_cpu_time() -> Duration {
    let mut spent = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let read = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut spent) };
    assert_eq!(read, 0);
    Duration::new(spent.tv_sec as u64, spent.tv_nsec as u32)
}

fn cpu_time_of_a_waiting_loop(store: &Store) -> Duration {
    let loop_store = Store::at(store.dir().to_path_buf());
    let handle = thread::spawn(move || {
        let cycle = Cycle {
            policy: policy(&answering(IDLE), 30),
            breaker: Default::default(),
            thrash: Default::default(),
            host: &FakeHost::default(),
            poll: FAST,
            idle_after: IDLE_AFTER,
            window: RunWindow::Always,
            clock: &noon,
            codemaxxing_on: false,
        };
        serve(&loop_store, &cycle, None).unwrap();
        thread_cpu_time()
    });
    thread::sleep(Duration::from_millis(500));
    request_stop(store).unwrap();
    handle.join().unwrap()
}

#[test]
fn a_paused_loop_sleeps_between_polls() {
    let (_dir, store) = setup();
    drop(start_fake(&store, Some("ship it")).unwrap());
    pause(&store).unwrap();

    let spent = cpu_time_of_a_waiting_loop(&store);

    assert!(spent < Duration::from_millis(100), "{spent:?}");
}

#[test]
fn a_loop_sleeping_on_quota_sleeps_between_polls() {
    let (_dir, store) = setup();
    drop(start_fake(&store, Some("ship it")).unwrap());
    let mut limited = record(&store);
    limited.paused_until = Some(PolicyPause {
        until: "2999-01-01T00:00:00Z".to_string(),
        reason: "quota".to_string(),
    });
    store.save(&limited).unwrap();

    let spent = cpu_time_of_a_waiting_loop(&store);

    assert!(spent < Duration::from_millis(100), "{spent:?}");
}

#[test]
fn start_after_a_crash_carries_on_from_the_logged_cycle() {
    let (_dir, store) = setup();
    let (_, alive) = start_fake(&store, Some("ship it")).unwrap();
    tick(&store);
    tick(&store);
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

    tick(&store);

    assert!(fs::read_to_string(&log).unwrap().starts_with(&torn));
    assert_eq!(actions(&store), [Action::Start, Action::Idle]);
}

#[test]
fn status_shows_only_the_last_five_decisions() {
    let (_dir, store) = setup();
    let (_, _alive) = start_fake(&store, Some("ship it")).unwrap();
    (0..6).for_each(|_| {
        tick(&store);
    });

    let shown = status(&store, Path::new("/work/repo")).unwrap();

    assert!(shown.contains("foreman: running"), "{shown}");
    assert!(shown.contains("cycle: 6"), "{shown}");
    let listed: Vec<&str> = shown.lines().filter(|l| l.starts_with("  ")).collect();
    assert_eq!(listed.len(), 5);
    assert!(listed[0].contains("cycle 2  idle"), "{shown}");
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
        "would-dispatch",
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

#[test]
fn the_policy_reads_the_contract_on_stdin() {
    let (_dir, store, _alive) = started();
    let seen = store.dir().join("stdin.json");
    let command = format!("cat > {}; {}", seen.display(), answering(IDLE));
    run_cycle(&store, &dispatch("o/r#1"), &FakeHost::default());

    run_cycle(&store, &command, &FakeHost::default());

    let mut input: serde_json::Value = serde_json::from_slice(&fs::read(seen).unwrap()).unwrap();
    let started_at = input["orchestrators"][0]["started_at"].take();
    assert!(started_at.is_string());
    assert_eq!(
        input,
        serde_json::json!({
            "v": 1, "loop_id": record(&store).loop_id, "objective": "ship it", "repo": "/",
            "cycle": 2,
            "orchestrators": [{"window": "orchestrator-foreman-1", "item": "o/r#1",
                "started_at": null, "state": "running"}],
            "in_flight": ["o/r#1"], "parked": [], "attempts": {}, "policy_state": {}
        })
    );
}

#[test]
fn dispatch_starts_an_orchestrator_and_records_the_item() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();

    run_cycle(&store, &dispatch("o/r#1"), &host);

    assert_eq!(*host.prompts.lock().unwrap(), ["do o/r#1"]);
    let flight = record(&store).in_flight.remove(0);
    assert_eq!(
        (flight.item.as_str(), flight.pane_id.as_str()),
        ("o/r#1", "%1")
    );
    let decision = last(&store);
    assert_eq!(decision.action, Action::Dispatch);
    assert_eq!(decision.item.as_deref(), Some("o/r#1"));
    assert_eq!(decision.reason, "board: P0");
}

#[test]
fn dispatch_refuses_items_in_flight_or_parked() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    let mut parked = record(&store);
    parked.parked = vec!["o/r#2".to_string()];
    store.save(&parked).unwrap();
    run_cycle(&store, &dispatch("o/r#1"), &host);

    for (item, why) in [("O/R#1", "already in flight"), ("o/r#2", "is parked")] {
        run_cycle(&store, &dispatch(item), &host);

        assert_eq!(last(&store).action, Action::Idle);
        assert!(last(&store).reason.contains(why), "{}", last(&store).reason);
    }

    assert_eq!(host.prompts.lock().unwrap().len(), 1);
}

#[test]
fn at_the_cap_nothing_is_spawned_or_claimed() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    run_cycle(&store, &dispatch("o/r#1"), &host);

    run_cycle(&store, &dispatch("o/r#2"), &host);

    let decision = last(&store);
    assert_eq!(decision.action, Action::AtCap);
    assert_eq!(decision.item.as_deref(), Some("o/r#2"));
    assert_eq!(decision.reason, "1 of 1 running: board: P0");
    assert_eq!(host.prompts.lock().unwrap().len(), 1);
    assert_eq!(record(&store).in_flight.len(), 1);
}

#[test]
fn only_this_loops_orchestrators_count_and_the_policy_sees_the_others() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    *host.running.lock().unwrap() = vec![
        running("orchestrator", None),
        running("orchestrator-foreman-1", Some("another-loop")),
    ];
    let seen = store.dir().join("stdin.json");
    let command = format!("cat > {}; {}", seen.display(), dispatch("o/r#1"));

    run_cycle(&store, &command, &host);

    assert_eq!(last(&store).action, Action::Dispatch);
    let input: serde_json::Value = serde_json::from_slice(&fs::read(seen).unwrap()).unwrap();
    assert_eq!(
        input["orchestrators"],
        serde_json::json!([
            {"window": "orchestrator", "item": "", "started_at": "", "state": "running"},
            {"window": "orchestrator-foreman-1", "item": "", "started_at": "", "state": "running"}
        ])
    );
}

#[test]
fn a_merged_item_frees_its_slot() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    run_cycle(&store, &dispatch("o/r#1"), &host);
    let merged = r#"{"v":1,"action":"dispatch","item":"o/r#2","prompt":"next","reason":"board",
        "outcomes":[{"item":"o/r#1","result":"merged","detail":"PR 5"}]}"#;

    run_cycle(&store, &answering(merged), &host);

    assert_eq!(last(&store).action, Action::Dispatch);
    assert_eq!(record(&store).in_flight[0].item, "o/r#2");
}

#[test]
fn an_untagged_window_of_an_item_in_flight_still_counts() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    run_cycle(&store, &dispatch("o/r#1"), &host);
    host.running.lock().unwrap()[0].loop_id = None;

    run_cycle(&store, &dispatch("o/r#2"), &host);

    assert_eq!(last(&store).action, Action::AtCap);
}

#[test]
fn a_lowered_cap_stops_spawning_until_foreman_is_under_it() {
    let (_dir, store, _alive) = started();
    let mut host = capped(2);
    run_cycle(&store, &dispatch("o/r#1"), &host);
    run_cycle(&store, &dispatch("o/r#2"), &host);
    host.cap = Some(1);

    run_cycle(&store, &dispatch("o/r#3"), &host);

    assert_eq!(last(&store).action, Action::AtCap);
    assert_eq!(host.running.lock().unwrap().len(), 2);

    host.running.lock().unwrap().clear();
    run_cycle(&store, &dispatch("o/r#3"), &host);

    assert_eq!(last(&store).action, Action::Dispatch);
}

#[test]
fn an_unreadable_cap_spawns_and_claims_nothing() {
    let (_dir, store, _alive) = started();
    let host = FakeHost {
        unreadable_cap: true,
        ..FakeHost::default()
    };

    run_cycle(&store, &dispatch("o/r#1"), &host);

    assert_eq!(last(&store).action, Action::Idle);
    assert_eq!(last(&store).reason, "could not check the cap: bad config");
    assert!(host.prompts.lock().unwrap().is_empty());
    assert!(record(&store).in_flight.is_empty());
}

#[test]
fn the_record_carries_the_cap_in_force() {
    let (_dir, store, _alive) = started();
    assert_eq!(record(&store).config.max_orchestrators, Some(1));

    run_cycle(&store, &answering(IDLE), &capped(3));

    assert_eq!(record(&store).config.max_orchestrators, Some(3));
}

#[test]
fn a_cap_of_zero_asks_the_policy_and_spawns_nothing() {
    let (_dir, store, _alive) = started();
    let host = capped(0);

    run_cycle(&store, &dispatch("o/r#1"), &host);

    let decision = last(&store);
    assert_eq!(decision.action, Action::WouldDispatch);
    assert_eq!(decision.item.as_deref(), Some("o/r#1"));
    assert_eq!(decision.reason, "board: P0");
    assert!(host.prompts.lock().unwrap().is_empty());
    assert!(record(&store).in_flight.is_empty());
}

#[test]
fn a_failed_launch_leaves_the_item_free() {
    let (_dir, store, _alive) = started();
    let host = FakeHost {
        fails: true,
        ..FakeHost::default()
    };

    run_cycle(&store, &dispatch("o/r#1"), &host);

    assert!(record(&store).in_flight.is_empty());
    assert_eq!(last(&store).reason, "dispatch failed: no harness");
}

#[test]
fn outcomes_unpark_and_policy_state_are_recorded() {
    let (_dir, store, _alive) = started();
    let host = capped(3);
    ["o/r#1", "o/r#2", "o/r#3"].iter().for_each(|item| {
        run_cycle(&store, &dispatch(item), &host);
    });
    let mut parked = record(&store);
    parked.parked = vec!["o/r#4".to_string()];
    parked.attempts.insert("o/r#4".to_string(), 2);
    store.save(&parked).unwrap();
    let answer = r#"{"v":1,"action":"idle","reason":"wait",
        "outcomes":[{"item":"o/r#1","result":"merged","detail":"PR 5"},
                    {"item":"o/r#2","result":"failed","detail":"closed"},
                    {"item":"o/r#3","result":"gated","detail":"asks"}],
        "unpark":["o/r#4"],"policy_state":{"seen":1}}"#;

    run_cycle(&store, &answering(answer), &host);

    let record = record(&store);
    let in_flight: Vec<&str> = record.in_flight.iter().map(|f| f.item.as_str()).collect();
    assert_eq!(in_flight, ["o/r#3"]);
    assert_eq!(
        record.attempts.into_iter().collect::<Vec<_>>(),
        [("o/r#2".to_string(), 1)]
    );
    assert_eq!(record.parked, ["o/r#3"]);
    assert_eq!(record.policy_state["seen"], 1);
    let reason = last(&store).reason;
    assert!(reason.contains("o/r#1 merged (PR 5)"), "{reason}");
    let logged: Vec<(Action, String, String)> = store
        .decisions()
        .unwrap()
        .into_iter()
        .filter(|d| matches!(d.action, Action::Merged | Action::Failed | Action::Gated))
        .filter_map(|d| Some((d.action, d.item?, d.reason)))
        .collect();
    assert_eq!(
        logged,
        [
            (Action::Merged, "o/r#1".into(), "PR 5".into()),
            (Action::Failed, "o/r#2".into(), "closed".into()),
            (Action::Gated, "o/r#3".into(), "asks".into()),
        ]
    );
    assert_eq!(*host.released.lock().unwrap(), ["o/r#1", "o/r#2"]);
}

#[test]
fn pause_until_sleeps_and_shows_in_status() {
    let (_dir, store, _alive) = started();
    let answer =
        r#"{"v":1,"action":"pause_until","until":"2999-01-01T00:00:00Z","reason":"quota"}"#;
    run_cycle(&store, &answering(answer), &FakeHost::default());

    tick(&store);

    assert_eq!(record(&store).cycle, 1);
    assert_eq!(last(&store).action, Action::PauseUntil);
    let shown = status(&store, Path::new("/work/repo")).unwrap();
    assert!(
        shown.contains("foreman: paused by policy until 2999-01-01T00:00:00Z (quota)"),
        "{shown}"
    );

    resume(&store).unwrap();
    tick(&store);

    assert_eq!(record(&store).cycle, 2);
}

#[test]
fn an_elapsed_policy_pause_makes_the_cycle_due() {
    let (_dir, store, _alive) = started();
    let mut slept = record(&store);
    slept.repo = "/".into();
    slept.paused_until = Some(PolicyPause {
        until: "2000-01-01T00:00:00Z".to_string(),
        reason: "quota".to_string(),
    });
    store.save(&slept).unwrap();
    let cycle = Cycle {
        policy: policy(&answering(IDLE), 30),
        breaker: Default::default(),
        thrash: Default::default(),
        host: &FakeHost::default(),
        poll: FAST,
        idle_after: IDLE_AFTER,
        window: RunWindow::Always,
        clock: &noon,
        codemaxxing_on: false,
    };

    boundary(&store, false, &cycle).unwrap();

    assert_eq!(record(&store).cycle, 1);
    assert_eq!(record(&store).paused_until, None);
}

#[test]
fn a_pause_until_a_past_time_waits_the_interval() {
    let (_dir, store, _alive) = started();
    let answer =
        r#"{"v":1,"action":"pause_until","until":"2000-01-01T00:00:00Z","reason":"quota"}"#;

    let next_in = run_cycle(&store, &answering(answer), &FakeHost::default());

    assert_eq!(next_in, Duration::from_secs(HOUR));
    assert_eq!(record(&store).paused_until, None);
    assert_eq!(last(&store).action, Action::PauseUntil);
}

#[test]
fn a_pick_made_while_foreman_was_paused_is_refused() {
    let (_dir, store, _alive) = started();
    run_cycle(&store, &dispatch("o/r#1"), &FakeHost::default());
    let host = FakeHost {
        pauses: Some(Store::at(store.dir().to_path_buf())),
        ..FakeHost::default()
    };

    run_cycle(&store, &dispatch("o/r#2"), &host);

    assert!(host.prompts.lock().unwrap().is_empty());
    let reason = last(&store).reason;
    assert!(reason.contains("paused during the cycle"), "{reason}");
}

#[test]
fn bad_answers_are_policy_errors_with_stderr() {
    let cases = [
        ("echo boom >&2; exit 3", "boom"),
        ("echo nonsense", "invalid JSON"),
        (
            r#"echo '{"v":2,"action":"idle","reason":"r"}'"#,
            "version 2",
        ),
        (
            r#"echo '{"v":1,"action":"dispatch","item":"x","prompt":"p","reason":"r"}'"#,
            "owner/repo#n",
        ),
        (
            r#"echo '{"v":1,"action":"pause_until","until":"soon","reason":"r"}'"#,
            "ISO 8601",
        ),
    ];
    for (command, expected) in cases {
        let (_dir, store, _alive) = started();
        let host = FakeHost::default();

        run_cycle(&store, command, &host);

        let decision = last(&store);
        assert_eq!(decision.action, Action::PolicyError, "{command}");
        assert!(decision.reason.contains(expected), "{}", decision.reason);
        assert!(host.prompts.lock().unwrap().is_empty());
    }
}

#[test]
fn every_item_id_form_is_dispatched() {
    let items = [
        "o/r#1",
        "ci:build",
        "ci:Build and test",
        "ci:release: linux #2",
        "alert:1",
        "alert:120",
    ];
    for item in items {
        let (_dir, store, _alive) = started();

        run_cycle(&store, &dispatch(item), &FakeHost::default());

        let decision = last(&store);
        assert_eq!(decision.action, Action::Dispatch, "{item}");
        assert_eq!(decision.item.as_deref(), Some(item));
    }
}

#[test]
fn a_malformed_item_id_is_a_policy_error() {
    let items = [
        "ci:", "ci: ", "ci: x", "ci:x ", r"ci:a\nb", r"ci:a\rb", r"ci:x\n", "CI:build", "alert:",
        "alert:0", "alert:01", "alert:-1", "alert:+1", "alert:1a", "alert: 1", "alert:1 ",
    ];
    for item in items {
        let (_dir, store, _alive) = started();
        let host = FakeHost::default();

        run_cycle(&store, &dispatch(item), &host);

        assert_eq!(last(&store).action, Action::PolicyError, "{item}");
        assert!(host.prompts.lock().unwrap().is_empty(), "{item}");
    }
}

#[test]
fn ci_and_alert_items_can_be_parked_and_unparked() {
    for item in ["ci:Build and test", "alert:7"] {
        let (_dir, store, _alive) = started();
        let host = FakeHost::default();
        run_cycle(&store, &dispatch(item), &host);
        run_cycle(&store, &outcomes(&[(item, "gated", "asks")]), &host);
        assert_eq!(record(&store).parked, [item]);

        unpark(&store, item, |_| {}).unwrap();

        assert!(record(&store).parked.is_empty(), "{item}");
    }
}

#[test]
fn a_slow_policy_is_killed_and_logged() {
    let (_dir, store, _alive) = started();
    let mut moved = record(&store);
    moved.repo = "/".into();
    store.save(&moved).unwrap();
    let cycle = Cycle {
        policy: policy("sleep 30", 1),
        breaker: Default::default(),
        thrash: Default::default(),
        host: &FakeHost::default(),
        poll: FAST,
        idle_after: IDLE_AFTER,
        window: RunWindow::Always,
        clock: &noon,
        codemaxxing_on: false,
    };
    let begun = Instant::now();

    boundary(&store, true, &cycle).unwrap();

    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!(last(&store).reason, "timed out after 1s");
}

#[test]
fn errors_back_off_and_the_third_in_a_row_pauses() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    let interval = Duration::from_secs(HOUR);

    assert_eq!(run_cycle(&store, "exit 1", &host), interval * 2);
    tick(&store);
    assert_eq!(run_cycle(&store, "exit 1", &host), interval * 2);
    assert_eq!(run_cycle(&store, "exit 1", &host), interval * 4);
    assert_eq!(record(&store).state, State::Running);
    run_cycle(&store, "exit 1", &host);

    assert_eq!(record(&store).state, State::Paused);
    assert_eq!(last(&store).action, Action::Paused);
    assert_eq!(last(&store).reason, "3 policy errors in a row");
    resume(&store).unwrap();
    assert_eq!(record(&store).policy_errors, 0);
}

#[test]
fn stop_interrupts_a_running_policy() {
    let (_dir, store, _alive) = started();
    let running = Store::at(store.dir().to_path_buf());
    let cycle = thread::spawn(move || run_cycle(&running, "sleep 30", &FakeHost::default()));
    let advanced = (0..2000).any(|_| {
        thread::sleep(FAST);
        record(&store).cycle == 1
    });
    assert!(advanced);

    request_stop(&store).unwrap();
    cycle.join().unwrap();

    assert_eq!(last(&store).action, Action::Stopped);
}

fn outcomes(entries: &[(&str, &str, &str)]) -> String {
    let entries: Vec<_> = entries
        .iter()
        .map(|(item, result, detail)| {
            serde_json::json!({"item": item, "result": result, "detail": detail})
        })
        .collect();
    let answer = serde_json::json!({"v":1,"action":"idle","reason":"r","outcomes":entries});
    answering(&answer.to_string())
}

fn attempt(store: &Store, host: &FakeHost, item: &str, result: &str, detail: &str) {
    run_cycle(store, &dispatch(item), host);
    host.running.lock().unwrap().clear();
    run_cycle(store, &outcomes(&[(item, result, detail)]), host);
}

#[test]
fn an_item_out_of_attempts_is_parked_with_every_reason_instead_of_dispatched() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    attempt(&store, &host, "o/r#1", "failed", "PR #5 closed unmerged");
    attempt(
        &store,
        &host,
        "o/r#1",
        "failed",
        "the worker ended without a PR",
    );

    run_cycle(&store, &dispatch("O/R#1"), &host);

    let decision = last(&store);
    assert_eq!(decision.action, Action::Parked);
    assert_eq!(decision.item.as_deref(), Some("O/R#1"));
    assert_eq!(
        decision.reason,
        "2 failed attempts: [1] PR #5 closed unmerged; [2] the worker ended without a PR"
    );
    assert_eq!(record(&store).parked, ["O/R#1"]);
    assert_eq!(record(&store).state, State::Running);
    assert_eq!(host.prompts.lock().unwrap().len(), 2);

    let seen = store.dir().join("stdin.json");
    run_cycle(
        &store,
        &format!("cat > {}; {}", seen.display(), answering(IDLE)),
        &host,
    );
    let input: serde_json::Value = serde_json::from_slice(&fs::read(seen).unwrap()).unwrap();
    assert_eq!(input["parked"], serde_json::json!(["O/R#1"]));
}

#[test]
fn a_gated_item_is_parked_once_and_the_loop_goes_on() {
    let (_dir, store, _alive) = started();
    let mut host = FakeHost::default();
    run_cycle(&store, &dispatch("o/r#1"), &host);
    let gated = outcomes(&[("o/r#1", "gated", "asks a question")]);

    run_cycle(&store, &gated, &host);
    assert_eq!(host.running.lock().unwrap().len(), 1, "closed mid-turn");
    host.done = true;
    run_cycle(&store, &gated, &host);
    run_cycle(&store, &dispatch("o/r#2"), &host);

    let decisions = store.decisions().unwrap();
    let parked: Vec<_> = decisions
        .iter()
        .filter(|d| d.action == Action::Parked)
        .map(|d| (d.item.as_deref(), d.reason.as_str()))
        .collect();
    assert_eq!(parked, [(Some("o/r#1"), "gated: asks a question")]);
    assert_eq!(record(&store).parked, ["o/r#1"]);
    assert_eq!(last(&store).action, Action::Dispatch);

    run_cycle(&store, &outcomes(&[("o/r#1", "merged", "PR #3")]), &host);
    assert!(record(&store).parked.is_empty());
}

#[test]
fn failures_in_a_row_across_items_pause_the_loop_until_resume() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    attempt(&store, &host, "o/r#1", "failed", "x");
    attempt(&store, &host, "o/r#2", "failed", "x");
    attempt(&store, &host, "o/r#3", "merged", "PR #4");
    attempt(&store, &host, "o/r#4", "failed", "x");
    attempt(&store, &host, "o/r#5", "failed", "x");
    assert_eq!(record(&store).state, State::Running);

    attempt(&store, &host, "o/r#6", "failed", "x");

    assert_eq!(record(&store).state, State::Paused);
    let decisions = store.decisions().unwrap();
    let paused: Vec<_> = decisions
        .iter()
        .filter(|d| d.action == Action::Paused)
        .map(|d| d.reason.as_str())
        .collect();
    assert_eq!(paused, ["breaker"]);

    resume(&store).unwrap();
    attempt(&store, &host, "o/r#7", "failed", "x");
    assert_eq!(record(&store).state, State::Running);
}

#[test]
fn a_breaker_that_trips_refuses_the_dispatch_of_the_same_answer() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    attempt(&store, &host, "o/r#1", "failed", "x");
    attempt(&store, &host, "o/r#2", "failed", "x");
    run_cycle(&store, &dispatch("o/r#3"), &host);
    host.running.lock().unwrap().clear();
    let answer = r#"{"v":1,"action":"dispatch","item":"o/r#4","prompt":"p","reason":"r",
        "outcomes":[{"item":"o/r#3","result":"failed"}]}"#;

    run_cycle(&store, &answering(answer), &host);

    assert_eq!(record(&store).state, State::Paused);
    assert_eq!(host.prompts.lock().unwrap().len(), 3);
}

#[test]
fn unpark_by_command_or_policy_allows_the_item_again() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    let by_policy = r#"{"v":1,"action":"idle","reason":"r","unpark":["O/R#1"]}"#;
    let by_command = || unpark(&store, "o/r#1", |_| {}).map(drop);
    let by_answer = || {
        run_cycle(&store, &answering(by_policy), &host);
        Ok(())
    };
    let unparkers: [&dyn Fn() -> Result<()>; 2] = [&by_command, &by_answer];
    run_cycle(&store, &dispatch("o/r#1"), &host);

    for unparker in unparkers {
        run_cycle(&store, &outcomes(&[("o/r#1", "gated", "asks")]), &host);
        host.running.lock().unwrap().clear();

        unparker().unwrap();

        let unparked = record(&store);
        assert!(unparked.parked.is_empty() && unparked.in_flight.is_empty());
        assert!(unparked.attempts.is_empty() && unparked.breaker.failures.is_empty());
        run_cycle(&store, &dispatch("o/r#1"), &host);
        assert_eq!(last(&store).action, Action::Dispatch);
    }
}

#[test]
fn unpark_refuses_an_item_that_is_not_parked_and_leaves_it_in_flight() {
    let (_dir, store, _alive) = started();
    run_cycle(&store, &dispatch("o/r#1"), &FakeHost::default());

    let error = unpark(&store, "o/r#1", |_| {}).unwrap_err().to_string();

    assert_eq!(error, "o/r#1 is not parked");
    assert_eq!(record(&store).in_flight.len(), 1);
}

#[test]
fn starting_a_stopped_loop_restarts_the_failure_count() {
    let (_dir, store, alive) = started();
    attempt(&store, &FakeHost::default(), "o/r#1", "failed", "x");
    drop(alive);
    request_stop(&store).unwrap();

    let _alive = start_fake(&store, None).unwrap();

    assert_eq!(record(&store).breaker.failure_streak, 0);
}

#[test]
fn outside_the_window_the_policy_is_not_asked_and_the_gap_is_logged_once() {
    let (_dir, store, _alive) = started();
    let marker = store.dir().join("asked");
    let command = format!("touch '{}'; {}", marker.display(), answering(IDLE));
    let host = FakeHost::default();
    let logged = || {
        let seen = actions(&store);
        seen.iter()
            .filter(|action| **action == Action::OutsideWindow)
            .count()
    };

    for at in [local(1, 14, 0), local(1, 18, 30), local(1, 22, 59)] {
        assert!(!night_boundary(&store, at, &command, &host));
    }
    assert!(!marker.exists());
    assert_eq!(logged(), 1);
    assert_eq!(record(&store).cycle, 0);
    assert_eq!(
        last(&store).reason,
        "window 23:00-07:00; opens 2026-01-01 23:00"
    );

    assert!(night_boundary(&store, local(1, 23, 0), &command, &host));
    assert!(marker.exists());

    assert!(!night_boundary(&store, local(2, 7, 0), &command, &host));
    assert_eq!(logged(), 2);
}

#[test]
fn a_cycle_held_by_the_window_runs_when_it_opens() {
    let (_dir, store) = setup();
    let open = Arc::new(AtomicBool::new(false));
    let mut handle = None;
    let request = StartRequest {
        repo: Path::new("/"),
        ..request(Some("ship it"))
    };
    let launch = || {
        let loop_store = Store::at(store.dir().to_path_buf());
        let open = Arc::clone(&open);
        handle = Some(thread::spawn(move || {
            let cycle = Cycle {
                policy: policy(&answering(IDLE), 30),
                breaker: Default::default(),
                thrash: Default::default(),
                host: &FakeHost::default(),
                poll: FAST,
                idle_after: IDLE_AFTER,
                window: ForemanConfig::default().window(),
                clock: &|| match open.load(Ordering::SeqCst) {
                    true => local(1, 23, 0),
                    false => local(1, 22, 59) + time::Duration::seconds(59),
                },
                codemaxxing_on: false,
            };
            serve(&loop_store, &cycle, None)
        }));
        Ok(window())
    };
    start(&store, request, || Ok(Vec::new()), launch).unwrap();
    wait_for_action(&store, Action::OutsideWindow);
    assert!(!actions(&store).contains(&Action::Idle));

    open.store(true, Ordering::SeqCst);

    wait_for_action(&store, Action::Idle);
    request_stop(&store).unwrap();
    handle.unwrap().join().unwrap().unwrap();
}

#[test]
fn a_closed_window_dispatches_nothing_and_leaves_orchestrators_running() {
    let (_dir, store, _alive) = started();
    let host = capped(2);
    assert!(night_boundary(
        &store,
        local(2, 2, 0),
        &dispatch("o/r#1"),
        &host
    ));

    assert!(!night_boundary(
        &store,
        local(2, 7, 0),
        &dispatch("o/r#2"),
        &host
    ));

    assert_eq!(host.prompts.lock().unwrap().len(), 1);
    assert_eq!(host.running.lock().unwrap().len(), 1);
    assert!(host.released.lock().unwrap().is_empty());
    assert_eq!(record(&store).in_flight.len(), 1);
}

#[test]
fn a_closed_window_still_checks_the_orchestrators() {
    let (_dir, store, _alive) = started();
    let host = capped(2);
    assert!(night_boundary(
        &store,
        local(2, 2, 0),
        &dispatch("o/r#1"),
        &host
    ));
    let checked = FakeHost {
        pauses: Some(Store::at(store.dir().to_path_buf())),
        ..FakeHost::default()
    };

    assert!(!night_boundary(
        &store,
        local(2, 7, 0),
        &answering(IDLE),
        &checked
    ));

    assert_eq!(record(&store).state, State::Paused);
}

const WINDOW_1: &str = "orchestrator-foreman-1";

fn in_flight() -> (TempDir, Store, Lock, FakeHost) {
    let (dir, store, alive) = started();
    let host = FakeHost::default();
    run_cycle(&store, &dispatch("o/r#1"), &host);
    (dir, store, alive, host)
}

fn die(host: &FakeHost, store: &Store) {
    let pane = record(store).in_flight[0].pane_id.clone();
    host.gone.lock().unwrap().push(pane);
    host.running.lock().unwrap().clear();
}

fn idle_for(secs: u64, window: &str, loop_id: Option<&str>) -> (u64, Idle) {
    let idle = Idle {
        window: window.to_string(),
        pane_id: "%1".to_string(),
        loop_id: loop_id.map(String::from),
    };
    (secs, idle)
}

fn idle(host: &FakeHost, store: &Store, secs: u64) {
    let loop_id = record(store).loop_id;
    host.idle
        .lock()
        .unwrap()
        .push(idle_for(secs, WINDOW_1, Some(&loop_id)));
}

#[test]
fn a_dead_orchestrator_is_revived_with_a_resume_note() {
    let (_dir, store, _alive, host) = in_flight();
    die(&host, &store);

    run_cycle(&store, &answering(IDLE), &host);

    let prompts = host.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(
        prompts[1].contains("You are resuming o/r#1"),
        "{}",
        prompts[1]
    );
    assert!(prompts[1].contains("do o/r#1"), "{}", prompts[1]);
    let record = record(&store);
    assert_eq!(record.in_flight[0].pane_id, "%2");
    assert_eq!(record.attempts["o/r#1"], 1);
    assert_eq!(record.breaker.failure_streak, 1);
    assert_eq!(host.linked.lock().unwrap()[1].as_deref(), Some("orch-1"));
    assert!(actions(&store).contains(&Action::Revived));
}

const LATER: i64 = 4_000_000_000;

#[test]
fn an_orchestrator_lost_to_a_server_restart_is_revived_without_a_failure() {
    let (_dir, store, _alive, mut host) = in_flight();
    die(&host, &store);
    host.server_started_at = Some(LATER);

    run_cycle(&store, &answering(IDLE), &host);

    let record = record(&store);
    assert_eq!(host.prompts.lock().unwrap().len(), 2);
    assert_eq!(record.in_flight[0].pane_id, "%2");
    assert!(!record.in_flight[0].death_counted);
    assert!(record.attempts.is_empty());
    assert_eq!(record.breaker.failure_streak, 0);
}

#[test]
fn a_death_on_the_same_server_counts_a_failure() {
    let (_dir, store, _alive, mut host) = in_flight();
    die(&host, &store);
    host.server_started_at = Some(0);

    run_cycle(&store, &answering(IDLE), &host);

    assert_eq!(record(&store).attempts["o/r#1"], 1);
    assert_eq!(record(&store).breaker.failure_streak, 1);
}

#[test]
fn a_death_with_an_unreadable_server_start_time_counts_a_failure() {
    let (_dir, store, _alive, host) = in_flight();
    die(&host, &store);
    assert!(host.server_started_at().is_err());

    run_cycle(&store, &answering(IDLE), &host);

    assert_eq!(record(&store).attempts["o/r#1"], 1);
    assert_eq!(record(&store).breaker.failure_streak, 1);
}

#[test]
fn a_failed_launch_after_a_server_restart_still_counts() {
    let (_dir, store, _alive, mut host) = in_flight();
    die(&host, &store);
    host.server_started_at = Some(LATER);
    host.fails = true;

    run_cycle(&store, &answering(IDLE), &host);

    let record = record(&store);
    assert_eq!(
        record.breaker.failures["o/r#1"],
        ["revive failed: no harness"]
    );
}

#[test]
fn a_death_after_an_orchestrator_was_restored_counts_a_failure() {
    let (_dir, store, _alive, mut host) = in_flight();
    let mut old = record(&store);
    old.in_flight[0].started_at = "2000-01-01T00:00:00Z".to_string();
    store.save(&old).unwrap();
    let restarted = OffsetDateTime::now_utc().unix_timestamp() - 60;
    host.server_started_at = Some(restarted);
    run_cycle(&store, &answering(IDLE), &host);
    die(&host, &store);

    run_cycle(&store, &answering(IDLE), &host);

    assert_eq!(record(&store).attempts["o/r#1"], 1);
}

#[test]
fn a_second_death_parks_the_item_instead_of_reviving_it() {
    let (_dir, store, _alive, host) = in_flight();
    die(&host, &store);
    run_cycle(&store, &answering(IDLE), &host);
    die(&host, &store);

    run_cycle(&store, &answering(IDLE), &host);
    run_cycle(&store, &answering(IDLE), &host);

    assert_eq!(host.prompts.lock().unwrap().len(), 2);
    assert_eq!(record(&store).parked, ["o/r#1"]);
    assert_eq!(record(&store).attempts["o/r#1"], 2);
}

#[test]
fn a_replacement_that_always_fails_to_launch_parks_the_item() {
    let (_dir, store, _alive, mut host) = in_flight();
    die(&host, &store);
    host.fails = true;

    for _ in 0..3 {
        run_cycle(&store, &answering(IDLE), &host);
    }

    let record = record(&store);
    assert_eq!(record.parked, ["o/r#1"]);
    assert_eq!(record.attempts["o/r#1"], 2);
    assert_eq!(
        record.breaker.failures["o/r#1"],
        ["orchestrator gone", "revive failed: no harness"]
    );
    let parked = actions(&store)
        .into_iter()
        .filter(|action| *action == Action::Parked);
    assert_eq!(parked.count(), 1);
}

#[test]
fn a_death_is_counted_once_while_the_replacement_waits_for_the_cap() {
    let (_dir, store, _alive, mut host) = in_flight();
    die(&host, &store);
    host.cap = Some(0);

    run_cycle(&store, &answering(IDLE), &host);
    run_cycle(&store, &answering(IDLE), &host);
    assert_eq!(record(&store).attempts["o/r#1"], 1);
    assert_eq!(host.prompts.lock().unwrap().len(), 1);

    host.cap = None;
    run_cycle(&store, &answering(IDLE), &host);

    assert_eq!(record(&store).attempts["o/r#1"], 1);
    assert_eq!(host.prompts.lock().unwrap().len(), 2);
}

#[test]
fn a_dead_orchestrator_is_not_revived_without_a_go_ahead() {
    let pause = r#"{"v":1,"action":"pause_until","until":"2999-01-01T00:00:00Z","reason":"quota"}"#;
    for command in [answering(pause), "exit 1".to_string()] {
        let (_dir, store, _alive, host) = in_flight();
        die(&host, &store);

        run_cycle(&store, &command, &host);

        assert_eq!(host.prompts.lock().unwrap().len(), 1, "{command}");
    }
}

#[test]
fn an_orchestrator_restored_in_another_pane_is_adopted() {
    let (_dir, store, _alive, host) = in_flight();
    die(&host, &store);
    let loop_id = record(&store).loop_id;
    host.running.lock().unwrap().push(Running {
        pane_id: "%40".to_string(),
        ..running(WINDOW_1, Some(&loop_id))
    });

    run_cycle(&store, &answering(IDLE), &host);

    assert_eq!(record(&store).in_flight[0].pane_id, "%40");
    assert_eq!(
        *host.relinked.lock().unwrap(),
        [("%40".to_string(), "orch-1".to_string())]
    );
    assert!(record(&store).attempts.is_empty());
    assert_eq!(host.prompts.lock().unwrap().len(), 1);
}

#[test]
fn an_orchestrator_idle_for_too_long_is_killed_as_a_failed_attempt() {
    let pause = r#"{"v":1,"action":"pause_until","until":"2999-01-01T00:00:00Z","reason":"quota"}"#;
    for command in [answering(IDLE), answering(pause)] {
        let (_dir, store, _alive, host) = in_flight();
        idle(&host, &store, IDLE_AFTER.as_secs());

        run_cycle(&store, &command, &host);

        assert_eq!(*host.closed.lock().unwrap(), [WINDOW_1], "{command}");
        let record = record(&store);
        assert!(record.in_flight.is_empty());
        assert_eq!(record.breaker.failures["o/r#1"], ["idle"]);
        assert!(actions(&store).contains(&Action::Killed));
        assert_eq!(*host.released.lock().unwrap(), ["o/r#1"]);
    }
}

#[test]
fn an_orchestrator_idle_for_less_is_left_alone() {
    let (_dir, store, _alive, host) = in_flight();
    idle(&host, &store, IDLE_AFTER.as_secs() - 1);

    run_cycle(&store, &answering(IDLE), &host);

    assert!(host.closed.lock().unwrap().is_empty());
    assert_eq!(record(&store).in_flight.len(), 1);
}

#[test]
fn a_merged_item_closes_its_orchestrator_and_is_cleared() {
    let (_dir, store, _alive, host) = in_flight();
    idle(&host, &store, IDLE_AFTER.as_secs());

    run_cycle(&store, &outcomes(&[("o/r#1", "merged", "done")]), &host);

    assert_eq!(*host.closed.lock().unwrap(), [WINDOW_1]);
    assert!(record(&store).in_flight.is_empty());
    assert!(record(&store).attempts.is_empty());
}

#[test]
fn leftovers_are_pruned_without_a_dashboard() {
    let (_dir, store, _alive) = started();
    let loop_id = record(&store).loop_id;
    let host = FakeHost {
        prune_after: Some(HOUR),
        ..FakeHost::default()
    };
    host.idle.lock().unwrap().extend([
        idle_for(HOUR, "orchestrator-foreman-old", Some(&loop_id)),
        idle_for(HOUR - 1, "orchestrator-foreman-recent", Some(&loop_id)),
    ]);

    run_cycle(&store, &answering(IDLE), &host);

    assert_eq!(*host.closed.lock().unwrap(), ["orchestrator-foreman-old"]);
    assert!(record(&store).attempts.is_empty());
}

#[test]
fn orchestrators_foreman_did_not_start_are_never_touched() {
    let (_dir, store, _alive, mut host) = in_flight();
    host.prune_after = Some(HOUR);
    host.idle.lock().unwrap().extend([
        idle_for(10 * HOUR, "orchestrator", None),
        idle_for(10 * HOUR, "orchestrator-2", Some("another loop")),
        idle_for(10 * HOUR, WINDOW_1, None),
    ]);

    run_cycle(&store, &answering(IDLE), &host);

    assert!(host.closed.lock().unwrap().is_empty());
    assert_eq!(record(&store).in_flight.len(), 1);
    assert_eq!(host.prompts.lock().unwrap().len(), 1);
}

fn idle_in_flight() -> (TempDir, Store, Lock, FakeHost) {
    let (dir, store, alive) = started();
    let host = FakeHost::default();
    night_boundary(&store, local(2, 2, 0), &dispatch("o/r#1"), &host);
    idle(&host, &store, IDLE_AFTER.as_secs());
    (dir, store, alive, host)
}

fn assert_killed_without_a_failure(store: &Store, host: &FakeHost) {
    assert_eq!(*host.closed.lock().unwrap(), [WINDOW_1]);
    assert_eq!(*host.released.lock().unwrap(), ["o/r#1"]);
    assert_eq!(host.prompts.lock().unwrap().len(), 1);
    let killed = last_killed(store);
    assert_eq!(killed.item.as_deref(), Some("o/r#1"));
    assert_eq!(killed.reason, "idle");
    let record = record(store);
    assert_eq!(record.in_flight.len(), 1);
    assert!(record.attempts.is_empty());
    assert_eq!(record.breaker.failure_streak, 0);
}

fn last_killed(store: &Store) -> Decision {
    store
        .decisions()
        .unwrap()
        .into_iter()
        .rfind(|decision| decision.action == Action::Killed)
        .expect("nothing was killed")
}

fn forget_closed(host: &FakeHost, store: &Store) {
    let pane = record(store).in_flight[0].pane_id.clone();
    host.gone.lock().unwrap().push(pane);
    host.idle.lock().unwrap().clear();
}

#[test]
fn an_idle_orchestrator_is_killed_outside_the_window_without_a_failure() {
    let (_dir, store, _alive, host) = idle_in_flight();

    night_boundary(&store, local(2, 7, 0), &answering(IDLE), &host);

    assert_killed_without_a_failure(&store, &host);
}

#[test]
fn an_idle_orchestrator_is_killed_after_a_policy_error_without_a_failure() {
    let (_dir, store, _alive, host) = idle_in_flight();

    run_cycle(&store, "exit 1", &host);

    assert_killed_without_a_failure(&store, &host);
}

#[test]
fn the_next_answered_cycle_restarts_an_idle_kill_without_a_failure() {
    let (_dir, store, _alive, host) = idle_in_flight();
    night_boundary(&store, local(2, 7, 0), &answering(IDLE), &host);
    forget_closed(&host, &store);

    night_boundary(&store, local(3, 2, 0), &answering(IDLE), &host);

    assert_eq!(host.prompts.lock().unwrap().len(), 2);
    assert!(actions(&store).contains(&Action::Revived));
    let record = record(&store);
    assert_eq!(record.in_flight[0].pane_id, "%2");
    assert!(!record.in_flight[0].death_counted);
    assert!(record.attempts.is_empty());
    assert_eq!(record.breaker.failure_streak, 0);
}

#[test]
fn a_pause_after_an_unanswered_idle_kill_restarts_nothing() {
    let (_dir, store, _alive, host) = idle_in_flight();
    run_cycle(&store, "exit 1", &host);
    forget_closed(&host, &store);
    let pause = r#"{"v":1,"action":"pause_until","until":"2999-01-01T00:00:00Z","reason":"quota"}"#;

    run_cycle(&store, &answering(pause), &host);

    assert_eq!(host.prompts.lock().unwrap().len(), 1);
    assert!(!actions(&store).contains(&Action::Revived));
    let record = record(&store);
    assert!(record.paused_until.is_some());
    assert_eq!(record.in_flight.len(), 1);
    assert_eq!(record.in_flight[0].item, "o/r#1");
    assert!(record.attempts.is_empty());
    assert_eq!(record.breaker.failure_streak, 0);
}

#[test]
fn an_item_merged_after_an_idle_kill_is_cleared_and_not_restarted() {
    let (_dir, store, _alive, host) = idle_in_flight();
    run_cycle(&store, "exit 1", &host);
    forget_closed(&host, &store);

    run_cycle(&store, &outcomes(&[("o/r#1", "merged", "done")]), &host);

    assert!(record(&store).in_flight.is_empty());
    assert!(record(&store).attempts.is_empty());
    assert_eq!(host.prompts.lock().unwrap().len(), 1);
}

#[test]
fn an_orchestrator_still_starting_holds_its_slot() {
    let (_dir, store, _alive, mut host) = in_flight();
    host.slow_start = true;
    die(&host, &store);

    run_cycle(&store, &dispatch("o/r#2"), &host);

    assert_eq!(last(&store).action, Action::AtCap);
    assert_eq!(host.prompts.lock().unwrap().len(), 2);
}

#[test]
fn restart_if_running_leaves_paused_or_stopped_foreman_alone() {
    for target in [State::Paused, State::Stopped] {
        let (_dir, store) = setup();
        let (_msg, alive) = start_fake(&store, Some("ship it")).unwrap();
        let mut rec = record(&store);
        rec.state = target;
        store.save(&rec).unwrap();
        drop(alive);

        let launched = AtomicBool::new(false);
        start_with_mode(
            &store,
            request(None),
            || Ok(Vec::new()),
            || {
                launched.store(true, Ordering::SeqCst);
                Ok(window())
            },
            true,
            false,
        )
        .unwrap();

        assert!(!launched.load(Ordering::SeqCst));
        assert_eq!(record(&store).state, target);
    }
}

#[test]
fn a_recovered_foreman_outside_the_window_sleeps_until_it_opens() {
    let (_dir, store) = setup();
    let (_msg, alive) = start_fake(&store, Some("ship it")).unwrap();
    let mut rec = record(&store);
    rec.cycle = 4;
    rec.config.cycle_interval_secs = 24 * 60 * 60;
    store.save(&rec).unwrap();
    drop(alive);

    let (_msg, _alive) = start_fake(&store, None).unwrap();
    let interval = record(&store).config.cycle_interval_secs;
    let marker = store.dir().join("asked");
    let command = format!("touch '{}'; {}", marker.display(), answering(IDLE));
    let host = FakeHost::default();
    let at = local(1, 14, 0);
    let clock = || at;
    let cycle = Cycle {
        policy: policy(&command, 5),
        breaker: crate::config::BreakerConfig::default(),
        thrash: Default::default(),
        host: &host,
        poll: Duration::from_millis(10),
        window: "23:00-07:00".parse().unwrap(),
        clock: &clock,
        idle_after: Duration::from_secs(3600),
        codemaxxing_on: false,
    };

    let reached = boundary(&store, true, &cycle).unwrap();
    match reached {
        Boundary::Closed { next_in } => {
            assert_eq!(next_in, Duration::from_secs(interval));
        }
        _ => panic!("expected foreman to sleep until the run window opens"),
    }
    assert!(!marker.exists());
    assert_eq!(record(&store).cycle, 4);
    assert_eq!(last(&store).action, Action::OutsideWindow);

    let soon = local(1, 22, 45);
    let soon_clock = || soon;
    let soon_cycle = Cycle {
        clock: &soon_clock,
        ..cycle
    };
    match boundary(&store, true, &soon_cycle).unwrap() {
        Boundary::Closed { next_in } => {
            assert_eq!(next_in, Duration::from_secs(15 * 60));
        }
        _ => panic!("expected foreman to sleep until the run window opens"),
    }
    assert!(!marker.exists());
    assert_eq!(record(&store).cycle, 4);
}

#[test]
fn dispatch_stores_spec_and_reports_harness_on_stdin() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    let answer = answering(
        r#"{"v":1,"action":"dispatch","item":"octo/repo#10","prompt":"go","reason":"board: P0","harness":"opencode","model":"zai-coding-plan/glm-5.4"}"#,
    );
    run_cycle(&store, &answer, &host);

    let rec = record(&store);
    assert_eq!(rec.in_flight.len(), 1);
    assert_eq!(rec.in_flight[0].harness.as_deref(), Some("opencode"));
    assert_eq!(
        rec.in_flight[0].model.as_deref(),
        Some("zai-coding-plan/glm-5.4")
    );
    assert_eq!(rec.in_flight[0].effort, None);
    assert_eq!(
        host.specs.lock().unwrap().as_slice(),
        &[crate::command::foreman_policy::OrchestratorSpec {
            harness: Some("opencode".into()),
            model: Some("zai-coding-plan/glm-5.4".into()),
            effort: None,
        }]
    );

    let seen = store.dir().join("seen-input.json");
    let capture = format!("cat > '{}'; {}", seen.display(), answering(IDLE));
    run_cycle(&store, &capture, &host);
    let input: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(seen).unwrap()).unwrap();
    let orch = &input["orchestrators"][0];
    assert_eq!(orch["harness"], "opencode");
    assert_eq!(orch["model"], "zai-coding-plan/glm-5.4");
}

#[test]
fn revive_uses_new_spec_and_logs_launch_tag() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    let first = answering(
        r#"{"v":1,"action":"dispatch","item":"octo/repo#11","prompt":"go","reason":"board","harness":"claude","model":"sonnet","effort":"high"}"#,
    );
    run_cycle(&store, &first, &host);

    let dead_pane = record(&store).in_flight[0].pane_id.clone();
    host.gone.lock().unwrap().push(dead_pane);
    host.running.lock().unwrap().clear();

    let idle_failover = answering(
        r#"{"v":1,"action":"idle","reason":"backlog empty","harness":"opencode","model":"zai-coding-plan/glm-5.4"}"#,
    );
    run_cycle(&store, &idle_failover, &host);

    let rec = record(&store);
    assert_eq!(rec.in_flight[0].harness.as_deref(), Some("opencode"));
    assert_eq!(
        rec.in_flight[0].model.as_deref(),
        Some("zai-coding-plan/glm-5.4")
    );
    assert_eq!(rec.in_flight[0].effort, None);
    let revived = store
        .decisions()
        .unwrap()
        .into_iter()
        .find(|d| d.action == Action::Revived)
        .unwrap();
    assert_eq!(
        revived.reason,
        "orchestrator gone [opencode zai-coding-plan/glm-5.4]"
    );
}

#[test]
fn refused_dispatch_logs_reason_without_launching_or_counting_attempt() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    *host.claim_error.lock().unwrap() = Some(
        "octo/repo#11 already belongs to bot 'triage' (window fix-11), so nothing was started."
            .to_string(),
    );
    let policy = answering(
        r#"{"v":1,"action":"dispatch","item":"octo/repo#11","prompt":"go","reason":"board"}"#,
    );
    run_cycle(&store, &policy, &host);

    let rec = record(&store);
    assert!(rec.in_flight.is_empty());
    assert!(rec.attempts.is_empty());
    assert_eq!(rec.breaker.failure_streak, 0);
    assert!(host.prompts.lock().unwrap().is_empty());
    let decision = store
        .decisions()
        .unwrap()
        .into_iter()
        .find(|d| d.action == Action::Idle)
        .unwrap();
    assert_eq!(decision.item.as_deref(), Some("octo/repo#11"));
    assert_eq!(
        decision.reason,
        "refused: octo/repo#11 already belongs to bot 'triage' (window fix-11), so nothing was started. (board)"
    );
}

#[test]
fn refused_revive_keeps_flight_and_adds_no_extra_attempt() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    let first = answering(
        r#"{"v":1,"action":"dispatch","item":"octo/repo#11","prompt":"go","reason":"board"}"#,
    );
    run_cycle(&store, &first, &host);

    let dead_pane = record(&store).in_flight[0].pane_id.clone();
    host.gone.lock().unwrap().push(dead_pane);
    host.running.lock().unwrap().clear();
    *host.claim_error.lock().unwrap() = Some(
        "octo/repo#11 already belongs to bot 'triage' (window fix-11), so nothing was started."
            .to_string(),
    );

    run_cycle(&store, &answering(IDLE), &host);

    let rec = record(&store);
    assert_eq!(rec.in_flight.len(), 1);
    assert_eq!(rec.in_flight[0].item, "octo/repo#11");
    assert_eq!(rec.attempts.get("octo/repo#11").copied(), Some(1));
    assert_eq!(host.prompts.lock().unwrap().len(), 1);
    let refused = store
        .decisions()
        .unwrap()
        .into_iter()
        .find(|d| d.reason.starts_with("refused:"))
        .unwrap();
    assert_eq!(refused.action, Action::Idle);
    assert!(
        refused.reason.contains("bot 'triage'"),
        "{}",
        refused.reason
    );
}

#[test]
fn pause_until_does_not_revive_gone_orchestrator() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    run_cycle(&store, &dispatch("octo/repo#12"), &host);
    let dead_pane = record(&store).in_flight[0].pane_id.clone();
    host.gone.lock().unwrap().push(dead_pane);
    host.running.lock().unwrap().clear();

    let pause = answering(
        r#"{"v":1,"action":"pause_until","until":"2099-01-01T00:00:00Z","reason":"all harnesses unavailable"}"#,
    );
    run_cycle(&store, &pause, &host);

    assert_eq!(host.specs.lock().unwrap().len(), 1);
    assert!(
        store
            .decisions()
            .unwrap()
            .into_iter()
            .all(|d| d.action != Action::Revived)
    );
}

#[test]
fn restart_if_running_skips_when_alive_and_clears_window_opening_on_restart() {
    let (_dir, store, alive) = started();
    let mut rec = record(&store);
    let loop_id = rec.loop_id.clone();
    let objective = rec.objective.clone();
    rec.cycle = 4;
    rec.logged_window_opening = Some("2026-12-19 23:00:00".to_string());
    store.save(&rec).unwrap();

    let (outcome, _) = start_with_mode(
        &store,
        StartRequest {
            repo: &rec.repo,
            ..request(None)
        },
        || Ok(Vec::new()),
        || panic!("must not launch while alive"),
        true,
        false,
    )
    .unwrap();
    assert_eq!(outcome, RestartOutcome::Skipped);

    drop(alive);
    let launched = std::cell::Cell::new(false);
    let (outcome, _) = start_with_mode(
        &store,
        StartRequest {
            repo: &rec.repo,
            ..request(None)
        },
        || Ok(Vec::new()),
        || {
            launched.set(true);
            let _lock = store.lock_loop().unwrap();
            std::mem::forget(_lock);
            Ok(Window {
                name: WINDOW_NAME.to_string(),
                session: Some("main".to_string()),
                pane_id: "%2".to_string(),
            })
        },
        true,
        false,
    )
    .unwrap();
    assert_eq!(outcome, RestartOutcome::Restarted);
    assert!(launched.get());
    let restarted = record(&store);
    assert_eq!(restarted.loop_id, loop_id);
    assert_eq!(restarted.objective, objective);
    assert_eq!(restarted.cycle, 4);
    assert_eq!(restarted.logged_window_opening, None);
}

fn run_cycle_with_thrash(
    store: &Store,
    command: &str,
    host: &FakeHost,
    thrash: crate::config::ThrashConfig,
) {
    let mut moved = record(store);
    moved.repo = "/".into();
    store.save(&moved).unwrap();
    let cycle = Cycle {
        policy: policy(command, 30),
        breaker: Default::default(),
        thrash,
        host,
        poll: FAST,
        idle_after: IDLE_AFTER,
        window: RunWindow::Always,
        clock: &noon,
        codemaxxing_on: false,
    };
    boundary(store, true, &cycle).unwrap();
}

#[test]
fn same_output_counts_a_failed_attempt_after_default_threshold() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    run_cycle(&store, &dispatch("o/r#1"), &host);

    let frames = [
        "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\n⠋ status a\n",
        "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\n⠙ status b\n",
        "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\n⠹ status c\n",
    ];
    for (idx, frame) in frames.iter().enumerate() {
        *host.captures.lock().unwrap() = Some((*frame).to_string());
        run_cycle(&store, &answering(IDLE), &host);
        if idx < 2 {
            assert_eq!(record(&store).attempts.get("o/r#1").copied(), None);
        }
    }

    let current = record(&store);
    assert_eq!(current.attempts.get("o/r#1").copied(), Some(1));
    assert_eq!(
        current.breaker.failures.get("o/r#1").map(Vec::as_slice),
        Some(["same-output".to_string()].as_slice())
    );
    assert_eq!(current.breaker.failure_streak, 1);
    assert!(store.decisions().unwrap().iter().any(|d| {
        d.action == Action::Failed
            && d.item.as_deref() == Some("o/r#1")
            && d.reason == "same-output"
    }));
}

#[test]
fn gated_orchestrator_repeating_output_does_not_count_as_thrash() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    run_cycle(&store, &dispatch("o/r#1"), &host);
    run_cycle(
        &store,
        &outcomes(&[("o/r#1", "gated", "asks a question")]),
        &host,
    );

    *host.captures.lock().unwrap() = Some("waiting for approval\n".to_string());
    for _ in 0..4 {
        run_cycle(&store, &answering(IDLE), &host);
    }

    let current = record(&store);
    assert_eq!(current.attempts.get("o/r#1").copied(), None);
    assert!(!current.breaker.failures.contains_key("o/r#1"));
    assert_eq!(current.breaker.failure_streak, 0);
}

#[test]
fn cycles_without_merge_pauses_only_after_work_was_dispatched() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    for _ in 0..15 {
        run_cycle(&store, &answering(IDLE), &host);
    }
    assert_eq!(record(&store).state, State::Running);
    assert_eq!(record(&store).breaker.cycles_without_merge, 0);

    run_cycle(&store, &dispatch("o/r#1"), &host);
    for cycle in 1..12 {
        run_cycle(&store, &answering(IDLE), &host);
        assert_eq!(record(&store).state, State::Running, "cycle {cycle}");
    }
    run_cycle(&store, &answering(IDLE), &host);

    assert_eq!(record(&store).state, State::Paused);
    assert!(
        store
            .decisions()
            .unwrap()
            .iter()
            .any(|d| { d.action == Action::Paused && d.reason == "thrash: no merge in 12 cycles" })
    );

    resume(&store).unwrap();
    assert_eq!(record(&store).breaker.cycles_without_merge, 0);
    run_cycle(&store, &outcomes(&[("o/r#1", "merged", "PR #1")]), &host);
    assert_eq!(record(&store).state, State::Running);
    assert_eq!(record(&store).breaker.cycles_without_merge, 0);
}

#[test]
fn quota_per_merge_above_max_pauses_foreman() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    let thrash = crate::config::ThrashConfig {
        max_quota_per_merge: Some(10.0),
        ..Default::default()
    };

    let within = r#"{"v":1,"action":"idle","reason":"ok","policy_state":{"quota_per_merge":10.0}}"#;
    run_cycle_with_thrash(&store, &answering(within), &host, thrash.clone());
    assert_eq!(record(&store).state, State::Running);

    let over = r#"{"v":1,"action":"idle","reason":"ok","policy_state":{"quota_per_merge":12.5}}"#;
    run_cycle_with_thrash(&store, &answering(over), &host, thrash);

    assert_eq!(record(&store).state, State::Paused);
    assert!(store.decisions().unwrap().iter().any(|d| {
        d.action == Action::Paused && d.reason == "thrash: quota per merge 12.5 exceeds max 10"
    }));
}

fn run_cycle_codemaxxing(
    store: &Store,
    command: &str,
    host: &FakeHost,
    thrash: crate::config::ThrashConfig,
) {
    let mut moved = record(store);
    moved.repo = "/".into();
    store.save(&moved).unwrap();
    let cycle = Cycle {
        policy: policy(command, 30),
        breaker: Default::default(),
        thrash,
        host,
        poll: FAST,
        idle_after: IDLE_AFTER,
        window: RunWindow::Always,
        clock: &noon,
        codemaxxing_on: true,
    };
    boundary(store, true, &cycle).unwrap();
}

#[test]
fn codemaxxing_gated_item_is_not_parked_or_closed() {
    let (_dir, store, _alive) = started();
    let host = FakeHost {
        done: true,
        ..Default::default()
    };
    run_cycle_codemaxxing(&store, &dispatch("o/r#1"), &host, Default::default());

    run_cycle_codemaxxing(
        &store,
        &outcomes(&[("o/r#1", "gated", "asks a question")]),
        &host,
        Default::default(),
    );

    assert!(record(&store).parked.is_empty());
    assert_eq!(host.running.lock().unwrap().len(), 1);
    assert!(store.decisions().unwrap().iter().any(|d| {
        d.action == Action::Gated
            && d.item.as_deref() == Some("o/r#1")
            && d.reason
                .contains("codemaxxing auto-decision: continue without parking")
    }));
}

#[test]
fn codemaxxing_auto_decisions_avoid_pausing_on_errors_breaker_stall_and_quota() {
    let (_dir, store, _alive) = started();
    let host = FakeHost::default();
    let thrash = crate::config::ThrashConfig {
        max_quota_per_merge: Some(10.0),
        ..Default::default()
    };

    for _ in 0..3 {
        run_cycle_codemaxxing(&store, "exit 1", &host, thrash.clone());
    }
    assert_eq!(record(&store).state, State::Running);
    assert_eq!(record(&store).policy_errors, 0);

    let mut rec = record(&store);
    rec.breaker.failure_streak = 3;
    rec.breaker.cycles_without_merge = 11;
    rec.breaker.dispatched_since_merge = true;
    rec.policy_state
        .insert("quota_per_merge".to_string(), serde_json::json!(12.5));
    store.save(&rec).unwrap();

    run_cycle_codemaxxing(&store, &answering(IDLE), &host, thrash);

    let after = record(&store);
    assert_eq!(after.state, State::Running);
    assert_eq!(after.breaker.failure_streak, 0);
    assert_eq!(after.breaker.cycles_without_merge, 0);
    let reasons: Vec<String> = store
        .decisions()
        .unwrap()
        .into_iter()
        .map(|d| d.reason)
        .collect();
    for expected in [
        "codemaxxing auto-decision: reset policy error streak and retry",
        "codemaxxing auto-decision: reset breaker after 3 failures and continue",
        "codemaxxing auto-decision: continue past stall (12 cycles without merge)",
        "codemaxxing auto-decision: continue past quota_per_merge (12.5 > 10)",
    ] {
        assert!(
            reasons.iter().any(|r| r == expected),
            "missing decision {expected:?} in {reasons:?}"
        );
    }
}

fn unique_event_instance(label: &str) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "workmux-foreman-test-{label}-{}-{nanos}",
        std::process::id()
    )
}

fn foreman_event_payload(event: &EventEnvelope) -> crate::events::ForemanPayload {
    assert_eq!(event.topic, Topic::Foreman);
    serde_json::from_value(event.payload.clone()).unwrap()
}

fn recv_foreman_event(sub: &mut Subscription) -> EventEnvelope {
    match sub.recv_timeout(Duration::from_secs(2)) {
        SubscriptionItem::Event(event) => event,
        other => panic!("expected foreman Event, got {other:?}"),
    }
}

#[test]
fn foreman_events_published_on_decision_and_state_changes() {
    let dir = TempDir::new().unwrap();
    let instance_id = unique_event_instance("publish");
    let sock = crate::events::socket_path(&instance_id);
    let _broker =
        crate::events::EventBroker::bind(&sock, dir.path(), crate::events::DEFAULT_MAX_LOG_BYTES)
            .unwrap();
    let mut sub = subscribe(&instance_id, &[Topic::Foreman], &HashMap::new()).unwrap();

    let store =
        Store::for_repo(dir.path(), Path::new("/repo")).with_event_instance(instance_id.clone());
    let (_msg, _alive) = start_fake(&store, Some("ship it")).unwrap();
    let start_event = recv_foreman_event(&mut sub);
    assert_eq!(start_event.kind, "decision");
    assert_eq!(
        foreman_event_payload(&start_event).action.as_deref(),
        Some("start")
    );

    pause(&store).unwrap();
    let pause_event = recv_foreman_event(&mut sub);
    let pause_payload = foreman_event_payload(&pause_event);
    assert_eq!(pause_event.kind, "decision");
    assert_eq!(pause_payload.state, "paused");
    assert_eq!(pause_payload.action.as_deref(), Some("paused"));
    assert_eq!(pause_payload.reason, "paused by user");

    resume(&store).unwrap();
    let resume_event = recv_foreman_event(&mut sub);
    let resume_payload = foreman_event_payload(&resume_event);
    assert_eq!(resume_event.kind, "decision");
    assert_eq!(resume_payload.state, "running");
    assert_eq!(resume_payload.action.as_deref(), Some("start"));
    assert_eq!(resume_payload.reason, "resumed by user");

    let mut rec = store.load().unwrap().unwrap();
    rec.parked = vec!["o/r#42".to_string()];
    store.save(&rec).unwrap();
    unpark(&store, "o/r#42", |_| {}).unwrap();
    let unpark_event = recv_foreman_event(&mut sub);
    let unpark_payload = foreman_event_payload(&unpark_event);
    assert_eq!(unpark_event.kind, "unpark");
    assert_eq!(unpark_payload.state, "running");
    assert_eq!(unpark_payload.action, None);
    assert_eq!(unpark_payload.item.as_deref(), Some("o/r#42"));
    assert_eq!(unpark_payload.reason, "unparked o/r#42");

    request_stop(&store).unwrap();
    let stop_event = recv_foreman_event(&mut sub);
    let stop_payload = foreman_event_payload(&stop_event);
    assert_eq!(stop_event.kind, "decision");
    assert_eq!(stop_payload.state, "stopped");
    assert_eq!(stop_payload.action.as_deref(), Some("stopped"));
    assert_eq!(stop_payload.reason, "stopped by user");
}

#[test]
fn foreman_event_offline_fallback_truncates_long_reason() {
    let dir = TempDir::new().unwrap();
    let instance_id = unique_event_instance("offline");
    let store = Store::for_repo(dir.path(), Path::new("/repo")).with_event_instance(instance_id);
    let (_msg, _alive) = start_fake(&store, Some("ship it")).unwrap();

    let mut rec = store.load().unwrap().unwrap();
    let long_reason = "é".repeat(5000);
    store
        .record_decision(&mut rec, Action::Idle, &long_reason)
        .unwrap();

    let log = crate::events::EventLog::new(dir.path(), crate::events::DEFAULT_MAX_LOG_BYTES);
    let events = log.read_all(Topic::Foreman);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].seq, 0);
    let payload = foreman_event_payload(&events[1]);
    assert!(payload.reason.len() <= 512);
    let row = serde_json::to_vec(&events[1]).unwrap();
    assert!(row.len() < crate::events::MAX_ROW_BYTES);
}

#[test]
fn serve_wakes_immediately_on_broker_events() {
    let dir = TempDir::new().unwrap();
    let instance_id = unique_event_instance("wake");
    let sock = crate::events::socket_path(&instance_id);
    let _broker =
        crate::events::EventBroker::bind(&sock, dir.path(), crate::events::DEFAULT_MAX_LOG_BYTES)
            .unwrap();

    let store =
        Store::for_repo(dir.path(), Path::new("/repo")).with_event_instance(instance_id.clone());
    let long_poll = Duration::from_secs(5);
    let (ran_tx, ran_rx) = mpsc::channel();
    start(
        &store,
        StartRequest {
            repo: Path::new("/repo"),
            ..request(Some("ship it"))
        },
        || Ok(Vec::new()),
        || {
            let loop_store = store.clone();
            let tx = ran_tx.clone();
            thread::spawn(move || {
                let cycle = Cycle {
                    policy: policy(&answering(IDLE), 60),
                    breaker: Default::default(),
                    thrash: Default::default(),
                    host: &FakeHost::default(),
                    poll: long_poll,
                    idle_after: IDLE_AFTER,
                    window: RunWindow::Always,
                    clock: &noon,
                    codemaxxing_on: false,
                };
                let result = serve(&loop_store, &cycle, None);
                let _ = tx.send(result);
            });
            Ok(window())
        },
    )
    .unwrap();

    thread::sleep(Duration::from_millis(150));

    for topic in [Topic::AgentStatus, Topic::PaneLifecycle, Topic::GitPr] {
        crate::events::publish_best_effort(
            &instance_id,
            dir.path(),
            EventEnvelope::new(topic, "synthetic", None, serde_json::json!({})),
        );
    }
    thread::sleep(Duration::from_millis(50));
    assert!(ran_rx.try_recv().is_err());

    let stop_started = Instant::now();
    request_stop(&store).unwrap();
    let result = ran_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("serve() should wake immediately on foreman stop event");
    result.unwrap();
    assert!(
        stop_started.elapsed() < Duration::from_secs(1),
        "expected wake well under poll ({long_poll:?}), took {:?}",
        stop_started.elapsed()
    );
}

#[test]
fn serve_falls_back_to_poll_when_broker_absent() {
    let dir = TempDir::new().unwrap();
    let instance_id = unique_event_instance("absent");
    let store = Store::for_repo(dir.path(), Path::new("/repo")).with_event_instance(instance_id);
    let (done_tx, done_rx) = mpsc::channel();
    let poll = Duration::from_millis(80);
    start(
        &store,
        StartRequest {
            repo: Path::new("/repo"),
            ..request(Some("ship it"))
        },
        || Ok(Vec::new()),
        || {
            let loop_store = store.clone();
            let tx = done_tx.clone();
            thread::spawn(move || {
                let cycle = Cycle {
                    policy: policy(&answering(IDLE), 60),
                    breaker: Default::default(),
                    thrash: Default::default(),
                    host: &FakeHost::default(),
                    poll,
                    idle_after: IDLE_AFTER,
                    window: RunWindow::Always,
                    clock: &noon,
                    codemaxxing_on: false,
                };
                let _ = tx.send(serve(&loop_store, &cycle, None));
            });
            Ok(window())
        },
    )
    .unwrap();

    thread::sleep(Duration::from_millis(30));
    let stop_started = Instant::now();
    request_stop(&store).unwrap();
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("serve() should stop via poll fallback")
        .unwrap();
    assert!(stop_started.elapsed() < Duration::from_secs(1));
}

#[test]
fn event_waiter_handles_resync_and_disconnect_without_tight_spin() {
    let instance_id = unique_event_instance("resync-disconnect");
    let sock = crate::events::socket_path(&instance_id);
    let _ = fs::remove_file(&sock);
    crate::xdg::ensure_runtime_dir().unwrap();
    let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _sub: crate::events::ClientMsg = crate::events::read_frame(&mut stream).unwrap();
        crate::events::write_frame(
            &mut stream,
            &crate::events::ServerMsg::ResyncRequired {
                topic: Topic::Foreman,
                earliest_seq: 10,
            },
        )
        .unwrap();
        thread::sleep(Duration::from_millis(120));
        drop(stream);
    });

    let poll = Duration::from_millis(60);
    let mut waiter = EventWaiter::new(Some(instance_id), SUBSCRIBED_TOPICS);

    let resync_start = Instant::now();
    waiter.wait(Duration::from_secs(2), poll);
    assert_eq!(waiter.last_seq.get(&Topic::Foreman).copied(), Some(9));
    assert!(
        resync_start.elapsed() >= Duration::from_millis(45),
        "ResyncRequired should not tight-spin, took {:?}",
        resync_start.elapsed()
    );

    let disconnect_start = Instant::now();
    waiter.wait(Duration::from_secs(2), poll);
    assert!(waiter.sub.is_none());
    assert!(waiter.backoff > INITIAL_RECONNECT_BACKOFF);
    assert!(
        disconnect_start.elapsed() >= Duration::from_millis(45),
        "Disconnected should not tight-spin, took {:?}",
        disconnect_start.elapsed()
    );

    server.join().unwrap();
    let _ = fs::remove_file(sock);
}

#[test]
fn with_bot_hint_adds_one_line_and_leaves_json_unchanged() {
    let text = with_bot_hint("foreman: running".to_string(), false);
    assert_eq!(text, format!("foreman: running\n{BOT_HINT}"));
    let json = r#"[{"repo":"acme","state":"running"}]"#;
    assert_eq!(with_bot_hint(json.to_string(), true), json);

    let (_dir, store, _alive) = started();
    let paused = pause(&store).unwrap();
    assert!(!paused.contains(BOT_HINT));
    let resumed = resume(&store).unwrap();
    assert!(!resumed.contains(BOT_HINT));
}
