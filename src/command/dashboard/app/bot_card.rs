//! Answers the question of a chat bot from its card. An answer can allow a deletion, so a key
//! pressed for something else must never count as one.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::Context as _;

use super::App;
use super::bots::BotsState;
use crate::bot_answer::{self, CardAnswer, NotAnswered, Offer, Saved};
use crate::bot_rules::{Place, Rule};
use crate::bot_start::refuse_bots;
use crate::bot_store::BotStore;
use crate::command::dashboard::bots::{self, Asker, Question};
use crate::command::dashboard::keymap::Context;
use crate::dialog::Dialog;
use crate::multiplexer::{AgentStatus, Multiplexer};
use crate::util::with_tilde;

/// How long a question must be in view before a key can answer it.
// lint-allow(hardcoded-limit): a safety rule, not a preference
const READ_TIME: Duration = Duration::from_secs(1);

/// A chat's question that the last frame drew in full, where its keys answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardOnScreen {
    pub pane_id: String,
    pub dialog_id: String,
    pub offer: Option<Offer>,
    pub reading: Reading,
}

/// How far the person is with the question. Times count from when a frame was on the screen, so a
/// key that waited while the dashboard was busy is known to be older than the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// No frame with the question is on the screen yet.
    New,
    InView(Instant),
    /// In view for long enough. The next frame draws the keys as working.
    Read,
    /// The keys are drawn as working since then.
    Answers(Instant),
}

impl CardOnScreen {
    fn shows(&self, pane_id: &str, dialog: &Dialog, offer: Option<&Offer>) -> bool {
        self.pane_id == pane_id && self.dialog_id == dialog.id() && self.offer.as_ref() == offer
    }

    pub fn has_working_keys(&self) -> bool {
        matches!(self.reading, Reading::Read | Reading::Answers(_))
    }
}

impl BotsState {
    /// The dialog that the keys of the card would answer.
    fn answerable(&self) -> Option<(&str, &Dialog)> {
        let question = self.card_question()?;
        let dialog = question.dialog.as_ref()?;
        (question.asker == Asker::Chat).then_some((question.pane_id.as_str(), dialog))
    }

    pub(super) fn store(&self) -> Option<BotStore> {
        self.state_dir.as_deref().map(BotStore::new)
    }

    pub(super) fn asking_chats(&self) -> HashMap<String, String> {
        let asks = |question: &&Question| question.asker == Asker::Chat;
        self.nodes
            .iter()
            .flat_map(|bot| {
                bot.questions
                    .iter()
                    .filter(asks)
                    .map(|q| (&q.pane_id, &bot.id))
            })
            .map(|(pane_id, bot_id)| (pane_id.clone(), bot_id.clone()))
            .collect()
    }

    pub fn offer(&self, question: &Question) -> Option<&Offer> {
        self.offers.get(&question.pane_id)
    }

    pub fn saved_card(&self) -> Option<&Saved> {
        let (bot_id, saved) = self.saved_card.as_ref()?;
        (self.selected_bot()?.id == *bot_id).then_some(saved)
    }

    pub(super) fn forget_older_saved_card(&mut self) {
        let asks_again = self.saved_card.as_ref().is_some_and(|(bot_id, _)| {
            let bot = self.bot_by_id(bot_id);
            let mut questions = bot.into_iter().flat_map(|bot| &bot.questions);
            questions.any(|q| q.asker == Asker::Chat && (q.dialog.is_some() || q.trust))
        });
        if asks_again {
            self.saved_card = None;
        }
    }

    /// Why the last answer to this question was not sent.
    pub fn card_error(&self, question: &Question) -> Option<&str> {
        let dialog = question.dialog.as_ref()?;
        let (dialog_id, reason) = self.card_error.as_ref()?;
        (*dialog_id == dialog.id()).then_some(reason.as_str())
    }
}

fn key_of(answer: &CardAnswer) -> char {
    match answer {
        CardAnswer::AllowOnce => 'y',
        CardAnswer::AlwaysAllow(_) => 'a',
        CardAnswer::Deny => 'n',
    }
}

fn sent_words(answer: &CardAnswer) -> Option<&'static str> {
    match answer {
        CardAnswer::AllowOnce => Some("Allowed once"),
        CardAnswer::Deny => Some("Denied"),
        CardAnswer::AlwaysAllow(_) => None,
    }
}

pub fn exact_words(rule: &Rule) -> String {
    let what = if rule.covers.is_command() {
        "this exact command"
    } else {
        "exactly this"
    };
    format!("{what} {}", place_words(&rule.place))
}

fn place_words(place: &Place) -> String {
    match place {
        Place::Everywhere => "everywhere".to_string(),
        Place::Projects(projects) => {
            let projects: Vec<String> = projects.iter().map(|path| with_tilde(path)).collect();
            format!("in {}", projects.join(", "))
        }
        Place::Folder(folder) => format!("in {}", with_tilde(folder)),
    }
}

pub fn replaced_words(saved: &Saved) -> Option<String> {
    let gone = saved.replaced.as_ref()?;
    let place = place_words(&gone.place);
    Some(format!(
        "The list was full, so your oldest allow rule is gone: {} {place}.",
        gone.covers
    ))
}

