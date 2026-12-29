//! Answers the question of a chat bot from its card. An answer can allow a deletion, so a key
//! pressed for something else must never count as one.

use std::time::{Duration, Instant};

use super::App;
use super::bots::BotsState;
use crate::command::dashboard::bots::{Asker, Question};
use crate::command::dashboard::keymap::Context;
use crate::dialog::{self, Answer, Dialog, NotSent};
use crate::multiplexer::AgentStatus;

/// How long a question must be in view before a key can answer it.
// lint-allow(hardcoded-limit): a safety rule, not a preference
const READ_TIME: Duration = Duration::from_secs(1);

/// A chat's question that the last frame drew in full, where its keys answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardOnScreen {
    pub pane_id: String,
    pub dialog_id: String,
    pub since: Instant,
    /// The last frame drew the keys as working.
    pub is_ready: bool,
}

impl CardOnScreen {
    fn shows(&self, pane_id: &str, dialog: &Dialog) -> bool {
        self.pane_id == pane_id && self.dialog_id == dialog.id()
    }
}

impl BotsState {
    /// The dialog that the keys of the card would answer.
    fn answerable(&self) -> Option<(&str, &Dialog)> {
        let question = self.card_question()?;
        let dialog = question.dialog.as_ref()?;
        (question.asker == Asker::Chat).then_some((question.pane_id.as_str(), dialog))
    }

    /// Why the last answer to this question was not sent.
    pub fn card_error(&self, question: &Question) -> Option<&str> {
        let dialog = question.dialog.as_ref()?;
        let (dialog_id, reason) = self.card_error.as_ref()?;
        (*dialog_id == dialog.id()).then_some(reason.as_str())
    }
}

/// What a frame that draws `question` in full leaves on the screen. The time in view goes on
/// only when the frame before, `seen`, showed the same dialog.
pub fn card_on_screen(
    question: &Question,
    seen: Option<&CardOnScreen>,
    now: Instant,
) -> Option<CardOnScreen> {
    let dialog = question.dialog.as_ref()?;
    if question.asker != Asker::Chat {
        return None;
    }
    let seen = seen.filter(|card| card.shows(&question.pane_id, dialog));
    let since = seen.map_or(now, |card| card.since);
    Some(CardOnScreen {
        pane_id: question.pane_id.clone(),
        dialog_id: dialog.id(),
        since,
        is_ready: now.saturating_duration_since(since) >= READ_TIME,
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

    pub(super) fn answer_card(&mut self, answer: Answer, now: Instant) {
        let Some((pane_id, dialog)) = self.bots.answerable() else {
            return;
        };
        if answer == Answer::Deny && dialog.deny_key().is_none() {
            return;
        }
        let (pane_id, dialog) = (pane_id.to_string(), dialog.clone());
        let Some(card) = &mut self.bots.card else {
            return;
        };
        if !card.is_ready || !card.shows(&pane_id, &dialog) {
            card.since = now;
            card.is_ready = false;
            let key = match answer {
                Answer::AllowOnce => "y",
                Answer::Deny => "n",
            };
            self.say(format!("Read it first, then press {key}"));
            return;
        }
        self.bots.card = None;
        self.bots.card_error = None;
        self.send_answer(&pane_id, &dialog, answer);
    }

    fn send_answer(&mut self, pane_id: &str, dialog: &Dialog, answer: Answer) {
        let mut chats = self.bots.loaded.iter_mut().flat_map(|l| &mut l.chat_agents);
        let Some(chat) = chats.find(|agent| agent.pane_id == pane_id) else {
            self.say("Not sent: the chat is no longer open");
            return;
        };
        match dialog::answer(self.mux.as_ref(), chat, dialog, answer) {
            Ok(()) => {
                chat.status = Some(AgentStatus::Working);
                self.bots.dialogs.remove(pane_id);
                self.bots.rebuild();
                let said = match answer {
                    Answer::AllowOnce => "Allowed once",
                    Answer::Deny => "Denied",
                };
                self.say(said);
            }
            Err(NotSent::Changed) => {
                self.read_bot_dialogs();
                self.say("Not sent: the question changed or closed");
            }
            Err(NotSent::Failed(error)) => {
                self.bots.card_error = Some((dialog.id(), format!("{error:#}")));
            }
        }
    }

    /// Says so when the question on the card was answered in the chat itself.
    pub(super) fn notice_answered_card(&mut self) {
        let Some(card) = &self.bots.card else {
            return;
        };
        let pane_id = &card.pane_id;
        let mut chats = self.bots.loaded.iter().flat_map(|l| &l.chat_agents);
        let is_open = chats.any(|agent| agent.pane_id == *pane_id);
        if is_open && !self.bots.dialogs.contains_key(pane_id) {
            self.bots.card = None;
            self.say("Answered in the chat");
        }
    }
}

#[cfg(test)]
#[path = "bot_card_tests.rs"]
mod tests;
