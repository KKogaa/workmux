use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::*;
use crate::command::foreman_store::{ConfigSnapshot, Record, SCHEMA_VERSION, State};
use crate::test_support::init_repo;

fn sample_record(repo: &Path, loop_id: &str, state: State) -> Record {
    Record {
        v: SCHEMA_VERSION,
        loop_id: loop_id.to_string(),
        repo: repo.to_path_buf(),
        objective: "Ship open issues".to_string(),
        config: ConfigSnapshot {
            cycle_interval_secs: 600,
            boundary_poll_secs: 1,
            max_orchestrators: Some(2),
        },
        cycle: 7,
        state,
        paused_at: None,
        started_at: "2026-01-01T00:00:00Z".to_string(),
        updated_at: "2026-01-01T00:05:00Z".to_string(),
        last_decision: None,
        window: None,
        policy_state: Default::default(),
        attempts: Default::default(),
        parked: vec!["o/r#9".to_string()],
        in_flight: Vec::new(),
        breaker: Default::default(),
        paused_until: None,
        logged_window_opening: None,
        policy_errors: 0,
    }
}

fn write_foreman(state_dir: &Path, record: &Record) -> Store {
    let store = Store::for_repo(state_dir, &record.repo);
    fs::create_dir_all(store.dir()).unwrap();
    store.save(record).unwrap();
    store
}

fn live_pane(window: &str, cmd: &str) -> LivePaneInfo {
    LivePaneInfo {
        pid: None,
        current_command: Some(cmd.to_string()),
        working_dir: PathBuf::new(),
        title: None,
        session: None,
        window: Some(window.to_string()),
        session_id: None,
        window_id: None,
        window_index: None,
    }
}

fn flight(item: &str, window: &str, pane_id: &str) -> InFlight {
    InFlight {
        item: item.to_string(),
        window: window.to_string(),
        pane_id: pane_id.to_string(),
        started_at: "2026-01-01T00:00:00Z".to_string(),
        ..InFlight::default()
    }
}

fn folder_snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut entries: Vec<(String, Vec<u8>)> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            let bytes = fs::read(entry.path()).unwrap();
            (name, bytes)
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

fn create_chat_bot(temp: &Path, name: &str, repo_name: &str) -> (BotStore, Bot) {
    let repo = temp.join(repo_name);
    fs::create_dir_all(&repo).unwrap();
    init_repo(&repo);
    let store = BotStore::new(temp);
    let bot = store
        .create(
            name,
            "Keep it green",
            &[repo.to_string_lossy().into_owned()],
            crate::bot_store::StartRules::default(),
        )
        .unwrap();
    (store, bot)
}

#[test]
fn foreman_bot_fields_come_from_the_record() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("alpha");
    let record = sample_record(&repo, "loop-alpha", State::Running);
    let store = write_foreman(temp.path(), &record);
    let _loop = store.lock_loop().unwrap();

    let found = foremen(temp.path(), &Windows::fake(Some(HashMap::new()), |_| None)).unwrap();

    assert!(found.damaged.is_empty());
    assert_eq!(found.bots.len(), 1);
    let bot = &found.bots[0];
    assert_eq!(bot.id, "loop-alpha");
    assert_eq!(bot.name, "alpha");
    assert_eq!(bot.job, "Ship open issues");
    assert_eq!(bot.repos.as_slice(), std::slice::from_ref(&repo));
    assert_eq!(bot.repo(), repo.as_path());
    assert_eq!(bot.dir, store.dir());
    assert_eq!(bot.store().dir(), store.dir());
    assert_eq!(bot.state, ForemanState::Running);
    assert_eq!(bot.cycle, 7);
    assert_eq!(bot.parked, vec!["o/r#9"]);
}

#[test]
fn each_foreman_state_serializes_to_flat_fields() {
    let cases = [
        (ForemanState::Running, json!({"state": "running"})),
        (ForemanState::Paused, json!({"state": "paused"})),
        (
            ForemanState::OutsideWindow,
            json!({"state": "outside_window"}),
        ),
        (
            ForemanState::PausedByPolicy {
                until: "2099-01-01T00:00:00Z".into(),
            },
            json!({
                "state": "paused_by_policy",
                "paused_until": "2099-01-01T00:00:00Z"
            }),
        ),
        (ForemanState::Stopping, json!({"state": "stopping"})),
        (ForemanState::Stopped, json!({"state": "stopped"})),
        (ForemanState::Dead, json!({"state": "dead"})),
    ];
    for (state, expected) in cases {
        let value: Value = serde_json::to_value(&state).unwrap();
        assert_eq!(value, expected);
    }
}

