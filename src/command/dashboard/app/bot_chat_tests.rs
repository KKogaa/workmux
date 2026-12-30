use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};

use super::super::bots::tests::{
    render_text, sample_agent, sample_chat_loaded, sample_foreman_loaded, test_app_on,
};
use super::*;
use crate::bot_store::BotStore;
use crate::command::bot_chat::ChatStatus;
use crate::command::bot_loop::ensure_or_notice;
use crate::command::bots::AnyBot;
use crate::command::dashboard::app::chat::ChatReady;
use crate::command::dashboard::app::types::{AppEvent, DashboardTab};
use crate::command::dashboard::app::{BotsCommand, StartChat};
use crate::command::dashboard::bots::{Loaded, LoadedBot, NodeId};
use crate::command::dashboard::handle_terminal_event;
use crate::command::dashboard::keymap::Context;
use crate::command::foreman_state::ForemanState;
use crate::command::foreman_store::Store;
use crate::config::Config;
use crate::multiplexer::types::ChatPane;
use crate::multiplexer::{AgentStatus, Multiplexer};
use crate::workflow::create::tests::TestMux;

const WIDE: (u16, u16) = (120, 38);

static STARTS: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());

fn record_start(id: &ChatId, fresh: bool) -> String {
    let ChatId::Bot(id) = id else {
        panic!("only bot chats start here");
    };
    STARTS.lock().unwrap().push((id.clone(), fresh));
    id.clone()
}

fn starts_of(id: &str) -> Vec<bool> {
    let starts = STARTS.lock().unwrap();
    starts
        .iter()
        .filter(|(started, _)| started == id)
        .map(|(_, fresh)| *fresh)
        .collect()
}

fn start_ok(
    mux: &dyn Multiplexer,
    _config: &Config,
    id: &ChatId,
    fresh: bool,
    _size: (u16, u16),
) -> Result<ChatReady, String> {
    let id = record_start(id, fresh);
    let pane_id = format!("%{id}");
    mux.set_pane_bot_chat(&pane_id, &id, None).unwrap();
    Ok(ChatReady {
        pane_id,
        notice: (!fresh).then(|| "Previous chat not found; started a new chat".to_string()),
        take_input: true,
    })
}

fn start_fails(
    _mux: &dyn Multiplexer,
    _config: &Config,
    id: &ChatId,
    fresh: bool,
    _size: (u16, u16),
) -> Result<ChatReady, String> {
    record_start(id, fresh);
    Err("claude is not installed".to_string())
}

fn loaded(bots: Vec<LoadedBot>) -> Loaded {
    Loaded {
        bots,
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }
}

fn running_bot(id: &str, name: &str) -> LoadedBot {
    let mut bot = sample_chat_loaded(id, name);
    if let AnyBot::Chat(chat) = &mut bot.bot {
        chat.chat = ChatStatus::Running {
            pane_id: format!("%{id}"),
            old: Vec::new(),
        };
        chat.work = Some(Vec::new());
    }
    bot
}

struct Bench {
    app: App,
    mux: Arc<TestMux>,
    events: mpsc::Receiver<AppEvent>,
}

impl Bench {
    fn new(mux: TestMux, start: StartChat, bots: Vec<LoadedBot>) -> Self {
        let mux = Arc::new(mux);
        let (mut app, events) = test_app_on(mux.clone());
        app.start_chat_with = start;
        app.apply_bots_loaded(Ok(loaded(bots)));
        Self { app, mux, events }
    }

    fn stopped(id: &str, start: StartChat) -> Self {
        Self::new(
            TestMux::default(),
            start,
            vec![sample_chat_loaded(id, "release helper")],
        )
    }

    fn running(id: &str) -> Self {
        let bench = Self::new(
            TestMux::default(),
            start_ok,
            vec![running_bot(id, "release helper")],
        );
        bench.open_pane(id);
        *bench.mux.screen.lock().unwrap() = Some("Is lantern ready?\n".to_string());
        bench
    }

