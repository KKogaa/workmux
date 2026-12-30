use std::path::Path;

use anyhow::{Result, bail};
use clap::{ArgGroup, Args};

use crate::bot_memory::{Author, MEMORY_FILE, Note, Undo};
use crate::bot_start::{self, Caller};
use crate::bot_store::{Bot, BotStore};
use crate::command::bot_chat::{self, ChatStatus};
use crate::command::bot_loop;
use crate::command::bots::{self, ForemanBot, Pick};
use crate::command::config::open_in_editor;
use crate::costs::ledger::now_unix_secs;
use crate::multiplexer::Multiplexer;

#[derive(Args, Debug)]
#[command(group = ArgGroup::new("mode").multiple(false))]
pub struct MemoryArgs {
    /// Name or id
    pub bot: String,
    /// Print the memory text
    #[arg(long, group = "mode")]
    pub print: bool,
    /// Show notes saved through workmux
    #[arg(long, group = "mode")]
    pub log: bool,
    /// Save a one-line note to the bot's memory
    #[arg(long, value_name = "TEXT", group = "mode")]
    pub add: Option<String>,
    /// Remove the last note saved through workmux
    #[arg(long, group = "mode")]
    pub undo: bool,
}

enum Mode {
    Edit,
    Print,
    Log,
    Add(String),
    Undo,
}

impl Mode {
    fn from_args(args: &MemoryArgs) -> Self {
        if args.print {
            Self::Print
        } else if args.log {
            Self::Log
        } else if let Some(text) = &args.add {
            Self::Add(text.clone())
        } else if args.undo {
            Self::Undo
        } else {
            Self::Edit
        }
    }
}

pub fn run(
    mux: &dyn Multiplexer,
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    args: MemoryArgs,
) -> Result<()> {
    let output = execute(
        mux,
        store,
        foremen,
        args,
        || bot_start::caller(mux),
        open_in_editor,
        now_unix_secs(),
    )?;
    if !output.is_empty() {
        print!("{output}");
    }
    Ok(())
}

fn execute(
    mux: &dyn Multiplexer,
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    args: MemoryArgs,
    caller: impl FnOnce() -> Result<Caller>,
    open: impl FnOnce(&Path) -> Result<()>,
    now: u64,
) -> Result<String> {
    let id = match bots::pick(store, foremen, &args.bot)? {
        Pick::Chat(id) => id,
        Pick::Foreman(_) => {
            bail!(
                "'{}' is a foreman bot: it has no chat, so it has no memory",
                args.bot
            )
        }
    };
    match Mode::from_args(&args) {
        Mode::Print => Ok(store.load(&id)?.memory.unwrap_or_default()),
        Mode::Log => Ok(format_log(&store.notes(&id)?)),
        Mode::Add(text) => {
            let author = add_author(caller, &id)?;
            let note = store.add_note(&id, author, &text, now)?;
            let mut out = format!("Saved note: {}\n", note.line);
            let bot = store.load(&id)?;
            if let Some(memory) = &bot.memory {
                let chars = memory.chars().count();
                if chars > bot.memory_limit.get() {
                    out.push_str(&format!(
                        "Warning: memory is over its limit ({} of {} characters).\n",
                        format_count(chars),
                        format_count(bot.memory_limit.get())
                    ));
                }
            }
            Ok(out)
        }
        Mode::Undo => {
            require_person(caller, "undo a bot's memory")?;
            Ok(format!("{}\n", format_undo(store.undo_note(&id, now)?)))
        }
        Mode::Edit => {
            require_person(caller, "edit a bot's memory")?;
            let restored = store.edit_memory(&id, open)?;
            let mut out = String::new();
            for note in restored {
                out.push_str(&format!(
                    "Restored note saved by the bot during edit: {}\n",
                    note.line
                ));
            }
            let bot = store.load(&id)?;
            let status = bot_chat::statuses(mux, std::slice::from_ref(&bot)).remove(&bot.id);
            if matches!(status, Some(ChatStatus::Running { .. })) {
                out.push_str("Its chat reads this the next time it starts.\n");
            }
            Ok(out)
        }
    }
}

fn require_person(caller: impl FnOnce() -> Result<Caller>, action: &str) -> Result<()> {
    match caller()? {
        Caller::Person => Ok(()),
        _ => bail!("Only a person can {action}. Ask them to run this in their own terminal."),
    }
}

fn add_author(caller: impl FnOnce() -> Result<Caller>, id: &str) -> Result<Author> {
    match caller()? {
        Caller::Person => Ok(Author::Person),
        Caller::Chat { bot_id, .. } if bot_id == id => Ok(Author::Bot),
        Caller::Chat { .. } => bail!("A bot can only add notes to its own memory"),
        Caller::Work { .. } => bail!("Work started by a bot can't write to the bot's memory"),
    }
}

fn format_undo(undo: Undo) -> String {
    match undo {
        Undo::Removed(note) => format!("Undid note: {}", note.line),
        Undo::AlreadyGone(note) => {
            format!(
                "Marked note undone (its line was already changed or removed): {}",
                note.line
            )
        }
        Undo::Nothing => "No notes to undo.".to_string(),
    }
}

fn format_log(notes: &[Note]) -> String {
    if notes.is_empty() {
        return "No saved notes.\n".to_string();
    }
    let mut out = String::new();
    for note in notes {
        let who = match note.by {
            Author::Person => "person",
            Author::Bot => "bot",
        };
        let undone = if note.undone { " (undone)" } else { "" };
        out.push_str(&format!(
            "{}  {who:<6}  {}{undone}\n",
            bot_loop::local_time(note.at),
            note.line
        ));
    }
    out
}

pub(crate) fn describe_line(bot: &Bot) -> Option<String> {
    let memory = bot.memory.as_deref()?;
    let path = bot.dir.join(MEMORY_FILE);
    Some(format!(
        "Memory: {} of {} characters, {}",
        format_count(memory.chars().count()),
        format_count(bot.memory_limit.get()),
        path.display()
    ))
}

pub(crate) fn format_count(n: usize) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
#[path = "bot_memory_tests.rs"]
mod tests;
