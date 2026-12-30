use std::fs;
use std::num::NonZeroUsize;

use serde_json::json;

use super::*;
use crate::bot_store::{Bot, Changes, StartRules};
use crate::test_support::init_repo;

struct Fixture {
    _temp: tempfile::TempDir,
    store: BotStore,
    bot: Bot,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = BotStore::new(&temp.path().join("state"));
        let repo = temp.path().join("app");
        fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let repos = [repo.to_str().unwrap().to_string()];
        let bot = store
            .create("triage", "Keep it green", &repos, StartRules::default())
            .unwrap();
        Self {
            _temp: temp,
            store,
            bot,
        }
    }

    fn memory_path(&self) -> std::path::PathBuf {
        self.bot.dir.join(MEMORY_FILE)
    }

    fn read_memory(&self) -> String {
        fs::read_to_string(self.memory_path()).unwrap()
    }

    fn set_limit(&self, limit: usize) {
        self.store
            .edit(
                &self.bot.id,
                Changes {
                    memory_limit: NonZeroUsize::new(limit),
                    ..Changes::default()
                },
            )
            .unwrap();
    }
}

#[test]
fn a_new_bot_has_an_empty_memory_and_an_old_bot_gets_one_when_opened() {
    let fixture = Fixture::new();
    assert_eq!(fixture.bot.memory.as_deref(), Some(""));
    assert_eq!(fixture.bot.memory_limit, DEFAULT_MEMORY_LIMIT);
    assert_eq!(fixture.read_memory(), "");

    fs::remove_file(fixture.memory_path()).unwrap();
    let old = fixture.store.load(&fixture.bot.id).unwrap();
    assert_eq!(old.memory, None);

    let mut saw_path = None;
    let restored = fixture
        .store
        .edit_memory(&fixture.bot.id, |path| {
            saw_path = Some(path.to_path_buf());
            assert!(path.exists());
            fs::write(path, "Owner note\n").unwrap();
            Ok(())
        })
        .unwrap();

    assert!(restored.is_empty());
    assert_eq!(saw_path, Some(fixture.memory_path()));
    assert_eq!(fixture.read_memory(), "Owner note\n");
}

#[test]
fn notes_are_appended_without_disturbing_existing_text_and_bad_notes_are_refused() {
    let fixture = Fixture::new();
    fs::write(fixture.memory_path(), "Owner header").unwrap();

    let first = fixture
        .store
        .add_note(&fixture.bot.id, Author::Bot, "  Short summaries  ", 100)
        .unwrap();
    assert_eq!(first.line, "- Short summaries");
    assert_eq!(first.by, Author::Bot);
    assert_eq!(first.at, 100);
    assert!(!first.undone);
    assert_eq!(fixture.read_memory(), "Owner header\n- Short summaries\n");

    let second = fixture
        .store
        .add_note(&fixture.bot.id, Author::Person, "No emojis", 200)
        .unwrap();
    assert_eq!(
        fixture.read_memory(),
        "Owner header\n- Short summaries\n- No emojis\n"
    );

    let notes = fixture.store.notes(&fixture.bot.id).unwrap();
    assert_eq!(notes, vec![first, second]);

    for bad in ["", "   ", "one\ntwo", "one\rtwo", "tab\there", "null\0byte"] {
        let error = fixture
            .store
            .add_note(&fixture.bot.id, Author::Bot, bad, 300)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("empty") || error.contains("one line"),
            "{bad:?} -> {error}"
        );
    }

    fixture.set_limit(10);
    let too_long = fixture
        .store
        .add_note(&fixture.bot.id, Author::Bot, "123456789", 400)
        .unwrap_err()
        .to_string();
    assert!(too_long.contains("too long"), "{too_long}");
}

#[test]
fn undo_removes_only_the_last_matching_note_and_keeps_owner_edits() {
    let fixture = Fixture::new();
    fs::write(fixture.memory_path(), "Before\n").unwrap();
    let n1 = fixture
        .store
        .add_note(&fixture.bot.id, Author::Bot, "same", 1)
        .unwrap();
    fs::write(fixture.memory_path(), "Before\n- same\nMiddle\n").unwrap();
    let n2 = fixture
        .store
        .add_note(&fixture.bot.id, Author::Bot, "same", 2)
        .unwrap();
    fs::write(
        fixture.memory_path(),
        "Before\n- same\nMiddle\n- same\nAfter\n",
    )
    .unwrap();

    assert_eq!(
        fixture.store.undo_note(&fixture.bot.id, 3).unwrap(),
        Undo::Removed(Note {
            undone: true,
            ..n2.clone()
        })
    );
    assert_eq!(fixture.read_memory(), "Before\n- same\nMiddle\nAfter\n");

    assert_eq!(
        fixture.store.undo_note(&fixture.bot.id, 4).unwrap(),
        Undo::Removed(Note {
            undone: true,
            ..n1.clone()
        })
    );
    assert_eq!(fixture.read_memory(), "Before\nMiddle\nAfter\n");

    assert_eq!(
        fixture.store.undo_note(&fixture.bot.id, 5).unwrap(),
        Undo::Nothing
    );

    let edited_note = fixture
        .store
        .add_note(&fixture.bot.id, Author::Bot, "will change", 6)
        .unwrap();
    fs::write(fixture.memory_path(), "Before\nMiddle\nAfter\n- changed\n").unwrap();
    assert_eq!(
        fixture.store.undo_note(&fixture.bot.id, 7).unwrap(),
        Undo::AlreadyGone(Note {
            undone: true,
            ..edited_note
        })
    );
    assert_eq!(fixture.read_memory(), "Before\nMiddle\nAfter\n- changed\n");
}

