use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::*;
use crate::bot_start;
use crate::bot_store::{Bot, Damaged};
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::{AnyBot, BotWork, ChatBot, ForemanBot, Work, WorkStatus};
use crate::command::dashboard::bots::{ForemanDetail, build_at};
use crate::command::foreman::PAUSED_BY_USER;
use crate::command::foreman_store::{
    Action, ConfigSnapshot, Decision, InFlight, Record, State, Store,
};
use crate::dialog::{Choice, Dialog};
use crate::multiplexer::{AgentPane, AgentStatus, OrchestratorRef};
use crate::web::foreman;
use crate::web::pr::{CheckCounts, PrState};

const NOW_RFC3339: &str = "2026-12-01T12:00:00Z";

fn now() -> OffsetDateTime {
    OffsetDateTime::parse(NOW_RFC3339, &Rfc3339).unwrap()
}

fn now_secs() -> u64 {
    now().unix_timestamp() as u64
}

fn sample_agent(pane_id: &str, name: &str, status: Option<AgentStatus>, ts: u64) -> AgentPane {
    AgentPane {
        session: "main".to_string(),
        window_name: name.to_string(),
        pane_id: pane_id.to_string(),
        window_id: format!("@{pane_id}"),
        window_index: Some(1),
        path: PathBuf::from("/repo"),
        pane_title: None,
        status,
        status_ts: Some(ts),
        activity_ts: Some(ts),
        updated_ts: Some(ts),
        window_cmd: None,
        agent_command: None,
        agent_kind: None,
        name: Some(name.to_string()),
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
        job: "Ship backlog".to_string(),
        repos: [PathBuf::from(format!("/repos/{name}"))],
        dir: PathBuf::from(format!("/state/{name}")),
        state,
        cycle: 1,
        work: Vec::new(),
        parked: Vec::new(),
        last_decision: Some(Decision {
            time: NOW_RFC3339.to_string(),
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

fn build_found(
    bots: Vec<LoadedBot>,
    damaged: Vec<Damaged>,
    chat_agents: Vec<AgentPane>,
    agents: Vec<AgentPane>,
    questions: HashMap<String, DialogInfo>,
) -> Found {
    let loaded = Loaded {
        bots,
        damaged,
        chat_agents,
        facts: Default::default(),
    };
    let nodes = build_at(
        &loaded,
        &agents,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        now_secs(),
    );
    Found {
        loaded,
        nodes,
        questions,
        codemaxxing_repos: Default::default(),
    }
}

fn save_foreman_record(state_dir: &std::path::Path, folder: &str, loop_id: &str, repo: &str) {
    let store = Store::at(state_dir.join("foreman").join(folder));
    store.ensure_writable().unwrap();
    store
        .save(&Record {
            v: 1,
            loop_id: loop_id.to_string(),
            repo: PathBuf::from(repo),
            objective: "Ship backlog".to_string(),
            config: ConfigSnapshot {
                cycle_interval_secs: 600,
                boundary_poll_secs: 1,
                max_orchestrators: None,
            },
            cycle: 1,
            state: State::Running,
            paused_at: None,
            started_at: NOW_RFC3339.to_string(),
            updated_at: NOW_RFC3339.to_string(),
            last_decision: None,
            window: None,
            policy_state: Default::default(),
            attempts: Default::default(),
            breaker: Default::default(),
            parked: Vec::new(),
            in_flight: Vec::new(),
            paused_until: None,
            logged_window_opening: None,
            policy_errors: 0,
        })
        .unwrap();
}

#[test]
fn lists_foreman_and_chat_bots_in_terminal_order_and_isolates_damaged_records() {
    let loaded_bots = vec![
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("loop-a", "lantern", ForemanState::Running)),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Chat(sample_chat("chat-b", "helper", ChatStatus::NotRunning)),
            foreman: None,
        },
    ];
    let damaged = vec![Damaged {
        dir: PathBuf::from("/state/bots/broken-dir"),
        error: "invalid json".to_string(),
    }];
    let found = build_found(loaded_bots, damaged, Vec::new(), Vec::new(), HashMap::new());
    let response = view(&found, Vec::new(), Vec::new(), 5000, now());

    assert_eq!(response.bots.len(), 2);
    assert_eq!(response.bots[0].name, "lantern");
    assert_eq!(response.bots[0].kind, "foreman");
    assert_eq!(response.bots[0].state.text, "running");
    assert_eq!(response.bots[0].state.tone, "working");
    assert_eq!(response.bots[1].name, "helper");
    assert_eq!(response.bots[1].kind, "chat");
    assert_eq!(response.bots[1].state.text, "not running");
    assert_eq!(response.bots[1].state.tone, "muted");
    assert!(response.bots[1].agents.is_none());
    assert!(response.bots[1].actions.is_empty());
    assert_eq!(response.bots[1].main_action, None);

    assert_eq!(response.unreadable.len(), 1);
    assert_eq!(response.unreadable[0].name, "broken-dir");
    assert_eq!(response.unreadable[0].error, "invalid json");
    assert_eq!(response.need_you, 0);
}

#[test]
fn joins_items_with_metadata_and_orders_counts_and_names() {
    let temp = tempfile::tempdir().unwrap();
    save_foreman_record(
        temp.path(),
        "lantern-111111111111",
        "loop-a",
        "/repos/lantern",
    );
    let mut foremen = foreman::readable(temp.path()).unwrap();
    foremen[0].items.push(ItemView {
        item: "acme/lantern#88".to_string(),
        url: Some("https://github.com/acme/lantern/issues/88".to_string()),
        title: Some("Passkey sign-in".to_string()),
        started_at: NOW_RFC3339.to_string(),
        orchestrator: Some("%1".to_string()),
        workers: vec!["%99".to_string()],
        pr: Some(PrView {
            number: 402,
            url: "https://github.com/acme/lantern/pull/402".to_string(),
            state: PrState::Open,
            is_draft: true,
            review_decision: None,
            merged_at: None,
            closed_at: None,
            checks: CheckCounts {
                passing: 1,
                failing: 1,
                running: 0,
                first_failing: Some("tests".to_string()),
            },
        }),
    });

    let mut fm = sample_foreman("loop-a", "lantern", ForemanState::Running);
    fm.work = vec![
        Work {
            item: "acme/lantern#88".to_string(),
            window: "lantern-88".to_string(),
            pane_id: "%1".to_string(),
            status: WorkStatus::Alive,
        },
        Work {
            item: "acme/lantern#91".to_string(),
            window: "lantern-91".to_string(),
            pane_id: "%4".to_string(),
            status: WorkStatus::Gone,
        },
    ];
    fm.parked = vec!["acme/lantern#77".to_string()];

    let ts = now_secs() - 360;
    let orch = sample_agent("%1", "lantern-88", Some(AgentStatus::Working), ts);
    let mut worker_wait = sample_agent("%2", "fix-login", Some(AgentStatus::Waiting), ts);
    worker_wait.parent = Some(OrchestratorRef {
        id: "o1".to_string(),
        name: "lantern-88".to_string(),
    });
    let mut worker_done = sample_agent("%3", "passkey-tests", Some(AgentStatus::Done), ts);
    worker_done.parent = Some(OrchestratorRef {
        id: "o1".to_string(),
        name: "lantern-88".to_string(),
    });
    let detail = ForemanDetail {
        max_orchestrators: Some(2),
        flights: vec![InFlight {
            item: "acme/lantern#88".to_string(),
            pane_id: "%1".to_string(),
            orchestrator_id: Some("o1".to_string()),
            started_at: NOW_RFC3339.to_string(),
            ..InFlight::default()
        }],
        parked_reason: HashMap::from([(
            "acme/lantern#77".to_string(),
            "failed 3 times".to_string(),
        )]),
        ..ForemanDetail::default()
    };
    let questions = HashMap::from([asked("%2", "Keep the old cookie?", &["touch a"])]);
    let found = build_found(
        vec![LoadedBot {
            bot: AnyBot::Foreman(fm),
            foreman: Some(detail),
        }],
        Vec::new(),
        Vec::new(),
        vec![orch, worker_wait, worker_done],
        questions,
    );

    let response = view(&found, foremen, Vec::new(), 5000, now());
    let bot = &response.bots[0];
    assert_eq!(response.need_you, 1);
    assert!(bot.needs_you);
    assert_eq!(bot.max_items, Some(2));
    assert_eq!(bot.orchestrator_count, 1);
    assert_eq!(bot.worker_count, 2);

    let asks = bot.asks.as_ref().unwrap();
    assert_eq!(asks.who, "worker fix-login");
    assert_eq!(asks.pane_id, "%2");
    assert_eq!(asks.question.as_deref(), Some("Keep the old cookie?"));

    assert_eq!(bot.items.len(), 2);
    assert_eq!(bot.items[0].title.as_deref(), Some("Passkey sign-in"));
    assert_eq!(
        bot.items[0].url.as_deref(),
        Some("https://github.com/acme/lantern/issues/88")
    );
    assert_eq!(bot.items[0].pr.as_ref().unwrap().number, 402);
    assert_eq!(bot.items[0].workers.len(), 2);
    assert_eq!(bot.items[1].orchestrator.state.text, "ended");
    assert_eq!(bot.items[1].orchestrator.pane_id, None);
    assert_eq!(bot.parked.len(), 1);
    assert_eq!(bot.parked[0].reason.as_deref(), Some("failed 3 times"));

    let line = bot.agents.as_ref().unwrap();
    assert_eq!(
        line.counts,
        vec![
            (1, "waiting".to_string()),
            (1, "working".to_string()),
            (1, "done".to_string()),
            (1, "ended".to_string()),
            (1, "parked".to_string()),
        ]
    );
    assert_eq!(
        line.names,
        vec!["fix-login", "lantern-88", "passkey-tests", "lantern-91"]
    );
}

#[test]
fn maps_notes_and_buttons_for_every_foreman_state_without_terminal_keys() {
    let pause_user = Decision {
        time: NOW_RFC3339.to_string(),
        cycle: 1,
        state: State::Paused,
        action: Action::Paused,
        item: None,
        reason: PAUSED_BY_USER.to_string(),
    };
    let pause_auto = Decision {
        reason: "5 failures in a row".to_string(),
        ..pause_user.clone()
    };
    let mut dead_with_agents = sample_foreman("dead-live", "a-dead-live", ForemanState::Dead);
    dead_with_agents.work = vec![Work {
        item: "acme/x#1".to_string(),
        window: "x-1".to_string(),
        pane_id: "%10".to_string(),
        status: WorkStatus::Alive,
    }];
    let live_orch = sample_agent("%10", "x-1", Some(AgentStatus::Working), now_secs());
    let two_hours_ago = (now() - time::Duration::hours(2)).format(&Rfc3339).unwrap();

    let bots = vec![
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("running", "b-run", ForemanState::Running)),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman(
                "outside",
                "c-outside",
                ForemanState::OutsideWindow,
            )),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman(
                "policy",
                "d-policy",
                ForemanState::PausedByPolicy {
                    until: NOW_RFC3339.to_string(),
                },
            )),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("user-pause", "e-user", ForemanState::Paused)),
            foreman: Some(ForemanDetail {
                paused_at: Some(two_hours_ago),
                last_pause: Some(pause_user),
                ..ForemanDetail::default()
            }),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("auto-pause", "f-auto", ForemanState::Paused)),
            foreman: Some(ForemanDetail {
                last_pause: Some(pause_auto),
                ..ForemanDetail::default()
            }),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("dead", "g-dead", ForemanState::Dead)),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(dead_with_agents),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman(
                "stopping",
                "h-stopping",
                ForemanState::Stopping,
            )),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman(
                "stopped",
                "i-stopped",
                ForemanState::Stopped,
            )),
            foreman: Some(ForemanDetail::default()),
        },
    ];

    let found = build_found(
        bots,
        Vec::new(),
        Vec::new(),
        vec![live_orch],
        HashMap::new(),
    );
    let response = view(&found, Vec::new(), Vec::new(), 5000, now());
    let by_id: HashMap<&str, &BotView> = response
        .bots
        .iter()
        .map(|bot| (bot.id.as_str(), bot))
        .collect();

    for bot in &response.bots {
        assert!(!bot.note.contains("s starts"), "{}: {}", bot.id, bot.note);
        assert!(!bot.note.contains("r resumes"), "{}: {}", bot.id, bot.note);
    }

    assert_eq!(by_id["running"].actions, vec!["pause", "stop"]);
    assert_eq!(by_id["running"].main_action, None);

    assert_eq!(by_id["outside"].actions, vec!["pause", "stop"]);
    assert_eq!(by_id["outside"].main_action, None);

    assert_eq!(by_id["policy"].actions, vec!["resume", "stop"]);
    assert_eq!(by_id["policy"].main_action, None);

    assert_eq!(by_id["user-pause"].note, "You paused it 2h ago");
    assert_eq!(by_id["user-pause"].actions, vec!["resume", "stop"]);
    assert_eq!(by_id["user-pause"].main_action, Some("resume"));

    assert_eq!(
        by_id["auto-pause"].note,
        "5 failures in a row. Nothing new starts until you resume it."
    );
    assert_eq!(by_id["auto-pause"].actions, vec!["resume", "stop"]);
    assert_eq!(by_id["auto-pause"].main_action, Some("resume"));

    assert_eq!(by_id["dead"].note, "It is not picking up new work.");
    assert_eq!(by_id["dead"].actions, vec!["start", "stop"]);
    assert_eq!(by_id["dead"].main_action, Some("start"));

    assert_eq!(
        by_id["dead-live"].note,
        "It is not picking up new work, and nobody follows its agents."
    );
    assert_eq!(by_id["dead-live"].actions, vec!["start", "stop"]);
    assert_eq!(by_id["dead-live"].main_action, Some("start"));

    assert!(by_id["stopping"].actions.is_empty());
    assert_eq!(by_id["stopping"].main_action, None);

    assert_eq!(by_id["stopped"].note, "Start it to go on");
    assert_eq!(by_id["stopped"].actions, vec!["start"]);
    assert_eq!(by_id["stopped"].main_action, Some("start"));
}

