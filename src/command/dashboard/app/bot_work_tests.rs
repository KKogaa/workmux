use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend};

use super::RowKind;
use super::tests::{render_text, sample_agent, sample_chat_loaded, show_dialog, test_app_on};
use crate::bot_start::Kind;
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::{AnyBot, BotWork};
use crate::command::dashboard::app::{App, AppEvent, DashboardTab};
use crate::command::dashboard::bots::{Loaded, NodeId, PrInfo};
use crate::command::dashboard::handle_terminal_event;
use crate::command::dashboard::ui::ui;
use crate::dialog::Dialog;
use crate::multiplexer::AgentStatus;
use crate::multiplexer::types::ChatPane;
use crate::workflow::create::tests::TestMux;

const SIZES: [(u16, u16); 3] = [(120, 38), (100, 24), (60, 30)];

fn work(id: &str, kind: Kind, window: &str, pane_id: &str, nested: bool) -> BotWork {
    BotWork {
        id: id.to_string(),
        kind,
        window: window.to_string(),
        pane_id: pane_id.to_string(),
        dir: PathBuf::from("/repos/harbor"),
        state: None,
        since: None,
        runs: true,
        through_orchestrator: nested,
        from_person: false,
        issue: None,
    }
}

/// A bot with an orchestrator, its waiting worker, and a worker of its own.
fn app_with_work(work_of_bot: Option<Vec<BotWork>>) -> App {
    app_and_events(work_of_bot).0
}

fn app_and_events(work_of_bot: Option<Vec<BotWork>>) -> (App, mpsc::Receiver<AppEvent>) {
    let mux = TestMux::default();
    *mux.screen.lock().unwrap() = Some("Is lantern ready?\n".to_string());
    let pane = ChatPane {
        pane_id: "%9".to_string(),
        session_id: None,
    };
    let mut panes = mux.bot_chats.lock().unwrap();
    panes.insert("c1".to_string(), pane);
    drop(panes);
    let (mut app, events) = test_app_on(Arc::new(mux));
    let mut chat = sample_chat_loaded("c1", "release helper");
    if let AnyBot::Chat(bot) = &mut chat.bot {
        bot.chat = ChatStatus::Running {
            pane_id: "%9".to_string(),
            old: Vec::new(),
        };
        bot.work = work_of_bot;
    }
    let orch = Some(("release", "release-1.9"));
    app.bots.agents = vec![
        sample_agent("%1", "release-1.9", AgentStatus::Working, None),
        sample_agent("%2", "changelog", AgentStatus::Waiting, orch),
        sample_agent("%3", "retry-uploads", AgentStatus::Working, None),
    ];
    app.apply_bots_loaded(Ok(Loaded {
        bots: vec![chat, sample_chat_loaded("c2", "docs keeper")],
        damaged: Vec::new(),
        chat_agents: vec![sample_agent("%9", "chat", AgentStatus::Working, None)],
        facts: Default::default(),
    }));
    (app, events)
}

fn finish_job(app: &mut App, events: &mpsc::Receiver<AppEvent>) {
    let done = (0..50)
        .filter_map(|_| events.recv_timeout(Duration::from_secs(5)).ok())
        .find(|event| matches!(event, AppEvent::BotJob(..)))
        .expect("the bot job reports back");
    app.apply_event(done);
}

fn state_and_note(app: &App) -> (&str, &str) {
    let bot = app.bots.bot_by_id("c1").unwrap();
    (&bot.state.text, &bot.note)
}

fn sample_work() -> Option<Vec<BotWork>> {
    Some(vec![
        work("release", Kind::Orchestrator, "release-1.9", "%1", false),
        work("w2", Kind::Worker, "changelog", "%2", true),
        work("w3", Kind::Worker, "retry-uploads", "%3", false),
    ])
}

pub(super) fn press(app: &mut App, code: KeyCode) {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    handle_terminal_event(app, Event::Key(key), Instant::now(), &mut Instant::now());
}

pub(super) fn open(app: &mut App) {
    press(app, KeyCode::Enter);
    render_text(app, 120, 38);
    app.sync_chat();
}

fn opened_app() -> App {
    let mut app = app_with_work(sample_work());
    open(&mut app);
    app
}

fn drawn_rows(app: &mut App, width: u16, height: u16) -> Vec<RowKind> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| ui(f, app)).unwrap();
    app.bots.hits.iter().map(|hit| hit.node.clone()).collect()
}

fn agent(pane_id: &str) -> NodeId {
    NodeId::Agent("c1".to_string(), pane_id.to_string())
}

#[test]
fn drawn_rows_are_the_rows_the_keys_move_over() {
    for (width, height) in SIZES {
        let mut app = app_with_work(sample_work());
        let mut drawn = drawn_rows(&mut app, width, height);
        drawn.dedup();
        assert_eq!(
            drawn,
            app.bots.selectable_rows(),
            "list at {width}x{height}"
        );
        open(&mut app);
        press(&mut app, KeyCode::Char('w'));
        assert_eq!(
            drawn_rows(&mut app, width, height),
            app.bots.selectable_rows(),
            "branch at {width}x{height}"
        );
    }
}

