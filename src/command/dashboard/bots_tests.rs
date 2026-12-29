use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use crate::bot_store::Bot;
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::{AnyBot, ChatBot, ForemanBot, Work, WorkStatus};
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
            limit: NonZeroUsize::new(2).unwrap(),
            ask_first: false,
            paused: false,
            pause_reason: None,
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
        waiting_reason: None,
        status_token: None,
        remote: None,
    }
}
