use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossterm::event::KeyCode;

use super::tests::{render_text, sample_chat_loaded, test_app_on};
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::AnyBot;
use crate::command::dashboard::app::{App, AppEvent, BotsCommand, ControlTrigger, TriggerJob};
use crate::command::dashboard::bot_triggers::{ChatFacts, TriggerRow, TriggerState};
use crate::command::dashboard::bots::{Loaded, Need};
use crate::multiplexer::types::ChatPane;
use crate::workflow::create::tests::TestMux;

fn trigger_row(number: usize) -> TriggerRow {
    TriggerRow {
        id: format!("t{number}"),
        state: TriggerState::Watching,
        event: format!("Every {number} ended runs"),
        projects: "its own projects".to_string(),
        count: "3 of 5".to_string(),
        last_wake: "woke 2h ago".to_string(),
        short: "3 of 5".to_string(),
        now: "3 of 5 since its last wake".to_string(),
        asks: format!("Review runs, number {number}."),
        wakes: "after 5 runs".to_string(),
        retry: false,
        paused: false,
    }
}

fn triggers(count: usize) -> Vec<TriggerRow> {
    (1..=count).map(trigger_row).collect()
}

fn loaded(rows: Vec<TriggerRow>) -> Loaded {
    let mut chat = sample_chat_loaded("c1", "run reviewer");
    if let AnyBot::Chat(bot) = &mut chat.bot {
        bot.chat = ChatStatus::Running {
            pane_id: "%9".to_string(),
            old: Vec::new(),
        };
        bot.work = Some(Vec::new());
    }
    let facts = ChatFacts {
        triggers: rows,
        wakes: Some((2, 5)),
        waits_for_trust: false,
        chat_started: None,
    };
    Loaded {
        bots: vec![chat, sample_chat_loaded("c2", "docs keeper")],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: [("c1".to_string(), facts)].into(),
    }
}

/// The dashboard with the chat bot `c1` opened on its chat.
fn opened(rows: Vec<TriggerRow>) -> App {
    opened_with_events(rows).0
}

fn opened_with_events(rows: Vec<TriggerRow>) -> (App, Receiver<AppEvent>) {
    let mux = TestMux::default();
    *mux.screen.lock().unwrap() = Some("Is lantern ready?\n".to_string());
    let pane = ChatPane {
        pane_id: "%9".to_string(),
        session_id: None,
    };
    mux.bot_chats.lock().unwrap().insert("c1".to_string(), pane);
    let (mut app, events) = test_app_on(Arc::new(mux));
    app.apply_event(AppEvent::Bots(Ok(loaded(rows))));
    super::work_tests::open(&mut app);
    (app, events)
}

fn line_with<'a>(screen: &'a str, text: &str) -> Option<&'a str> {
    screen.lines().find(|line| line.contains(text))
}

#[test]
fn a_bot_without_triggers_shows_nothing_about_them() {
    for (width, height) in [(120, 36), (72, 30)] {
        let mut app = opened(Vec::new());
        let screen = render_text(&mut app, width, height);
        assert!(!screen.contains("Triggers"), "{screen}");
        assert!(!screen.contains("t opens"), "{screen}");
    }
}

#[test]
fn the_first_triggers_are_listed_above_the_chat() {
    for (count, shown, more) in [
        (1, 1, None),
        (3, 3, None),
        (4, 3, Some(1)),
        (14, 3, Some(11)),
    ] {
        let mut app = opened(triggers(count));
        let screen = render_text(&mut app, 120, 36);

        let listed = screen.matches("ended runs").count();
        assert_eq!(listed, shown, "{screen}");
        let counted = more.map(|more| format!("+{more} more"));
        let last = counted
            .clone()
            .unwrap_or_else(|| format!("Every {count} ended runs"));
        assert!(
            line_with(&screen, &last).unwrap().contains("t opens"),
            "{screen}"
        );
        assert!(screen.contains("▸ 1 more bot"), "{screen}");
        assert!(screen.contains("t Triggers"), "{screen}");
    }
}

#[test]
fn a_row_fits_the_width_it_is_given() {
    let mut app = opened(triggers(1));

    let wide = render_text(&mut app, 120, 36);
    let row = line_with(&wide, "Every 1 ended runs").unwrap();
    for part in ["its own projects", "3 of 5", "woke 2h ago", "t opens"] {
        assert!(row.contains(part), "{row}");
    }
    let narrow = render_text(&mut app, 72, 30);
    let row = line_with(&narrow, "Every 1 ended runs").unwrap();
    assert!(row.contains("3 of 5"), "{row}");
    assert!(!row.contains("its own projects"), "{row}");
}

