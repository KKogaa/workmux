use super::App;
use super::bots::BotsState;
use crate::command::dashboard::bot_memory_view::MemoryView;
use crate::command::dashboard::bot_triggers::TriggerRow;
use crate::command::dashboard::bots::NodeId;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OpenedView {
    #[default]
    Chat,
    Work,
    Page(BotPage),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotPage {
    pub section: BotSection,
    pub selected: Option<String>,
    pub scroll: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotSection {
    Triggers,
    Memory,
}

impl BotSection {
    /// In the order of their numbers, from 1.
    pub const BUILT: &'static [Self] = &[Self::Triggers, Self::Memory];
}

impl BotsState {
    pub fn page(&self) -> Option<&BotPage> {
        match &self.view {
            OpenedView::Page(page) => Some(page),
            OpenedView::Chat | OpenedView::Work => None,
        }
    }

    pub fn page_triggers(&self) -> &[TriggerRow] {
        let bot = self.opened.as_deref().and_then(|id| self.bot_by_id(id));
        let chat = bot.and_then(|bot| bot.chat.as_ref());
        chat.map_or(&[], |chat| &chat.facts.triggers)
    }

    pub fn page_memory(&self) -> Option<&MemoryView> {
        let bot = self.opened.as_deref().and_then(|id| self.bot_by_id(id))?;
        bot.chat.as_ref().map(|chat| &chat.facts.memory)
    }

    pub fn in_memory(&self) -> bool {
        self.page()
            .is_some_and(|page| page.section == BotSection::Memory)
    }

    /// The ids of the rows of the section on screen.
    fn page_ids(&self) -> Vec<&str> {
        if self.in_memory() {
            let rows = self.page_memory().map(|memory| memory.rows.iter());
            return rows.into_iter().flatten().map(|row| &*row.id).collect();
        }
        self.page_triggers().iter().map(|row| &*row.id).collect()
    }

    pub fn set_memory(&mut self, bot_id: &str, memory: MemoryView) {
        let loaded = self.loaded.as_mut();
        if let Some(facts) = loaded.and_then(|loaded| loaded.facts.get_mut(bot_id)) {
            facts.memory = memory;
            self.rebuild();
        }
    }

    pub fn scroll_page_to(&mut self, scroll: usize) {
        if let OpenedView::Page(page) = &mut self.view {
            page.scroll = scroll;
        }
    }

    pub(super) fn page_place(&self) -> Option<usize> {
        let selected = self.page()?.selected.as_deref()?;
        self.page_ids().iter().position(|id| *id == selected)
    }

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
        let ids = self.page_ids();
        let place = place.unwrap_or(0).min(ids.len().saturating_sub(1));
        let selected = ids.get(place).map(|id| id.to_string());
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

    pub(super) fn open_bot_page(&mut self, trigger: Option<String>) {
        if self.bots.opened_chat_bot().is_none() {
            return;
        }
        let first = || self.bots.page_triggers().first().map(|row| row.id.clone());
        let selected = trigger.or_else(first);
        self.input_mode = false;
        self.clear_page_failures();
        self.bots.view = OpenedView::Page(BotPage {
            section: BotSection::Triggers,
            selected,
            scroll: 0,
        });
        self.bots.selected = self.bots.opened.clone().map(NodeId::Bot);
        self.bots.scroll = 0;
        self.forget_covered_card();
    }

    pub(super) fn show_bot_section(&mut self, section: BotSection) {
        if self.bots.page().is_none_or(|page| page.section == section) {
            return;
        }
        self.clear_page_failures();
        if let OpenedView::Page(page) = &mut self.bots.view {
            *page = BotPage {
                section,
                selected: None,
                scroll: 0,
            };
        }
        self.bots.keep_page(None);
    }

    fn clear_page_failures(&mut self) {
        self.bots.trigger_jobs.failed.clear();
        self.bots.memory_failed = None;
    }

    pub(super) fn close_bot_page(&mut self) {
        self.clear_page_failures();
        self.bots.view = OpenedView::Chat;
        self.bots.scroll = 0;
        self.bot_selection_changed();
    }

    pub(super) fn select_page_row(&mut self, id: String) {
        if let OpenedView::Page(page) = &mut self.bots.view {
            page.selected = Some(id);
        }
    }

    pub(super) fn move_page_selection(&mut self, delta: isize) {
        let place = self.bots.page_place().unwrap_or(0);
        let ids = self.bots.page_ids();
        let last = ids.len().saturating_sub(1);
        let place = place.saturating_add_signed(delta).min(last);
        let selected = ids.get(place).map(|id| id.to_string());
        if let OpenedView::Page(page) = &mut self.bots.view {
            page.selected = selected;
        }
    }
}
