use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use crate::bot_start::Kind as WorkKind;
use crate::bot_store::Bot;
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::{AnyBot, BotWork, ChatBot, ForemanBot, Work, WorkStatus};
use crate::command::foreman::PAUSED_BY_USER;
use crate::command::foreman_state::ForemanState;
use crate::command::foreman_store::{Action, Decision, InFlight, State, Store};
use crate::multiplexer::{AgentPane, AgentStatus, Multiplexer, OrchestratorRef};
use crate::state::{AgentState, PaneKey, StateStore};
use crate::workflow::create::tests::TestMux;

use super::*;

fn sample_agent(pane_id: &str, window_name: &str, status: Option<AgentStatus>) -> AgentPane {
    AgentPane {
        session: "main".to_string(),
        window_name: window_name.to_string(),
        pane_id: pane_id.to_string(),
        window_id: format!("@{pane_id}"),
        window_index: Some(1),
        path: PathBuf::from("/repo"),
        pane_title: None,
        status,
        status_ts: Some(900),
        activity_ts: Some(900),
        updated_ts: Some(900),
        window_cmd: None,
        agent_command: None,
        agent_kind: None,
        name: Some(window_name.to_string()),
        label: None,
        parent: None,
        codemaxxing: false,
        waiting_reason: None,
        prompt: None,
        remote: None,
    }
}

fn sample_foreman(id: &str, name: &str, state: ForemanState) -> ForemanBot {
    ForemanBot {
        id: id.to_string(),
        name: name.to_string(),
        job: "Ship 2.0".to_string(),
        repos: [PathBuf::from(format!("/repos/{name}"))],
        dir: PathBuf::from(format!("/state/{name}")),
        state,
        cycle: 1,
        work: Vec::new(),
        parked: Vec::new(),
        last_decision: Some(Decision {
            time: "2026-01-01T00:00:00Z".to_string(),
            cycle: 1,
            state: State::Running,
            action: Action::Tick,
            item: None,
            reason: "waiting for a free slot".to_string(),
        }),
    }
}

fn sample_chat(id: &str, name: &str, chat: ChatStatus) -> ChatBot {
    ChatBot {
        bot: Bot {
            id: id.to_string(),
            name: name.to_string(),
            job: "Keep releases moving\nSecond line".to_string(),
            repos: vec![PathBuf::from("/repos/harbor")],
            repos_added: Default::default(),
            limit: NonZeroUsize::new(2).unwrap(),
            ask_first: false,
            paused: false,
            pause_reason: None,
            triggers: Vec::new(),
            rules: Vec::new(),
            trigger_wakes_per_day: crate::bot_store::DEFAULT_TRIGGER_WAKES_PER_DAY,
            memory: None,
            memory_limit: crate::bot_memory::DEFAULT_MEMORY_LIMIT,
            dir: PathBuf::from(format!("/state/bots/{id}")),
            job_file: PathBuf::from(format!("/state/bots/{id}/job.md")),
        },
        chat,
        work: None,
        updates: None,
    }
}

fn loaded_of(bots: Vec<LoadedBot>) -> Loaded {
    Loaded {
        bots,
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }
}

