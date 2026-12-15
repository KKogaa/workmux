//! Pure state machine for the dashboard's list of running orchestrators.

use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorEntry {
    pub pane_id: String,
    pub window_name: String,
    /// `harness/model`, unknown for windows labelled without it.
    pub selection: Option<String>,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListChoice {
    Existing(OrchestratorEntry),
    New,
}

/// The running orchestrators followed by a "New orchestrator" row.
#[derive(Debug, Clone)]
pub struct OrchestratorList {
    pub entries: Vec<OrchestratorEntry>,
    pub cursor: usize,
}

impl OrchestratorList {
    /// Starts on the newest entry, the one the CLI would focus.
    pub fn new(entries: Vec<OrchestratorEntry>) -> Self {
        let cursor = entries.len().saturating_sub(1);
        Self { entries, cursor }
    }

    pub fn move_up(&mut self) {
        self.cursor = self.cursor.checked_sub(1).unwrap_or(self.entries.len());
    }

    pub fn move_down(&mut self) {
        self.cursor = (self.cursor + 1) % (self.entries.len() + 1);
    }

    pub fn choice(&self) -> ListChoice {
        self.entries
            .get(self.cursor)
            .cloned()
            .map_or(ListChoice::New, ListChoice::Existing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(window_name: &str) -> OrchestratorEntry {
        OrchestratorEntry {
            pane_id: format!("%{window_name}"),
            window_name: window_name.to_string(),
            selection: None,
            dir: PathBuf::from("/tmp/repo"),
        }
    }

    #[test]
    fn starts_on_the_newest_and_offers_new_last() {
        let mut list = OrchestratorList::new(vec![entry("a"), entry("b")]);
        assert_eq!(list.choice(), ListChoice::Existing(entry("b")));
        list.move_down();
        assert_eq!(list.choice(), ListChoice::New);
    }

    #[test]
    fn cursor_wraps_in_both_directions() {
        let mut list = OrchestratorList::new(vec![entry("a")]);
        list.move_up();
        assert_eq!(list.choice(), ListChoice::New);
        list.move_down();
        assert_eq!(list.choice(), ListChoice::Existing(entry("a")));
    }
}
