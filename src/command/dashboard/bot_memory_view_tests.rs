use super::*;

fn note(id: &str, by: Author, line: &str, undone: bool) -> Note {
    Note {
        id: id.to_string(),
        at: 0,
        by,
        line: line.to_string(),
        undone,
    }
}

fn shown_as(view: &MemoryView) -> Vec<(&str, Origin, bool)> {
    let rows = view.rows.iter();
    rows.map(|row| (row.text.as_str(), row.origin, row.undone))
        .collect()
}

fn viewed(memory: Option<&str>, notes: &[Note]) -> MemoryView {
    view(memory, 8_000, notes, |_| "today at 11:56".to_string())
}

#[test]
fn logged_notes_come_newest_first_and_the_rest_of_the_file_after_them() {
    let notes = [
        note("a", Author::Person, "- Answer in English.", false),
        note("b", Author::Bot, "- Run the linter first.", false),
        note("c", Author::Bot, "- Use a fixed clock.", true),
    ];
    let memory = "# About atlas\n\n- Answer in English.\n- Run the linter first.\n";
    let view = viewed(Some(memory), &notes);
    assert_eq!(
        shown_as(&view),
        vec![
            ("Use a fixed clock.", Origin::Bot, true),
            ("Run the linter first.", Origin::Bot, false),
            ("Answer in English.", Origin::You, false),
            ("# About atlas", Origin::Unrecorded, false),
        ]
    );
    assert_eq!(view.count(), 3);
    assert_eq!(view.chars, Some(memory.chars().count()));
    assert_eq!(view.undoable.as_deref(), Some("b"));
}

#[test]
fn a_note_the_person_rewrote_is_no_longer_claimed_by_the_log() {
    let notes = [note("a", Author::Bot, "- old words", false)];
    let view = viewed(Some("- new words\n"), &notes);
    assert_eq!(
        shown_as(&view),
        vec![("new words", Origin::Unrecorded, false)]
    );
    assert_eq!(view.undoable, None);
}

#[test]
fn a_repeated_line_belongs_to_the_newest_notes() {
    let notes = [
        note("a", Author::Person, "- same", false),
        note("b", Author::Bot, "- same", false),
    ];
    let view = viewed(Some("- same\n"), &notes);
    assert_eq!(shown_as(&view), vec![("same", Origin::Bot, false)]);
    assert_eq!(view.undoable.as_deref(), Some("b"));
}

#[test]
fn no_memory_and_an_empty_one_differ() {
    assert_eq!(viewed(None, &[]).chars, None);
    assert_eq!(viewed(Some(""), &[]).chars, Some(0));
    assert_eq!(viewed(Some("\n\n"), &[]).count(), 0);
}

#[test]
fn control_characters_of_the_file_are_not_printed() {
    let view = viewed(Some("a\u{1b}[31mred\tx\n"), &[]);
    assert_eq!(view.rows[0].text, "a[31mred    x");
}

#[test]
fn a_day_other_than_today_is_named() {
    let now = "2026-12-30 12:00";
    assert_eq!(when("2026-12-30 11:56", now), "today at 11:56");
    assert_eq!(when("2026-12-28 09:00", now), "2026-12-28 at 09:00");
}