#[test]
fn build_maps_every_foreman_state_word_and_note() {
    let pause_user = Decision {
        time: "2026-01-01T00:00:00Z".to_string(),
        cycle: 1,
        state: State::Paused,
        action: Action::Paused,
        item: None,
        reason: PAUSED_BY_USER.to_string(),
    };
    let pause_self = Decision {
        reason: "5 failures in a row".to_string(),
        ..pause_user.clone()
    };

    let loaded = loaded_of(vec![
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("f-run", "alpha", ForemanState::Running)),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman(
                "f-policy",
                "bravo",
                ForemanState::PausedByPolicy {
                    until: "2026-01-01T14:00:00Z".to_string(),
                },
            )),
            foreman: Some(ForemanDetail {
                sleep_reason: Some("quota used up".to_string()),
                ..ForemanDetail::default()
            }),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman(
                "f-window",
                "charlie",
                ForemanState::OutsideWindow,
            )),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("f-user", "delta", ForemanState::Paused)),
            foreman: Some(ForemanDetail {
                paused_at: Some("1970-01-01T00:00:00Z".to_string()),
                last_pause: Some(pause_user),
                ..ForemanDetail::default()
            }),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("f-self", "echo", ForemanState::Paused)),
            foreman: Some(ForemanDetail {
                last_pause: Some(pause_self),
                ..ForemanDetail::default()
            }),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("f-dead", "foxtrot", ForemanState::Dead)),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("f-stopping", "golf", ForemanState::Stopping)),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("f-stopped", "hotel", ForemanState::Stopped)),
            foreman: Some(ForemanDetail::default()),
        },
    ]);

    let nodes = build_at(
        &loaded,
        &[],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        1_000,
    );
    let by_id = |id: &str| nodes.iter().find(|n| n.id == id).unwrap();

    assert_eq!(by_id("f-run").state.text, "running");
    assert_eq!(by_id("f-run").note, "waiting for a free slot");
    assert!(!by_id("f-run").needs_you());

    assert_eq!(by_id("f-policy").state.text, "sleeping");
    assert!(by_id("f-policy").note.starts_with("quota used up until "));
    assert!(!by_id("f-policy").needs_you());

    assert_eq!(by_id("f-window").state.text, "sleeping");
    assert_eq!(by_id("f-window").note, "outside its working hours");

    assert_eq!(by_id("f-user").state.text, "paused");
    assert!(by_id("f-user").note.starts_with("you paused it "));
    assert!(by_id("f-user").note.ends_with(", r resumes it"));
    assert!(!by_id("f-user").needs_you());

    assert_eq!(by_id("f-self").state.text, "paused");
    assert_eq!(
        by_id("f-self").note,
        "needs you: 5 failures in a row, r resumes it"
    );
    assert!(by_id("f-self").needs_you());

    assert_eq!(by_id("f-dead").state.text, "loop died");
    assert!(by_id("f-dead").note.contains("s starts it again"));
    assert!(by_id("f-dead").needs_you());

    assert_eq!(by_id("f-stopping").state.text, "stopping");
    assert_eq!(by_id("f-stopped").state.text, "stopped");
    assert_eq!(by_id("f-stopped").note, "s starts it");

    assert_eq!(nodes[0].id, "f-self");
    assert_eq!(nodes[1].id, "f-dead");
    assert_eq!(nodes[2].id, "f-run");
    assert_eq!(needs_you_count(&nodes), 2);
    assert_eq!(active_not_needing_count(&nodes), 1);
    assert_eq!(tab_label(&nodes), "Bots 2");
}

#[test]
fn build_maps_every_chat_status() {
    let agent = sample_agent("%10", "release-helper", Some(AgentStatus::Waiting));
    let mut loaded = loaded_of(vec![
        LoadedBot {
            bot: AnyBot::Chat(sample_chat(
                "c-wait",
                "release",
                ChatStatus::Running {
                    pane_id: "%10".to_string(),
                    old: Vec::new(),
                },
            )),
            foreman: None,
        },
        LoadedBot {
            bot: AnyBot::Chat(sample_chat(
                "c-unk-pane",
                "triage",
                ChatStatus::Running {
                    pane_id: "%99".to_string(),
                    old: Vec::new(),
                },
            )),
            foreman: None,
        },
        LoadedBot {
            bot: AnyBot::Chat(sample_chat("c-off", "docs", ChatStatus::NotRunning)),
            foreman: None,
        },
        LoadedBot {
            bot: AnyBot::Chat(sample_chat("c-cant", "audit", ChatStatus::Unknown)),
            foreman: None,
        },
    ]);

    loaded.chat_agents = vec![agent];

    let nodes = build_at(
        &loaded,
        &[],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        1_020,
    );
    let by_id = |id: &str| nodes.iter().find(|n| n.id == id).unwrap();

    assert_eq!(by_id("c-wait").state.text, "waiting 2m");
    assert!(by_id("c-wait").needs_you());
    assert!(by_id("c-wait").note.contains("asks you something"));

    assert_eq!(by_id("c-unk-pane").state.text, "running");
    assert_eq!(by_id("c-unk-pane").note, "Keep releases moving");
    assert!(!by_id("c-unk-pane").needs_you());

    assert_eq!(by_id("c-off").state.text, "not running");
    assert_eq!(by_id("c-cant").state.text, "can't tell");
}

