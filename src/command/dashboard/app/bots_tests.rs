use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::{Mutex, mpsc};

use anyhow::anyhow;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};

use crate::bot_store::{Bot, Damaged};
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::{AnyBot, ChatBot, ForemanBot, Work, WorkStatus};
use crate::command::dashboard::app::{App, AppEvent, BotsCommand, DashboardTab};
use crate::command::dashboard::bots::{DecisionRun, ForemanDetail, Loaded, LoadedBot, NodeId};
use crate::command::dashboard::foreman_panel::{ForemanJob, ForemanTarget};
use crate::command::dashboard::keymap::{Context, action_for_key, help_rows};
use crate::command::dashboard::ui::ui;
use crate::command::foreman_state::ForemanState;
use crate::command::foreman_store::{Action, Decision, InFlight, State};
use crate::config::InputExitKey;
use crate::multiplexer::{AgentPane, AgentStatus, OrchestratorRef};
use crate::workflow::create::tests::TestMux;

use super::stop_agents_sentence;

static RECORDED_JOBS: Mutex<Vec<(String, ForemanJob)>> = Mutex::new(Vec::new());
static JOB_LOCK: Mutex<()> = Mutex::new(());

fn record_ok(job: &ForemanJob, target: &ForemanTarget) -> anyhow::Result<String> {
    RECORDED_JOBS
        .lock()
        .unwrap()
        .push((target.name.clone(), job.clone()));
    Ok("ok".to_string())
}

fn record_err(job: &ForemanJob, target: &ForemanTarget) -> anyhow::Result<String> {
    RECORDED_JOBS
        .lock()
        .unwrap()
        .push((target.name.clone(), job.clone()));
    Err(anyhow!("another workmux command holds its lock"))
}

fn fake_load_empty(
    _mux: std::sync::Arc<dyn crate::multiplexer::Multiplexer>,
    _logs: &Mutex<crate::command::dashboard::bots::DecisionLogs>,
) -> Result<Loaded, String> {
    Ok(Loaded {
        bots: Vec::new(),
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    })
}

pub fn test_app() -> (App, mpsc::Receiver<AppEvent>) {
    test_app_on(std::sync::Arc::new(TestMux::default()))
}

pub fn test_app_on(mux: std::sync::Arc<TestMux>) -> (App, mpsc::Receiver<AppEvent>) {
    let (tx, rx) = mpsc::channel();
    let mut app = App::new(mux, false, tx).unwrap();
    for _ in 0..16 {
        if rx.try_recv().is_err() {
            break;
        }
    }
    app.all_agents.clear();
    app.agents.clear();
    app.active_tab = DashboardTab::Bots;
    app.bots = super::BotsState::default();
    app.bots.state_dir = None;
    app.bots.load_bots = fake_load_empty;
    app.bots.control_chat = |_, _, _, _| panic!("a test must bring its own answer");
    app.foreman_perform = record_ok;
    (app, rx)
}

pub fn show_dialog(app: &mut App, pane_id: &str, dialog: crate::dialog::Dialog) {
    app.bots.dialogs.insert(pane_id.to_string(), dialog);
    app.bots.rebuild();
}

fn drain_job_events(app: &mut App, rx: &mpsc::Receiver<AppEvent>) {
    for _ in 0..400 {
        if let Ok(event) = rx.try_recv() {
            match event {
                AppEvent::Bots(_) => {
                    let _ = app.bots.finish_load();
                }
                other => app.apply_event(other),
            }
            continue;
        }
        if !app.bots.busy.is_empty() || app.bots.is_loading() {
            std::thread::sleep(std::time::Duration::from_millis(5));
            continue;
        }
        return;
    }
    panic!("timed out waiting for background bot events");
}