#[test]
fn a_short_window_keeps_the_chat_and_leaves_the_triggers_out() {
    let mut app = opened(triggers(3));

    let screen = render_text(&mut app, 100, 12);

    assert!(!screen.contains("ended runs"), "{screen}");
    assert!(screen.contains("Is lantern ready?"), "{screen}");
}

#[test]
fn the_triggers_give_way_to_the_agents() {
    let mut app = opened(triggers(3));
    press_w(&mut app);
    let screen = render_text(&mut app, 120, 36);
    assert_eq!(
        screen.contains("ended runs"),
        !app.bots.in_work(),
        "{screen}"
    );
}

fn press_w(app: &mut App) {
    super::work_tests::press(app, KeyCode::Char('w'));
}

fn press(app: &mut App, code: KeyCode) {
    super::work_tests::press(app, code);
}

fn assert_shows(screen: &str, texts: &[&str]) {
    for text in texts {
        assert!(screen.contains(text), "{text}\n{screen}");
    }
}

fn selected(app: &App) -> Option<&str> {
    app.bots.page().and_then(|page| page.selected.as_deref())
}

fn assert_page_opens_and_closes(width: u16, height: u16, back: KeyCode) {
    let mut app = opened(triggers(4));
    let chat = render_text(&mut app, width, height);

    press(&mut app, KeyCode::Char('t'));
    let page = render_text(&mut app, width, height);
    assert!(page.contains("Triggers 4"), "{page}");
    assert!(!page.contains("Is lantern ready?"), "{page}");
    assert_shows(
        &page,
        &["Now", "Asks", "Review runs, number 1.", "after 5 runs"],
    );

    press(&mut app, back);
    assert_eq!(render_text(&mut app, width, height), chat);
}

#[test]
fn t_opens_the_page_in_place_of_the_chat_and_t_or_esc_gives_the_chat_back() {
    for (width, height) in [(120, 36), (72, 30)] {
        assert_page_opens_and_closes(width, height, KeyCode::Char('t'));
        assert_page_opens_and_closes(width, height, KeyCode::Esc);
    }
}

#[test]
fn the_wide_page_has_columns_and_the_narrow_one_two_lines_a_trigger() {
    let mut rows = triggers(2);
    rows[0].state = TriggerState::Held;
    rows[0].now = "goes at 14:00".to_string();
    let mut app = opened(rows);
    press(&mut app, KeyCode::Char('t'));

    let wide = render_text(&mut app, 120, 36);
    for text in [
        "State",
        "Projects",
        "Last wake",
        "2 of 5 wakes today",
        "1 more bot",
    ] {
        assert!(wide.contains(text), "{wide}");
    }
    assert!(wide.contains("held: goes at 14:00"), "{wide}");

    let narrow = render_text(&mut app, 72, 30);
    assert!(
        line_with(&narrow, "Every 1 ended runs")
            .unwrap()
            .contains("‖ held"),
        "{narrow}"
    );
    assert!(
        line_with(&narrow, "its own projects · woke 2h ago").is_some(),
        "{narrow}"
    );
    assert!(!narrow.contains("more bot"), "{narrow}");
    assert!(!narrow.contains("wakes today"), "{narrow}");
}

#[test]
fn the_selection_moves_and_the_list_follows_it() {
    let mut app = opened(triggers(14));
    press(&mut app, KeyCode::Char('t'));
    render_text(&mut app, 72, 30);
    assert_eq!(selected(&app), Some("t1"));

    press(&mut app, KeyCode::End);
    let end = render_text(&mut app, 72, 30);
    assert_eq!(selected(&app), Some("t14"));
    assert!(end.contains("Every 14 ended runs"), "{end}");
    assert!(end.contains("more above"), "{end}");
    assert!(!end.contains("more below"), "{end}");

    press(&mut app, KeyCode::Home);
    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Char('k'));
    press(&mut app, KeyCode::Char('k'));
    let top = render_text(&mut app, 72, 30);
    assert_eq!(selected(&app), Some("t1"));
    assert!(top.contains("more below"), "{top}");
}

#[test]
fn a_gone_trigger_leaves_the_selection_in_its_place() {
    let mut app = opened(triggers(3));
    press(&mut app, KeyCode::Char('t'));
    press(&mut app, KeyCode::Char('j'));

    let mut rows = triggers(3);
    rows.remove(1);
    app.apply_event(AppEvent::Bots(Ok(loaded(rows))));

    assert_eq!(selected(&app), Some("t3"));
}