fn error_words(error: &NotAnswered) -> String {
    let NotAnswered::SavedNotSent(saved, reason) = error else {
        return format!("Not sent: {error}");
    };
    let rule = exact_words(&saved.rule);
    let saved_words = format!("The rule is saved, so this bot won't ask again for {rule}.");
    let not_sent = format!("But the answer was not sent: {reason}");
    [Some(saved_words), replaced_words(saved), Some(not_sent)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a frame that draws `question` in full leaves on the screen. Reading goes on only when the
/// frame before, `seen`, showed the same dialog.
pub fn card_on_screen(
    question: &Question,
    offer: Option<&Offer>,
    seen: Option<&CardOnScreen>,
) -> Option<CardOnScreen> {
    let dialog = question.dialog.as_ref()?;
    if question.asker != Asker::Chat {
        return None;
    }
    let seen = seen.filter(|card| card.shows(&question.pane_id, dialog, offer));
    Some(CardOnScreen {
        pane_id: question.pane_id.clone(),
        dialog_id: dialog.id(),
        offer: offer.cloned(),
        reading: seen.map_or(Reading::New, |card| card.reading),
    })
}

impl App {
    /// The keys of the card work: nothing covers it, and they don't go anywhere else.
    pub fn card_has_the_keys(&self) -> bool {
        let context = self.keymap_context();
        matches!(context, Context::BotsNormal | Context::BotChatNormal) && !self.has_modal()
    }

    /// A card that was covered, or lost the keys, has to be read again.
    pub fn forget_covered_card(&mut self) {
        if !self.card_has_the_keys() {
            self.bots.card = None;
        }
    }

    /// Counts the time a question is in view. Call it when a frame has reached the screen. It
    /// starts again while the dashboard's own window is hidden.
    pub fn card_was_drawn(&mut self, now: Instant) {
        let Some(card) = &mut self.bots.card else {
            return;
        };
        if !is_on_display(self.mux.as_ref()) {
            card.reading = Reading::New;
            return;
        }
        card.reading = match card.reading {
            Reading::New => Reading::InView(now),
            Reading::InView(since) if now.saturating_duration_since(since) >= READ_TIME => {
                Reading::Read
            }
            Reading::Read => Reading::Answers(now),
            reading @ (Reading::InView(_) | Reading::Answers(_)) => reading,
        };
    }

    pub(super) fn always_allow_card(&mut self) {
        let drawn = self.bots.card.as_ref().and_then(|card| card.offer.as_ref());
        if let Some(Offer::Always(rule)) = drawn {
            self.answer_card(CardAnswer::AlwaysAllow(rule.clone()));
        }
    }

    pub(super) fn answer_card(&mut self, answer: CardAnswer) {
        let Some((pane_id, dialog)) = self.bots.answerable() else {
            return;
        };
        if answer == CardAnswer::Deny && dialog.deny_key().is_none() {
            return;
        }
        let (pane_id, dialog) = (pane_id.to_string(), dialog.clone());
        let offer = self.bots.offers.get(&pane_id);
        let Some(card) = &mut self.bots.card else {
            return;
        };
        let key_read_at = self.key_read_at;
        let is_read = matches!(card.reading, Reading::Answers(since) if key_read_at > since);
        if !is_read || !card.shows(&pane_id, &dialog, offer) {
            card.reading = Reading::New;
            self.say(format!("Read it first, then press {}", key_of(&answer)));
            return;
        }
        self.bots.card = None;
        self.bots.card_error = None;
        self.send_answer(&pane_id, &dialog, &answer);
    }

    fn send_answer(&mut self, pane_id: &str, dialog: &Dialog, answer: &CardAnswer) {
        let Some(bot_id) = self.bots.selected_bot().map(|bot| bot.id.clone()) else {
            return;
        };
        let mux = self.mux.as_ref();
        let store = self.bots.store();
        let mut chats = self.bots.loaded.iter_mut().flat_map(|l| &mut l.chat_agents);
        let Some(chat) = chats.find(|agent| agent.pane_id == pane_id) else {
            self.say("Not sent: the chat is no longer open");
            return;
        };
        let sent = refuse_bots(mux, "answer a bot's question")
            .and_then(|()| store.context("Could not find the state directory"))
            .map_err(|error| NotAnswered::NotSent(format!("{error:#}")))
            .and_then(|store| {
                let now = bots::now_secs();
                bot_answer::answer(mux, &store, &bot_id, chat, dialog, answer, now)
            });
        match sent {
            Ok(saved) => {
                chat.status = Some(AgentStatus::Working);
                self.bots.dialogs.remove(pane_id);
                self.bots.offers.remove(pane_id);
                self.bots.rebuild();
                self.bots.saved_card = saved.map(|saved| (bot_id, saved));
                if let Some(words) = sent_words(answer) {
                    self.say(words);
                }
            }
            Err(NotAnswered::Changed) => {
                self.read_bot_dialogs();
                self.say("Not sent: the question changed or closed");
            }
            Err(error) => {
                let words = error_words(&error);
                self.bots.card_error = Some((dialog.id(), words.clone()));
                self.read_bot_dialogs();
                if self.bots.dialogs.get(pane_id) != Some(dialog) {
                    self.say(words);
                }
            }
        }
    }

    /// Takes away the card of a question that is gone, and says so when the chat went on with it.
    pub(super) fn notice_answered_card(&mut self) {
        let Some(card) = &self.bots.card else {
            return;
        };
        let pane_id = &card.pane_id;
        if self.bots.dialogs.contains_key(pane_id) {
            return;
        }
        let mut chats = self.bots.loaded.iter().flat_map(|l| &l.chat_agents);
        let chat = chats.find(|agent| agent.pane_id == *pane_id);
        let went_on = chat.is_some_and(|chat| chat.status != Some(AgentStatus::Waiting));
        self.bots.card = None;
        if went_on {
            self.say("Answered in the chat");
        }
    }
}

/// Someone can see the dashboard. Outside a pane, such as in a popup, it is always in view.
fn is_on_display(mux: &dyn Multiplexer) -> bool {
    let pane_id = mux.current_pane_id();
    pane_id.is_none_or(|pane_id| mux.pane_is_on_display(&pane_id))
}

#[cfg(test)]
#[path = "bot_card_tests.rs"]
mod tests;