#[test]
fn w_lists_the_agents_and_starts_at_the_one_that_waits() {
    let mut app = opened_app();
    show_dialog(
        &mut app,
        "%2",
        Dialog {
            question: "Do you want to proceed?".to_string(),
            detail: vec!["npm publish".to_string()],
            command: None,
            yes_key: "1".to_string(),
            options: Vec::new(),
        },
    );
    assert!(!app.bots.in_work());

    press(&mut app, KeyCode::Char('w'));

    assert_eq!(app.bots.selected, Some(agent("%2")));
    press(&mut app, KeyCode::Char('j'));
    assert_eq!(app.bots.selected, Some(agent("%3")));
    press(&mut app, KeyCode::Home);
    assert!(matches!(app.bots.selected, Some(NodeId::Item(..))));
    press(&mut app, KeyCode::Char('k'));
    assert!(matches!(app.bots.selected, Some(NodeId::Item(..))));
}

#[test]
fn w_and_esc_go_back_to_the_chat_and_a_second_esc_to_the_list() {
    for back in [KeyCode::Char('w'), KeyCode::Esc] {
        let mut app = opened_app();
        press(&mut app, KeyCode::Char('w'));
        assert!(app.bots.in_work());

        press(&mut app, back);

        assert!(!app.bots.in_work());
        assert_eq!(app.bots.opened.as_deref(), Some("c1"));
        assert_eq!(app.bots.selected, Some(NodeId::Bot("c1".to_string())));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.bots.opened, None);
    }
}

#[test]
fn w_does_nothing_without_agents() {
    for no_work in [None, Some(Vec::new())] {
        let mut app = app_with_work(no_work);
        open(&mut app);
        press(&mut app, KeyCode::Char('w'));
        assert!(!app.bots.in_work());
    }
}

#[test]
fn the_branch_closes_when_its_last_agent_is_gone() {
    let mut app = opened_app();
    press(&mut app, KeyCode::Char('w'));
    let mut chat = sample_chat_loaded("c1", "release helper");
    if let AnyBot::Chat(bot) = &mut chat.bot {
        bot.work = Some(Vec::new());
    }

    app.bots.apply_loaded(Ok(Loaded {
        bots: vec![chat],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }));

    assert!(!app.bots.in_work());
    assert_eq!(app.bots.selected, Some(NodeId::Bot("c1".to_string())));
}

#[test]
fn enter_goes_to_the_selected_agent() {
    let mut app = opened_app();
    app.all_agents = app.bots.agents.clone();
    app.agents = app.bots.agents.clone();
    press(&mut app, KeyCode::Char('w'));
    app.bots.selected = Some(agent("%3"));

    press(&mut app, KeyCode::Enter);

    assert_eq!(app.active_tab, DashboardTab::Agents);
}

#[test]
fn a_click_on_the_bots_row_returns_to_the_chat() {
    let mut app = opened_app();
    press(&mut app, KeyCode::Char('w'));
    drawn_rows(&mut app, 120, 38);
    let hit = &app.bots.hits[0];
    assert_eq!(hit.node, RowKind::Bot("c1".to_string()));
    let row = hit.y;

    app.bots_click(row, 10, false);

    assert!(!app.bots.in_work());
    assert_eq!(app.bots.opened.as_deref(), Some("c1"));
}

#[test]
fn an_opened_chat_names_its_agents_above_it() {
    let mut app = opened_app();
    let screen = render_text(&mut app, 120, 38);
    assert!(screen.contains("◆ changelog"), "{screen}");
    assert!(screen.contains("● orch release-1.9"), "{screen}");
    assert!(screen.contains("w Work"), "{screen}");
    assert!(screen.contains("i to type"), "{screen}");

    let mut unknown = app_with_work(None);
    open(&mut unknown);
    let screen = render_text(&mut unknown, 120, 38);
    assert!(screen.contains("can't tell what it runs"), "{screen}");

    let mut none = app_with_work(Some(Vec::new()));
    open(&mut none);
    let screen = render_text(&mut none, 120, 38);
    assert!(!screen.contains("can't tell what it runs"), "{screen}");
    assert!(!screen.contains("w Work"), "{screen}");
}

#[test]
fn the_branch_names_repository_state_and_limit() {
    let mut app = opened_app();
    press(&mut app, KeyCode::Char('w'));

    let wide = render_text(&mut app, 120, 38);
    assert!(wide.contains("├─ ● orchestrator release-1.9  harbor"));
    assert!(wide.contains("│  ╰─ ◆ worker changelog"));
    assert!(wide.contains("╰─ ● worker retry-uploads  harbor"));
    assert!(wide.contains("no pull request yet"));
    assert!(wide.contains("asks you"));
    assert!(wide.contains("of 2 running · repository harbor · starts work on its own"));
    assert!(wide.contains("w to the chat"));

    let narrow = render_text(&mut app, 60, 30);
    assert!(narrow.contains("orch release-1.9  harbor"));
    assert!(narrow.contains("◆ changelog"));
    assert!(!narrow.contains("no pull request yet"));
    assert!(!narrow.contains("of 2 running"));
    assert!(narrow.contains("Enter Go"));
}