#[test]
fn the_page_closes_with_its_bot() {
    let mut app = opened(triggers(3));
    press(&mut app, KeyCode::Char('t'));

    let mut gone = loaded(Vec::new());
    gone.bots.remove(0);
    app.apply_event(AppEvent::Bots(Ok(gone)));

    assert!(app.bots.page().is_none());
    assert!(app.bots.opened.is_none());
}

#[test]
fn a_bot_without_triggers_has_an_empty_page() {
    let mut app = opened(Vec::new());
    press(&mut app, KeyCode::Char('t'));

    let screen = render_text(&mut app, 120, 36);

    assert!(
        screen.contains("No triggers. Nothing wakes this bot"),
        "{screen}"
    );
    assert!(
        screen.contains("workmux bot trigger add run reviewer"),
        "{screen}"
    );
}

#[test]
fn a_row_above_the_chat_opens_the_page_on_its_trigger() {
    let mut app = opened(triggers(3));
    let screen = render_text(&mut app, 120, 36);
    let row = screen
        .lines()
        .position(|line| line.contains("Every 2 ended runs"));

    app.bots_click(u16::try_from(row.unwrap()).unwrap(), 10, false);

    assert_eq!(selected(&app), Some("t2"));
}

static CALLS: Mutex<Vec<(String, String, TriggerJob)>> = Mutex::new(Vec::new());

/// Opens the page of a bot with two triggers, the second paused, with a job function of the
/// test's own.
fn page_with(control: ControlTrigger) -> (App, Receiver<AppEvent>) {
    let mut rows = triggers(2);
    rows[1].state = TriggerState::Paused;
    rows[1].paused = true;
    let (mut app, events) = opened_with_events(rows);
    app.bots.control_trigger = control;
    press(&mut app, KeyCode::Char('t'));
    (app, events)
}

fn finish(app: &mut App, events: &Receiver<AppEvent>) {
    let event = std::iter::from_fn(|| events.recv_timeout(Duration::from_secs(5)).ok())
        .find(|event| matches!(event, AppEvent::TriggerJob(..)))
        .expect("the job ends");
    app.apply_event(event);
}

fn footer_message(app: &App) -> &str {
    app.status_message.as_ref().map_or("", |(text, _)| text)
}

#[test]
fn the_page_keys_change_the_selected_trigger_and_remove_asks_first() {
    let (mut app, events) = page_with(|_, bot, trigger, job| {
        CALLS
            .lock()
            .unwrap()
            .push((bot.to_string(), trigger.to_string(), job));
        Ok(None)
    });

    press(&mut app, KeyCode::Char('r'));
    press(&mut app, KeyCode::Char('p'));
    assert!(render_text(&mut app, 120, 36).contains("pausing..."));
    press(&mut app, KeyCode::Char('p'));
    finish(&mut app, &events);
    assert_eq!(footer_message(&app), "Paused: every 1 ended runs");

    press(&mut app, KeyCode::Char('j'));
    press(&mut app, KeyCode::Char('p'));
    press(&mut app, KeyCode::Char('r'));
    finish(&mut app, &events);

    press(&mut app, KeyCode::Char('D'));
    let popup = render_text(&mut app, 120, 36);
    for text in [
        "Remove this trigger?",
        "Every 2 ended runs, its own projects",
        "Deleted: its instruction and its count, 3 of 5.",
    ] {
        assert!(popup.contains(text), "{popup}");
    }
    press(&mut app, KeyCode::Char('x'));
    press(&mut app, KeyCode::Char('n'));
    assert!(app.bots.popup.is_none());
    press(&mut app, KeyCode::Char('D'));
    press(&mut app, KeyCode::Esc);
    assert_eq!(CALLS.lock().unwrap().len(), 2);
    press(&mut app, KeyCode::Char('D'));
    press(&mut app, KeyCode::Char('y'));
    finish(&mut app, &events);

    let calls = [
        ("c1", "t1", TriggerJob::Pause),
        ("c1", "t2", TriggerJob::Resume),
        ("c1", "t2", TriggerJob::Remove),
    ]
    .map(|(bot, trigger, job)| (bot.to_string(), trigger.to_string(), job));
    assert_eq!(*CALLS.lock().unwrap(), calls);
}