#[test]
fn waiting_chat_bot_sorts_first_and_counts_in_need_you() {
    let running_wait = ChatStatus::Running {
        pane_id: "%20".to_string(),
        old: Vec::new(),
    };
    let running_unknown = ChatStatus::Running {
        pane_id: "%21".to_string(),
        old: Vec::new(),
    };
    let chat_agent = sample_agent(
        "%20",
        "bot-wait",
        Some(AgentStatus::Waiting),
        now_secs() - 240,
    );
    let bots = vec![
        LoadedBot {
            bot: AnyBot::Foreman(sample_foreman("fm", "alpha", ForemanState::Running)),
            foreman: Some(ForemanDetail::default()),
        },
        LoadedBot {
            bot: AnyBot::Chat(sample_chat("chat-plain", "middle", running_unknown)),
            foreman: None,
        },
        LoadedBot {
            bot: AnyBot::Chat(sample_chat("chat-wait", "zebra", running_wait)),
            foreman: None,
        },
    ];
    let found = build_found(
        bots,
        Vec::new(),
        vec![chat_agent],
        Vec::new(),
        HashMap::new(),
    );
    let response = view(&found, Vec::new(), Vec::new(), 5000, now());

    assert_eq!(response.need_you, 1);
    assert_eq!(response.bots[0].id, "chat-wait");
    assert_eq!(response.bots[0].state.text, "waiting 4m");
    assert_eq!(response.bots[0].state.tone, "waiting");
    assert!(response.bots[0].needs_you);

    let plain = response
        .bots
        .iter()
        .find(|bot| bot.id == "chat-plain")
        .unwrap();
    assert_eq!(plain.state.text, "running");
    assert_eq!(plain.state.tone, "working");
    assert!(!plain.needs_you);
}