#[test]
fn build_nests_workers_by_id_and_window_and_marks_ended_or_unknown() {
    let mut bot = sample_foreman("f1", "lantern", ForemanState::Running);
    bot.work = vec![
        Work {
            item: "acme/lantern#88".to_string(),
            window: "lantern-88".to_string(),
            pane_id: "%1".to_string(),
            status: WorkStatus::Alive,
        },
        Work {
            item: "acme/lantern#91".to_string(),
            window: "lantern-91".to_string(),
            pane_id: "%2".to_string(),
            status: WorkStatus::Gone,
        },
        Work {
            item: "acme/lantern#92".to_string(),
            window: "lantern-92".to_string(),
            pane_id: "%3".to_string(),
            status: WorkStatus::Unknown,
        },
    ];
    bot.parked = vec!["acme/lantern#77".to_string()];

    let orch = sample_agent("%1", "lantern-88", Some(AgentStatus::Working));
    let mut w_by_id = sample_agent("%11", "fix-login", Some(AgentStatus::Waiting));
    w_by_id.parent = Some(OrchestratorRef {
        id: "orch-88".to_string(),
        name: "other-name".to_string(),
    });
    let mut w_by_window = sample_agent("%12", "passkey-tests", Some(AgentStatus::Working));
    w_by_window.parent = Some(OrchestratorRef {
        id: "other-id".to_string(),
        name: "lantern-88".to_string(),
    });
    let orphan = sample_agent("%13", "unrelated", Some(AgentStatus::Waiting));

    let mut parked_reason = HashMap::new();
    parked_reason.insert("acme/lantern#77".to_string(), "failed 3 times".to_string());
    let detail = ForemanDetail {
        flights: vec![InFlight {
            item: "acme/lantern#88".to_string(),
            window: "lantern-88".to_string(),
            pane_id: "%1".to_string(),
            started_at: "1970-01-01T00:00:00Z".to_string(),
            orchestrator_id: Some("orch-88".to_string()),
            ..InFlight::default()
        }],
        parked_reason,
        ..ForemanDetail::default()
    };

    let mut prs = HashMap::new();
    prs.insert(
        "%1".to_string(),
        PrInfo {
            number: 402,
            title: "Passkey sign-in".to_string(),
            failing_checks: 1,
            ..PrInfo::default()
        },
    );

    let nodes = build_at(
        &loaded_of(vec![LoadedBot {
            bot: AnyBot::Foreman(bot),
            foreman: Some(detail),
        }]),
        &[orch, w_by_id, w_by_window, orphan],
        &prs,
        &HashMap::new(),
        &HashMap::new(),
        1_020,
    );
    assert_eq!(nodes.len(), 1);
    let node = &nodes[0];
    assert!(node.needs_you());
    assert_eq!(node.note, "worker fix-login asks you, 2m");
    assert_eq!(node.children.len(), 4);

    match &node.children[0].content {
        NodeContent::Item {
            label,
            pr_note,
            failing_checks,
            ..
        } => {
            assert_eq!(label, "#88 Passkey sign-in");
            assert_eq!(pr_note.as_deref(), Some("#402 1 failing"));
            assert_eq!(*failing_checks, 1);
        }
        other => panic!("expected item, got {other:?}"),
    }
    assert_eq!(node.children[0].children.len(), 2);

    match &node.children[1].content {
        NodeContent::Item { state, .. } => assert_eq!(state.text, "ended"),
        other => panic!("expected item, got {other:?}"),
    }
    match &node.children[2].content {
        NodeContent::Item { state, .. } => assert_eq!(state.text, "can't tell"),
        other => panic!("expected item, got {other:?}"),
    }
    match &node.children[3].content {
        NodeContent::ParkedItem {
            short_item, reason, ..
        } => {
            assert_eq!(short_item, "#77");
            assert_eq!(reason.as_deref(), Some("failed 3 times"));
        }
        other => panic!("expected parked item, got {other:?}"),
    }

    let summary = node.agent_summary();
    assert_eq!(summary.chips[0].name, "fix-login");
    assert_eq!(summary.chips[0].tone, Tone::Waiting);
    assert_eq!(summary.parked_count, 1);
}

#[test]
fn decision_logs_cache_reuses_unchanged_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    let decision = Decision {
        time: "2026-01-01T00:00:00Z".to_string(),
        cycle: 1,
        state: State::Running,
        action: Action::Parked,
        item: Some("acme/app#7".to_string()),
        reason: "failed 3 times".to_string(),
    };
    let line = format!("{}\n", serde_json::to_string(&decision).unwrap());
    std::fs::write(dir.path().join("decisions.jsonl"), &line).unwrap();

    let mut cache = DecisionLogs::default();
    let first = cache.read(&store);
    let second = cache.read(&store);
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_eq!(cache.reads(), 1);

    let (_, _, parked) = summarize_decisions(&second);
    assert_eq!(
        parked.get("acme/app#7").map(String::as_str),
        Some("failed 3 times")
    );
}