#[test]
fn a_failed_job_says_why_until_it_is_tried_again() {
    let (mut app, events) = page_with(|_, _, _, _| anyhow::bail!("disk is full"));

    press(&mut app, KeyCode::Char('p'));
    finish(&mut app, &events);

    for (width, height) in [(120, 36), (72, 30)] {
        let screen = render_text(&mut app, width, height);
        assert!(
            screen.contains("✗ Couldn't pause it: disk is full"),
            "{screen}"
        );
        assert!(screen.contains("it is still watching. p tries"), "{screen}");
    }
    press(&mut app, KeyCode::Char('p'));
    assert!(!render_text(&mut app, 120, 36).contains("disk is full"));
    finish(&mut app, &events);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('t'));
    assert!(!render_text(&mut app, 120, 36).contains("disk is full"));
}

#[test]
fn a_failure_after_the_page_closed_goes_to_the_footer() {
    let (mut app, events) = page_with(|_, _, _, _| anyhow::bail!("disk is full"));

    press(&mut app, KeyCode::Char('p'));
    press(&mut app, KeyCode::Esc);
    finish(&mut app, &events);

    assert_eq!(
        footer_message(&app),
        "Couldn't pause it (every 1 ended runs): disk is full"
    );
}

#[test]
fn a_bots_keys_do_nothing_on_the_page() {
    let (mut app, _events) = page_with(|_, _, _, _| panic!("no job was asked for"));
    let page = render_text(&mut app, 120, 36);

    for key in ['i', 'w', 'e', 'N', 'o', 'y', 'n'] {
        press(&mut app, KeyCode::Char(key));
    }
    press(&mut app, KeyCode::Enter);

    assert_eq!(render_text(&mut app, 120, 36), page);
    assert!(!app.input_mode);
}

static STARTED: Mutex<Vec<TriggerJob>> = Mutex::new(Vec::new());

#[test]
fn opening_a_bot_with_a_running_chat_starts_its_missing_updates() {
    let mux = TestMux::default();
    let pane = ChatPane {
        pane_id: "%9".to_string(),
        session_id: None,
    };
    mux.bot_chats.lock().unwrap().insert("c1".to_string(), pane);
    let (mut app, events) = test_app_on(Arc::new(mux));
    let mut row = trigger_row(1);
    row.retry = true;
    app.apply_event(AppEvent::Bots(Ok(loaded(vec![row]))));
    app.bots.control_trigger = |_, _, _, job| {
        STARTED.lock().unwrap().push(job);
        Ok(None)
    };

    super::work_tests::open(&mut app);
    finish(&mut app, &events);

    assert_eq!(*STARTED.lock().unwrap(), [TriggerJob::StartUpdates]);
}

/// The opened chat bot's chat asks about its folder, and the other bot's updates are off.
fn asking_and_asleep() -> Loaded {
    let mut loaded = loaded(triggers(1));
    let asking = loaded.facts.get_mut("c1").unwrap();
    asking.waits_for_trust = true;
    asking.chat_started = Some(1);
    let mut row = trigger_row(1);
    row.retry = true;
    let asleep = ChatFacts {
        triggers: vec![row],
        ..ChatFacts::default()
    };
    loaded.facts.insert("c2".to_string(), asleep);
    loaded
}

#[test]
fn a_folder_question_is_shown_as_needing_you_and_is_never_answered() {
    for (width, height) in [(120, 36), (72, 30)] {
        let (mut app, _events) = test_app_on(Arc::new(TestMux::default()));
        let mut loaded = asking_and_asleep();
        if let AnyBot::Chat(bot) = &mut loaded.bots[0].bot {
            bot.chat = ChatStatus::Running {
                pane_id: "%9".to_string(),
                old: Vec::new(),
            };
        }
        app.apply_event(AppEvent::Bots(Ok(loaded)));
        app.bots_command(BotsCommand::Next);
        app.bots_command(BotsCommand::Previous);
        let screen = render_text(&mut app, width, height);

        let shown = [
            "asks you to trust the folder ~",
            "can't wake: its updates are off",
            "Trust the folder ~?",
            "answers this for you.",
        ];
        assert_shows(&screen, &shown);
        assert!(!screen.contains("allow once"), "{screen}");
        let [asking, asleep] = &app.bots.nodes[..] else {
            panic!("two bots");
        };
        assert_eq!(asking.questions.len(), 1);
        assert_eq!(asking.needs_you, [Need::ChatWaiting]);
        assert_eq!(asleep.needs_you, [Need::CantWake]);
    }
}

#[test]
fn an_opened_bot_counts_the_bots_that_cant_wake() {
    let mut app = opened(triggers(1));
    app.apply_event(AppEvent::Bots(Ok(asking_and_asleep())));

    assert!(render_text(&mut app, 120, 36).contains("✗ docs keeper can't wake"));
    assert!(render_text(&mut app, 72, 30).contains("✗ 1 can't wake"));
}