#[test]
fn only_chat_bots_carry_chat_details_with_their_settings() {
    let mut found = build_found(
        vec![
            LoadedBot {
                bot: AnyBot::Chat(sample_chat("aaa", "helper", ChatStatus::NotRunning)),
                foreman: None,
            },
            LoadedBot {
                bot: AnyBot::Foreman(sample_foreman("id-x", "lantern", ForemanState::Running)),
                foreman: None,
            },
        ],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        HashMap::new(),
    );
    found
        .codemaxxing_repos
        .insert(PathBuf::from("/repos/harbor"));

    let bots = view(&found, Vec::new(), Vec::new(), 5000, now()).bots;

    let chat = |name: &str| &bots.iter().find(|bot| bot.name == name).unwrap().chat;
    assert_eq!(
        chat("helper").as_ref().unwrap().settings,
        "up to 2 at once · harbor (codemaxxing on) · starts work on its own. \
         Change them in the terminal."
    );
    assert!(bots.iter().all(|bot| bot.rows.is_empty()));
    assert!(chat("lantern").is_none());
}

#[test]
fn chat_bot_buttons_follow_pause_and_the_running_chat() {
    let running = || ChatStatus::Running {
        pane_id: "%4".to_string(),
        old: Vec::new(),
    };
    let mut paused = sample_chat("aaa", "paused", ChatStatus::NotRunning);
    paused.bot.paused = true;
    let bots = [
        paused,
        sample_chat("bbb", "running", running()),
        sample_chat("ccc", "idle", ChatStatus::NotRunning),
    ]
    .map(|bot| LoadedBot {
        bot: AnyBot::Chat(bot),
        foreman: None,
    });
    let found = build_found(
        bots.into(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        HashMap::new(),
    );

    let views = view(&found, Vec::new(), Vec::new(), 5000, now()).bots;

    let buttons = |name: &str| {
        let view = views.iter().find(|bot| bot.name == name).unwrap();
        (view.actions.clone(), view.main_action)
    };
    assert_eq!(buttons("paused"), (vec!["resume"], Some("resume")));
    assert_eq!(buttons("running"), (vec!["pause"], None));
    assert_eq!(buttons("idle"), (Vec::new(), None));
}

fn asked(pane_id: &str, question: &str, detail: &[&str]) -> (String, DialogInfo) {
    let dialog = Dialog {
        question: question.to_string(),
        detail: detail.iter().map(|line| line.to_string()).collect(),
        command: None,
        yes_key: "1".to_string(),
        options: vec![Choice {
            key: "1".to_string(),
            label: "Yes".to_string(),
        }],
    };
    (pane_id.to_string(), DialogInfo::from(dialog))
}

fn work(kind: bot_start::Kind, window: &str, pane_id: &str, status: AgentStatus) -> BotWork {
    BotWork {
        id: window.to_string(),
        kind,
        window: window.to_string(),
        pane_id: pane_id.to_string(),
        dir: PathBuf::from("/repos/harbor"),
        state: Some(status),
        since: Some(now_secs() - 60),
        runs: true,
        through_orchestrator: false,
        from_person: false,
        issue: None,
    }
}

fn chat_found(
    chat_status: Option<AgentStatus>,
    agents: Vec<AgentPane>,
    work: Vec<BotWork>,
    questions: HashMap<String, DialogInfo>,
) -> Found {
    let running = ChatStatus::Running {
        pane_id: "%20".to_string(),
        old: Vec::new(),
    };
    let mut chat = sample_chat("helper", "release helper", running);
    chat.work = Some(work);
    let chat_agent = sample_agent("%20", "bot-helper", chat_status, now_secs() - 240);
    let bot = LoadedBot {
        bot: AnyBot::Chat(chat),
        foreman: None,
    };
    build_found(vec![bot], Vec::new(), vec![chat_agent], agents, questions)
}

fn work_and_agents() -> (Vec<BotWork>, Vec<AgentPane>) {
    let mut leader = sample_agent(
        "%1",
        "release-1.9",
        Some(AgentStatus::Working),
        now_secs() - 180,
    );
    leader.parent = None;
    let mut led = sample_agent(
        "%2",
        "bump-version",
        Some(AgentStatus::Working),
        now_secs() - 60,
    );
    led.parent = Some(OrchestratorRef {
        name: "release-1.9".to_string(),
        id: "o1".to_string(),
    });
    let asker = sample_agent(
        "%3",
        "changelog",
        Some(AgentStatus::Waiting),
        now_secs() - 120,
    );
    let mut ended = work(
        bot_start::Kind::Worker,
        "old-fix",
        "%4",
        AgentStatus::Waiting,
    );
    ended.runs = false;
    let mut led_work = work(
        bot_start::Kind::Worker,
        "bump-version",
        "%2",
        AgentStatus::Working,
    );
    led_work.through_orchestrator = true;
    let work = vec![
        led_work,
        work(
            bot_start::Kind::Orchestrator,
            "release-1.9",
            "%1",
            AgentStatus::Working,
        ),
        work(
            bot_start::Kind::Worker,
            "changelog",
            "%3",
            AgentStatus::Waiting,
        ),
        ended,
    ];
    (work, vec![leader, led, asker])
}

#[test]
fn a_chat_bot_lists_its_work_under_its_leaders_and_never_counts_an_ended_agent_as_waiting() {
    let (work, agents) = work_and_agents();
    let found = chat_found(Some(AgentStatus::Working), agents, work, HashMap::new());

    let response = view(&found, Vec::new(), Vec::new(), 5000, now());

    let bot = &response.bots[0];
    let rows: Vec<_> = bot
        .rows
        .iter()
        .map(|row| {
            let pane = row.pane_id.as_deref();
            (
                row.role,
                row.name.as_str(),
                pane,
                row.is_led,
                row.state.text.as_str(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (
                "orchestrator",
                "release-1.9",
                Some("%1"),
                false,
                "working 3m"
            ),
            ("worker", "bump-version", Some("%2"), true, "working 1m"),
            ("worker", "changelog", Some("%3"), false, "waiting 2m"),
            ("worker", "old-fix", None, false, "ended"),
        ]
    );
    let counts = &bot.agents.as_ref().unwrap().counts;
    assert_eq!(
        *counts,
        vec![
            (1, "waiting".to_string()),
            (2, "working".to_string()),
            (1, "ended".to_string()),
        ]
    );
    let asks = bot.asks.as_ref().unwrap();
    assert_eq!(
        (asks.who.as_str(), asks.pane_id.as_str()),
        ("worker changelog", "%3")
    );
    assert_eq!(asks.total, 1);
    let settings = &bot.chat.as_ref().unwrap().settings;
    assert!(settings.starts_with("3 of 2 running · "), "{settings}");
}

#[test]
fn a_chat_bot_asks_its_oldest_question_first_and_only_its_own_can_be_answered() {
    let (work, agents) = work_and_agents();
    let questions = HashMap::from([asked("%20", "Remove it?", &["workmux remove retry-login"])]);
    let found = chat_found(Some(AgentStatus::Waiting), agents, work, questions);

    let bots = view(&found, Vec::new(), Vec::new(), 5000, now()).bots;

    let asks = bots[0].asks.as_ref().unwrap();
    assert!(asks.is_own);
    assert_eq!(asks.pane_id, "%20");
    assert_eq!(asks.total, 2);
    assert_eq!(asks.age.as_deref(), Some("4m"));
    assert_eq!(asks.question.as_deref(), Some("Remove it?"));
    assert!(asks.deletes);
    let dialog = asks.dialog.as_ref().unwrap();
    assert!(dialog.deletes);
    assert!(!dialog.id.is_empty());

    let (work, agents) = work_and_agents();
    let questions = HashMap::from([asked("%3", "Run it?", &["git branch -D old"])]);
    let found = chat_found(Some(AgentStatus::Done), agents, work, questions);
    let bots = view(&found, Vec::new(), Vec::new(), 5000, now()).bots;

    let asks = bots[0].asks.as_ref().unwrap();
    assert!(!asks.is_own);
    assert!(asks.dialog.is_none());
    assert_eq!(asks.detail, vec!["git branch -D old"]);
    assert!(asks.deletes);
}

#[test]
fn a_paused_chat_bot_reads_paused_on_the_phone_as_in_the_terminal() {
    let words = |paused: bool| {
        let mut chat = sample_chat("helper", "release helper", ChatStatus::NotRunning);
        chat.bot.paused = paused;
        let bot = LoadedBot {
            bot: AnyBot::Chat(chat),
            foreman: None,
        };
        let found = build_found(
            vec![bot],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            HashMap::new(),
        );
        let response = view(&found, Vec::new(), Vec::new(), 5000, now());
        let terminal = found.nodes[0].state.text.clone();
        (terminal, response.bots[0].state.text.clone())
    };

    assert_eq!(words(true), ("paused".to_string(), "paused".to_string()));
    let not_running = "not running".to_string();
    assert_eq!(words(false), (not_running.clone(), not_running));
}
