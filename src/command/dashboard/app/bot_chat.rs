use std::collections::HashMap;

use super::App;
use super::TriggerJob;
use super::bot_page::OpenedView;
use super::chat::{ChatId, ChatTab, ChatView, capture_keeping_layout};
use crate::command::chat::check_tmux;
use crate::command::dashboard::bots::{ChatPhase, Need};

fn phase(view: &ChatView) -> Option<ChatPhase> {
    match view {
        ChatView::Closed | ChatView::Starting => Some(ChatPhase::Starting),
        ChatView::Failed { .. } => Some(ChatPhase::Failed),
        ChatView::Ended { at, .. } => Some(ChatPhase::Ended { at: *at }),
        ChatView::Running { .. } | ChatView::Unavailable { .. } => None,
    }
}

fn stays_in_the_list(tab: &ChatTab) -> bool {
    tab.view == ChatView::Starting || tab.can_retry()
}

impl App {
    pub fn type_to_chat(&mut self) {
        self.input_mode = self.input_target().is_some();
        self.follow_chat_bottom();
    }

    pub(super) fn open_bot_chat(&mut self, id: String, type_now: bool) {
        if let Some(view) = self.opening_view(&id) {
            let tab = ChatTab {
                view,
                ..ChatTab::default()
            };
            self.bot_chats.insert(id.clone(), tab);
        }
        self.bots.opened = Some(id);
        self.bots.view = OpenedView::Chat;
        self.bots.scroll = 0;
        self.read_bot_dialogs();
        self.refresh_chat();
        self.input_mode = type_now && self.input_target().is_some();
        self.show_chat_phases();
        self.start_missing_updates();
    }

    /// A running chat is only shown, so opening it doesn't start updates that are off.
    fn start_missing_updates(&mut self) {
        let Some(id) = self.bots.opened.clone() else {
            return;
        };
        let cant_wake = self
            .bots
            .bot_by_id(&id)
            .is_some_and(|bot| bot.needs_you.contains(&Need::CantWake));
        let row = self.bots.page_triggers().iter().find(|row| row.retry);
        if let Some(row) = row.filter(|_| cant_wake) {
            let (trigger_id, event) = (row.id.clone(), row.event.clone());
            self.spawn_trigger_job(id, trigger_id, event, TriggerJob::StartUpdates);
        }
    }

    fn opening_view(&self, id: &str) -> Option<ChatView> {
        if self
            .bot_chats
            .get(id)
            .is_some_and(|tab| tab.view == ChatView::Starting)
        {
            return None;
        }
        if !self.has_chat_tab()
            && let Err(err) = check_tmux(self.mux.as_ref(), "A bot chat")
        {
            let reason = err.to_string();
            return Some(ChatView::Unavailable { reason });
        }
        match self.live_chat_pane(&ChatId::Bot(id.to_string())) {
            Ok(Some(pane_id)) => Some(ChatView::Running { pane_id }),
            _ => Some(ChatView::Closed),
        }
    }

    pub(super) fn leave_bot_chat(&mut self, id: &str) {
        self.input_mode = false;
        self.bots.view = OpenedView::Chat;
        if !self.bot_chats.get(id).is_some_and(stays_in_the_list) {
            self.bot_chats.remove(id);
        }
        self.show_chat_phases();
    }

    pub(super) fn settle_bot_chats(&mut self) {
        let live = if self.bot_chats.values().any(ChatTab::can_retry) {
            self.mux.bot_chat_panes().unwrap_or_default()
        } else {
            HashMap::new()
        };
        let bots = &self.bots;
        self.bot_chats.retain(|id, tab| {
            if tab.can_retry()
                && let Some(pane) = live.get(id)
            {
                tab.show(pane.pane_id.clone());
            }
            let is_opened = bots.opened.as_deref() == Some(id.as_str());
            bots.bot_by_id(id).is_some() && (is_opened || stays_in_the_list(tab))
        });
        self.update_chat_phases();
    }

    pub(super) fn update_chat_phases(&mut self) {
        if self.chat_phases() != self.bots.chat_phases {
            self.show_chat_phases();
        }
    }

    fn show_chat_phases(&mut self) {
        self.bots.chat_phases = self.chat_phases();
        self.bots.rebuild();
    }

    fn chat_phases(&self) -> HashMap<String, ChatPhase> {
        self.bot_chats
            .iter()
            .filter_map(|(id, tab)| Some((id.clone(), phase(&tab.view)?)))
            .collect()
    }

    pub(super) fn refresh_bot_preview(&mut self) {
        if !self.mux.supports_preview() {
            return;
        }
        self.bots.chat_preview = self.bots.selected_chat_pane().and_then(|(id, pane_id)| {
            let screen = capture_keeping_layout(self.mux.as_ref(), &pane_id)?;
            Some((id, screen))
        });
    }
}

#[cfg(test)]
#[path = "bot_chat_tests.rs"]
mod tests;