pub fn render_text(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|f| ui(f, app)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn sample_agent(
    pane_id: &str,
    name: &str,
    status: AgentStatus,
    parent: Option<(&str, &str)>,
) -> AgentPane {
    AgentPane {
        session: "main".to_string(),
        window_name: name.to_string(),
        pane_id: pane_id.to_string(),
        window_id: format!("@{pane_id}"),
        window_index: Some(1),
        path: PathBuf::from("/repo"),
        pane_title: None,
        status: Some(status),
        status_ts: Some(100),
        activity_ts: Some(100),
        updated_ts: Some(100),
        window_cmd: None,
        agent_command: None,
        agent_kind: Some("claude".to_string()),
        name: Some(name.to_string()),
        label: None,
        parent: parent.map(|(id, n)| OrchestratorRef {
            id: id.to_string(),
            name: n.to_string(),
        }),
        codemaxxing: false,
        waiting_reason: None,
        prompt: None,
        remote: None,
    }
}

pub fn sample_foreman_loaded(
    id: &str,
    name: &str,
    state: ForemanState,
    work: Vec<Work>,
    parked: Vec<String>,
) -> LoadedBot {
    let mut parked_reason = std::collections::HashMap::new();
    for item in &parked {
        parked_reason.insert(item.clone(), "failed 3 times".to_string());
    }
    let flights = work
        .iter()
        .map(|w| InFlight {
            item: w.item.clone(),
            window: w.window.clone(),
            pane_id: w.pane_id.clone(),
            started_at: "2026-01-01T00:00:00Z".to_string(),
            orchestrator_id: Some("orch-88".to_string()),
            ..InFlight::default()
        })
        .collect();
    LoadedBot {
        bot: AnyBot::Foreman(ForemanBot {
            id: id.to_string(),
            name: name.to_string(),
            job: "Ship 2.0".to_string(),
            repos: [PathBuf::from(format!("/repos/{name}"))],
            dir: PathBuf::from(format!("/state/{name}")),
            state,
            cycle: 2,
            work,
            parked,
            last_decision: Some(Decision {
                time: "2026-01-01T00:00:00Z".to_string(),
                cycle: 2,
                state: State::Running,
                action: Action::Tick,
                item: None,
                reason: "waiting for a free slot".to_string(),
            }),
        }),
        foreman: Some(ForemanDetail {
            max_orchestrators: Some(2),
            flights,
            decisions: vec![DecisionRun {
                latest: Decision {
                    time: "2026-01-01T00:00:00Z".to_string(),
                    cycle: 2,
                    state: State::Running,
                    action: Action::Tick,
                    item: None,
                    reason: "Waiting for a free slot, next is #93".to_string(),
                },
                count: 1,
            }],
            parked_reason,
            ..ForemanDetail::default()
        }),
    }
}

pub fn sample_chat_loaded(id: &str, name: &str) -> LoadedBot {
    LoadedBot {
        bot: AnyBot::Chat(ChatBot {
            bot: Bot {
                id: id.to_string(),
                name: name.to_string(),
                job: "Keep releases moving".to_string(),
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
            chat: ChatStatus::NotRunning,
            work: None,
            updates: None,
        }),
        foreman: None,
    }
}

#[test]
fn both_decision_panels_show_the_count_of_a_repeated_run_only() {
    let run = |reason: &str, count| DecisionRun {
        latest: Decision {
            time: "2026-01-01T00:00:00Z".to_string(),
            cycle: 1,
            state: State::Running,
            action: Action::Tick,
            item: None,
            reason: reason.to_string(),
        },
        count,
    };
    let mut loaded = sample_foreman_loaded(
        "f-idle",
        "tidepool",
        ForemanState::Running,
        Vec::new(),
        Vec::new(),
    );
    loaded.foreman.as_mut().unwrap().decisions = vec![
        run("backlog empty", 770),
        run("picked the next story", 1),
        run(&"waiting for usage to reset ".repeat(8), 12),
    ];
    let (mut app, _rx) = test_app();
    app.apply_bots_loaded(Ok(Loaded {
        bots: vec![loaded],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));

    app.bots_command(BotsCommand::Open);
    let opened = render_text(&mut app, 120, 30);
    app.bots_command(BotsCommand::Back);
    let listed = render_text(&mut app, 120, 30);

    assert!(opened.contains("Last decisions"), "{opened}");
    assert!(listed.contains("last decisions"), "{listed}");
    for screen in [opened, listed] {
        assert!(screen.contains("backlog empty ×770"), "{screen}");
        assert!(screen.contains("… ×12"), "{screen}");
        assert!(!screen.contains("×1 "), "{screen}");
    }
}

#[test]
fn loading_and_empty_states_render_distinctly() {
    let (mut app, _rx) = test_app();
    let loading = render_text(&mut app, 120, 30);
    assert!(loading.contains("Loading bots..."));
    assert!(!loading.contains("No bots yet"));

    app.bots.apply_loaded(Ok(Loaded {
        bots: Vec::new(),
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    let empty = render_text(&mut app, 120, 30);
    assert!(empty.contains("No bots yet"));
    assert!(empty.contains("c  new bot"));
    assert!(empty.contains("There is no chat with it."));
    assert!(empty.contains("c New bot"));
}

#[test]
fn wide_and_narrow_screens_keep_name_and_state_readable() {
    let (mut app, _rx) = test_app();
    let orch = sample_agent("%1", "lantern-88", AgentStatus::Working, None);
    let worker = sample_agent(
        "%2",
        "fix-login",
        AgentStatus::Waiting,
        Some(("orch-88", "lantern-88")),
    );
    app.bots.agents = vec![orch, worker];
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![
            sample_foreman_loaded(
                "f-long",
                "a-very-long-repository-name-for-narrow-terminal",
                ForemanState::Running,
                vec![Work {
                    item: "acme/lantern#88".to_string(),
                    window: "lantern-88".to_string(),
                    pane_id: "%1".to_string(),
                    status: WorkStatus::Alive,
                }],
                vec!["acme/lantern#77".to_string()],
            ),
            sample_foreman_loaded(
                "f-dead",
                "tidepool",
                ForemanState::Dead,
                Vec::new(),
                Vec::new(),
            ),
            sample_chat_loaded("release-helper", "release helper"),
        ],
        damaged: vec![Damaged {
            dir: PathBuf::from("/state/juniper"),
            error: "expected value at line 1".to_string(),
        }],
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));

    let wide = render_text(&mut app, 120, 30);
    assert!(wide.contains("Agents │ Graph │ Bots 2"));
    assert!(wide.contains("2 need you"));
    assert!(wide.contains("fix-login"));
    assert!(wide.contains("loop died"));
    assert!(wide.contains("juniper"));
    assert!(wide.contains("can't read it"));

    for width in [79, 60] {
        let narrow = render_text(&mut app, width, 24);
        assert!(narrow.contains("running"), "missing running at {width}");
        assert!(narrow.contains("loop died"), "missing loop died at {width}");
        assert!(
            narrow.contains("asks you"),
            "missing asks you note at {width}"
        );
        assert!(
            narrow.contains("s starts it"),
            "missing start hint at {width}"
        );
    }
}

#[test]
fn foreman_actions_stop_confirm_unpark_and_go_to_agent() {
    let _guard = JOB_LOCK.lock().unwrap();
    RECORDED_JOBS.lock().unwrap().clear();

    let (mut app, rx) = test_app();
    let orch = sample_agent("%1", "lantern-88", AgentStatus::Working, None);
    let worker = sample_agent(
        "%2",
        "fix-login",
        AgentStatus::Waiting,
        Some(("orch-88", "lantern-88")),
    );
    app.all_agents = vec![orch.clone(), worker.clone()];
    app.agents = vec![orch.clone(), worker.clone()];
    app.bots.agents = vec![orch, worker];
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![
            sample_foreman_loaded(
                "f-run",
                "mosswork",
                ForemanState::Running,
                vec![Work {
                    item: "acme/mosswork#88".to_string(),
                    window: "lantern-88".to_string(),
                    pane_id: "%1".to_string(),
                    status: WorkStatus::Alive,
                }],
                vec!["acme/mosswork#77".to_string()],
            ),
            sample_foreman_loaded(
                "f-dead",
                "tidepool",
                ForemanState::Dead,
                Vec::new(),
                Vec::new(),
            ),
            sample_chat_loaded("helper", "helper"),
        ],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));

    app.bots.selected = Some(NodeId::Bot("f-dead".to_string()));
    app.bots_command(BotsCommand::Start);
    drain_job_events(&mut app, &rx);
    assert_eq!(
        RECORDED_JOBS.lock().unwrap().last().cloned(),
        Some((
            "tidepool".to_string(),
            ForemanJob::Start { objective: None }
        ))
    );

    app.bots.selected = Some(NodeId::Bot("f-run".to_string()));
    app.bots_command(BotsCommand::Pause);
    drain_job_events(&mut app, &rx);
    assert_eq!(
        RECORDED_JOBS.lock().unwrap().last().cloned(),
        Some(("mosswork".to_string(), ForemanJob::Pause))
    );

    let before = RECORDED_JOBS.lock().unwrap().len();
    app.bots_command(BotsCommand::Stop);
    assert_eq!(app.bots.confirm_stop.as_deref(), Some("f-run"));
    let stop_screen = render_text(&mut app, 120, 30);
    assert!(stop_screen.contains("Stop mosswork"));
    assert!(stop_screen.contains("Its orchestrator and 1 worker keep running."));
    app.bots_command(BotsCommand::CancelStop);
    assert_eq!(app.bots.confirm_stop, None);
    assert_eq!(RECORDED_JOBS.lock().unwrap().len(), before);

    app.bots_command(BotsCommand::Stop);
    app.bots_command(BotsCommand::ConfirmStop);
    drain_job_events(&mut app, &rx);
    assert_eq!(
        RECORDED_JOBS.lock().unwrap().last().cloned(),
        Some(("mosswork".to_string(), ForemanJob::Stop))
    );

    let before = RECORDED_JOBS.lock().unwrap().len();
    app.bots_command(BotsCommand::Resume);
    assert_eq!(RECORDED_JOBS.lock().unwrap().len(), before);
    let status = app.status_message.as_ref().unwrap().0.clone();
    assert!(status.contains("mosswork is running"));

    app.bots.selected = Some(NodeId::Bot("helper".to_string()));
    app.bots_command(BotsCommand::Start);
    assert_eq!(RECORDED_JOBS.lock().unwrap().len(), before);
    assert!(app.status_message.as_ref().unwrap().0.contains("chat bot"));

    app.bots.selected = Some(NodeId::Bot("f-run".to_string()));
    app.bots_command(BotsCommand::Unfold);
    app.bots.selected = Some(NodeId::ParkedItem(
        "f-run".to_string(),
        "acme/mosswork#77".to_string(),
    ));
    app.bots_command(BotsCommand::Unpark);
    drain_job_events(&mut app, &rx);
    assert_eq!(
        RECORDED_JOBS.lock().unwrap().last().cloned(),
        Some((
            "mosswork".to_string(),
            ForemanJob::Unpark("acme/mosswork#77".to_string())
        ))
    );

    app.bots.selected = Some(NodeId::Agent("f-run".to_string(), "%2".to_string()));
    app.bots_command(BotsCommand::Open);
    assert_eq!(app.active_tab, DashboardTab::Agents);
    assert_eq!(
        app.agents[app.table_state.selected().unwrap()].pane_id,
        "%2"
    );
}

#[test]
fn failed_action_keeps_real_state_and_popup_closed_until_next_action() {
    let _guard = JOB_LOCK.lock().unwrap();
    RECORDED_JOBS.lock().unwrap().clear();

    let (mut app, rx) = test_app();
    app.foreman_perform = record_err;
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-run",
            "mosswork",
            ForemanState::Running,
            Vec::new(),
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));

    app.bots_command(BotsCommand::Pause);
    drain_job_events(&mut app, &rx);
    assert_eq!(app.bots.nodes[0].state.text, "running");
    let screen = render_text(&mut app, 120, 30);
    assert!(screen.contains("could not pause it, p tries again"));
    assert!(screen.contains("Could not pause it: another workmux command holds its lock"));
    assert!(screen.contains("It is still running."));

    app.foreman_perform = record_ok;
    app.bots_command(BotsCommand::Pause);
    drain_job_events(&mut app, &rx);
    assert!(!app.bots.failed.contains_key("f-run"));
}

