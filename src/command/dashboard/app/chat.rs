use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::KeyCode;

use super::super::ansi::strip_ansi_escapes;
use super::super::bots::now_secs;
use super::App;
use super::preview::PREVIEW_LINES;
use super::types::{AppEvent, DashboardTab};
use crate::bot_store::BotStore;
use crate::command::chat::{self, ChatOutcome};
use crate::command::{bot_chat, bot_loop};
use crate::config::{Config, InputExitKey};
use crate::multiplexer::{ChatPane, Multiplexer, PaneScreenMode};

// lint-allow(hardcoded-limit): a harness that is itself a shell script never leaves the shell
const READY_TIMEOUT: Duration = Duration::from_secs(5);
// lint-allow(hardcoded-limit): how often to look at a harness that is starting
const READY_POLL: Duration = Duration::from_millis(100);
const SHELLS: [&str; 8] = ["sh", "bash", "zsh", "fish", "dash", "ksh", "nu", "env"];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChatId {
    Main,
    Bot(String),
}

pub type StartChat =
    fn(&dyn Multiplexer, &Config, &ChatId, bool, (u16, u16)) -> Result<ChatReady, String>;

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
        at: u64,
    },
    Unavailable {
        reason: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct ChatReady {
    pub pane_id: String,
    pub notice: Option<&'static str>,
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
    pub screen_mode: PaneScreenMode,
    pub(super) sized: Option<(String, (u16, u16))>,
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
                self.notice = ready.notice;
                ready.take_input
            }
            Err(reason) => {
                self.view = ChatView::Failed { reason };
                false
            }
        }
    }

    pub(super) fn show(&mut self, pane_id: String) {
        self.view = ChatView::Running { pane_id };
        self.notice = None;
        self.screen = None;
        self.scroll = None;
        self.screen_mode = PaneScreenMode::default();
    }

    fn follow(&mut self, found: Option<String>, harness: &str, now: u64) {
        let Some(current) = self.pane_id() else {
            return;
        };
        match found {
            Some(pane_id) if pane_id != current => self.show(pane_id),
            Some(_) => {}
            None => {
                self.view = ChatView::Ended {
                    reason: format!("{harness} exited, or its window was closed."),
                    at: now,
                };
                self.screen = None;
                self.screen_mode = PaneScreenMode::default();
            }
        }
    }

    fn capture(&mut self, mux: &dyn Multiplexer) {
        let Some(pane_id) = self.pane_id().map(str::to_string) else {
            return;
        };
        self.screen = capture_keeping_layout(mux, &pane_id);
        self.screen_mode = mux.pane_screen_mode(&pane_id);
    }

    fn scroll_by(&mut self, delta: isize) {
        self.scroll = App::scroll_local(self.scroll, self.line_count, self.frame.1, delta);
    }

    /// Closes the New chat popup; true when the answer was yes.
    pub fn confirm_new_chat(&mut self, key: KeyCode) -> bool {
        self.confirm_new = false;
        key == KeyCode::Char('y')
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

enum Readiness {
    Ready,
    Gone,
    Waiting,
}

/// False when the pane went away. A harness still not ready at the deadline is shown as it is.
fn wait_until_ready(mut probe: impl FnMut() -> Readiness, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    // lint-allow(unbounded-loop): ends at the deadline
    while Instant::now() < deadline {
        match probe() {
            Readiness::Ready => break,
            Readiness::Gone => return false,
            Readiness::Waiting => std::thread::sleep(READY_POLL),
        }
    }
    true
}

fn start(
    mux: &dyn Multiplexer,
    config: &Config,
    id: &ChatId,
    fresh: bool,
) -> anyhow::Result<chat::Chat> {
    let ChatId::Bot(bot_id) = id else {
        return if fresh {
            chat::start_new(mux, config)
        } else {
            chat::ensure(mux, config)
        };
    };
    let store = BotStore::new(&crate::xdg::state_dir()?);
    if fresh {
        bot_chat::start_new(mux, config, &store, bot_id)
    } else {
        bot_chat::ensure(mux, config, &store, bot_id)
    }
}

pub(super) fn start_updates(
    mux: &dyn Multiplexer,
    bots: &BotStore,
    bot_id: &str,
) -> Option<&'static str> {
    let error = bot_loop::ensure(mux, bots, bot_id).err()?;
    tracing::warn!(bot = bot_id, "the bot's updates did not start: {error:#}");
    Some("This bot won't hear about its work")
}