#[test]
fn o_is_offered_only_for_an_agent_with_a_pull_request() {
    let mut app = opened_app();
    let pr = PrInfo {
        number: 421,
        is_draft: true,
        ..Default::default()
    };
    app.bots.prs.insert("%2".to_string(), pr);
    app.bots.rebuild();
    press(&mut app, KeyCode::Char('w'));
    app.bots.selected = Some(agent("%2"));
    let with_pr = render_text(&mut app, 120, 38);
    assert!(with_pr.contains("#421 draft"), "{with_pr}");
    assert!(with_pr.contains("o Open PR"), "{with_pr}");

    app.bots.selected = Some(agent("%3"));
    let without = render_text(&mut app, 120, 38);
    assert!(!without.contains("o Open PR"), "{without}");
    press(&mut app, KeyCode::Char('o'));
    let (message, _) = app.status_message.as_ref().expect("says there is none");
    assert!(message.contains("No PR found"), "{message}");
}

#[test]
fn a_small_screen_keeps_six_rows_of_chat() {
    let mut app = opened_app();
    let in_list = render_text(&mut app, 80, 16);
    press(&mut app, KeyCode::Char('w'));
    let in_branch = render_text(&mut app, 80, 16);
    for screen in [in_list, in_branch] {
        let lines: Vec<_> = screen.lines().collect();
        let top = lines.iter().position(|line| line.starts_with('┌')).unwrap();
        let bottom = lines.iter().position(|line| line.starts_with('└')).unwrap();
        assert!(bottom - top + 1 >= 6, "{screen}");
    }
}

#[test]
fn p_and_r_pause_and_resume_a_chat_bot_before_the_list_reloads() {
    let (mut app, events) = app_and_events(Some(Vec::new()));
    app.bots.control_chat = |_, id, name, pause| Ok(format!("{id} {name} {pause}"));

    press(&mut app, KeyCode::Char('p'));
    assert_eq!(state_and_note(&app).1, "being paused...");
    press(&mut app, KeyCode::Char('p'));
    let (message, _) = app.status_message.clone().unwrap();
    assert_eq!(message, "release helper is being paused...");
    finish_job(&mut app, &events);

    assert_eq!(state_and_note(&app), ("paused", "you paused it"));
    let (message, _) = app.status_message.clone().unwrap();
    assert_eq!(message, "c1 release helper true");
    press(&mut app, KeyCode::Char('p'));
    let (message, _) = app.status_message.clone().unwrap();
    assert_eq!(message, "release helper is paused, r resumes it");

    app.status_message = None;
    open(&mut app);
    let screen = render_text(&mut app, 120, 38);
    assert!(screen.contains("r Resume"), "{screen}");
    press(&mut app, KeyCode::Char('r'));
    finish_job(&mut app, &events);
    assert!(state_and_note(&app).0.starts_with("working"));
    app.status_message = None;
    let screen = render_text(&mut app, 120, 38);
    assert!(screen.contains("p Pause"), "{screen}");
}

#[test]
fn a_pause_that_fails_says_so_and_changes_nothing() {
    let (mut app, events) = app_and_events(Some(Vec::new()));
    app.bots.control_chat = |_, _, _, _| anyhow::bail!("disk is full");

    press(&mut app, KeyCode::Char('p'));
    finish_job(&mut app, &events);

    assert!(state_and_note(&app).0.starts_with("working"));
    let (message, _) = app.status_message.clone().unwrap();
    assert_eq!(message, "Could not pause it: disk is full");
    let screen = render_text(&mut app, 120, 38);
    assert!(
        screen.contains("could not pause it, p tries again"),
        "{screen}"
    );
}

#[test]
fn r_starts_a_failed_chat_again_and_does_not_resume_the_bot() {
    let (mut app, events) = app_and_events(None);
    app.bots.control_chat = |_, _, _, _| panic!("must not resume");
    app.start_chat_with = |_, _, _, _, _| Err("claude is not installed".to_string());
    app.bots.selected = Some(NodeId::Bot("c2".to_string()));
    open(&mut app);
    let started = (0..50)
        .filter_map(|_| events.recv_timeout(Duration::from_secs(5)).ok())
        .find(|event| matches!(event, AppEvent::ChatStarted(..)))
        .expect("the chat start reports back");
    app.apply_event(started);

    press(&mut app, KeyCode::Char('r'));

    assert!(app.bots.busy.is_empty());
    let screen = render_text(&mut app, 120, 38);
    assert!(screen.contains("Starting the chat"), "{screen}");
}
