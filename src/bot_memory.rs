use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::num::NonZeroUsize;
use std::path::Path;

use anyhow::{Context, Result, bail};
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::bot_store::{BotStore, new_id};
use crate::util::write_atomic_durable;

pub const MEMORY_FILE: &str = "memory.md";
const LOG_FILE: &str = "memory-log.jsonl";
const EDIT_LOCK_FILE: &str = "memory-edit.lock";
// lint-allow(hardcoded-limit): the default when a bot has no limit of its own; `workmux bot edit --memory-limit` changes it
pub const DEFAULT_MEMORY_LIMIT: NonZeroUsize = NonZeroUsize::new(8_000).unwrap();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Author {
    Person,
    Bot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: String,
    pub at: u64,
    pub by: Author,
    pub line: String,
    pub undone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undo {
    Removed(Note),
    AlreadyGone(Note),
    Nothing,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
enum Entry {
    Added {
        id: String,
        at: u64,
        by: Author,
        line: String,
        #[serde(flatten)]
        unknown_fields: Map<String, Value>,
    },
    Undone {
        id: String,
        at: u64,
        #[serde(flatten)]
        unknown_fields: Map<String, Value>,
    },
}

impl BotStore {
    pub fn add_note(&self, id: &str, by: Author, text: &str, now: u64) -> Result<Note> {
        let _lock = self.lock()?;
        let record = self.record(id)?;
        let limit = record.memory_limit();
        let line = note_line(text, limit)?;
        let dir = self.dir(id);
        let memory_path = dir.join(MEMORY_FILE);
        let current = read_memory(&memory_path)?.unwrap_or_default();
        let current_chars = current.chars().count();
        if by == Author::Bot && current_chars > limit.get() {
            bail!(
                "Memory is full ({current_chars} of {limit} characters). Tell the person to \
                 shorten it or raise the limit with `workmux bot edit {} --memory-limit N`.",
                record.name
            );
        }
        let note = Note {
            id: new_id()?,
            at: now,
            by,
            line,
            undone: false,
        };
        let entry = Entry::Added {
            id: note.id.clone(),
            at: note.at,
            by: note.by,
            line: note.line.clone(),
            unknown_fields: Map::new(),
        };
        append_entry(&dir.join(LOG_FILE), &entry)?;
        append_lines(&memory_path, &current, &[note.line.as_str()])?;
        Ok(note)
    }

    pub fn undo_note(&self, id: &str, now: u64) -> Result<Undo> {
        let _lock = self.lock()?;
        self.record(id)?;
        let dir = self.dir(id);
        let _edit_lock = lock_editor_nonblock(&dir)?;
        let log_path = dir.join(LOG_FILE);
        let notes = read_notes(&log_path)?;
        let Some(mut target) = notes.iter().rev().find(|note| !note.undone).cloned() else {
            return Ok(Undo::Nothing);
        };
        let memory_path = dir.join(MEMORY_FILE);
        let current = read_memory(&memory_path)?.unwrap_or_default();
        let updated = remove_last_line(&current, &target.line);
        if let Some(updated) = &updated {
            write_atomic_durable(&memory_path, updated.as_bytes())?;
        }
        append_entry(&log_path, &undone_entry(&target.id, now))?;
        target.undone = true;
        Ok(if updated.is_some() {
            Undo::Removed(target)
        } else {
            Undo::AlreadyGone(target)
        })
    }

    /// Undoes `note_id` only while it is still the newest saved note the memory holds, so a note
    /// saved since the person looked is never removed in its place.
    pub fn undo_shown_note(&self, id: &str, note_id: &str, now: u64) -> Result<Note> {
        let _lock = self.lock()?;
        self.record(id)?;
        let dir = self.dir(id);
        let _edit_lock = lock_editor_nonblock(&dir)?;
        let notes = saved_notes(&dir)?;
        let memory_path = dir.join(MEMORY_FILE);
        let current = read_memory(&memory_path)?.unwrap_or_default();
        let target = newest_held(&notes, &current).filter(|note| note.id == note_id);
        let Some(mut target) = target.cloned() else {
            bail!("The memory changed since it was shown. Look again, then undo");
        };
        let Some(updated) = remove_last_line(&current, &target.line) else {
            bail!("The note is no longer in the memory");
        };
        write_atomic_durable(&memory_path, updated.as_bytes())?;
        append_entry(&dir.join(LOG_FILE), &undone_entry(&target.id, now))?;
        target.undone = true;
        Ok(target)
    }

    pub fn notes(&self, id: &str) -> Result<Vec<Note>> {
        let _lock = self.lock()?;
        self.record(id)?;
        saved_notes(&self.dir(id))
    }

    pub fn edit_memory(
        &self,
        id: &str,
        open: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Vec<Note>> {
        let dir = self.dir(id);
        let memory_path = dir.join(MEMORY_FILE);
        let log_path = dir.join(LOG_FILE);
        let (_edit_lock, log_start) = {
            let _lock = self.lock()?;
            self.record(id)?;
            let edit_lock = lock_editor_nonblock(&dir)?;
            if !memory_path.exists() {
                write_atomic_durable(&memory_path, b"")?;
            }
            let log_start = read_notes(&log_path)?.len();
            (edit_lock, log_start)
        };
        open(&memory_path)?;
        let _lock = self.lock()?;
        let notes = read_notes(&log_path)?;
        let current = read_memory(&memory_path)?.unwrap_or_default();
        let restored = missing_bot_notes(notes.get(log_start..).unwrap_or(&[]), &current);
        if !restored.is_empty() {
            let lines: Vec<&str> = restored.iter().map(|note| note.line.as_str()).collect();
            append_lines(&memory_path, &current, &lines)?;
        }
        Ok(restored)
    }
}

pub(crate) fn read_memory(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Failed to read {}", path.display())),
    }
}

pub(crate) fn saved_notes(dir: &Path) -> Result<Vec<Note>> {
    read_notes(&dir.join(LOG_FILE))
}

/// For each note, the line of the memory that holds it. Newer notes claim the later lines, as undo
/// removes the last one.
pub(crate) fn held_lines(notes: &[Note], memory: &str) -> Vec<Option<usize>> {
    let mut free: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, line) in memory.lines().enumerate() {
        free.entry(line).or_default().push(index);
    }
    let mut held: Vec<Option<usize>> = notes
        .iter()
        .rev()
        .map(|note| {
            let lines = free.get_mut(note.line.as_str()).filter(|_| !note.undone);
            lines.and_then(Vec::pop)
        })
        .collect();
    held.reverse();
    held
}

pub(crate) fn newest_held<'a>(notes: &'a [Note], memory: &str) -> Option<&'a Note> {
    let held = held_lines(notes, memory);
    let mut newest_first = notes.iter().zip(held).rev();
    newest_first.find_map(|(note, line)| line.map(|_| note))
}