pub(super) fn start_and_wait(
    mux: &dyn Multiplexer,
    config: &Config,
    id: &ChatId,
    fresh: bool,
    size: (u16, u16),
) -> Result<ChatReady, String> {
    let started = start(mux, config, id, fresh).map_err(|err| format!("{err:#}"))?;
    let updates_notice = match id {
        ChatId::Main => None,
        ChatId::Bot(bot_id) => {
            let state_dir = crate::xdg::state_dir().map_err(|err| format!("{err:#}"))?;
            start_updates(mux, &BotStore::new(&state_dir), bot_id)
        }
    };

    let found = started.outcome == ChatOutcome::Found;
    if !found {
        let _ = mux.resize_window(&started.pane_id, size.0, size.1);
        let probe = || match mux.get_live_pane_info(&started.pane_id) {
            Ok(None) => Readiness::Gone,
            Ok(Some(info))
                if !is_shell(info.current_command.as_deref())
                    && harness_has_drawn(mux.capture_pane_joined(&started.pane_id, 0)) =>
            {
                Readiness::Ready
            }
            _ => Readiness::Waiting,
        };
        if !wait_until_ready(probe, READY_TIMEOUT) {
            let name = chat::harness_display_name(config.chat.harness());
            return Err(format!("{name} exited while starting."));
        }
    }
    Ok(ChatReady {
        pane_id: started.pane_id,
        notice: started
            .not_resumed
            .map(|why| why.message())
            .or(updates_notice),
        take_input: !found,
    })
}

// The command changes before the harness paints, and until then the screen
// ends with the shell's echo of the launch command.
fn harness_has_drawn(screen: Option<String>) -> bool {
    let screen = strip_ansi_escapes(&screen.unwrap_or_default());
    let after_launch = screen
        .lines()
        .rev()
        .take_while(|line| !line.contains("exec env "));
    after_launch.into_iter().any(|line| !line.trim().is_empty())
}

fn is_shell(command: Option<&str>) -> bool {
    command.is_none_or(|command| SHELLS.contains(&command.trim_start_matches('-')))
}