#[test]
fn work_status_follows_pane_and_loop_rules() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("alpha");
    let mut record = sample_record(&repo, "loop-a", State::Running);
    record.in_flight = vec![
        flight("o/r#1", "", "%0"),
        flight("o/r#2", "win-alive", "%2"),
        flight("o/r#3", "win-untagged", "%3"),
        flight("o/r#4", "win-reused", "%4"),
        flight("o/r#5", "win-shell", "%5"),
        flight("o/r#6", "win-missing", "%6"),
        flight("o/r#7", "win-renamed", "%7"),
    ];
    let store = write_foreman(temp.path(), &record);

    let mut panes = HashMap::new();
    panes.insert("%2".into(), live_pane("win-alive", "claude"));
    panes.insert("%3".into(), live_pane("win-untagged", "claude"));
    panes.insert("%4".into(), live_pane("win-reused", "claude"));
    panes.insert("%5".into(), live_pane("win-shell", "bash"));
    panes.insert("%7".into(), live_pane("different-window", "claude"));

    let loop_of = |pane: &str| match pane {
        "%2" => Some("loop-a".to_string()),
        "%4" => Some("loop-other".to_string()),
        _ => None,
    };

    let _loop = store.lock_loop().unwrap();
    let alive = foremen(temp.path(), &Windows::fake(Some(panes.clone()), loop_of)).unwrap();
    let statuses: Vec<WorkStatus> = alive.bots[0].work.iter().map(|w| w.status).collect();
    assert_eq!(
        statuses,
        vec![
            WorkStatus::Unknown,
            WorkStatus::Alive,
            WorkStatus::Alive,
            WorkStatus::Gone,
            WorkStatus::Gone,
            WorkStatus::Gone,
            WorkStatus::Gone,
        ]
    );

    drop(_loop);
    let dead = foremen(temp.path(), &Windows::fake(Some(panes), loop_of)).unwrap();
    assert_eq!(dead.bots[0].work[0].status, WorkStatus::Gone);
    assert_eq!(dead.bots[0].work[1].status, WorkStatus::Alive);

    let unknown = foremen(temp.path(), &Windows::fake(None, |_| None)).unwrap();
    assert!(
        unknown.bots[0]
            .work
            .iter()
            .all(|w| w.status == WorkStatus::Unknown)
    );
}

#[test]
fn work_status_treats_just_started_and_restored_flights_as_alive() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("alpha");
    let mut record = sample_record(&repo, "loop-a", State::Running);
    let started_at = "2026-06-01T12:00:00Z";
    let base_now = OffsetDateTime::parse(started_at, &Rfc3339)
        .unwrap()
        .unix_timestamp();
    record.in_flight = vec![
        InFlight {
            started_at: started_at.to_string(),
            ..flight("o/r#1", "win-shell-fresh", "%1")
        },
        InFlight {
            started_at: "2026-01-01T00:00:00Z".to_string(),
            restored_at: Some(started_at.to_string()),
            ..flight("o/r#2", "win-restored-shell", "%2")
        },
        InFlight {
            started_at: started_at.to_string(),
            ..flight("o/r#3", "win-repointed", "%3-old")
        },
        InFlight {
            started_at: started_at.to_string(),
            ..flight("o/r#4", "win-untagged-other", "%4-old")
        },
        InFlight {
            started_at: started_at.to_string(),
            ..flight("o/r#5", "win-foreign-other", "%5-old")
        },
    ];
    write_foreman(temp.path(), &record);

    let mut panes = HashMap::new();
    panes.insert("%1".into(), live_pane("win-shell-fresh", "bash"));
    panes.insert("%2".into(), live_pane("win-restored-shell", "bash"));
    panes.insert("%3-new".into(), live_pane("win-repointed", "claude"));
    panes.insert("%4-new".into(), live_pane("win-untagged-other", "claude"));
    panes.insert("%5-new".into(), live_pane("win-foreign-other", "claude"));
    let loop_of = |pane: &str| match pane {
        "%3-new" => Some("loop-a".to_string()),
        "%5-new" => Some("loop-other".to_string()),
        _ => None,
    };

    let within_grace = foremen(
        temp.path(),
        &Windows::fake(Some(panes.clone()), loop_of).at(base_now + 5),
    )
    .unwrap();
    let statuses: Vec<WorkStatus> = within_grace.bots[0].work.iter().map(|w| w.status).collect();
    assert_eq!(
        statuses,
        vec![
            WorkStatus::Alive,
            WorkStatus::Alive,
            WorkStatus::Alive,
            WorkStatus::Unknown,
            WorkStatus::Gone,
        ]
    );

    let past_grace = foremen(
        temp.path(),
        &Windows::fake(Some(panes), loop_of).at(base_now + 60),
    )
    .unwrap();
    assert_eq!(past_grace.bots[0].work[0].status, WorkStatus::Gone);
    assert_eq!(past_grace.bots[0].work[1].status, WorkStatus::Gone);
    assert_eq!(past_grace.bots[0].work[2].status, WorkStatus::Alive);
}

