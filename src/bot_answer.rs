use crate::bot_question::{self, AskedQuestion};
use crate::bot_rules::{self, AddedBy, Covers, Place, Rule, RuleAnswer, ToolUse, Verdict, Why};
use crate::bot_store::{Bot, BotStore, new_id};
use crate::codemaxxing::bot_guard;
use crate::costs::ledger::now_unix_secs;
use crate::dialog::{self, Answer, Dialog, NotSent};
use crate::multiplexer::{AgentPane, Multiplexer};
use crate::state::TurnFrom;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardAnswer {
    AllowOnce,
    AlwaysAllow(Rule),
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    Always(Rule),
    AsksFirst(Rule),
    Deletes,
    NoRule,
    BotMessage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub rule: Rule,
    pub count: usize,
    pub replaced: Option<Rule>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NotAnswered {
    Changed,
    NotCoverable,
    NotSaved(String),
    NotSent(String),
    SavedNotSent(Box<Saved>, String),
}

impl From<NotSent> for NotAnswered {
    fn from(error: NotSent) -> Self {
        match error {
            NotSent::Changed => Self::Changed,
            NotSent::Failed(error) => Self::NotSent(format!("{error:#}")),
        }
    }
}

pub fn offer(
    mux: &dyn Multiplexer,
    store: &BotStore,
    bot_id: &str,
    agent: &AgentPane,
    dialog: &Dialog,
) -> Option<Offer> {
    let found = asked_on_screen(mux, store, bot_id, agent, dialog);
    found
        .inspect_err(|error| tracing::warn!(%error, bot_id, "could not read the bot's question"))
        .ok()
        .flatten()
        .and_then(|(question, bot)| offer_for(&question, &bot))
}

fn asked_on_screen(
    mux: &dyn Multiplexer,
    store: &BotStore,
    bot_id: &str,
    agent: &AgentPane,
    dialog: &Dialog,
) -> anyhow::Result<Option<(AskedQuestion, Bot)>> {
    let chat = mux.bot_chat_panes()?.remove(bot_id);
    let Some(chat) = chat.filter(|chat| chat.pane_id == agent.pane_id) else {
        return Ok(None);
    };
    bot_question::on_screen(store, bot_id, &chat, dialog)?
        .map(|question| Ok((question, store.load(bot_id)?)))
        .transpose()
}

fn offer_for(question: &AskedQuestion, bot: &Bot) -> Option<Offer> {
    let cwd = match bot_guard::judge(&question.asked(), &bot.rules) {
        Verdict::Allowed(_) => return None,
        Verdict::AskFirst(rule) => return Some(Offer::AsksFirst(rule.clone())),
        Verdict::Never(Why::Deletes) => return Some(Offer::Deletes),
        Verdict::AskUnreadable | Verdict::Never(_) => return Some(Offer::NoRule),
        Verdict::Coverable => question.cwd.canonicalize(),
    };
    if question.turn == Some(TurnFrom::Bot) {
        return Some(Offer::BotMessage);
    }
    let rule = cwd.ok().map(|folder| Rule {
        id: String::new(),
        answer: RuleAnswer::AlwaysAllow,
        covers: Covers::Exactly(ToolUse::of(&question.tool, &question.input)),
        place: Place::Folder(folder),
        added_at: 0,
        added_by: AddedBy::Button,
    });
    let rule = rule.filter(|rule| rule.check(&bot.repos).is_ok());
    Some(rule.map_or(Offer::NoRule, Offer::Always))
}

pub fn answer(
    mux: &dyn Multiplexer,
    store: &BotStore,
    bot_id: &str,
    agent: &AgentPane,
    seen: &Dialog,
    answer: &CardAnswer,
    now: u64,
) -> Result<Option<Saved>, NotAnswered> {
    answer_once(store, bot_id, seen, now, || {
        let send = |answer| dialog::answer(mux, agent, seen, answer).map_err(NotAnswered::from);
        let read = match answer {
            CardAnswer::AllowOnce => return send(Answer::AllowOnce).map(|()| None),
            CardAnswer::Deny => return send(Answer::Deny).map(|()| None),
            CardAnswer::AlwaysAllow(rule) => rule,
        };
        if dialog::read(mux, agent).as_ref() != Some(seen) {
            return Err(NotAnswered::Changed);
        }
        let (question, bot) = asked_on_screen(mux, store, bot_id, agent, seen)
            .map_err(|error| NotAnswered::NotSaved(format!("{error:#}")))?
            .ok_or(NotAnswered::NotCoverable)?;
        match offer_for(&question, &bot) {
            Some(Offer::Always(rule)) if rule == *read => {}
            Some(Offer::Always(_)) => return Err(NotAnswered::Changed),
            _ => return Err(NotAnswered::NotCoverable),
        }
        let saved = save_rule(store, &bot, read, now)
            .map_err(|error| NotAnswered::NotSaved(format!("{error:#}")))?;
        match send(Answer::AllowOnce) {
            Ok(()) => Ok(Some(saved)),
            Err(error) => Err(NotAnswered::SavedNotSent(
                Box::new(saved),
                error.to_string(),
            )),
        }
    })
}

fn save_rule(store: &BotStore, bot: &Bot, read: &Rule, now: u64) -> anyhow::Result<Saved> {
    let rule = Rule {
        id: new_id()?,
        added_at: now,
        ..read.clone()
    };
    store.change_rules(&bot.id, |rules| {
        let replaced = bot_rules::add_in_place_of_oldest(rules, rule.clone(), &bot.repos)?;
        let count = bot_rules::count(rules, RuleAnswer::AlwaysAllow);
        Ok(Saved {
            rule,
            count,
            replaced,
        })
    })
}

pub fn answer_once<T>(
    store: &BotStore,
    bot_id: &str,
    seen: &Dialog,
    now: u64,
    send: impl FnOnce() -> Result<T, NotAnswered>,
) -> Result<T, NotAnswered> {
    let failed = |error: anyhow::Error| NotAnswered::NotSent(format!("{error:#}"));
    let _lock = store.lock_answers(bot_id).map_err(failed)?;
    if bot_question::is_answered(store, bot_id, seen, now) {
        return Err(NotAnswered::Changed);
    }
    bot_question::mark_answered(store, bot_id, seen, now).map_err(failed)?;
    send().inspect_err(|_| {
        if let Err(error) = bot_question::unmark_answered(store, bot_id) {
            tracing::warn!(%error, bot_id, "could not open the bot's question again");
        }
    })
}

pub fn press_once_in_chat(
    mux: &dyn Multiplexer,
    store: &BotStore,
    pane_id: &str,
    seen: Option<&Dialog>,
    press: impl FnOnce() -> anyhow::Result<()>,
) -> Result<(), NotAnswered> {
    let failed = |error: anyhow::Error| NotAnswered::NotSent(format!("{error:#}"));
    let press = || press().map_err(failed);
    let Some(seen) = seen else {
        return press();
    };
    let chats = mux.bot_chat_panes().map_err(failed)?;
    match chats.iter().find(|(_, chat)| chat.pane_id == pane_id) {
        Some((bot_id, _)) => answer_once(store, bot_id, seen, now_unix_secs(), press),
        None => press(),
    }
}

impl std::fmt::Display for NotAnswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed => f.write_str("the question changed or closed"),
            Self::NotCoverable => f.write_str("no rule can allow this any more"),
            Self::NotSaved(reason) => write!(f, "the rule could not be saved: {reason}"),
            Self::NotSent(reason) | Self::SavedNotSent(_, reason) => f.write_str(reason),
        }
    }
}

#[cfg(test)]
#[path = "bot_answer_tests.rs"]
mod tests;