#[test]
fn failed_load_keeps_last_list_and_shows_error() {
    let (mut app, _rx) = test_app();
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-run",
            "mosswork",
            ForemanState::Running,
            Vec::new(),
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    app.bots.apply_loaded(Err("tmux is down".to_string()));
    assert_eq!(app.bots.nodes.len(), 1);
    let screen = render_text(&mut app, 120, 30);
    assert!(screen.contains("mosswork"));
    assert!(screen.contains("tmux is down"));
}

#[test]
fn selection_survives_reorder_and_removed_child_falls_back_to_parent() {
    let (mut app, _rx) = test_app();
    let orch = sample_agent("%1", "lantern-88", AgentStatus::Working, None);
    let worker = sample_agent(
        "%2",
        "fix-login",
        AgentStatus::Working,
        Some(("orch-88", "lantern-88")),
    );
    app.bots.agents = vec![orch, worker];
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-1",
            "lantern",
            ForemanState::Running,
            vec![Work {
                item: "acme/lantern#88".to_string(),
                window: "lantern-88".to_string(),
                pane_id: "%1".to_string(),
                status: WorkStatus::Alive,
            }],
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    app.bots_command(BotsCommand::Unfold);
    let worker_id = NodeId::Agent("f-1".to_string(), "%2".to_string());
    app.bots.selected = Some(worker_id);

    app.bots.agents.retain(|a| a.pane_id != "%2");
    app.bots.rebuild();
    assert_eq!(
        app.bots.selected,
        Some(NodeId::Item(
            "f-1".to_string(),
            "acme/lantern#88".to_string()
        ))
    );
}