#[test]
fn dead_bot_and_self_pause_beat_waiting_worker_in_note() {
    let mut bot = sample_foreman("f-dead", "tidepool", ForemanState::Dead);
    bot.work = vec![Work {
        item: "acme/tidepool#5".to_string(),
        window: "tidepool-5".to_string(),
        pane_id: "%1".to_string(),
        status: WorkStatus::Alive,
    }];
    let orch = sample_agent("%1", "tidepool-5", Some(AgentStatus::Waiting));
    let nodes = build_at(
        &loaded_of(vec![LoadedBot {
            bot: AnyBot::Foreman(bot),
            foreman: Some(ForemanDetail::default()),
        }]),
        &[orch],
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        1_020,
    );
    assert_eq!(nodes[0].state.text, "loop died");
    assert!(nodes[0].note.contains("s starts it again"));
    assert_eq!(nodes[0].agent_summary().chips[0].tone, Tone::Waiting);
}

#[test]
fn a_loaded_chat_row_follows_the_state_its_hooks_saved() {
    let root = tempfile::tempdir().unwrap();
    let store = StateStore::with_path(root.path().to_path_buf()).unwrap();
    let bots_store = BotStore::new(root.path());
    let mux = TestMux::default();
    let mut bot = sample_chat("c1", "release", ChatStatus::Unknown).bot;
    bot.dir = root.path().to_path_buf();
    std::fs::write(
        root.path().join("chat.json"),
        r#"{"brief":{"name":"release","job":"Keep releases moving","repos":[]}}"#,
    )
    .unwrap();
    mux.set_pane_bot_chat("%5", "c1", None).unwrap();
    let row_after = |status: Option<AgentStatus>| {
        store.upsert_agent(&chat_state(&mux, "%5", status)).unwrap();
        let (bots, chat_agents) = read_chat_bots(&mux, &store, &bots_store, vec![bot.clone()]);
        let loaded = Loaded {
            bots: bots
                .into_iter()
                .map(|bot| LoadedBot { bot, foreman: None })
                .collect(),
            damaged: Vec::new(),
            chat_agents,
            facts: Default::default(),
        };
        let mut nodes = build_at(
            &loaded,
            &[],
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            1_020,
        );
        nodes.remove(0)
    };

    let waiting = row_after(Some(AgentStatus::Waiting));
    assert_eq!(waiting.state.text, "waiting 2m");
    assert_eq!(waiting.note, "needs you: its chat asks you something");
    assert!(waiting.needs_you());
    assert_eq!(
        row_after(Some(AgentStatus::Working)).state.text,
        "working 2m"
    );
    assert_eq!(row_after(Some(AgentStatus::Done)).state.text, "done 2m");
    assert_eq!(row_after(None).state.text, "idle 2m");
}

fn chat_state(mux: &TestMux, pane_id: &str, status: Option<AgentStatus>) -> AgentState {
    AgentState {
        name: None,
        boot_id: mux.server_boot_id().unwrap(),
        codemaxxing: false,
        pane_key: PaneKey {
            backend: mux.name().to_string(),
            instance: mux.instance_id(),
            pane_id: pane_id.to_string(),
        },
        workdir: PathBuf::from("/repos/harbor"),
        status,
        status_ts: Some(900),
        activity_ts: Some(900),
        pane_title: None,
        pane_pid: 1,
        command: "claude".to_string(),
        agent_kind: Some("claude".to_string()),
        orchestrator: None,
        updated_ts: 900,
        window_name: None,
        session_name: None,
        label: None,
        parent: None,
        bot: None,
        agent_session_id: None,
        prompt: None,
        turn_from: None,
        waiting_reason: None,
        status_token: None,
        remote: None,
    }
}

fn bot_work(id: &str, kind: WorkKind, window: &str, pane_id: &str) -> BotWork {
    BotWork {
        id: id.to_string(),
        kind,
        window: window.to_string(),
        pane_id: pane_id.to_string(),
        dir: PathBuf::from("/repos/harbor"),
        state: None,
        since: None,
        runs: true,
        through_orchestrator: false,
        from_person: false,
        issue: None,
    }
}

