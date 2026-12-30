use std::sync::Arc;

use anyhow::{Result, anyhow};
use crossterm::event::KeyCode;

use super::tests::{render_text, sample_chat_loaded, test_app_on};
use crate::bot_memory::{Author, Note};
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::AnyBot;
use crate::command::dashboard::app::{App, AppEvent, MemoryControl};
use crate::command::dashboard::bot_memory_view::{self, MemoryView};
use crate::command::dashboard::bot_triggers::ChatFacts;
use crate::command::dashboard::bots::Loaded;
use crate::multiplexer::Multiplexer;
use crate::multiplexer::types::ChatPane;
use crate::workflow::create::tests::TestMux;

const SIZES: [(u16, u16); 2] = [(120, 36), (72, 30)];

fn note(id: &str, by: Author, line: &str) -> Note {
    Note {
        id: id.to_string(),
        at: 0,
        by,
        line: line.to_string(),
        undone: false,
    }
}

fn memory(text: Option<&str>, notes: &[Note]) -> MemoryView {
    bot_memory_view::view(text, 8_000, notes, |_| "today at 11:56".to_string())
}

fn two_notes() -> MemoryView {
    let notes = [
        note("a", Author::Person, "- Answer in English."),
        note("b", Author::Bot, "- Run the linter first."),
    ];
    memory(
        Some("- Answer in English.\n- Run the linter first.\n"),
        &notes,
    )
}

fn opened(memory: MemoryView) -> App {
    let mux = TestMux::default();
    *mux.screen.lock().unwrap() = Some("Is lantern ready?\n".to_string());
    let pane = ChatPane {
        pane_id: "%9".to_string(),
        session_id: None,
    };
    mux.bot_chats.lock().unwrap().insert("c1".to_string(), pane);
    let (mut app, _events) = test_app_on(Arc::new(mux));
    let mut chat = sample_chat_loaded("c1", "run reviewer");
    if let AnyBot::Chat(bot) = &mut chat.bot {
        bot.chat = ChatStatus::Running {
            pane_id: "%9".to_string(),
            old: Vec::new(),
        };
        bot.work = Some(Vec::new());
    }
    let facts = ChatFacts {
        memory,
        ..ChatFacts::default()
    };
    let loaded = Loaded {
        bots: vec![chat],
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: [("c1".to_string(), facts)].into(),
    };
    app.apply_event(AppEvent::Bots(Ok(loaded)));
    super::work_tests::open(&mut app);
    app.bots.read_memory = |_| None;
    app
}