#[test]
fn bot_note_during_edit_is_put_back_and_locks_refuse_undo_and_second_editor() {
    let fixture = Fixture::new();
    fs::write(fixture.memory_path(), "Old\n").unwrap();

    let restored = fixture
        .store
        .edit_memory(&fixture.bot.id, |path| {
            let old_copy = fs::read_to_string(path).unwrap();

            let second_editor = fixture.store.edit_memory(&fixture.bot.id, |_| Ok(()));
            assert!(
                second_editor
                    .unwrap_err()
                    .to_string()
                    .contains("open in an editor")
            );
            let undo = fixture.store.undo_note(&fixture.bot.id, 2);
            assert!(undo.unwrap_err().to_string().contains("open in an editor"));

            fixture
                .store
                .add_note(&fixture.bot.id, Author::Bot, "learned live", 3)
                .unwrap();

            fs::write(path, format!("{old_copy}Owner edit\n")).unwrap();
            Ok(())
        })
        .unwrap();

    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].line, "- learned live");
    assert_eq!(fixture.read_memory(), "Old\nOwner edit\n- learned live\n");
}

#[test]
fn a_bot_cannot_add_when_already_over_limit_but_crossing_is_allowed() {
    let fixture = Fixture::new();
    fixture.set_limit(10);
    fs::write(fixture.memory_path(), "123456").unwrap();

    fixture
        .store
        .add_note(&fixture.bot.id, Author::Bot, "abcd", 1)
        .unwrap();
    assert!(fixture.read_memory().chars().count() > 10);

    let error = fixture
        .store
        .add_note(&fixture.bot.id, Author::Bot, "x", 2)
        .unwrap_err()
        .to_string();
    assert!(error.contains("Memory is full"), "{error}");

    fixture
        .store
        .add_note(&fixture.bot.id, Author::Person, "ok", 3)
        .unwrap();
    assert!(fixture.read_memory().contains("- ok"));
}

#[test]
fn unknown_future_events_and_fields_are_skipped_and_kept_in_the_log() {
    let fixture = Fixture::new();
    let log_path = fixture.bot.dir.join(LOG_FILE);
    let future_line = json!({"event": "archived", "id": "a1", "at": 10}).to_string();
    let added_line = json!({
        "event": "added",
        "id": "n1",
        "at": 20,
        "by": "bot",
        "line": "- kept",
        "source": "chat"
    })
    .to_string();
    fs::write(&log_path, format!("{future_line}\n{added_line}\n")).unwrap();

    let notes = fixture.store.notes(&fixture.bot.id).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].id, "n1");
    assert_eq!(notes[0].line, "- kept");

    fixture
        .store
        .add_note(&fixture.bot.id, Author::Person, "more", 30)
        .unwrap();
    let saved = fs::read_to_string(&log_path).unwrap();
    assert!(saved.contains(&future_line));
    assert!(saved.contains("\"source\":\"chat\""));
}

#[test]
fn remove_last_line_preserves_surrounding_bytes() {
    assert_eq!(
        remove_last_line("a\n- x\nb\n- x\nc\n", "- x").as_deref(),
        Some("a\n- x\nb\nc\n")
    );
    assert_eq!(
        remove_last_line("- a\n- b", "- b").as_deref(),
        Some("- a\n")
    );
    assert_eq!(remove_last_line("- a", "- a").as_deref(), Some(""));
    assert_eq!(remove_last_line("- a\n", "- b"), None);
}

#[test]
fn a_shown_note_is_undone_only_while_it_is_still_the_newest() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let id = &fixture.bot.id;
    let first = store.add_note(id, Author::Person, "first", 10).unwrap();
    let second = store.add_note(id, Author::Bot, "second", 20).unwrap();

    let error = store.undo_shown_note(id, &first.id, 30).unwrap_err();
    assert!(error.to_string().contains("changed since it was shown"));
    assert_eq!(fixture.read_memory(), "- first\n- second\n");

    let undone = store.undo_shown_note(id, &second.id, 40).unwrap();
    assert!(undone.undone);
    assert_eq!(fixture.read_memory(), "- first\n");
    assert!(store.notes(id).unwrap()[1].undone);
}

#[test]
fn a_note_edited_away_does_not_hold_back_the_one_before_it() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let id = &fixture.bot.id;
    let first = store.add_note(id, Author::Person, "first", 10).unwrap();
    store.add_note(id, Author::Bot, "second", 20).unwrap();
    fs::write(fixture.memory_path(), "- first\n").unwrap();

    store.undo_shown_note(id, &first.id, 30).unwrap();

    assert_eq!(fixture.read_memory(), "");
}
