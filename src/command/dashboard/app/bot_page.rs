//! What an opened chat bot shows: its chat, the agents above it, or a page of its settings.

use super::App;
use super::bots::BotsState;
use crate::command::dashboard::bot_triggers::TriggerRow;
use crate::command::dashboard::bots::NodeId;

/// What has the keys in an opened chat bot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OpenedView {
    #[default]
    Chat,
    /// The agents it runs, listed above its chat.
    Work,
    /// A page about it, in place of its chat.
    Page(BotPage),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPage {
    pub section: BotSection,
    /// The id of the selected trigger.
    pub selected: Option<String>,
    pub scroll: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotSection {
    Triggers,
}

impl BotSection {
    /// The sections the page has, in the order its title lists them.
    pub const BUILT: &'static [Self] = &[Self::Triggers];
}

impl BotsState {
    pub fn page(&self) -> Option<&BotPage> {
        match &self.view {
            OpenedView::Page(page) => Some(page),
            OpenedView::Chat | OpenedView::Work => None,
        }
    }

    /// The triggers of the opened chat bot.
    pub fn page_triggers(&self) -> &[TriggerRow] {
        let bot = self.opened.as_deref().and_then(|id| self.bot_by_id(id));
        let chat = bot.and_then(|bot| bot.chat.as_ref());
        chat.map_or(&[], |chat| &chat.facts.triggers)
    }

    pub fn scroll_page_to(&mut self, scroll: usize) {
        if let OpenedView::Page(page) = &mut self.view {
            page.scroll = scroll;
        }
    }

    /// Where in the list the page's selected trigger is.
    pub(super) fn page_place(&self) -> Option<usize> {
        let selected = self.page()?.selected.as_deref()?;
        let mut rows = self.page_triggers().iter();
        rows.position(|row| row.id == selected)
    }

    /// After a reload: closes the page of a bot that is gone, and when the selected trigger is
    /// gone, selects the row now in its place.
    pub(super) fn keep_page(&mut self, place: Option<usize>) {
        if self.page().is_none() {
            return;
        }
        if self.opened_chat_bot().is_none() {
            self.view = OpenedView::Chat;
            return;
        }
        if self.page_place().is_some() {
            return;
        }
        let rows = self.page_triggers();
        let place = place.unwrap_or(0).min(rows.len().saturating_sub(1));
        let selected = rows.get(place).map(|row| row.id.clone());
        if let OpenedView::Page(page) = &mut self.view {
            page.selected = selected;
        }
    }
}

impl App {
    pub(super) fn toggle_bot_page(&mut self) {
        if self.bots.page().is_some() {
            self.close_bot_page();
        } else {
            self.open_bot_page(None);
        }
    }

    /// Opens the opened chat bot's page on `trigger`, or on the first one.
    pub(super) fn open_bot_page(&mut self, trigger: Option<String>) {
        if self.bots.opened_chat_bot().is_none() {
            return;
        }
        let first = || self.bots.page_triggers().first().map(|row| row.id.clone());
        let selected = trigger.or_else(first);
        self.input_mode = false;
        self.bots.trigger_jobs.failed.clear();
        self.bots.view = OpenedView::Page(BotPage {
            section: BotSection::Triggers,
            selected,
            scroll: 0,
        });
        self.bots.selected = self.bots.opened.clone().map(NodeId::Bot);
        self.bots.scroll = 0;
        self.forget_covered_card();
    }

    pub(super) fn close_bot_page(&mut self) {
        self.bots.trigger_jobs.failed.clear();
        self.bots.view = OpenedView::Chat;
        self.bots.scroll = 0;
        self.bot_selection_changed();
    }

    /// Moves the page's selection, stopping at the first and last rows.
    pub(super) fn move_page_selection(&mut self, delta: isize) {
        let place = self.bots.page_place().unwrap_or(0);
        let rows = self.bots.page_triggers();
        let last = rows.len().saturating_sub(1);
        let place = place.saturating_add_signed(delta).min(last);
        let selected = rows.get(place).map(|row| row.id.clone());
        if let OpenedView::Page(page) = &mut self.bots.view {
            page.selected = selected;
        }
    }
}
