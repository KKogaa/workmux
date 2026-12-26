use std::sync::Arc;
use std::time::{Duration, Instant};

use super::App;
use super::preview::PREVIEW_LINES;
use super::types::{AppEvent, DashboardTab};
use crate::command::chat::{self, ChatOutcome};
use crate::config::{Config, InputExitKey};
use crate::multiplexer::Multiplexer;

// lint-allow(hardcoded-limit): a harness that is itself a shell script never leaves the shell
const READY_TIMEOUT: Duration = Duration::from_secs(5);
// lint-allow(hardcoded-limit): how often to look at a harness that is starting
const READY_POLL: Duration = Duration::from_millis(100);
const SHELLS: [&str; 8] = ["sh", "bash", "zsh", "fish", "dash", "ksh", "nu", "env"];

#[derive(Debug, Default, PartialEq, Eq)]
pub enum ChatView {
    #[default]
    Closed,
    Starting,
    Running {
        pane_id: String,
    },
    Failed {
        reason: String,
    },
    Ended {
        reason: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct ChatReady {
    pub pane_id: String,
    pub not_resumed: Option<&'static str>,
    pub take_input: bool,
}

#[derive(Debug, Default)]
pub struct ChatTab {
    pub view: ChatView,
    pub notice: Option<&'static str>,
    pub screen: Option<String>,
    pub scroll: Option<u16>,
    pub line_count: u16,
    pub frame: (u16, u16),
    pub confirm_new: bool,
    sized: Option<(String, (u16, u16))>,
}

impl ChatTab {
    pub fn pane_id(&self) -> Option<&str> {
        match &self.view {
            ChatView::Running { pane_id } => Some(pane_id),
            _ => None,
        }
    }

    pub fn can_retry(&self) -> bool {
        matches!(self.view, ChatView::Failed { .. } | ChatView::Ended { .. })
    }

    fn started(&mut self, result: Result<ChatReady, String>) -> bool {
        match result {
            Ok(ready) => {
                self.show(ready.pane_id);
                self.notice = ready.not_resumed;
                ready.take_input
            }
            Err(reason) => {
                self.view = ChatView::Failed { reason };
                false
            }
        }
    }

    fn show(&mut self, pane_id: String) {
        self.view = ChatView::Running { pane_id };
        self.notice = None;
        self.screen = None;
        self.scroll = None;
    }

    fn follow(&mut self, found: Option<String>, harness: &str) {
        let Some(current) = self.pane_id() else {
            return;
        };
        match found {
            Some(pane_id) if pane_id != current => self.show(pane_id),
            Some(_) => {}
            None => {
                self.view = ChatView::Ended {
                    reason: format!("{harness} exited, or its window was closed."),
                };
                self.screen = None;
            }
        }
    }

    fn take_resize(&mut self) -> Option<(String, (u16, u16))> {
        let wanted = (self.pane_id()?.to_string(), self.frame);
        if self.frame.0 == 0 || self.frame.1 == 0 || self.sized.as_ref() == Some(&wanted) {
            return None;
        }
        self.sized = Some(wanted.clone());
        Some(wanted)
    }
}

fn start_and_wait(
    mux: &dyn Multiplexer,
    config: &Config,
    fresh: bool,
    size: (u16, u16),
) -> Result<ChatReady, String> {
    let started = if fresh {
        chat::start_new(mux, config)
    } else {
        chat::ensure(mux, config)
    }
    .map_err(|err| format!("{err:#}"))?;

    let found = started.outcome == ChatOutcome::Found;
    if !found {
        let _ = mux.resize_window(&started.pane_id, size.0, size.1);
        let deadline = Instant::now() + READY_TIMEOUT;
        // lint-allow(unbounded-loop): ends at the deadline
        while Instant::now() < deadline {
            match mux.get_live_pane_info(&started.pane_id) {
                Ok(Some(info)) if !is_shell(info.current_command.as_deref()) => break,
                Ok(None) => {
                    let name = chat::harness_display_name(config.chat.harness());
                    return Err(format!("{name} exited while starting."));
                }
                _ => std::thread::sleep(READY_POLL),
            }
        }
    }
    Ok(ChatReady {
        pane_id: started.pane_id,
        not_resumed: started.not_resumed.map(|why| why.message()),
        take_input: !found,
    })
}

fn is_shell(command: Option<&str>) -> bool {
    command.is_none_or(|command| SHELLS.contains(&command.trim_start_matches('-')))
}

/// tmux reads an argument ending in `;` as the end of the command.
fn chat_key(key: &str) -> String {
    match key.strip_suffix(';') {
        Some(head) => format!("{head}\\;"),
        None => key.to_string(),
    }
}

impl App {
    pub fn has_chat_tab(&self) -> bool {
        self.mux.name() == "tmux"
    }

    pub fn chat_harness_name(&self) -> String {
        chat::harness_display_name(self.config.chat.harness())
    }

    pub fn input_exit_key(&self) -> InputExitKey {
        exit_key_for(self.active_tab, self.config.dashboard.input_exit_key())
    }

    pub(in crate::command::dashboard) fn sync_chat(&mut self) {
        if self.active_tab != DashboardTab::Chat {
            return;
        }
        if self.chat.view == ChatView::Closed && self.chat.frame != (0, 0) {
            self.start_chat(false);
        }
        if let Some((pane_id, (cols, rows))) = self.chat.take_resize() {
            let _ = self.mux.resize_window(&pane_id, cols, rows);
            self.refresh_chat();
        }
    }

    pub fn start_chat(&mut self, fresh: bool) {
        if self.chat.view == ChatView::Starting {
            return;
        }
        self.chat.view = ChatView::Starting;
        self.chat.notice = None;
        self.input_mode = false;
        let mux = Arc::clone(&self.mux);
        let config = self.config.clone();
        let size = self.chat.frame;
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = start_and_wait(mux.as_ref(), &config, fresh, size);
            let _ = tx.send(AppEvent::ChatStarted(result));
        });
    }

