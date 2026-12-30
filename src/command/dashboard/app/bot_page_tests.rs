use std::sync::Arc;

use crossterm::event::KeyCode;

use super::tests::{render_text, sample_chat_loaded, test_app_on};
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::AnyBot;
use crate::command::dashboard::app::{App, AppEvent};
use crate::command::dashboard::bot_triggers::{ChatFacts, TriggerRow, TriggerState};
use crate::command::dashboard::bots::Loaded;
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
    let mux = TestMux::default();
    *mux.screen.lock().unwrap() = Some("Is lantern ready?\n".to_string());
    let pane = ChatPane {
        pane_id: "%9".to_string(),
        session_id: None,
    };
    mux.bot_chats.lock().unwrap().insert("c1".to_string(), pane);
    let (mut app, _events) = test_app_on(Arc::new(mux));
    app.apply_event(AppEvent::Bots(Ok(loaded(rows))));
    super::work_tests::open(&mut app);
    app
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

fn selected(app: &App) -> Option<&str> {
    app.bots.page().and_then(|page| page.selected.as_deref())
}

#[test]
fn t_opens_the_page_in_place_of_the_chat_and_t_or_esc_gives_the_chat_back() {
    for (width, height) in [(120, 36), (72, 30)] {
        for back in [KeyCode::Char('t'), KeyCode::Esc] {
            let mut app = opened(triggers(4));
            let chat = render_text(&mut app, width, height);

            press(&mut app, KeyCode::Char('t'));
            let page = render_text(&mut app, width, height);
            assert!(page.contains("Triggers 4"), "{page}");
            assert!(!page.contains("Is lantern ready?"), "{page}");
            for text in ["Now", "Asks", "Review runs, number 1.", "after 5 runs"] {
                assert!(page.contains(text), "{page}");
            }

            press(&mut app, back);
            assert_eq!(render_text(&mut app, width, height), chat);
        }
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
