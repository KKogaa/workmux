use std::collections::HashSet;

use crate::bot_memory::{self, Author, Note};
use crate::bot_store::Bot;
use crate::command::bot_loop;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryView {
    /// The size of the memory file, or None for a bot without one.
    pub chars: Option<usize>,
    pub limit: usize,
    pub rows: Vec<NoteRow>,
    /// The row that undo would remove.
    pub undoable: Option<String>,
    pub log_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    You,
    Bot,
    Unrecorded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRow {
    pub id: String,
    pub line: String,
    pub text: String,
    pub origin: Origin,
    /// When the log says it was saved.
    pub at: Option<String>,
    pub undone: bool,
}

impl MemoryView {
    pub fn count(&self) -> usize {
        self.rows.iter().filter(|row| !row.undone).count()
    }
}

pub fn load(bot: &Bot, now: u64) -> MemoryView {
    let (notes, log_error) = match bot_memory::saved_notes(&bot.dir) {
        Ok(notes) => (notes, None),
        Err(error) => (Vec::new(), Some(format!("{error:#}"))),
    };
    let now = bot_loop::local_time(now);
    let at = |note: &Note| when(&bot_loop::local_time(note.at), &now);
    MemoryView {
        log_error,
        ..view(bot.memory.as_deref(), bot.memory_limit.get(), &notes, at)
    }
}

/// The notes of the log, newest first, then the lines the log has no record of, in file order.
pub fn view(
    memory: Option<&str>,
    limit: usize,
    notes: &[Note],
    at: impl Fn(&Note) -> String,
) -> MemoryView {
    let text = memory.unwrap_or_default();
    let held = bot_memory::held_lines(notes, text);
    let recorded = notes
        .iter()
        .zip(&held)
        .rev()
        .filter(|(note, line)| note.undone || line.is_some())
        .map(|(note, _)| NoteRow {
            id: note.id.clone(),
            line: note.line.clone(),
            text: shown(&note.line),
            origin: match note.by {
                Author::Person => Origin::You,
                Author::Bot => Origin::Bot,
            },
            at: Some(at(note)),
            undone: note.undone,
        });
    let claimed: HashSet<usize> = held.iter().flatten().copied().collect();
    let unrecorded = text
        .lines()
        .enumerate()
        .filter(|(index, line)| !claimed.contains(index) && !line.trim().is_empty())
        .map(|(index, line)| NoteRow {
            id: format!("line-{index}"),
            line: line.to_string(),
            text: shown(line),
            origin: Origin::Unrecorded,
            at: None,
            undone: false,
        });
    MemoryView {
        chars: memory.map(|text| text.chars().count()),
        limit,
        rows: recorded.chain(unrecorded).collect(),
        undoable: bot_memory::newest_held(notes, text).map(|note| note.id.clone()),
        log_error: None,
    }
}

/// A line as the screen prints it: without its list mark, and with no control characters, which a
/// hand-written file can hold.
fn shown(line: &str) -> String {
    let line = line.strip_prefix("- ").unwrap_or(line);
    let spaced = line.replace('\t', "    ");
    spaced.chars().filter(|ch| !ch.is_control()).collect()
}

/// `at` and `now` as `<date> <time>`.
fn when(at: &str, now: &str) -> String {
    let today = now.split_once(' ').map(|(date, _)| date);
    match at.split_once(' ') {
        Some((date, time)) if Some(date) == today => format!("today at {time}"),
        Some((date, time)) => format!("{date} at {time}"),
        None => at.to_string(),
    }
}

#[cfg(test)]
#[path = "bot_memory_view_tests.rs"]
mod tests;