    pub(super) fn chat_started(&mut self, result: Result<ChatReady, String>) {
        let take_input = self.chat.started(result);
        if self.active_tab == DashboardTab::Chat {
            self.input_mode = take_input;
            self.refresh_chat();
        }
    }

    pub(super) fn open_chat(&mut self) {
        if self.chat.can_retry()
            && let Ok(Some(pane)) = self.mux.chat_pane()
        {
            self.chat.show(pane.pane_id);
        }
        self.refresh_chat();
    }

    pub(super) fn refresh_chat(&mut self) {
        if self.chat.pane_id().is_none() {
            return;
        }
        if let Ok(found) = self.mux.chat_pane() {
            let harness = self.chat_harness_name();
            self.chat.follow(found.map(|pane| pane.pane_id), &harness);
        }
        match self.chat.pane_id() {
            Some(pane_id) => {
                self.chat.screen = capture_keeping_layout(self.mux.as_ref(), pane_id);
            }
            None => self.input_mode = false,
        }
    }

    pub(super) fn input_target(&self) -> Option<&str> {
        if self.active_tab == DashboardTab::Chat {
            return self.chat.pane_id();
        }
        let selected = self.table_state.selected()?;
        self.agents
            .get(selected)
            .map(|agent| agent.pane_id.as_str())
    }

    pub fn send_key_to_input(&mut self, key: &str) {
        if let Some(pane_id) = self.input_target() {
            let _ = self.mux.send_key(pane_id, &chat_key(key));
        }
        if self.active_tab == DashboardTab::Chat {
            self.follow_chat_bottom();
        }
    }

    fn follow_chat_bottom(&mut self) {
        self.chat.scroll = None;
    }

    pub fn paste_text_to_input(&self, text: &str) {
        if let Some(pane_id) = self.input_target() {
            let _ = self.mux.paste_text(pane_id, text);
        }
    }
}

fn capture_keeping_layout(mux: &dyn Multiplexer, pane_id: &str) -> Option<String> {
    mux.capture_pane(pane_id, PREVIEW_LINES)
}