fn running_chat(work: Option<Vec<BotWork>>) -> ChatBot {
    let chat = ChatStatus::Running {
        pane_id: "%9".to_string(),
        old: Vec::new(),
    };
    ChatBot {
        work,
        ..sample_chat("c1", "release", chat)
    }
}

fn chat_loaded(bot: ChatBot, chat_status: Option<AgentStatus>) -> Loaded {
    Loaded {
        chat_agents: vec![sample_agent("%9", "chat", chat_status)],
        facts: Default::default(),
        ..loaded_of(vec![LoadedBot {
            bot: AnyBot::Chat(bot),
            foreman: None,
        }])
    }
}

fn nodes_of(loaded: &Loaded, agents: &[AgentPane], prs: &HashMap<String, PrInfo>) -> Vec<BotNode> {
    build_at(loaded, agents, prs, &HashMap::new(), &HashMap::new(), 1_020)
}

fn dialog(question: &str) -> Dialog {
    Dialog {
        question: question.to_string(),
        detail: vec!["git worktree remove changelog".to_string()],
        command: None,
        yes_key: "1".to_string(),
        options: Vec::new(),
    }
}

fn worker_parts(node: &Node) -> (&str, &str, Option<&str>) {
    let NodeContent::Worker {
        name,
        state,
        pr_note,
        ..
    } = &node.content
    else {
        panic!("not a worker: {node:?}");
    };
    (name, &state.text, pr_note.as_deref())
}

#[test]
fn a_chat_bot_lists_its_agents_with_state_and_pull_request() {
    let mut nested = bot_work("w3", WorkKind::Worker, "notes", "%3");
    nested.through_orchestrator = true;
    let mut lost = bot_work("w4", WorkKind::Worker, "stray", "%4");
    lost.through_orchestrator = true;
    let mut recorded = bot_work("w5", WorkKind::Worker, "from-record", "%5");
    recorded.state = Some(AgentStatus::Done);
    recorded.since = Some(960);
    let work = vec![
        nested,
        bot_work("w1", WorkKind::Orchestrator, "release-1.9", "%1"),
        bot_work("w2", WorkKind::Worker, "changelog", "%2"),
        lost,
        recorded,
    ];
    let mut orchestrator = sample_agent("%1", "release-1.9", Some(AgentStatus::Working));
    orchestrator.codemaxxing = true;
    let mut notes = sample_agent("%3", "notes", Some(AgentStatus::Working));
    notes.parent = Some(OrchestratorRef {
        id: "run-7".to_string(),
        name: "release-1.9".to_string(),
    });
    let mut stray = sample_agent("%4", "stray", Some(AgentStatus::Working));
    stray.parent = Some(OrchestratorRef {
        id: "run-8".to_string(),
        name: "another".to_string(),
    });
    let changelog = sample_agent("%2", "changelog", Some(AgentStatus::Done));
    let prs = HashMap::from([(
        "%2".to_string(),
        PrInfo {
            number: 421,
            is_draft: true,
            ..PrInfo::default()
        },
    )]);

    let nodes = nodes_of(
        &chat_loaded(running_chat(Some(work)), None),
        &[orchestrator, notes, stray, changelog],
        &prs,
    );

    let children = &nodes[0].children;
    assert_eq!(children.len(), 4);
    let NodeContent::Item {
        window,
        state,
        repo,
        codemaxxing,
        ..
    } = &children[0].content
    else {
        panic!("the orchestrator is an item");
    };
    assert_eq!(
        (window.as_str(), state.text.as_str(), repo.as_deref()),
        ("release-1.9", "working 2m", Some("harbor"))
    );
    assert!(codemaxxing);
    assert_eq!(children[0].children.len(), 1);
    assert_eq!(
        worker_parts(&children[0].children[0]),
        ("notes", "working 2m", None)
    );
    let (name, state, pr_note) = worker_parts(&children[1]);
    assert_eq!((name, state), ("changelog", "done 2m"));
    assert!(pr_note.is_some_and(|note| note.contains("draft")));
    assert_eq!(worker_parts(&children[2]), ("from-record", "done 1m", None));
    assert_eq!(worker_parts(&children[3]).0, "stray");

    let details = nodes[0].chat.as_ref().unwrap();
    assert_eq!((details.running, details.limit), (Some(3), 2));
    assert_eq!(nodes[0].state.text, "working 2m");
    assert_eq!(nodes[0].note, "following release-1.9");
}

