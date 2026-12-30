use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bot_rules::{Asked, ToolUse};
use crate::bot_store::BotStore;
use crate::dialog::Dialog;
use crate::multiplexer::types::ChatPane;
use crate::state::TurnFrom;
use crate::util::write_atomic_durable;

const QUESTIONS_FILE: &str = "questions.json";
const BASH_TITLE: &str = "Bash command";
// lint-allow(hardcoded-limit): the agreed cap on the open questions kept for one bot
const MAX_QUESTIONS: usize = 16;
// lint-allow(hardcoded-limit): how long an answered question may stay on the screen before it counts as asked again
const REDRAW_SECS: u64 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AskedQuestion {
    pub(crate) pane_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) asked_at: u64,
    pub(crate) tool: String,
    pub(crate) input: Value,
    pub(crate) cwd: PathBuf,
    pub(crate) turn: Option<TurnFrom>,
}

impl AskedQuestion {
    pub(crate) fn asked(&self) -> Asked<'_> {
        Asked {
            tool: &self.tool,
            input: &self.input,
            cwd: &self.cwd,
        }
    }

    fn is_call(&self, tool: &str, input: &Value) -> bool {
        ToolUse::of(&self.tool, &self.input) == ToolUse::of(tool, input)
    }

    fn is_from(&self, chat: &ChatPane) -> bool {
        let sessions = self.session_id.as_ref().zip(chat.session_id.as_ref());
        self.pane_id == chat.pane_id && sessions.is_none_or(|(asked, open)| asked == open)
    }

    fn is_shown_by(&self, dialog: &Dialog, is_only_one: bool) -> bool {
        if self.tool == "Bash" {
            let is_bash = dialog
                .detail
                .first()
                .is_some_and(|title| title.starts_with(BASH_TITLE));
            let command = self.asked().command().map(without_spaces);
            let shown = dialog.command.as_deref().map(without_spaces);
            return is_bash
                && command.is_some_and(|command| !command.is_empty() && shown == Some(command));
        }
        is_only_one && {
            let shown = words(&format!("{} {}", dialog.question, dialog.detail.join(" ")));
            let tool = match self.tool.as_str() {
                "WebFetch" => "fetch",
                tool => tool.trim_start_matches("mcp__"),
            };
            words(tool).is_subset(&shown) && words_of(&self.input).is_subset(&shown)
        }
    }
}

fn without_spaces(text: &str) -> String {
    text.split_whitespace().collect()
}

fn words(text: &str) -> BTreeSet<String> {
    text.split(|letter: char| !letter.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn words_of(input: &Value) -> BTreeSet<String> {
    match input {
        Value::Object(fields) => fields
            .iter()
            .flat_map(|(name, value)| words(name).into_iter().chain(words_of(value)))
            .collect(),
        Value::Array(values) => values.iter().flat_map(words_of).collect(),
        Value::String(text) => words(text),
        other => words(&other.to_string()),
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Questions {
    #[serde(default)]
    open: Vec<AskedQuestion>,
    #[serde(default)]
    answered: Option<Answered>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Answered {
    dialog_id: String,
    at: u64,
}

impl Questions {
    fn read_or_new(bot_dir: &Path) -> Self {
        Self::read(bot_dir).unwrap_or_else(|error| {
            tracing::warn!(%error, "starting the bot's open questions again");
            Self::default()
        })
    }

    fn read(bot_dir: &Path) -> Result<Self> {
        let path = bot_dir.join(QUESTIONS_FILE);
        match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("Failed to parse {}", path.display())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("Failed to read {}", path.display())),
        }
    }

    fn save(&self, bot_dir: &Path) -> Result<()> {
        let path = bot_dir.join(QUESTIONS_FILE);
        if *self == Self::default() {
            return fs::remove_file(&path)
                .or_else(|error| match error.kind() {
                    ErrorKind::NotFound => Ok(()),
                    _ => Err(error),
                })
                .with_context(|| format!("Failed to remove {}", path.display()));
        }
        write_atomic_durable(&path, &serde_json::to_vec(self)?)
    }
}

fn change(store: &BotStore, bot_id: &str, change: impl FnOnce(&mut Questions)) -> Result<()> {
    let _lock = store.lock()?;
    let dir = store.dir(bot_id);
    let mut questions = Questions::read_or_new(&dir);
    change(&mut questions);
    questions.save(&dir)
}

pub(crate) fn remember(store: &BotStore, bot_id: &str, question: AskedQuestion) -> Result<()> {
    change(store, bot_id, |questions| {
        questions.answered = None;
        questions.open.retain(|open| {
            !(open.is_call(&question.tool, &question.input) && open.cwd == question.cwd)
        });
        questions.open.push(question);
        let extra = questions.open.len().saturating_sub(MAX_QUESTIONS);
        questions.open.drain(..extra);
    })
}

pub(crate) fn forget(store: &BotStore, pane_id: &str, call: Option<(&str, &Value)>) -> Result<()> {
    let is_over = |question: &AskedQuestion| {
        question.pane_id == pane_id
            && call.is_none_or(|(tool, input)| question.is_call(tool, input))
    };
    store
        .ids()?
        .iter()
        .filter(|bot_id| {
            Questions::read(&store.dir(bot_id)).is_ok_and(|saved| saved.open.iter().any(is_over))
        })
        .try_for_each(|bot_id| {
            change(store, bot_id, |questions| {
                questions.open.retain(|question| !is_over(question));
            })
        })
}

pub(crate) fn on_screen(
    store: &BotStore,
    bot_id: &str,
    chat: &ChatPane,
    dialog: &Dialog,
) -> Result<Option<AskedQuestion>> {
    let mut open = Questions::read(&store.dir(bot_id))?.open;
    open.retain(|question| question.is_from(chat));
    let is_only_one = open.len() == 1;
    open.retain(|question| question.is_shown_by(dialog, is_only_one));
    Ok(open.pop().filter(|_| open.is_empty()))
}

pub(crate) fn is_answered(store: &BotStore, bot_id: &str, dialog: &Dialog, now: u64) -> bool {
    let answered = Questions::read_or_new(&store.dir(bot_id)).answered;
    answered.is_some_and(|answered| {
        answered.dialog_id == dialog.id() && now.saturating_sub(answered.at) < REDRAW_SECS
    })
}

pub(crate) fn mark_answered(
    store: &BotStore,
    bot_id: &str,
    dialog: &Dialog,
    now: u64,
) -> Result<()> {
    change(store, bot_id, |questions| {
        questions.answered = Some(Answered {
            dialog_id: dialog.id(),
            at: now,
        });
    })
}

pub(crate) fn unmark_answered(store: &BotStore, bot_id: &str) -> Result<()> {
    change(store, bot_id, |questions| questions.answered = None)
}

#[cfg(test)]
#[path = "bot_question_tests.rs"]
mod tests;