fn exit_key_for(tab: DashboardTab, configured: InputExitKey) -> InputExitKey {
    match (tab, configured) {
        (DashboardTab::Chat, InputExitKey::Escape) => InputExitKey::Ctrl('q'),
        _ => configured,
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::keymap::modified_char;
    use super::*;

    fn ready(pane_id: &str, take_input: bool) -> Result<ChatReady, String> {
        Ok(ChatReady {
            pane_id: pane_id.to_string(),
            not_resumed: None,
            take_input,
        })
    }

    fn running(pane_id: &str) -> ChatTab {
        let mut tab = ChatTab::default();
        tab.started(ready(pane_id, false));
        tab
    }

    #[test]
    fn a_started_chat_takes_input_and_a_found_one_does_not() {
        let mut tab = ChatTab::default();

        assert!(tab.started(ready("%1", true)));
        assert_eq!(tab.pane_id(), Some("%1"));
        assert!(!tab.started(ready("%1", false)));
    }

    #[test]
    fn a_failed_start_keeps_the_reason_and_can_be_retried() {
        let mut tab = ChatTab::default();

        assert!(!tab.started(Err("claude is not installed".into())));

        assert_eq!(
            tab.view,
            ChatView::Failed {
                reason: "claude is not installed".into()
            }
        );
        assert!(tab.can_retry());
    }

    #[test]
    fn a_chat_that_was_not_resumed_says_so() {
        let mut tab = ChatTab::default();

        tab.started(Ok(ChatReady {
            pane_id: "%1".into(),
            not_resumed: Some("Previous chat not found"),
            take_input: true,
        }));

        assert_eq!(tab.notice, Some("Previous chat not found"));
    }

    #[test]
    fn a_closed_pane_ends_the_chat() {
        let mut tab = running("%1");

        tab.follow(None, "Claude");

        assert_eq!(
            tab.view,
            ChatView::Ended {
                reason: "Claude exited, or its window was closed.".into()
            }
        );
        assert!(tab.can_retry());
    }

    #[test]
    fn a_chat_restarted_elsewhere_is_followed() {
        let mut tab = running("%1");
        tab.scroll = Some(3);

        tab.follow(Some("%2".into()), "Claude");

        assert_eq!(tab.pane_id(), Some("%2"));
        assert_eq!(tab.scroll, None);
    }

    #[test]
    fn each_size_is_asked_for_once_per_pane() {
        let mut tab = running("%1");
        assert_eq!(tab.take_resize(), None);

        tab.frame = (80, 20);
        assert_eq!(tab.take_resize(), Some(("%1".into(), (80, 20))));
        assert_eq!(tab.take_resize(), None);

        tab.frame = (100, 30);
        assert_eq!(tab.take_resize(), Some(("%1".into(), (100, 30))));

        tab.follow(Some("%2".into()), "Claude");
        assert_eq!(tab.take_resize(), Some(("%2".into(), (100, 30))));
    }

    #[test]
    fn a_shell_has_not_handed_over_to_the_harness_yet() {
        assert!(is_shell(Some("zsh")));
        assert!(is_shell(Some("-bash")));
        assert!(is_shell(None));
        assert!(!is_shell(Some("claude")));
        assert!(!is_shell(Some("node")));
    }

    #[test]
    fn a_trailing_semicolon_is_escaped_for_tmux() {
        assert_eq!(chat_key(";"), "\\;");
        assert_eq!(
            chat_key(&modified_char(';', crossterm::event::KeyModifiers::ALT)),
            "M-\\;"
        );
        assert_eq!(chat_key("a"), "a");
    }

    #[test]
    fn chat_leaves_escape_to_the_agent() {
        let escape = InputExitKey::Escape;
        assert_eq!(
            exit_key_for(DashboardTab::Chat, escape),
            InputExitKey::Ctrl('q')
        );
        assert_eq!(exit_key_for(DashboardTab::Agents, escape), escape);
        assert_eq!(
            exit_key_for(DashboardTab::Chat, InputExitKey::Ctrl('g')),
            InputExitKey::Ctrl('g')
        );
    }
}