#[test]
fn unknown_work_is_not_shown_as_no_work() {
    let unknown = nodes_of(&chat_loaded(running_chat(None), None), &[], &HashMap::new());
    let none = nodes_of(
        &chat_loaded(running_chat(Some(Vec::new())), None),
        &[],
        &HashMap::new(),
    );

    assert_eq!(unknown[0].chat.as_ref().unwrap().running, None);
    assert_eq!(none[0].chat.as_ref().unwrap().running, Some(0));
}

#[test]
fn questions_are_counted_oldest_first_and_named_in_the_note() {
    let work = vec![bot_work("w2", WorkKind::Worker, "changelog", "%2")];
    let mut worker = sample_agent("%2", "changelog", Some(AgentStatus::Waiting));
    worker.status_ts = Some(840);
    let loaded = chat_loaded(running_chat(Some(work)), Some(AgentStatus::Waiting));

    let mut both = nodes_of(&loaded, std::slice::from_ref(&worker), &HashMap::new());
    assert_eq!(both[0].note, "worker changelog asks you  +1");
    assert_eq!(both[0].state.text, "waiting 3m");
    assert_eq!(
        both[0].needs_you,
        [
            Need::AgentWaiting {
                pane_id: "%2".to_string()
            },
            Need::ChatWaiting
        ]
    );
    assert_eq!(needs_you_count(&both), 1);

    worker.status_ts = Some(1_000);
    both = nodes_of(&loaded, std::slice::from_ref(&worker), &HashMap::new());
    assert_eq!(both[0].note, "needs you: its chat asks you something  +1");
    let readable = HashMap::from([("%9".to_string(), dialog("Do you want to proceed?"))]);
    attach_dialogs(&mut both, &readable);
    assert_eq!(
        both[0].note,
        format!(
            "asks you: {}  +1",
            dialog("Do you want to proceed?").reason()
        )
    );
    assert_eq!(both[0].questions[1].dialog, None);

    attach_dialogs(&mut both, &HashMap::new());
    assert_eq!(both[0].note, "needs you: its chat asks you something  +1");

    let panes: Vec<_> = waiting_agents(&both, &loaded, std::slice::from_ref(&worker))
        .iter()
        .map(|agent| agent.pane_id.as_str())
        .collect();
    assert_eq!(panes, ["%9", "%2"]);
}

#[test]
fn a_failed_chat_and_a_failed_action_do_not_hide_what_they_must_not() {
    let work = vec![bot_work("w2", WorkKind::Worker, "changelog", "%2")];
    let worker = sample_agent("%2", "changelog", Some(AgentStatus::Waiting));
    let bot = ChatBot {
        chat: ChatStatus::NotRunning,
        ..running_chat(Some(work))
    };
    let loaded = chat_loaded(bot, None);
    let mut nodes = nodes_of(&loaded, std::slice::from_ref(&worker), &HashMap::new());
    let phases = HashMap::from([("c1".to_string(), ChatPhase::Failed)]);
    apply_chat_phases(&mut nodes, &phases, None, 1_020);
    assert_eq!(nodes[0].state.text, Word::not_started().text);
    assert_eq!(nodes[0].note, "worker changelog asks you");

    let failed = HashMap::from([("c1".to_string(), "no such bot".to_string())]);
    let mut nodes = build_at(
        &chat_loaded(running_chat(None), Some(AgentStatus::Waiting)),
        &[],
        &HashMap::new(),
        &HashMap::new(),
        &failed,
        1_020,
    );
    let readable = HashMap::from([("%9".to_string(), dialog("Do you want to proceed?"))]);
    attach_dialogs(&mut nodes, &readable);
    assert_eq!(nodes[0].note, "no such bot");
}

#[test]
fn an_agent_that_ended_is_not_a_question() {
    let mut ended = bot_work("w1", WorkKind::Worker, "ended", "%1");
    ended.runs = false;
    ended.state = Some(AgentStatus::Waiting);
    let mut finished = bot_work("w2", WorkKind::Worker, "finished", "%2");
    finished.state = Some(AgentStatus::Done);
    let agents = [sample_agent("%1", "ended", Some(AgentStatus::Waiting))];

    let nodes = nodes_of(
        &chat_loaded(running_chat(Some(vec![ended, finished])), None),
        &agents,
        &HashMap::new(),
    );

    assert_eq!(worker_parts(&nodes[0].children[0]).1, "ended");
    assert_eq!(worker_parts(&nodes[0].children[1]).1, "done");
    assert!(nodes[0].questions.is_empty());
    assert!(!nodes[0].needs_you());
    assert_eq!(nodes[0].state.text, "idle 2m");
}