fn undone_entry(id: &str, at: u64) -> Entry {
    Entry::Undone {
        id: id.to_string(),
        at,
        unknown_fields: Map::new(),
    }
}

fn note_line(text: &str, limit: NonZeroUsize) -> Result<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        bail!("The note is empty");
    }
    if trimmed.chars().any(char::is_control) {
        bail!("A note must be one line with no line breaks or control characters");
    }
    let line = format!("- {trimmed}");
    let chars = line.chars().count();
    if chars > limit.get() {
        bail!("The note is too long ({chars} characters; limit is {limit})");
    }
    Ok(line)
}

fn lock_editor_nonblock(dir: &Path) -> Result<Flock<File>> {
    let path = dir.join(EDIT_LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
        Ok(lock) => Ok(lock),
        Err((_, Errno::EAGAIN)) => {
            bail!("The memory is open in an editor. Close it first")
        }
        Err((_, errno)) => Err(errno).with_context(|| format!("Failed to lock {}", path.display())),
    }
}

fn append_entry(path: &Path, entry: &Entry) -> Result<()> {
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    file.write_all(&line)
        .with_context(|| format!("Failed to write {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("Failed to sync {}", path.display()))
}

fn append_lines(path: &Path, current: &str, lines: &[&str]) -> Result<()> {
    let mut chunk = String::new();
    if !current.is_empty() && !current.ends_with('\n') {
        chunk.push('\n');
    }
    for line in lines {
        chunk.push_str(line);
        chunk.push('\n');
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    file.write_all(chunk.as_bytes())
        .with_context(|| format!("Failed to write {}", path.display()))?;
    file.sync_all()
        .with_context(|| format!("Failed to sync {}", path.display()))
}

fn read_notes(path: &Path) -> Result<Vec<Note>> {
    let content = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("Failed to read {}", path.display()));
        }
    };
    let mut notes = Vec::new();
    let mut undone_ids = HashSet::new();
    for (index, raw) in content.lines().enumerate() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let line_no = index + 1;
        let value: Value = serde_json::from_str(raw)
            .with_context(|| format!("Failed to parse {}:{}", path.display(), line_no))?;
        let Some(event) = value.get("event").and_then(Value::as_str) else {
            bail!("Missing event in {}:{}", path.display(), line_no);
        };
        if !matches!(event, "added" | "undone") {
            continue;
        }
        let entry: Entry = serde_json::from_value(value)
            .with_context(|| format!("Failed to parse {}:{}", path.display(), line_no))?;
        match entry {
            Entry::Added {
                id, at, by, line, ..
            } => notes.push(Note {
                id,
                at,
                by,
                line,
                undone: false,
            }),
            Entry::Undone { id, .. } => {
                undone_ids.insert(id);
            }
        }
    }
    for note in &mut notes {
        note.undone = undone_ids.contains(&note.id);
    }
    Ok(notes)
}

fn remove_last_line(content: &str, target: &str) -> Option<String> {
    let mut parts: Vec<&str> = content.split_inclusive('\n').collect();
    let index = parts
        .iter()
        .rposition(|part| part.trim_end_matches(['\r', '\n']) == target)?;
    parts.remove(index);
    Some(parts.concat())
}

fn missing_bot_notes(added_during_edit: &[Note], current: &str) -> Vec<Note> {
    let mut present: HashSet<&str> = current.lines().collect();
    added_during_edit
        .iter()
        .filter(|note| note.by == Author::Bot && !note.undone)
        .filter(|note| present.insert(note.line.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
#[path = "bot_memory_tests.rs"]
mod tests;
