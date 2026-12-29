//! Answers the question of a chat bot from its card. An answer can allow a deletion, so a key
//! pressed for something else must never count as one.

use std::time::{Duration, Instant};

use super::App;
use super::bots::BotsState;
use crate::command::dashboard::bots::{Asker, Question};
use crate::command::dashboard::keymap::Context;
use crate::dialog::{self, Answer, Dialog, NotSent};
use crate::multiplexer::{AgentStatus, Multiplexer};

/// How long a question must be in view before a key can answer it.
// lint-allow(hardcoded-limit): a safety rule, not a preference
const READ_TIME: Duration = Duration::from_secs(1);

/// A chat's question that the last frame drew in full, where its keys answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardOnScreen {
    pub pane_id: String,
    pub dialog_id: String,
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
    fn shows(&self, pane_id: &str, dialog: &Dialog) -> bool {
        self.pane_id == pane_id && self.dialog_id == dialog.id()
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

    /// Why the last answer to this question was not sent.
    pub fn card_error(&self, question: &Question) -> Option<&str> {
        let dialog = question.dialog.as_ref()?;
        let (dialog_id, reason) = self.card_error.as_ref()?;
        (*dialog_id == dialog.id()).then_some(reason.as_str())
    }
}

/// The key of an answer, and what to say once it is sent.
fn key_and_result(answer: Answer) -> (&'static str, &'static str) {
    match answer {
        Answer::AllowOnce => ("y", "Allowed once"),
        Answer::Deny => ("n", "Denied"),
    }
}

/// What a frame that draws `question` in full leaves on the screen. Reading goes on only when the
/// frame before, `seen`, showed the same dialog.
pub fn card_on_screen(question: &Question, seen: Option<&CardOnScreen>) -> Option<CardOnScreen> {
    let dialog = question.dialog.as_ref()?;
    if question.asker != Asker::Chat {
        return None;
    }
    let seen = seen.filter(|card| card.shows(&question.pane_id, dialog));
    Some(CardOnScreen {
        pane_id: question.pane_id.clone(),
        dialog_id: dialog.id(),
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

    pub(super) fn answer_card(&mut self, answer: Answer) {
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
        let key_read_at = self.key_read_at;
        let is_read = matches!(card.reading, Reading::Answers(since) if key_read_at > since);
        if !is_read || !card.shows(&pane_id, &dialog) {
            card.reading = Reading::New;
            let (key, _) = key_and_result(answer);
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
                let (_, result) = key_and_result(answer);
                self.say(result);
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