#[test]
fn listing_a_stopped_foreman_leaves_its_folder_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("alpha");
    let record = sample_record(&repo, "loop-stop", State::Stopped);
    let store = write_foreman(temp.path(), &record);
    let before = folder_snapshot(store.dir());

    let found = foremen(temp.path(), &Windows::fake(Some(HashMap::new()), |_| None)).unwrap();

    assert_eq!(found.bots[0].state, ForemanState::Stopped);
    assert!(!store.dir().join("loop.lock").exists());
    assert_eq!(folder_snapshot(store.dir()), before);
}

#[test]
fn backups_copies_and_unreadable_records_are_excluded() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("good");
    let good = sample_record(&repo, "loop-good", State::Stopped);
    let good_store = write_foreman(temp.path(), &good);

    let root = temp.path().join("foreman");
    let backup = root.join("good-0123456789ab.bak-20260101");
    fs::create_dir_all(&backup).unwrap();
    fs::copy(
        good_store.dir().join("record.json"),
        backup.join("record.json"),
    )
    .unwrap();

    let copied = root.join("good-0123456789ab");
    assert_ne!(copied, good_store.dir());
    fs::create_dir_all(&copied).unwrap();
    fs::copy(
        good_store.dir().join("record.json"),
        copied.join("record.json"),
    )
    .unwrap();

    let corrupt = root.join("broken-abcdef012345");
    fs::create_dir_all(&corrupt).unwrap();
    fs::write(corrupt.join("record.json"), "{").unwrap();

    let found = foremen(temp.path(), &Windows::fake(Some(HashMap::new()), |_| None)).unwrap();

    assert_eq!(found.bots.len(), 1);
    assert_eq!(found.bots[0].id, "loop-good");
    assert_eq!(found.damaged.len(), 1);
    assert_eq!(found.damaged[0].dir, corrupt);
}

#[test]
fn pick_prefers_id_and_reports_ambiguous_or_missing_keys() {
    let temp = tempfile::tempdir().unwrap();
    let (store, chat) = create_chat_bot(temp.path(), "shared", "chat-repo");
    let repo_a = temp.path().join("a").join("shared");
    let repo_b = temp.path().join("b").join("shared");
    let repo_c = temp.path().join("unique");
    write_foreman(
        temp.path(),
        &sample_record(&repo_a, "loop-1", State::Stopped),
    );
    write_foreman(
        temp.path(),
        &sample_record(&repo_b, "loop-2", State::Stopped),
    );
    write_foreman(
        temp.path(),
        &sample_record(&repo_c, "loop-3", State::Stopped),
    );
    let found = foremen(temp.path(), &Windows::fake(Some(HashMap::new()), |_| None)).unwrap();

    assert!(matches!(
        pick(&store, found.bots.clone(), &chat.id).unwrap(),
        Pick::Chat(id) if id == chat.id
    ));
    assert!(matches!(
        pick(&store, found.bots.clone(), "loop-3").unwrap(),
        Pick::Foreman(bot) if bot.id == "loop-3"
    ));
    assert!(matches!(
        pick(&store, found.bots.clone(), "unique").unwrap(),
        Pick::Foreman(bot) if bot.id == "loop-3"
    ));

    let error = pick(&store, found.bots.clone(), "shared").err().unwrap();
    let msg = error.to_string();
    assert!(msg.contains(&chat.id), "{msg}");
    assert!(msg.contains("loop-1"), "{msg}");
    assert!(msg.contains("loop-2"), "{msg}");

    let missing = pick(&store, found.bots, "does-not-exist").err().unwrap();
    assert_eq!(
        missing.to_string(),
        "No bot with the id or name 'does-not-exist'"
    );
}