    fn open_pane(&self, id: &str) {
        let pane = ChatPane {
            pane_id: format!("%{id}"),
            session_id: None,
        };
        self.mux
            .bot_chats
            .lock()
            .unwrap()
            .insert(id.to_string(), pane);
    }

    fn event(&mut self, event: Event) {
        handle_terminal_event(&mut self.app, event, Instant::now(), &mut Instant::now());
    }

    fn press(&mut self, code: KeyCode) {
        self.press_with(code, KeyModifiers::NONE);
    }

    fn press_with(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.event(Event::Key(KeyEvent::new(code, modifiers)));
    }

    fn draw(&mut self) -> String {
        self.draw_at(WIDE)
    }

    fn draw_at(&mut self, (width, height): (u16, u16)) -> String {
        let screen = render_text(&mut self.app, width, height);
        self.app.sync_chat();
        screen
    }

    fn finish_start(&mut self) {
        let started = (0..50)
            .filter_map(|_| self.events.recv_timeout(Duration::from_secs(5)).ok())
            .find(|event| matches!(event, AppEvent::ChatStarted(..)))
            .expect("the chat start reports back");
        self.app.apply_event(started);
    }

    fn typed(&self) -> Vec<(String, String)> {
        self.mux.typed.lock().unwrap().clone()
    }

    fn chat(&self, id: &str) -> &ChatTab {
        &self.app.bot_chats[id]
    }
}

fn typed(pane: &str, text: &str) -> (String, String) {
    (pane.to_string(), text.to_string())
}

#[test]
fn enter_shows_a_running_chat_and_leaves_the_keys_with_the_dashboard() {
    let mut bench = Bench::running("show");

    bench.press(KeyCode::Enter);
    let screen = bench.draw();

    assert!(screen.contains("Is lantern ready?"), "{screen}");
    assert!(screen.contains(" Chat "), "{screen}");
    assert!(screen.contains("i to type"), "{screen}");
    assert!(screen.contains("Esc all bots"), "{screen}");
    assert!(screen.contains("N New chat"), "{screen}");
    assert!(!bench.app.input_mode);
    assert_eq!(bench.app.keymap_context(), Context::BotChatNormal);
    assert!(starts_of("show").is_empty());
}

#[test]
fn i_in_the_list_opens_the_chat_and_sends_keys_and_pastes_to_it() {
    let mut bench = Bench::running("type");

    bench.press(KeyCode::Char('i'));
    let screen = bench.draw();
    bench.press(KeyCode::Char('s'));
    bench.press(KeyCode::Esc);
    bench.event(Event::Paste("two\nlines".to_string()));

    assert!(screen.contains("INPUT: chat"), "{screen}");
    assert!(screen.contains("INPUT MODE"), "{screen}");
    assert_eq!(
        bench.typed(),
        [
            typed("%type", "s"),
            typed("%type", "Escape"),
            typed("%type", "two\nlines"),
        ]
    );

    bench.press_with(KeyCode::Char('q'), KeyModifiers::CONTROL);
    assert!(!bench.app.input_mode);
    assert_eq!(bench.app.bots.opened.as_deref(), Some("type"));

    bench.press(KeyCode::Esc);
    assert_eq!(bench.app.bots.opened, None);
    assert_eq!(bench.typed().len(), 3);
}

#[test]
fn i_on_a_foreman_bot_says_it_has_no_chat() {
    let foreman = sample_foreman_loaded(
        "f-run",
        "lantern",
        ForemanState::Running,
        Vec::new(),
        Vec::new(),
    );
    let mut bench = Bench::new(TestMux::default(), start_ok, vec![foreman]);

    bench.press(KeyCode::Char('i'));

    let (message, _) = bench.app.status_message.clone().unwrap();
    assert_eq!(message, "lantern is a foreman bot, so it has no chat");
    assert_eq!(bench.app.bots.opened, None);
    assert!(!bench.app.input_mode);
}