#[test]
fn concurrent_load_requests_run_exactly_one_follow_up() {
    let (app, _rx) = test_app();
    let mut state = app.bots;
    assert!(state.begin_load());
    assert!(!state.begin_load());
    assert!(!state.begin_load());
    assert!(state.finish_load());
    assert!(!state.finish_load());
}

#[test]
fn opened_dead_foreman_shows_alert_and_about_panel() {
    let (mut app, _rx) = test_app();
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![
            sample_foreman_loaded(
                "f-dead",
                "tidepool",
                ForemanState::Dead,
                Vec::new(),
                Vec::new(),
            ),
            sample_chat_loaded("helper", "release helper"),
        ],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    app.bots_command(BotsCommand::Open);
    assert_eq!(app.bots.opened.as_deref(), Some("f-dead"));
    let screen = render_text(&mut app, 120, 30);
    assert!(screen.contains("Esc all bots"));
    assert!(screen.contains("Its loop ended without being told to"));
    assert!(screen.contains("About"));
    assert!(screen.contains("Last decisions"));
    assert!(screen.contains("1 more bot"));

    app.bots_command(BotsCommand::Back);
    assert_eq!(app.bots.opened, None);
}

#[test]
fn unbound_future_keys_stay_free_and_help_covers_bound_keys() {
    let exit = InputExitKey::default();
    for free in ['d', 'A', 'Y', 'N', 'w', '/'] {
        assert_eq!(
            action_for_key(
                Context::BotsNormal,
                KeyEvent::new(KeyCode::Char(free), KeyModifiers::NONE),
                exit
            ),
            None,
            "key {free:?} must stay unbound on Bots"
        );
    }

    let help = help_rows(Context::BotsNormal, exit);
    for needed in [
        "h/l", "Enter", "i", "Esc", "s", "p", "r", "X", "u", "c", "e", "D", "o", "Tab", "q",
    ] {
        assert!(
            help.iter().any(|(keys, _)| keys.contains(needed)),
            "help missing {needed}"
        );
    }
    assert_eq!(stop_agents_sentence(0, 0), None);
    assert_eq!(
        stop_agents_sentence(1, 3).as_deref(),
        Some("Its orchestrator and 3 workers keep running.")
    );
}