#[test]
fn any_bot_json_adds_kind_and_preserves_chat_fields() {
    let temp = tempfile::tempdir().unwrap();
    let (_store, chat) = create_chat_bot(temp.path(), "triage", "app");
    let original = serde_json::to_value(&chat).unwrap();
    let running = ChatStatus::Running {
        pane_id: "%1".into(),
        old: vec!["job"],
    };
    let wrapped = serde_json::to_value(AnyBot::Chat(ChatBot {
        bot: chat,
        chat: running,
        work: Some(vec![BotWork {
            id: "a1".into(),
            kind: Kind::Orchestrator,
            window: "wm-orch".into(),
            pane_id: "%2".into(),
            dir: PathBuf::from("/repo/app"),
            state: Some(AgentStatus::Waiting),
            since: Some(7),
            runs: true,
            through_orchestrator: false,
            from_person: false,
            issue: None,
        }]),
        updates: Some(true),
    }))
    .unwrap();
    let mut expected = original.as_object().unwrap().clone();
    expected.insert("kind".to_string(), json!("chat"));
    expected.insert(
        "chat".to_string(),
        json!({"state": "running", "pane_id": "%1", "old": ["job"]}),
    );
    expected.insert(
        "work".to_string(),
        json!([{
            "id": "a1", "kind": "orchestrator", "window": "wm-orch", "pane_id": "%2",
            "dir": "/repo/app", "state": "waiting", "since": 7, "runs": true,
            "through_orchestrator": false, "issue": null
        }]),
    );
    expected.insert("updates".to_string(), json!(true));
    assert_eq!(wrapped, Value::Object(expected));

    let foreman = ForemanBot {
        id: "loop-1".into(),
        name: "app".into(),
        job: "Ship".into(),
        repos: [PathBuf::from("/repo/app")],
        dir: PathBuf::from("/state/foreman/app-0123456789ab"),
        state: ForemanState::PausedByPolicy {
            until: "2099-01-01T00:00:00Z".into(),
        },
        cycle: 3,
        work: vec![Work {
            item: "o/r#1".into(),
            window: "w".into(),
            pane_id: "%1".into(),
            status: WorkStatus::Alive,
        }],
        parked: Vec::new(),
        last_decision: None,
    };
    let json = serde_json::to_value(AnyBot::Foreman(foreman)).unwrap();
    assert_eq!(json["kind"], "foreman");
    assert_eq!(json["state"], "paused_by_policy");
    assert_eq!(json["paused_until"], "2099-01-01T00:00:00Z");
    assert_eq!(json["work"][0]["status"], "alive");
}

#[test]
fn work_runs_while_any_of_its_panes_runs_and_takes_the_state_of_its_agent() {
    let pane = |pane_id: &str, command: &str| OwnedPane {
        owner: bot_start::BotOwner {
            bot_id: "b1".into(),
            link: Link::Direct,
            work_id: "w1".into(),
            issue: None,
            from_person: false,
        },
        pane: crate::multiplexer::BotPane {
            pane_id: pane_id.into(),
            window: "fix-login".into(),
            dir: PathBuf::from("/repo/app"),
            orchestrator: false,
            owner: String::new(),
            asked: false,
            command: Some(command.into()),
            marked_at: None,
        },
    };
    let status_of = |owned: &OwnedPane| {
        Ok((owned.pane.pane_id == "%2").then_some((AgentStatus::Done, Some(7))))
    };

    let (_, work) = one_work(vec![pane("%1", "node"), pane("%2", "zsh")], &status_of).unwrap();
    assert_eq!(work.pane_id, "%2");
    assert_eq!((work.state, work.since), (Some(AgentStatus::Done), Some(7)));
    assert!(work.runs);

    let (_, exited) = one_work(vec![pane("%2", "zsh")], &status_of).unwrap();
    assert!(!exited.runs);
}