#[test]
fn a_new_chat_is_asked_for_first_and_only_for_that_bot() {
    let mut bench = Bench::running("fresh");
    bench.press(KeyCode::Enter);
    bench.draw();

    bench.press(KeyCode::Char('n'));
    assert!(!bench.chat("fresh").confirm_new);
    bench.press(KeyCode::Char('N'));
    assert!(bench.draw().contains("Start a new chat?"));
    bench.press(KeyCode::Char('n'));
    bench.draw();
    assert!(starts_of("fresh").is_empty());

    bench.press(KeyCode::Char('N'));
    bench.press(KeyCode::Char('y'));
    bench.finish_start();

    assert_eq!(starts_of("fresh"), [true]);
    assert_eq!(bench.app.chat.view, ChatView::Closed);
}

#[test]
fn foreman_keys_do_nothing_in_an_opened_chat() {
    let mut bench = Bench::running("foreman-keys");
    bench.press(KeyCode::Enter);
    bench.draw();

    ['s', 'X', 'u', 'n', 'h', 'l']
        .into_iter()
        .for_each(|key| bench.press(KeyCode::Char(key)));

    assert!(bench.app.bots.busy.is_empty());
    assert_eq!(bench.app.bots.confirm_stop, None);
    assert!(bench.app.status_message.is_none());
    assert_eq!(bench.app.bots.opened.as_deref(), Some("foreman-keys"));
    assert!(bench.typed().is_empty());
}

#[test]
fn wheel_and_keys_scroll_the_opened_chat() {
    let mut bench = Bench::running("scroll");
    let long = (0..100).map(|n| format!("line {n}\n")).collect::<String>();
    *bench.mux.screen.lock().unwrap() = Some(long);
    bench.press(KeyCode::Enter);
    assert!(bench.draw().contains("line 99"));

    bench.press(KeyCode::Char('k'));
    let after_key = bench.chat("scroll").scroll.unwrap();
    bench.event(Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 20,
        row: 20,
        modifiers: KeyModifiers::NONE,
    }));

    assert!(bench.chat("scroll").scroll.unwrap() < after_key);
    assert!(!bench.draw().contains("line 99"));
}

#[test]
fn the_chat_gets_the_rows_below_the_bot_and_never_less_than_six() {
    let mut bench = Bench::running("rows");
    bench.app.apply_bots_loaded(Ok(loaded(vec![
        running_bot("rows", "release helper"),
        sample_chat_loaded("rows-other", "changelog"),
    ])));
    bench.app.bots.selected = Some(NodeId::Bot("rows".to_string()));
    bench.press(KeyCode::Enter);

    let screen = bench.draw();
    let top = screen
        .lines()
        .position(|line| line.contains(" Chat ") && line.contains('┌'));
    let name = screen
        .lines()
        .position(|line| line.contains("release helper"));
    assert_eq!(top, name.map(|row| row + 2), "{screen}");
    assert_eq!(bench.chat("rows").frame.1, 31, "{screen}");

    bench.draw_at((120, 12));
    assert!(bench.chat("rows").frame.1 >= 4);
}

#[test]
fn opening_a_stopped_bot_starts_it_once_and_types_when_it_is_ready() {
    let mut bench = Bench::stopped("start", start_ok);
    bench.app.bots_command(BotsCommand::First);
    bench.draw();
    assert!(starts_of("start").is_empty());

    bench.press(KeyCode::Enter);
    bench.draw();
    let screen = bench.draw();
    assert!(screen.contains("○ release helper"), "{screen}");
    assert!(screen.contains("starting"), "{screen}");
    assert!(screen.contains("Starting the chat..."), "{screen}");
    assert!(!bench.app.input_mode);

    bench.finish_start();
    let screen = bench.draw();

    assert_eq!(starts_of("start"), [false]);
    assert!(bench.app.input_mode);
    assert_eq!(bench.app.input_target(), Some("%start"));
    assert!(screen.contains("Previous chat not found"), "{screen}");
    assert!(screen.contains("running"), "{screen}");
}