#[test]
fn opened_foreman_shows_failed_action_reason_and_enter_opens_dialog_agent() {
    let _guard = JOB_LOCK.lock().unwrap();
    RECORDED_JOBS.lock().unwrap().clear();

    let (mut app, rx) = test_app();
    app.foreman_perform = record_err;
    let orch = sample_agent("%1", "lantern-88", AgentStatus::Working, None);
    let worker = sample_agent(
        "%2",
        "fix-login",
        AgentStatus::Waiting,
        Some(("orch-88", "lantern-88")),
    );
    app.all_agents = vec![orch.clone(), worker.clone()];
    app.agents = vec![orch.clone(), worker.clone()];
    app.bots.agents = vec![orch, worker];
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-run",
            "mosswork",
            ForemanState::Running,
            vec![Work {
                item: "acme/mosswork#88".to_string(),
                window: "lantern-88".to_string(),
                pane_id: "%1".to_string(),
                status: WorkStatus::Alive,
            }],
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));

    app.bots_command(BotsCommand::Open);
    assert_eq!(app.bots.opened.as_deref(), Some("f-run"));

    app.bots_command(BotsCommand::Pause);
    drain_job_events(&mut app, &rx);
    let opened = render_text(&mut app, 120, 30);
    assert!(opened.contains("Could not pause it: another workmux command holds its lock"));
    assert!(opened.contains("It is still running."));

    show_dialog(
        &mut app,
        "%2",
        crate::dialog::Dialog {
            question: "Drop old cookie?".to_string(),
            detail: Vec::new(),
            command: None,
            yes_key: "y".to_string(),
            options: Vec::new(),
        },
    );
    app.bots_command(BotsCommand::Open);
    assert_eq!(app.active_tab, DashboardTab::Agents);
    assert_eq!(
        app.agents[app.table_state.selected().unwrap()].pane_id,
        "%2"
    );
}

#[test]
fn item_default_open_matches_children_and_folds_on_h() {
    let (mut app, _rx) = test_app();
    let orch = sample_agent("%1", "lantern-88", AgentStatus::Working, None);
    let worker = sample_agent(
        "%2",
        "fix-login",
        AgentStatus::Working,
        Some(("orch-88", "lantern-88")),
    );
    app.bots.agents = vec![orch, worker];
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-1",
            "lantern",
            ForemanState::Running,
            vec![Work {
                item: "acme/lantern#88".to_string(),
                window: "lantern-88".to_string(),
                pane_id: "%1".to_string(),
                status: WorkStatus::Alive,
            }],
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    let item_id = NodeId::Item("f-1".to_string(), "acme/lantern#88".to_string());
    assert!(app.bots.is_open(&item_id));

    app.bots_command(BotsCommand::Unfold);
    app.bots.selected = Some(item_id.clone());
    app.bots_command(BotsCommand::Fold);
    assert!(!app.bots.is_open(&item_id));
    assert_eq!(app.bots.selected, Some(item_id));
}