#[test]
fn a_paused_chat_bot_says_who_paused_it() {
    let paused = |reason: Option<&str>, status| {
        let mut bot = running_chat(None);
        bot.bot.paused = true;
        bot.bot.pause_reason = reason.map(str::to_string);
        nodes_of(&chat_loaded(bot, status), &[], &HashMap::new()).remove(0)
    };

    let by_you = paused(None, Some(AgentStatus::Working));
    assert_eq!(
        (by_you.state.text.as_str(), by_you.note.as_str()),
        ("paused", "you paused it")
    );
    assert!(!by_you.needs_you());

    let by_itself = paused(Some("5 failures in a row"), None);
    assert_eq!(by_itself.note, "paused itself: 5 failures in a row");
    assert_eq!(by_itself.needs_you, [Need::PausedItself]);
    assert!(by_itself.questions.is_empty());

    let asking = paused(None, Some(AgentStatus::Waiting));
    assert_eq!(asking.state.text, "waiting 2m");
}

#[test]
fn a_working_chat_shows_what_it_works_on() {
    let mut loaded = chat_loaded(running_chat(None), Some(AgentStatus::Working));
    assert_eq!(nodes_of(&loaded, &[], &HashMap::new())[0].note, "thinking");
    loaded.chat_agents[0].pane_title = Some("✳ Reading the release notes".to_string());
    assert_eq!(
        nodes_of(&loaded, &[], &HashMap::new())[0].note,
        "Reading the release notes"
    );
}

fn logged(minute: u8, action: Action, item: Option<&str>, reason: &str) -> Decision {
    Decision {
        time: format!("2026-01-01T00:{minute:02}:00Z"),
        cycle: u64::from(minute),
        state: State::Running,
        action,
        item: item.map(str::to_string),
        reason: reason.to_string(),
    }
}

fn rows(log: &[Decision]) -> Vec<(String, usize)> {
    let (runs, _, _) = summarize_decisions(log);
    runs.iter()
        .map(|run| (decision_text(&run.latest), run.count))
        .collect()
}

#[test]
fn repeated_decisions_become_one_row_with_the_newest_time() {
    let log = [
        logged(1, Action::Tick, None, "backlog empty"),
        logged(2, Action::Tick, None, "backlog empty"),
        logged(3, Action::Tick, None, "backlog empty"),
    ];

    let (runs, _, _) = summarize_decisions(&log);

    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].count, 3);
    assert_eq!(runs[0].latest, log[2]);
}

#[test]
fn only_consecutive_repeats_are_grouped_newest_first() {
    let log = [
        logged(1, Action::Tick, None, "backlog empty"),
        logged(2, Action::Tick, None, "backlog empty"),
        logged(3, Action::Tick, None, "waiting for a free slot"),
        logged(4, Action::Tick, None, "backlog empty"),
    ];

    assert_eq!(
        rows(&log),
        [
            ("backlog empty".to_string(), 1),
            ("waiting for a free slot".to_string(), 1),
            ("backlog empty".to_string(), 2),
        ]
    );
}

#[test]
fn different_items_or_reasons_are_never_merged() {
    let log = [
        logged(1, Action::Merged, Some("acme/app#7"), "checks passed"),
        logged(2, Action::Merged, Some("acme/lib#7"), "checks passed"),
        logged(3, Action::Merged, Some("acme/lib#7"), "merged by hand"),
    ];

    assert_eq!(rows(&log), vec![("#7 merged".to_string(), 1); 3]);
}

#[test]
fn a_long_run_is_counted_whole_and_keeps_older_decisions() {
    let older = logged(1, Action::Parked, Some("acme/app#7"), "failed 3 times");
    let idle = logged(2, Action::Tick, None, "backlog empty");
    let log: Vec<Decision> = std::iter::once(older)
        .chain(std::iter::repeat_n(idle, 770))
        .collect();

    assert_eq!(
        rows(&log),
        [
            ("backlog empty".to_string(), 770),
            ("#7 parked: failed 3 times".to_string(), 1),
        ]
    );
}