#[test]
fn a_bot_whose_updates_cannot_start_says_so() {
    let folder = tempfile::tempdir().unwrap();
    let bots = BotStore::new(folder.path());
    std::fs::create_dir_all(bots.dir("wake")).unwrap();
    std::fs::write(bots.dir("wake").join("wake.json"), "{").unwrap();
    let mux = TestMux::default();

    let notice = ensure_or_notice(&mux, &bots, "wake");
    assert_eq!(notice, Some("This bot won't hear about its work"));

    let _alive = Store::at(bots.dir("wake")).lock_loop().unwrap();
    assert_eq!(ensure_or_notice(&mux, &bots, "wake"), None);
}

#[test]
fn a_failed_start_shows_the_reason_and_r_tries_again() {
    let mut bench = Bench::stopped("fail", start_fails);
    bench.press(KeyCode::Enter);
    bench.draw();
    bench.finish_start();

    let screen = bench.draw();
    assert!(screen.contains("not started"), "{screen}");
    assert!(screen.contains("claude is not installed"), "{screen}");
    assert!(
        screen.contains("Press e to change this bot's job"),
        "{screen}"
    );
    assert!(screen.contains("r tries again"), "{screen}");
    assert!(screen.contains("r Try again"), "{screen}");
    assert!(!bench.app.input_mode);

    bench.press(KeyCode::Char('r'));
    bench.finish_start();
    assert_eq!(starts_of("fail"), [false, false]);

    bench.press(KeyCode::Esc);
    let screen = bench.draw();
    assert!(screen.contains("Enter tries again"), "{screen}");
    assert!(!screen.contains("Bots 1"), "{screen}");

    bench.press(KeyCode::Enter);
    bench.draw();
    bench.finish_start();
    assert_eq!(starts_of("fail").len(), 3);
}

#[test]
fn a_chat_that_closes_stops_typing_and_restarts_only_when_asked() {
    let mut bench = Bench::running("end");
    bench.press(KeyCode::Char('i'));
    bench.draw();

    bench.mux.bot_chats.lock().unwrap().clear();
    bench.app.refresh_preview();
    let screen = bench.draw();
    assert!(screen.contains("chat ended"), "{screen}");
    assert!(screen.contains("The chat ended."), "{screen}");
    assert!(screen.contains("r Start again"), "{screen}");
    assert!(!bench.app.input_mode);

    bench.app.select_tab(DashboardTab::Graph);
    bench.app.select_tab(DashboardTab::Bots);
    bench.draw();
    assert!(starts_of("end").is_empty());

    bench.press(KeyCode::Char('r'));
    bench.finish_start();
    assert_eq!(starts_of("end"), [false]);
}

#[test]
fn a_chat_started_elsewhere_replaces_the_failure() {
    let mut bench = Bench::stopped("elsewhere", start_fails);
    bench.press(KeyCode::Enter);
    bench.draw();
    bench.finish_start();

    bench.open_pane("elsewhere");
    let bots = vec![running_bot("elsewhere", "release helper")];
    bench.app.apply_bots_loaded(Ok(loaded(bots)));

    assert_eq!(bench.chat("elsewhere").pane_id(), Some("%elsewhere"));
    assert!(bench.app.bots.chat_phases.is_empty());
}

#[test]
fn another_multiplexer_shows_why_and_starts_nothing() {
    let mux = TestMux {
        other_multiplexer: Some("wezterm"),
        ..TestMux::default()
    };
    let bots = vec![sample_chat_loaded("wez", "release helper")];
    let mut bench = Bench::new(mux, start_ok, bots);

    bench.press(KeyCode::Enter);
    bench.draw();
    bench.press(KeyCode::Char('r'));
    let screen = bench.draw();

    assert!(
        screen.contains("A bot chat needs tmux, but this is wezterm"),
        "{screen}"
    );
    assert!(!screen.contains("Try again"), "{screen}");
    assert!(starts_of("wez").is_empty());
}