// The key names are tmux's; other multiplexers would type the unknown ones as text.
fn input_key(mux: &str, key: &str) -> Option<String> {
    match key {
        _ if mux == "tmux" => Some(chat_key(key)),
        "M-Enter" => Some("Enter".to_string()),
        "BTab" | "PPage" | "NPage" | "Home" | "End" | "DC" => None,
        _ => Some(key.to_string()),
    }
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

    pub fn focused_chat(&self) -> Option<ChatId> {
        match self.active_tab {
            DashboardTab::Chat => Some(ChatId::Main),
            DashboardTab::Bots => self.bots.opened_chat_bot().map(ChatId::Bot),
            _ => None,
        }
    }

    pub fn focused_chat_tab(&self) -> Option<&ChatTab> {
        match self.focused_chat()? {
            ChatId::Main => Some(&self.chat),
            ChatId::Bot(id) => self.bot_chats.get(&id),
        }
    }

    pub fn focused_chat_tab_mut(&mut self) -> Option<&mut ChatTab> {
        let id = self.focused_chat()?;
        self.chat_tab_mut(&id)
    }

    pub(super) fn chat_tab_mut(&mut self, id: &ChatId) -> Option<&mut ChatTab> {
        match id {
            ChatId::Main => Some(&mut self.chat),
            ChatId::Bot(id) => self.bot_chats.get_mut(id),
        }
    }

    pub(super) fn live_chat_pane(&self, id: &ChatId) -> anyhow::Result<Option<String>> {
        let pane: Option<ChatPane> = match id {
            ChatId::Main => self.mux.chat_pane()?,
            ChatId::Bot(id) => {
                let mut panes: HashMap<String, ChatPane> = self.mux.bot_chat_panes()?;
                panes.remove(id)
            }
        };
        Ok(pane.map(|pane| pane.pane_id))
    }

    pub(in crate::command::dashboard) fn sync_chat(&mut self) {
        let Some(tab) = self.focused_chat_tab() else {
            return;
        };
        if tab.view == ChatView::Closed && tab.frame != (0, 0) {
            self.start_chat(false);
        }
        let resize = self.focused_chat_tab_mut().and_then(ChatTab::take_resize);
        if let Some((pane_id, (cols, rows))) = resize {
            let _ = self.mux.resize_window(&pane_id, cols, rows);
            self.refresh_chat();
        }
    }

    pub fn start_chat(&mut self, fresh: bool) {
        let Some(id) = self.focused_chat() else {
            return;
        };
        let Some(tab) = self.chat_tab_mut(&id) else {
            return;
        };
        if tab.view == ChatView::Starting {
            return;
        }
        tab.view = ChatView::Starting;
        tab.notice = None;
        let size = tab.frame;
        self.input_mode = false;
        let start = self.start_chat_with;
        let mux = Arc::clone(&self.mux);
        let config = self.config.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = start(mux.as_ref(), &config, &id, fresh, size);
            let _ = tx.send(AppEvent::ChatStarted(id, result));
        });
        self.update_chat_phases();
    }

    pub(super) fn chat_started(&mut self, id: ChatId, result: Result<ChatReady, String>) {
        let Some(tab) = self.chat_tab_mut(&id) else {
            return;
        };
        let take_input = tab.started(result);
        let pane_id = tab.pane_id().map(str::to_string);
        if let (ChatId::Bot(bot_id), Some(pane_id)) = (&id, pane_id) {
            self.bots.mark_chat_running(bot_id, pane_id);
            self.request_bots();
        }
        self.update_chat_phases();
        if self.focused_chat() == Some(id) {
            self.input_mode = take_input && !self.bots.in_work;
            self.refresh_chat();
        }
    }

    pub(super) fn open_chat(&mut self) {
        if self.chat.can_retry()
            && let Ok(Some(pane_id)) = self.live_chat_pane(&ChatId::Main)
        {
            self.chat.show(pane_id);
        }
        self.refresh_chat();
    }

    pub(super) fn refresh_chat(&mut self) {
        let Some(id) = self.focused_chat() else {
            return;
        };
        if self.focused_chat_tab().and_then(ChatTab::pane_id).is_none() {
            return;
        }
        let live = self.live_chat_pane(&id);
        let harness = self.chat_harness_name();
        let mux = Arc::clone(&self.mux);
        let Some(tab) = self.chat_tab_mut(&id) else {
            return;
        };
        if let Ok(found) = live {
            tab.follow(found, &harness, now_secs());
        }
        tab.capture(mux.as_ref());
        if tab.pane_id().is_none() {
            self.input_mode = false;
            self.update_chat_phases();
        }
    }

    pub fn input_target(&self) -> Option<&str> {
        if matches!(self.active_tab, DashboardTab::Chat | DashboardTab::Bots) {
            return self.focused_chat_tab()?.pane_id();
        }
        let selected = self.table_state.selected()?;
        self.agents
            .get(selected)
            .map(|agent| agent.pane_id.as_str())
    }

    pub fn scroll_chat_lines(&mut self, delta: isize) {
        if self.forward_scroll(ChatScroll::Lines(delta)) {
            return;
        }
        if let Some(tab) = self.focused_chat_tab_mut() {
            tab.scroll_by(delta);
        }
    }

    pub fn scroll_chat_page(&mut self, down: bool) {
        if self.forward_scroll(ChatScroll::Page(down)) {
            return;
        }
        if let Some(tab) = self.focused_chat_tab_mut() {
            let page = (tab.frame.1 / 2).max(1) as isize;
            tab.scroll_by(if down { page } else { -page });
        }
    }

    fn forward_scroll(&mut self, scroll: ChatScroll) -> bool {
        let Some(tab) = self.focused_chat_tab() else {
            return false;
        };
        let Some(command) = chat_scroll_command(tab.screen_mode, tab.frame, scroll) else {
            return tab.screen_mode.alternate_screen;
        };
        let Some(pane_id) = tab.pane_id() else {
            return false;
        };
        match command {
            ForwardedScroll::Key(key) => {
                let _ = self.mux.send_key(pane_id, key);
            }
            ForwardedScroll::Text(seq) => {
                let _ = self.mux.send_text_fragment(pane_id, &seq);
            }
        }
        self.follow_chat_bottom();
        self.refresh_chat();
        true
    }

    pub fn send_key_to_input(&mut self, key: &str) {
        let key = input_key(self.mux.name(), key);
        if let Some((pane_id, key)) = self.input_target().zip(key) {
            let _ = self.mux.send_key(pane_id, &key);
        }
        self.follow_chat_bottom();
    }

    pub fn follow_chat_bottom(&mut self) {
        if let Some(tab) = self.focused_chat_tab_mut() {
            tab.scroll = None;
        }
    }

    pub fn paste_text_to_input(&self, text: &str) {
        if let Some(pane_id) = self.input_target() {
            let _ = self.mux.paste_text(pane_id, text);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatScroll {
    Lines(isize),
    Page(bool),
}

#[derive(Debug, PartialEq, Eq)]
enum ForwardedScroll {
    Key(&'static str),
    Text(String),
}

fn sgr_wheel_sequence(down: bool, col: u16, row: u16, count: usize) -> String {
    let button = if down { 65 } else { 64 };
    let col = col.max(1);
    let row = row.max(1);
    format!("\x1b[<{button};{col};{row}M").repeat(count)
}

fn chat_scroll_command(
    mode: PaneScreenMode,
    frame: (u16, u16),
    scroll: ChatScroll,
) -> Option<ForwardedScroll> {
    if !mode.alternate_screen {
        return None;
    }
    match scroll {
        ChatScroll::Page(down) => Some(ForwardedScroll::Key(if down { "NPage" } else { "PPage" })),
        ChatScroll::Lines(0) => None,
        ChatScroll::Lines(delta) if mode.mouse_sgr => {
            let col = (frame.0 / 2).max(1);
            let row = (frame.1 / 2).max(1);
            Some(ForwardedScroll::Text(sgr_wheel_sequence(
                delta > 0,
                col,
                row,
                delta.unsigned_abs(),
            )))
        }
        ChatScroll::Lines(delta) => Some(ForwardedScroll::Key(if delta > 0 {
            "NPage"
        } else {
            "PPage"
        })),
    }
}

pub(super) fn capture_keeping_layout(mux: &dyn Multiplexer, pane_id: &str) -> Option<String> {
    mux.capture_pane(pane_id, PREVIEW_LINES)
}

fn exit_key_for(tab: DashboardTab, configured: InputExitKey) -> InputExitKey {
    match (tab, configured) {
        (DashboardTab::Chat | DashboardTab::Bots, InputExitKey::Escape) => InputExitKey::Ctrl('q'),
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
            notice: None,
            take_input,
        })
    }

    #[test]
    fn a_screen_is_drawn_only_once_something_follows_the_launch_command() {
        let drawn = |screen: &str| harness_has_drawn(Some(screen.to_string()));
        let echoed = "exec env claude --model opus\n$ exec env claude --model opus\n";

        assert!(!drawn(echoed));
        assert!(!drawn(&format!("{echoed}\n\n")));
        assert!(!drawn("\n\n"));
        assert!(!harness_has_drawn(None));
        assert!(drawn(&format!("{echoed}Welcome\n")));
        assert!(drawn("Welcome\n"));
    }

    #[test]
    fn the_wait_ends_when_the_harness_is_ready_gone_or_too_slow() {
        let timeout = Duration::from_secs(1);
        let mut probes = 0;

        assert!(wait_until_ready(
            || {
                probes += 1;
                match probes {
                    1 => Readiness::Waiting,
                    _ => Readiness::Ready,
                }
            },
            timeout
        ));
        assert_eq!(probes, 2);
        assert!(!wait_until_ready(|| Readiness::Gone, timeout));
        assert!(wait_until_ready(
            || Readiness::Waiting,
            Duration::from_millis(1)
        ));
    }

    #[test]
    fn only_yes_starts_a_new_chat_and_any_answer_closes_the_popup() {
        let mut tab = ChatTab {
            confirm_new: true,
            ..ChatTab::default()
        };

        assert!(!tab.confirm_new_chat(KeyCode::Char('n')));
        assert!(!tab.confirm_new);
        assert!(tab.confirm_new_chat(KeyCode::Char('y')));
    }

    #[test]
    fn only_tmux_gets_tmux_key_names() {
        assert_eq!(input_key("tmux", ";").as_deref(), Some("\\;"));
        assert_eq!(input_key("tmux", "PPage").as_deref(), Some("PPage"));
        assert_eq!(input_key("wezterm", ";").as_deref(), Some(";"));
        assert_eq!(input_key("wezterm", "M-Enter").as_deref(), Some("Enter"));
        assert_eq!(input_key("wezterm", "PPage"), None);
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
            notice: Some("Previous chat not found"),
            take_input: true,
        }));

        assert_eq!(tab.notice, Some("Previous chat not found"));
    }

    #[test]
    fn a_closed_pane_ends_the_chat() {
        let mut tab = running("%1");

        tab.follow(None, "Claude", 7);

        assert_eq!(
            tab.view,
            ChatView::Ended {
                reason: "Claude exited, or its window was closed.".into(),
                at: 7
            }
        );
        assert!(tab.can_retry());
    }

    #[test]
    fn a_chat_restarted_elsewhere_is_followed() {
        let mut tab = running("%1");
        tab.scroll = Some(3);

        tab.follow(Some("%2".into()), "Claude", 7);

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

        tab.follow(Some("%2".into()), "Claude", 7);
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
        assert_eq!(
            exit_key_for(DashboardTab::Bots, escape),
            InputExitKey::Ctrl('q')
        );
        assert_eq!(exit_key_for(DashboardTab::Agents, escape), escape);
        assert_eq!(
            exit_key_for(DashboardTab::Chat, InputExitKey::Ctrl('g')),
            InputExitKey::Ctrl('g')
        );
    }

    #[test]
    fn normal_scrollback_pane_does_not_forward_scroll() {
        let mode = PaneScreenMode::default();
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Lines(-3)),
            None
        );
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Lines(1)),
            None
        );
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Page(false)),
            None
        );
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Page(true)),
            None
        );
    }

    #[test]
    fn alternate_screen_with_sgr_mouse_forwards_wheel_and_page_keys() {
        let mode = PaneScreenMode {
            alternate_screen: true,
            mouse_sgr: true,
        };
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Lines(-3)),
            Some(ForwardedScroll::Text("\x1b[<64;40;12M".repeat(3)))
        );
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Lines(1)),
            Some(ForwardedScroll::Text("\x1b[<65;40;12M".to_string()))
        );
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Lines(0)),
            None
        );
        assert_eq!(
            chat_scroll_command(mode, (0, 0), ChatScroll::Lines(-1)),
            Some(ForwardedScroll::Text("\x1b[<64;1;1M".to_string()))
        );
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Page(false)),
            Some(ForwardedScroll::Key("PPage"))
        );
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Page(true)),
            Some(ForwardedScroll::Key("NPage"))
        );
    }

    #[test]
    fn alternate_screen_without_sgr_mouse_falls_back_to_page_keys() {
        let mode = PaneScreenMode {
            alternate_screen: true,
            mouse_sgr: false,
        };
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Lines(-3)),
            Some(ForwardedScroll::Key("PPage"))
        );
        assert_eq!(
            chat_scroll_command(mode, (80, 24), ChatScroll::Lines(1)),
            Some(ForwardedScroll::Key("NPage"))
        );
    }

    #[test]
    fn ending_or_switching_chat_resets_screen_mode() {
        let mut tab = running("%1");
        tab.screen_mode = PaneScreenMode {
            alternate_screen: true,
            mouse_sgr: true,
        };

        tab.follow(None, "Claude", 7);
        assert_eq!(tab.screen_mode, PaneScreenMode::default());

        tab.screen_mode = PaneScreenMode {
            alternate_screen: true,
            mouse_sgr: true,
        };
        tab.show("%2".into());
        assert_eq!(tab.screen_mode, PaneScreenMode::default());
    }
}