#[test]
fn scrolled_tree_keeps_selected_row_visible_and_counts_hidden_rows() {
    let (mut app, _rx) = test_app();
    let bots: Vec<LoadedBot> = (0..18)
        .map(|i| {
            sample_foreman_loaded(
                &format!("f-{i:02}"),
                &format!("bot-{i:02}"),
                ForemanState::Stopped,
                Vec::new(),
                Vec::new(),
            )
        })
        .collect();
    app.bots.apply_loaded(Ok(Loaded {
        bots,
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    app.bots.scroll = 4;
    app.bots.selected = Some(NodeId::Bot("f-08".to_string()));
    let screen = render_text(&mut app, 120, 20);
    assert!(screen.contains("bot-08"));
    assert!(screen.contains("5 more above"));
    assert!(screen.contains("3 more below"));

    app.bots.selected = Some(NodeId::Bot("f-04".to_string()));
    let scrolled_up = render_text(&mut app, 120, 20);
    assert!(scrolled_up.contains("bot-04"));
    assert!(scrolled_up.contains("4 more above"));

    app.bots.selected = Some(NodeId::Bot("f-14".to_string()));
    let scrolled_down = render_text(&mut app, 120, 20);
    assert!(scrolled_down.contains("bot-14"));
    assert!(scrolled_down.contains("3 more below"));
}

#[test]
fn damaged_only_load_omits_zero_bots_count() {
    let (mut app, _rx) = test_app();
    app.bots.apply_loaded(Ok(Loaded {
        bots: Vec::new(),
        damaged: vec![Damaged {
            dir: PathBuf::from("/state/juniper"),
            error: "bad json".to_string(),
        }],
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    let screen = render_text(&mut app, 120, 24);
    assert!(screen.contains("1 unreadable"));
    assert!(!screen.contains("0 bots"));
}

#[test]
fn github_status_event_updates_bot_pr_metadata() {
    let (mut app, _rx) = test_app();
    let mut orch = sample_agent("%1", "lantern-88", AgentStatus::Working, None);
    orch.path = PathBuf::from("/repo/wt");
    app.repo_roots
        .insert(PathBuf::from("/repo/wt"), PathBuf::from("/repo"));
    app.bots.agents = vec![orch];
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-1",
            "lantern",
            ForemanState::Running,
            vec![Work {
                item: "acme/lantern#88".to_string(),
                window: "lantern-88".to_string(),
                pane_id: "%1".to_string(),
                status: WorkStatus::Alive,
            }],
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    app.bots.prs.insert(
        "%1".to_string(),
        crate::command::dashboard::bots::PrInfo {
            number: 402,
            title: "Old title".to_string(),
            ..Default::default()
        },
    );
    app.apply_event(AppEvent::GithubStatus(
        PathBuf::from("/repo"),
        crate::github::BranchQueryOutcome {
            requested: std::collections::HashSet::new(),
            answered: std::collections::HashMap::new(),
            merged: None,
            facts: None,
        },
    ));
    assert!(!app.bots.prs.contains_key("%1"));
}

#[test]
fn long_failure_reason_wraps_so_its_cause_stays_visible() {
    let (mut app, _rx) = test_app();
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-run",
            "mosswork",
            ForemanState::Running,
            Vec::new(),
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    let reason = format!(
        "Failed to write /state/{}/record.json: permission-denied",
        "very-long-folder-name/".repeat(5)
    );
    app.bots.failed.insert("f-run".to_string(), reason);
    app.bots.rebuild();

    let listed = [
        render_text(&mut app, 120, 30),
        render_text(&mut app, 60, 30),
    ];
    app.bots_command(BotsCommand::Open);
    let opened = [
        render_text(&mut app, 120, 30),
        render_text(&mut app, 60, 30),
    ];

    assert!(
        listed
            .iter()
            .chain(&opened)
            .all(|screen| screen.contains("permission-denied")
                && screen.contains("It is still running."))
    );
}

#[test]
fn waiting_chat_is_counted_and_opens_with_enter() {
    let (mut app, _rx) = test_app();
    let mut chat = sample_chat_loaded("c1", "release helper");
    if let AnyBot::Chat(bot) = &mut chat.bot {
        bot.chat = ChatStatus::Running {
            pane_id: "%9".to_string(),
            old: Vec::new(),
        };
    }
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![chat],
        damaged: Vec::new(),
        chat_agents: vec![sample_agent("%9", "chat", AgentStatus::Waiting, None)],
        facts: Default::default(),
    }));

    let screen = render_text(&mut app, 120, 30);

    assert!(screen.contains("Bots 1"));
    assert!(screen.contains("needs you: its chat asks you something"));
    assert!(screen.contains("Enter opens it"));
    assert!(!screen.contains("workmux bot chat"));
}

fn normalized_text(screen: &str) -> String {
    screen
        .lines()
        .map(|line| {
            line.trim_matches(|c: char| {
                matches!(c, '│' | '╭' | '╮' | '╰' | '╯' | '─' | '┌' | '┐' | '└' | '┘')
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn narrow_opened_foreman_cards_wrap_full_text_and_keep_panels_usable() {
    let widths = [60, 70, 120];

    let (mut dead_app, _rx) = test_app();
    dead_app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-dead",
            "tidepool",
            ForemanState::Dead,
            Vec::new(),
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    dead_app.bots_command(BotsCommand::Open);
    for width in widths {
        let screen = render_text(&mut dead_app, width, 30);
        let text = normalized_text(&screen);
        assert!(
            text.contains(
                "Its loop ended without being told to, so it is not picking up new work."
            ),
            "dead card cut at {width} cols:\n{screen}"
        );
        assert!(
            text.contains(
                "Agents it already started go on, but nobody follows them. s start it again"
            ),
            "dead card hint cut at {width} cols:\n{screen}"
        );
        assert!(
            screen.contains("Last decisions"),
            "panel below dead card missing at {width} cols:\n{screen}"
        );
    }

    let (mut paused_app, _rx) = test_app();
    let mut paused = sample_foreman_loaded(
        "f-paused",
        "tidepool",
        ForemanState::Paused,
        Vec::new(),
        Vec::new(),
    );
    if let Some(foreman) = &mut paused.foreman {
        foreman.last_pause = Some(Decision {
            time: "2026-04-16T00:00:00Z".to_string(),
            cycle: 1,
            state: crate::command::foreman_store::State::Paused,
            action: Action::Paused,
            item: None,
            reason: "three consecutive rate-limit failures from upstream".to_string(),
        });
    }
    paused_app.bots.apply_loaded(Ok(Loaded {
        bots: vec![paused],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    paused_app.bots_command(BotsCommand::Open);
    for width in widths {
        let screen = render_text(&mut paused_app, width, 30);
        let text = normalized_text(&screen);
        assert!(
            text.contains("It paused itself: three consecutive rate-limit failures from upstream."),
            "paused card cut at {width} cols:\n{screen}"
        );
        assert!(
            text.contains(
                "Nothing new starts until you resume it. Its running work goes on. r resume it"
            ),
            "paused card hint cut at {width} cols:\n{screen}"
        );
        assert!(
            screen.contains("Last decisions"),
            "panel below paused card missing at {width} cols:\n{screen}"
        );
    }

    let (mut dialog_app, _rx) = test_app();
    let worker = sample_agent(
        "%2",
        "fix-login",
        AgentStatus::Waiting,
        Some(("orch-88", "tidepool-88")),
    );
    dialog_app.bots.agents = vec![worker];
    dialog_app.bots.apply_loaded(Ok(Loaded {
        bots: vec![sample_foreman_loaded(
            "f-run",
            "tidepool",
            ForemanState::Running,
            vec![Work {
                item: "acme/tidepool#88".to_string(),
                window: "tidepool-88".to_string(),
                pane_id: "%1".to_string(),
                status: WorkStatus::Alive,
            }],
            Vec::new(),
        )],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    dialog_app.bots_command(BotsCommand::Open);
    show_dialog(
        &mut dialog_app,
        "%2",
        crate::dialog::Dialog {
            question: "Should the migration backfill historical rows before switching traffic?"
                .to_string(),
            detail: vec![
                "Option A: backfill online in batches and then flip the feature flag.".to_string(),
                "Option B: flip the flag now and backfill old rows lazily.".to_string(),
            ],
            command: None,
            yes_key: "1".to_string(),
            options: Vec::new(),
        },
    );
    for width in widths {
        let screen = render_text(&mut dialog_app, width, 30);
        let text = normalized_text(&screen);
        assert!(
            text.contains(
                "Should the migration backfill historical rows before switching traffic?"
            ),
            "dialog question cut at {width} cols:\n{screen}"
        );
        assert!(
            text.contains("Option B: flip the flag now and backfill old rows lazily."),
            "dialog detail cut at {width} cols:\n{screen}"
        );
        assert!(
            text.contains("Enter go to it and answer there"),
            "dialog hint cut at {width} cols:\n{screen}"
        );
        assert!(
            screen.contains("Last decisions"),
            "panel above dialog card missing at {width} cols:\n{screen}"
        );
    }
}

#[test]
fn go_to_bots_prefers_project_foreman_then_first_needing_you() {
    let (mut app, _rx) = test_app();
    app.active_tab = DashboardTab::Agents;
    let project = PathBuf::from("/tmp/acme-app");
    let other_repo = PathBuf::from("/tmp/other-app");
    app.default_foreman_repo = Some(project.clone());

    let mut waiting = sample_foreman_loaded(
        "f-wait",
        "alpha",
        ForemanState::Paused,
        Vec::new(),
        Vec::new(),
    );
    if let AnyBot::Foreman(f) = &mut waiting.bot {
        f.repos = [other_repo.clone()];
    }
    let mut own = sample_foreman_loaded(
        "f-own",
        "zeta",
        ForemanState::Running,
        Vec::new(),
        Vec::new(),
    );
    if let AnyBot::Foreman(f) = &mut own.bot {
        f.repos = [project.clone()];
    }
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![waiting, own],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    app.go_to_bots();
    assert_eq!(app.active_tab, DashboardTab::Bots);
    assert_eq!(app.bots.selected, Some(NodeId::Bot("f-own".to_string())));

    app.default_foreman_repo = Some(PathBuf::from("/tmp/missing"));
    app.active_tab = DashboardTab::Agents;
    app.go_to_bots();
    assert_eq!(app.bots.selected, Some(NodeId::Bot("f-wait".to_string())));

    app.default_foreman_repo = None;
    app.bots.selected = Some(NodeId::Bot("f-own".to_string()));
    app.go_to_bots();
    assert_eq!(app.bots.selected, Some(NodeId::Bot("f-wait".to_string())));

    app.bots.opened = Some("f-wait".to_string());
    app.go_to_bots();
    assert_eq!(app.bots.opened.as_deref(), Some("f-wait"));

    app.bots.opened = Some("f-own".to_string());
    app.go_to_bots();
    assert_eq!(app.bots.opened, None);
    assert_eq!(app.bots.selected, Some(NodeId::Bot("f-wait".to_string())));
}

#[test]
fn go_to_bots_waits_for_first_load_and_cancels_on_move() {
    let (mut app, _rx) = test_app();
    app.active_tab = DashboardTab::Agents;
    app.default_foreman_repo = Some(PathBuf::from("/tmp/acme-app"));
    app.bots.loaded = None;

    app.go_to_bots();
    assert_eq!(app.active_tab, DashboardTab::Bots);
    assert!(app.bots.select_on_load);

    let mut own = sample_foreman_loaded(
        "f-own",
        "zeta",
        ForemanState::Running,
        Vec::new(),
        Vec::new(),
    );
    if let AnyBot::Foreman(f) = &mut own.bot {
        f.repos = [PathBuf::from("/tmp/acme-app")];
    }
    let other = sample_foreman_loaded(
        "f-other",
        "alpha",
        ForemanState::Paused,
        Vec::new(),
        Vec::new(),
    );
    app.apply_bots_loaded(Ok(Loaded {
        bots: vec![other, own],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    assert!(!app.bots.select_on_load);
    assert_eq!(app.bots.selected, Some(NodeId::Bot("f-own".to_string())));

    app.bots.loaded = None;
    app.go_to_bots();
    assert!(app.bots.select_on_load);
    app.bots_command(BotsCommand::Next);
    assert!(!app.bots.select_on_load);

    app.bots.selected = Some(NodeId::Bot("f-other".to_string()));
    app.default_foreman_repo = Some(PathBuf::from("/tmp/unknown"));
    let running_only =
        sample_foreman_loaded("f-ok", "ok", ForemanState::Running, Vec::new(), Vec::new());
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![running_only],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    app.bots.selected = Some(NodeId::Bot("f-ok".to_string()));
    app.go_to_bots();
    assert_eq!(app.bots.selected, Some(NodeId::Bot("f-ok".to_string())));
}

#[test]
fn agents_tab_shows_bots_waiting_count() {
    let (mut app, _rx) = test_app();
    app.active_tab = DashboardTab::Agents;
    let waiting = sample_foreman_loaded(
        "f-wait",
        "alpha",
        ForemanState::Paused,
        Vec::new(),
        Vec::new(),
    );
    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![waiting],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));
    let screen = render_text(&mut app, 100, 24);
    assert!(screen.contains("Bots 1"), "expected Bots 1 tab:\n{screen}");
    assert!(
        !screen.contains("foreman:"),
        "unexpected foreman row:\n{screen}"
    );
}