#[test]
fn another_bot_that_needs_you_does_not_take_the_keys_or_move_the_chat() {
    let mut bench = Bench::running("mine");
    let bots = || {
        vec![
            running_bot("mine", "release helper"),
            running_bot("other", "a changelog"),
        ]
    };
    bench.app.apply_bots_loaded(Ok(loaded(bots())));
    bench.open_pane("other");
    bench.app.bots.selected = Some(NodeId::Bot("mine".to_string()));
    bench.press(KeyCode::Char('i'));
    bench.draw();
    let frame = bench.chat("mine").frame;

    let waiting = Loaded {
        chat_agents: vec![sample_agent("%other", "chat", AgentStatus::Waiting, None)],
        facts: Default::default(),
        ..loaded(bots())
    };
    bench.app.apply_bots_loaded(Ok(waiting));
    let ready = ChatReady {
        pane_id: "%other".to_string(),
        notice: None,
        take_input: true,
    };
    let started = AppEvent::ChatStarted(ChatId::Bot("other".to_string()), Ok(ready));
    bench.app.apply_event(started);
    let screen = bench.draw();
    bench.press(KeyCode::Char('x'));

    assert_eq!(bench.app.bots.nodes[0].id, "other");
    assert!(screen.contains("Bots 1"), "{screen}");
    assert!(screen.contains("◆ a changelog"), "{screen}");
    assert_eq!(bench.typed(), [typed("%mine", "x")]);
    assert_eq!(bench.chat("mine").frame, frame);
    assert_eq!(bench.mux.resized.lock().unwrap().len(), 1);
}

#[test]
fn a_chat_that_becomes_ready_after_leaving_it_does_not_take_the_keys() {
    let mut bench = Bench::stopped("left", start_ok);
    bench.press(KeyCode::Enter);
    bench.draw();
    bench.press(KeyCode::Esc);
    assert!(bench.draw().contains("starting"));

    bench.finish_start();

    assert!(!bench.app.input_mode);
    assert_eq!(bench.app.keymap_context(), Context::BotsNormal);
    assert_eq!(bench.app.input_target(), None);
}

#[test]
fn keys_meant_for_a_removed_bot_reach_nothing() {
    let mut bench = Bench::running("gone");
    bench.app.agents = vec![sample_agent("%agent", "a", AgentStatus::Working, None)];
    bench.app.table_state.select(Some(0));
    bench.press(KeyCode::Char('i'));
    bench.draw();

    let foreman = sample_foreman_loaded(
        "f-stopped",
        "lantern",
        ForemanState::Stopped,
        Vec::new(),
        Vec::new(),
    );
    bench.app.apply_bots_loaded(Ok(loaded(vec![foreman])));
    bench.press(KeyCode::Char('s'));
    bench.press(KeyCode::Char('X'));

    let (message, _) = bench.app.status_message.clone().unwrap();
    assert_eq!(message, "release helper is gone");
    assert!(bench.typed().is_empty());
    assert!(bench.app.bots.busy.is_empty());
    assert_eq!(bench.app.bots.confirm_stop, None);
    assert!(bench.app.bot_chats.is_empty());
}

#[test]
fn the_list_shows_the_end_of_a_running_chat_without_resizing_it() {
    let mut bench = Bench::running("preview");
    let long = (0..100).map(|n| format!("line {n}\n")).collect::<String>();
    *bench.mux.screen.lock().unwrap() = Some(long);
    bench.app.refresh_preview();

    let screen = bench.draw();

    assert!(screen.contains("line 99"), "{screen}");
    assert!(!screen.contains("line 10 "), "{screen}");
    assert!(screen.contains("Enter opens it"), "{screen}");
    assert!(bench.mux.resized.lock().unwrap().is_empty());
}