fn on_memory(memory: MemoryView) -> App {
    let mut app = opened(memory);
    press(&mut app, KeyCode::Char('t'));
    press(&mut app, KeyCode::Char('2'));
    app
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

#[test]
fn the_memory_is_read_with_its_size_against_the_limit() {
    for (width, height) in SIZES {
        let mut app = on_memory(two_notes());
        let screen = render_text(&mut app, width, height);
        assert_shows(
            &screen,
            &[
                "1 Triggers 0 │ 2 Memory 2",
                "Run the linter first.",
                "Answer in English.",
                "it noticed",
                "you wrote",
                "45 of 8,000 characters",
                "its chat today at 11:56",
                "+ Run the linter first.",
                "u Undo",
                "e Edit file",
            ],
        );
    }
}

#[test]
fn only_the_newest_note_offers_undo() {
    let mut app = on_memory(two_notes());
    assert_eq!(selected(&app), Some("b"));

    press(&mut app, KeyCode::Char('j'));
    assert_eq!(selected(&app), Some("a"));
    let screen = render_text(&mut app, 120, 36);
    assert!(!screen.contains("u Undo"), "{screen}");

    app.bots.memory_control = MemoryControl {
        edit: |_, _| unreachable!(),
        undo: |_, _, _| unreachable!(),
    };
    press(&mut app, KeyCode::Char('u'));
    assert!(app.bots.memory_failed.is_none());
}

#[test]
fn the_numbers_switch_between_the_sections() {
    let mut app = on_memory(two_notes());
    press(&mut app, KeyCode::Char('1'));
    let screen = render_text(&mut app, 120, 36);
    assert_shows(&screen, &["No triggers."]);
    assert!(!screen.contains("Answer in English."), "{screen}");

    press(&mut app, KeyCode::Char('2'));
    press(&mut app, KeyCode::Esc);
    assert!(app.bots.page().is_none());
}

#[test]
fn an_undo_shows_the_memory_as_it_is_afterwards() {
    let mut app = on_memory(two_notes());
    app.bots.memory_control.undo = |_, bot, note| {
        assert_eq!((bot, note), ("c1", "b"));
        Ok(())
    };
    app.bots.read_memory = |_| {
        let mut undone = note("b", Author::Bot, "- Run the linter first.");
        undone.undone = true;
        let notes = [note("a", Author::Person, "- Answer in English."), undone];
        Some(memory(Some("- Answer in English.\n"), &notes))
    };

    press(&mut app, KeyCode::Char('u'));

    assert_eq!(selected(&app), Some("b"));
    let screen = render_text(&mut app, 120, 36);
    assert_shows(
        &screen,
        &[
            "2 Memory 1",
            "undone",
            "21 of 8,000 characters",
            "read it again",
        ],
    );
    assert!(!screen.contains("u Undo"), "{screen}");
}

fn refused(_: &dyn Multiplexer, _: &str, _: &str) -> Result<()> {
    Err(anyhow!("the memory is open in an editor"))
}

#[test]
fn a_failed_undo_says_why_and_shows_the_real_memory() {
    for (width, height) in SIZES {
        let mut app = on_memory(two_notes());
        app.bots.memory_control.undo = refused;
        app.bots.read_memory = |_| Some(memory(Some("- Changed by hand.\n"), &[]));

        press(&mut app, KeyCode::Char('u'));

        let screen = render_text(&mut app, width, height);
        assert_shows(
            &screen,
            &[
                "✗ Couldn't undo it: the memory is open in an editor",
                "This is what the memory holds now. u tries again.",
                "Changed by hand.",
            ],
        );
        assert!(!screen.contains("Run the linter first."), "{screen}");
    }
}

#[test]
fn e_asks_for_the_editor_and_keeps_the_bot_opened() {
    let mut app = on_memory(two_notes());
    press(&mut app, KeyCode::Char('e'));
    assert_eq!(app.pending_memory_edit.take().as_deref(), Some("c1"));

    app.bots.memory_control.edit = |_, _| Ok(Vec::new());
    app.bots.read_memory = |_| Some(memory(Some("- Saved in the editor.\n"), &[]));
    app.run_memory_edit("c1");

    assert_eq!(app.bots.opened.as_deref(), Some("c1"));
    assert!(app.bots.in_memory());
    let screen = render_text(&mut app, 120, 36);
    assert_shows(&screen, &["Saved in the editor."]);
}

#[test]
fn a_failed_edit_says_why() {
    let mut app = on_memory(two_notes());
    app.bots.memory_control.edit = |_, _| Err(anyhow!("Editor 'x' exited with non-zero status"));

    app.run_memory_edit("c1");

    let screen = render_text(&mut app, 120, 36);
    assert_shows(
        &screen,
        &[
            "✗ Couldn't edit it: Editor 'x' exited with non-zero status",
            "e tries again.",
            "Run the linter first.",
        ],
    );
}

#[test]
fn a_bot_without_a_memory_can_start_one() {
    for (width, height) in SIZES {
        let mut app = opened(MemoryView::default());
        let chat = render_text(&mut app, width, height);
        assert!(!chat.contains("note"), "{chat}");
        press(&mut app, KeyCode::Char('t'));
        press(&mut app, KeyCode::Char('2'));
        let screen = render_text(&mut app, width, height);
        assert_shows(&screen, &["No memory yet.", "e Start one"]);
        assert!(!screen.contains("characters"), "{screen}");

        press(&mut app, KeyCode::Char('e'));
        assert_eq!(app.pending_memory_edit.as_deref(), Some("c1"));
        press(&mut app, KeyCode::Esc);
        assert_eq!(render_text(&mut app, width, height), chat);
    }
}

#[test]
fn the_opened_bot_counts_its_notes_above_the_chat() {
    for (width, height) in SIZES {
        let mut app = opened(two_notes());
        let screen = render_text(&mut app, width, height);
        let line = screen.lines().find(|line| line.contains("2 notes"));
        assert!(line.unwrap().contains("t opens"), "{screen}");
    }
}

#[test]
fn a_damaged_log_says_why_and_a_cut_detail_says_how_to_read_it() {
    for (width, height) in SIZES {
        let mut view = two_notes();
        view.log_error = Some("expected a note on line 2".to_string());
        let mut app = on_memory(view);
        let screen = render_text(&mut app, width, height);
        assert_shows(&screen, &["✗ Couldn't read the log: expected a note"]);
    }

    let long = format!("- {}\n", "word ".repeat(600));
    let mut app = on_memory(memory(Some(&long), &[]));
    let screen = render_text(&mut app, 72, 30);
    assert_shows(&screen, &["… e shows the whole file"]);
}
