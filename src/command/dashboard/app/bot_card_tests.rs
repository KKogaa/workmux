use std::path::PathBuf;
use std::sync::{Arc, atomic::Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use tempfile::TempDir;

use super::super::bots::tests::{render_text, sample_agent, sample_chat_loaded, test_app_on};
use super::*;
use crate::bot_question::{self, AskedQuestion};
use crate::bot_rules::{AddedBy, Covers, MAX_RULES_PER_ANSWER, RuleAnswer};
use crate::bot_store::StartRules;
use crate::command::bot_chat::ChatStatus;
use crate::command::bots::AnyBot;
use crate::command::dashboard::actions::Action;
use crate::command::dashboard::app::{BotsCommand, DashboardTab};
use crate::command::dashboard::bots::{Loaded, NodeId};
use crate::command::dashboard::handle_terminal_event;
use crate::dialog::tests::CLAUDE_DIALOG;
use crate::multiplexer::AgentPane;
use crate::multiplexer::types::ChatPane;
use crate::state::TurnFrom;
use crate::workflow::create::tests::TestMux;

const WIDE: (u16, u16) = (120, 38);
const CHAT: &str = "%9";
const WORKER: &str = "%2";
const LINT: &str = "gh workflow run lint.yml";
const DELETE: [&str; 2] = ["Bash command", "workmux remove retry-login"];
const OPTIONS: [&str; 3] = ["Yes", "Yes, and always allow it", "No"];

fn screen(detail: &[&str], options: &[&str]) -> String {
    let options = options.iter().enumerate();
    let options = options.map(|(at, label)| format!("   {}. {label}\n", at + 1));
    let detail = match detail {
        [title @ "Bash command", command @ ..] => {
            format!("{title}\n╌╌╌\n {}\n╌╌╌", command.join("\n "))
        }
        detail => detail.join("\n "),
    };
    format!(
        "────────\n {detail}\n\n Do you want to proceed?\n{}\n esc to cancel\n",
        options.collect::<String>()
    )
}

fn delete_screen() -> String {
    screen(&DELETE, &OPTIONS)
}

struct Desk {
    app: App,
    mux: Arc<TestMux>,
    chat: AgentPane,
    root: TempDir,
    store: BotStore,
    id: String,
}

impl Desk {
    fn new(screen: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("harbor");
        std::fs::create_dir(&repo).unwrap();
        crate::test_support::init_repo(&repo);
        let store = BotStore::new(&root.path().join("state"));
        let repos = [repo.to_str().unwrap().to_string()];
        let bot = store.create("release helper", "Release", &repos, StartRules::default());
        let id = bot.unwrap().id;
        let mux = Arc::new(TestMux::default());
        let pane = ChatPane {
            pane_id: CHAT.to_string(),
            session_id: None,
        };
        let mut panes = mux.bot_chats.lock().unwrap();
        panes.insert(id.clone(), pane);
        drop(panes);
        let (mut app, _) = test_app_on(mux.clone());
        app.bots.run_form_job = |_, _| panic!("no test here changes a bot");
        app.bots.state_dir = Some(store.state_dir().to_path_buf());
        let chat = sample_agent(CHAT, "chat", AgentStatus::Waiting, None);
        let mut desk = Self {
            app,
            mux,
            chat,
            root,
            store,
            id,
        };
        desk.show(screen);
        desk
    }

    fn folder(&self) -> PathBuf {
        self.root.path().join("harbor").canonicalize().unwrap()
    }

    fn ask_from(&mut self, command: &str, turn: Option<TurnFrom>) {
        let question = AskedQuestion {
            pane_id: CHAT.to_string(),
            session_id: None,
            asked_at: 1,
            tool: "Bash".to_string(),
            input: serde_json::json!({"command": command}),
            cwd: self.folder(),
            turn,
        };
        bot_question::forget(&self.store, CHAT, None).unwrap();
        bot_question::remember(&self.store, &self.id, question).unwrap();
        self.show(&screen(&["Bash command", command], &OPTIONS));
    }

    fn ask(&mut self, command: &str) {
        self.ask_from(command, None);
    }

    fn rules(&self) -> Vec<Rule> {
        self.store.load(&self.id).unwrap().rules
    }

    fn add_rules(&self, rules: impl IntoIterator<Item = Rule>) {
        let change = |saved: &mut Vec<Rule>| {
            saved.extend(rules);
            Ok(())
        };
        self.store.change_rules(&self.id, change).unwrap();
    }

    fn opened(screen: &str) -> Self {
        let mut desk = Self::new(screen);
        desk.press(KeyCode::Enter);
        desk.app.input_mode = false;
        assert_eq!(desk.app.bots.opened.as_deref(), Some(desk.id.as_str()));
        desk
    }

    fn show(&mut self, screen: &str) {
        *self.mux.screen.lock().unwrap() = Some(screen.to_string());
        self.load();
    }

    fn load(&mut self) {
        let mut asking = sample_chat_loaded(&self.id, "release helper");
        if let AnyBot::Chat(bot) = &mut asking.bot {
            bot.chat = ChatStatus::Running {
                pane_id: CHAT.to_string(),
                old: Vec::new(),
            };
            bot.work = Some(Vec::new());
        }
        self.app.apply_bots_loaded(Ok(Loaded {
            bots: vec![asking, sample_chat_loaded("c2", "docs keeper")],
            damaged: Vec::new(),
            chat_agents: vec![self.chat.clone()],
            facts: Default::default(),
        }));
    }

    /// Changes the screen and reads it again, without a new list of bots.
    fn show_only(&mut self, screen: &str) {
        *self.mux.screen.lock().unwrap() = Some(screen.to_string());
        self.app.read_bot_dialogs();
    }

    fn draw_at(&mut self, (width, height): (u16, u16)) -> String {
        let screen = render_text(&mut self.app, width, height);
        self.app.card_was_drawn(Instant::now());
        self.app.sync_chat();
        screen
    }

    fn draw(&mut self) -> String {
        self.draw_at(WIDE)
    }

    fn wait(&mut self, time: Duration) {
        if let Some(card) = &mut self.app.bots.card {
            card.reading = match card.reading {
                Reading::InView(since) => Reading::InView(since - time),
                other => other,
            };
        }
    }

    /// Leaves the question in view long enough to answer it.
    fn read(&mut self) -> String {
        self.draw();
        self.wait(READ_TIME);
        self.draw();
        self.draw()
    }

    fn has_working_keys(&self) -> bool {
        let card = self.app.bots.card.as_ref();
        card.is_some_and(CardOnScreen::has_working_keys)
    }

    fn event(&mut self, event: Event) {
        handle_terminal_event(&mut self.app, event, Instant::now(), &mut Instant::now());
    }

    fn press(&mut self, code: KeyCode) {
        self.press_read_at(code, Instant::now());
    }

    /// Handles a key now that was read at `read_at`.
    fn press_read_at(&mut self, code: KeyCode, read_at: Instant) {
        let event = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        handle_terminal_event(&mut self.app, event, read_at, &mut Instant::now());
    }

    fn typed(&self) -> Vec<(String, String)> {
        self.mux.typed.lock().unwrap().clone()
    }

    fn said(&self) -> &str {
        let message = self.app.status_message.as_ref();
        message.map_or("", |(message, _)| message.as_str())
    }
}

fn to_chat(key: &str) -> Vec<(String, String)> {
    vec![(CHAT.to_string(), key.to_string())]
}

fn answers(open: fn(&str) -> Desk, code: char, key: &str, said: &str) {
    let mut desk = open(CLAUDE_DIALOG);
    let screen = desk.read();
    assert!(screen.contains("Needs your answer"), "{screen}");
    assert!(screen.contains("y allow once   n deny"), "{screen}");
    assert!(screen.contains("y/n Answer"), "{screen}");

    desk.press(KeyCode::Char(code));

    assert_eq!(desk.typed(), to_chat(key));
    assert_eq!(desk.said(), said);
    let screen = desk.draw();
    assert!(!screen.contains("Needs your answer"), "{screen}");
    desk.press(KeyCode::Char(code));
    assert_eq!(desk.typed(), to_chat(key));
}

#[test]
fn y_and_n_send_their_one_key_to_the_chat() {
    for open in [Desk::new, Desk::opened] {
        answers(open, 'y', "1", "Allowed once");
        answers(open, 'n', "4", "Denied");
    }
}

type Stray = (&'static str, fn(&mut Desk));

/// What a person can be doing when a `y` meant for something else arrives.
const STRAYS: [Stray; 15] = [
    ("the card was never drawn", |desk| {
        desk.app.bots.card = None;
    }),
    ("the question is new on the screen", |desk| {
        desk.app.bots.card = None;
        desk.draw();
        desk.wait(READ_TIME - Duration::from_millis(100));
        desk.draw();
    }),
    ("the last frame drew the keys as not working", |desk| {
        desk.app.bots.card = None;
        desk.draw();
        desk.wait(READ_TIME * 3);
    }),
    ("the key is held", |desk| {
        desk.app.bots.card = None;
        for _ in 0..30 {
            desk.draw();
            desk.press(KeyCode::Char('y'));
        }
    }),
    ("the remove popup is open", |desk| {
        desk.press(KeyCode::Char('D'));
        desk.draw();
        assert!(desk.app.bots.popup.is_some());
        desk.press(KeyCode::Char('y'));
        desk.app.bots.popup = None;
    }),
    ("the remove popup just closed", |desk| {
        desk.press(KeyCode::Char('D'));
        desk.press(KeyCode::Char('n'));
        assert!(desk.app.bots.popup.is_none());
    }),
    ("the help just closed", |desk| {
        desk.press(KeyCode::Char('?'));
        desk.draw();
        desk.press(KeyCode::Char('y'));
        desk.draw();
    }),
    ("the person types to the chat", |desk| {
        desk.app.input_mode = true;
        desk.draw();
        desk.wait(READ_TIME);
        desk.draw();
        assert_eq!(desk.app.bots.card, None);
        desk.app.input_mode = false;
    }),
    ("the person just finished typing", |desk| {
        desk.app.input_mode = true;
        desk.draw();
        desk.app.input_mode = false;
        desk.draw();
    }),
    ("the selection just moved there and back", |desk| {
        desk.app.bots_command(BotsCommand::Next);
        desk.app.bots_command(BotsCommand::Previous);
    }),
    ("the next question just appeared", |desk| {
        desk.show(&screen(&["Bash command", "npm publish"], &OPTIONS));
    }),
    ("the next question was just drawn", |desk| {
        desk.show(&screen(&["Bash command", "npm publish"], &OPTIONS));
        desk.draw();
    }),
    ("the question changed after the last frame", |desk| {
        let next = screen(&["Bash command", "npm publish"], &OPTIONS);
        *desk.mux.screen.lock().unwrap() = Some(next);
    }),
    ("the question closed after the last frame", |desk| {
        *desk.mux.screen.lock().unwrap() = Some("Done.\n".to_string());
    }),
    ("another tab is open", |desk| {
        desk.app.active_tab = DashboardTab::Costs;
        desk.draw();
        desk.app.active_tab = DashboardTab::Bots;
    }),
];

fn sends_nothing(open: fn(&str) -> Desk, code: char, (doing, stray): Stray) {
    let mut desk = open(&delete_screen());
    if code == 'a' {
        desk.ask(LINT);
    }
    desk.read();
    assert!(desk.has_working_keys());
    stray(&mut desk);
    desk.press(KeyCode::Char(code));
    assert!(desk.typed().is_empty(), "{code} was sent while {doing}");
}

#[test]
fn a_stray_key_never_answers() {
    for stray in STRAYS {
        sends_nothing(Desk::new, 'y', stray);
        sends_nothing(Desk::new, 'n', stray);
        sends_nothing(Desk::new, 'a', stray);
        sends_nothing(Desk::opened, 'y', stray);
        sends_nothing(Desk::opened, 'n', stray);
        sends_nothing(Desk::opened, 'a', stray);
    }
}

fn only_plain_keys_answer(open: fn(&str) -> Desk) {
    let mut desk = open(&delete_screen());
    desk.ask(LINT);
    let screen = desk.read();
    assert!(screen.contains("a always allow"), "{screen}");
    let keys_row = screen.lines().position(|row| row.contains("y allow once"));
    let click = |kind| {
        Event::Mouse(MouseEvent {
            kind,
            column: 3,
            row: keys_row.unwrap() as u16,
            modifiers: KeyModifiers::NONE,
        })
    };

    desk.event(Event::Paste("y".to_string()));
    desk.event(Event::Paste("a".to_string()));
    desk.event(click(MouseEventKind::Down(MouseButton::Left)));
    desk.event(click(MouseEventKind::Up(MouseButton::Left)));
    for (code, modifiers) in [
        (KeyCode::Char('Y'), KeyModifiers::SHIFT),
        (KeyCode::Char('Y'), KeyModifiers::NONE),
        (KeyCode::Char('y'), KeyModifiers::CONTROL),
        (KeyCode::Char('y'), KeyModifiers::ALT),
        (KeyCode::Char('n'), KeyModifiers::ALT),
        (KeyCode::Char('A'), KeyModifiers::SHIFT),
        (KeyCode::Char('A'), KeyModifiers::NONE),
        (KeyCode::Char('a'), KeyModifiers::CONTROL),
        (KeyCode::Char('a'), KeyModifiers::ALT),
        (KeyCode::Enter, KeyModifiers::NONE),
    ] {
        desk.event(Event::Key(KeyEvent::new(code, modifiers)));
        desk.app.input_mode = false;
        assert!(desk.typed().is_empty(), "{code:?} {modifiers:?}");
    }
}

#[test]
fn only_the_plain_key_answers() {
    only_plain_keys_answer(Desk::new);
    only_plain_keys_answer(Desk::opened);
}

#[test]
fn the_command_palette_does_not_offer_an_answer() {
    for open in [Desk::new, Desk::opened] {
        let mut desk = open(&delete_screen());
        desk.read();
        desk.press(KeyCode::Char(':'));
        let palette = desk.app.pending_command_palette.as_ref().unwrap();
        let answers = [
            BotsCommand::AllowOnce,
            BotsCommand::AlwaysAllow,
            BotsCommand::Deny,
        ]
        .map(Action::Bots);
        let mut offered = palette.commands.iter().map(|command| &command.action);
        assert!(!offered.any(|action| answers.contains(action)));
    }
}

#[test]
fn an_early_key_says_to_read_first_and_starts_the_time_again() {
    let mut desk = Desk::opened(&delete_screen());
    desk.draw();
    desk.wait(READ_TIME / 2);
    desk.press(KeyCode::Char('y'));
    assert_eq!(desk.said(), "Read it first, then press y");
    desk.wait(READ_TIME / 2);
    desk.draw();
    desk.press(KeyCode::Char('n'));
    assert_eq!(desk.said(), "Read it first, then press n");
    assert!(desk.typed().is_empty());

    desk.read();
    desk.press(KeyCode::Char('y'));
    assert_eq!(desk.typed(), to_chat("1"));
}

const SIZES: [(u16, u16); 3] = [WIDE, (100, 24), (60, 30)];

fn is_too_long(mut desk: Desk, says: &str) {
    for size in SIZES {
        let screen = desk.draw_at(size);
        let words = screen.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(words.contains(says) || size.0 == 60, "{screen}");
        assert!(screen.contains("Too long to show here."), "{screen}");
        assert!(!screen.contains("allow once"), "{screen}");
        assert_eq!(desk.app.bots.card, None);
        desk.press(KeyCode::Char('y'));
    }
    assert!(desk.typed().is_empty());
}

#[test]
fn a_card_that_does_not_fit_has_no_keys() {
    let rows: Vec<String> = (0..40).map(|row| format!("echo row {row}")).collect();
    let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
    let long = screen(&rows, &OPTIONS);
    is_too_long(Desk::new(&long), "i opens the chat to read");
    is_too_long(Desk::opened(&long), "Press i to read and answer it");
}

fn is_whole_or_has_no_keys(mut desk: Desk, size: (u16, u16)) {
    let screen = desk.draw_at(size);
    let has_keys = screen.contains("allow once");
    assert_eq!(desk.app.bots.card.is_some(), has_keys, "{screen}");
    assert!(!has_keys || screen.contains("finished"), "{screen}");
    assert!(has_keys || screen.contains("Too long to show"), "{screen}");
}

#[test]
fn every_word_of_the_question_is_on_a_card_with_keys() {
    let folders = "some/long/folder ".repeat(14);
    let long = format!("rm -rf {folders} && echo finished");
    let long = screen(&["Bash command", &long], &OPTIONS);
    for size in SIZES {
        is_whole_or_has_no_keys(Desk::new(&long), size);
        is_whole_or_has_no_keys(Desk::opened(&long), size);
    }
}

#[test]
fn a_deletion_is_marked_and_other_commands_are_not() {
    let mut desk = Desk::opened(&delete_screen());
    let screen = desk.draw();
    assert!(screen.contains("This deletes something."), "{screen}");
    assert!(screen.contains("workmux remove retry-login"), "{screen}");

    let mut desk = Desk::opened(CLAUDE_DIALOG);
    let screen = desk.draw();
    assert!(screen.contains("touch probe-file.txt"), "{screen}");
    assert!(!screen.contains("This deletes something."), "{screen}");
}

#[test]
fn n_is_not_offered_when_there_are_two_ways_to_say_no() {
    let two_ways = ["Yes", "No", "No, and tell it what to do instead"];
    let mut desk = Desk::opened(&screen(&DELETE, &two_ways));
    let screen = desk.read();
    assert!(screen.contains("y allow once"), "{screen}");
    assert!(!screen.contains("n deny"), "{screen}");

    desk.press(KeyCode::Char('n'));
    assert!(desk.typed().is_empty());
    desk.press(KeyCode::Char('y'));
    assert_eq!(desk.typed(), to_chat("1"));
}

#[test]
fn a_question_without_a_one_time_yes_has_no_card() {
    let always = ["Yes, and always allow it", "No"];
    let mut desk = Desk::opened(&screen(&DELETE, &always));
    let screen = desk.read();
    assert!(!screen.contains("Needs your answer"), "{screen}");
    assert!(screen.contains("its chat asks you something"), "{screen}");
    desk.press(KeyCode::Char('y'));
    assert!(desk.typed().is_empty());
}

#[test]
fn a_key_that_could_not_be_sent_says_why_on_the_card() {
    let mut desk = Desk::opened(&delete_screen());
    desk.read();
    desk.mux.fail_send_keys.store(true, Ordering::SeqCst);

    desk.press(KeyCode::Char('y'));

    let screen = desk.draw();
    assert!(screen.contains("Not sent: send-keys failed"), "{screen}");
    assert!(screen.contains("y allow once"), "{screen}");
    desk.mux.fail_send_keys.store(false, Ordering::SeqCst);
    desk.press(KeyCode::Char('y'));
    assert!(desk.typed().is_empty(), "it has to be read again");
    desk.read();
    desk.press(KeyCode::Char('y'));
    assert_eq!(desk.typed(), to_chat("1"));
}

#[test]
fn a_question_that_changed_is_not_answered_and_is_read_again() {
    let mut desk = Desk::opened(&delete_screen());
    desk.read();
    let next = screen(&["Bash command", "npm publish"], &OPTIONS);
    *desk.mux.screen.lock().unwrap() = Some(next);

    desk.press(KeyCode::Char('y'));

    assert_eq!(desk.said(), "Not sent: the question changed or closed");
    let screen = desk.draw();
    assert!(screen.contains("npm publish"), "{screen}");
    assert!(!desk.has_working_keys());
}

/// The dashboard stalls, so a key waits and is handled after the frame with working keys.
fn a_waiting_key_sends_nothing(code: char, read_early: fn(&mut Desk) -> Instant) {
    let mut desk = Desk::opened(&delete_screen());
    let read_at = read_early(&mut desk);
    desk.draw();
    desk.draw();
    assert!(desk.has_working_keys());

    desk.press_read_at(KeyCode::Char(code), read_at);

    assert!(desk.typed().is_empty(), "{code}");
    assert!(desk.said().starts_with("Read it first"), "{}", desk.said());
}

#[test]
fn a_key_read_before_the_keys_worked_does_not_answer_later() {
    for code in ['y', 'n'] {
        a_waiting_key_sends_nothing(code, |desk| {
            let before_the_card = Instant::now();
            desk.draw();
            desk.wait(READ_TIME);
            before_the_card
        });
        a_waiting_key_sends_nothing(code, |desk| {
            desk.draw();
            desk.wait(READ_TIME);
            Instant::now()
        });
        a_waiting_key_sends_nothing(code, |desk| {
            desk.draw();
            desk.wait(READ_TIME);
            desk.draw();
            Instant::now()
        });
    }
}

#[test]
fn a_question_nobody_can_see_is_not_read() {
    let mut desk = Desk::opened(&delete_screen());
    *desk.mux.current_pane.lock().unwrap() = Some("%1".to_string());
    desk.read();
    assert!(desk.has_working_keys());

    desk.mux.is_window_hidden.store(true, Ordering::SeqCst);
    desk.read();
    assert!(!desk.has_working_keys());
    desk.mux.is_window_hidden.store(false, Ordering::SeqCst);
    desk.press(KeyCode::Char('y'));
    desk.draw();
    desk.press(KeyCode::Char('y'));
    assert!(desk.typed().is_empty(), "right after the window is back");

    desk.read();
    desk.press(KeyCode::Char('y'));
    assert_eq!(desk.typed(), to_chat("1"));
}

#[test]
fn a_question_that_cannot_be_read_any_more_was_not_answered() {
    let mut desk = Desk::opened(&delete_screen());
    desk.read();
    desk.show("Something new.\n");
    assert_eq!(desk.said(), "");
    let screen = desk.draw();
    assert!(!screen.contains("Needs your answer"), "{screen}");
}

#[test]
fn a_question_answered_in_the_chat_takes_its_card_along() {
    let mut desk = Desk::opened(&delete_screen());
    desk.read();
    desk.chat.status = Some(AgentStatus::Working);
    desk.show("Done.\n");
    assert_eq!(desk.said(), "Answered in the chat");
    let screen = desk.draw();
    assert!(!screen.contains("Needs your answer"), "{screen}");
}

/// The chat works, and a worker it started waits.
fn desk_with_a_waiting_worker(chat_waits: bool) -> Desk {
    let mut desk = Desk::new(&delete_screen());
    let mut worker = sample_agent(WORKER, "changelog", AgentStatus::Waiting, None);
    worker.status_ts = Some(200);
    desk.app.bots.agents = vec![worker];
    if !chat_waits {
        desk.chat.status = Some(AgentStatus::Working);
    }
    desk.load();
    let loaded = desk.app.bots.loaded.as_mut().unwrap();
    if let AnyBot::Chat(bot) = &mut loaded.bots[0].bot {
        bot.work = Some(vec![crate::command::bots::BotWork {
            id: "w1".to_string(),
            kind: crate::bot_start::Kind::Worker,
            window: "changelog".to_string(),
            pane_id: WORKER.to_string(),
            dir: "/repos/harbor".into(),
            state: None,
            since: None,
            runs: true,
            through_orchestrator: false,
            from_person: false,
            issue: None,
        }]);
    }
    desk.app.bots.rebuild();
    desk.app.bots_command(BotsCommand::First);
    desk
}

#[test]
fn the_question_of_an_agent_is_answered_where_it_runs() {
    let mut desk = desk_with_a_waiting_worker(false);
    let screen = desk.read();
    assert!(
        screen.contains("worker changelog asks: Do you want to"),
        "{screen}"
    );
    assert!(
        screen.contains("Enter open the bot, then Enter again"),
        "{screen}"
    );
    desk.press(KeyCode::Char('y'));

    desk.press(KeyCode::Enter);
    let screen = desk.read();
    assert!(screen.contains("workmux remove retry-login"), "{screen}");
    assert!(
        screen.contains("Enter go to it and answer there"),
        "{screen}"
    );
    assert!(!screen.contains("allow once"), "{screen}");
    desk.press(KeyCode::Char('y'));
    desk.press(KeyCode::Char('n'));
    assert!(desk.typed().is_empty());

    desk.app.agents = desk.app.bots.agents.clone();
    desk.press(KeyCode::Enter);
    assert_eq!(desk.app.active_tab, DashboardTab::Agents);
    let selected = desk.app.table_state.selected();
    assert_eq!(desk.app.agents[selected.unwrap()].pane_id, WORKER);
    assert!(!desk.app.input_mode);
}

#[test]
fn an_agent_question_that_cannot_be_read_still_has_a_card() {
    let mut desk = desk_with_a_waiting_worker(false);
    desk.show_only("Something else\n");
    let screen = desk.draw();
    assert!(
        screen.contains("worker changelog waits for your answer"),
        "{screen}"
    );
}

#[test]
fn the_next_question_takes_the_place_of_an_answered_one() {
    let mut desk = desk_with_a_waiting_worker(true);
    desk.press(KeyCode::Enter);
    desk.app.input_mode = false;
    let screen = desk.read();
    assert!(screen.contains("1 of 2 · asked"), "{screen}");

    desk.press(KeyCode::Char('y'));

    assert_eq!(desk.typed(), to_chat("1"));
    let screen = desk.read();
    assert!(screen.contains("worker changelog asks:"), "{screen}");
    desk.press(KeyCode::Char('y'));
    assert_eq!(desk.typed(), to_chat("1"));
}

#[test]
fn enter_types_when_the_chat_asks_and_the_agents_list_has_no_answer_keys() {
    let mut desk = desk_with_a_waiting_worker(true);
    desk.press(KeyCode::Enter);
    desk.app.input_mode = false;
    desk.read();
    desk.press(KeyCode::Char('w'));
    assert_eq!(
        desk.app.bots.selected,
        Some(NodeId::Agent(desk.id.clone(), WORKER.to_string()))
    );
    desk.press(KeyCode::Char('y'));
    desk.read();
    desk.press(KeyCode::Char('y'));
    assert!(desk.typed().is_empty());

    desk.press(KeyCode::Char('w'));
    desk.press(KeyCode::Char('y'));
    assert!(desk.typed().is_empty(), "the card was covered until now");
    desk.press(KeyCode::Enter);
    assert!(desk.app.input_mode);
}

#[test]
fn a_long_question_does_not_hide_how_many_more_wait() {
    let mut desk = desk_with_a_waiting_worker(true);
    let long = "cargo test --workspace --all-features --no-fail-fast".repeat(3);
    desk.show_only(&screen(&["Bash command", &long], &OPTIONS));
    for size in [WIDE, (60, 30)] {
        let screen = desk.draw_at(size);
        let row = screen.lines().find(|line| line.contains("asks you: "));
        let row = row.unwrap_or_else(|| panic!("{screen}"));
        assert!(row.contains("…  +1"), "{screen}");
    }
}

fn rule(words: &str, answer: RuleAnswer, added_at: u64) -> Rule {
    Rule {
        id: format!("r{added_at}"),
        answer,
        covers: Covers::starts_with(words).unwrap(),
        place: Place::Everywhere,
        added_at,
        added_by: AddedBy::Person,
    }
}

fn words(screen: &str) -> String {
    let words = screen.split_whitespace().filter(|word| *word != "│");
    words.collect::<Vec<_>>().join(" ")
}

fn assert_shows(screen: &str, expected: &[&str]) {
    let words = words(screen);
    expected
        .iter()
        .for_each(|text| assert!(words.contains(&self::words(text)), "{text}\n{screen}"));
}

#[test]
fn a_saves_a_rule_answers_once_and_shows_the_rule() {
    for open in [Desk::new, Desk::opened] {
        let mut desk = open(&delete_screen());
        desk.ask(LINT);
        let place = format!("this exact command in {}.", with_tilde(&desk.folder()));
        let screen = desk.read();
        let offer = format!("Always allow saves a rule for {place}");
        let keys = "y allow once   a always allow   n deny";
        assert_shows(&screen, &[LINT, &offer, keys, "y/a/n Answer"]);

        desk.press(KeyCode::Char('a'));

        assert_eq!(desk.typed(), to_chat("1"));
        assert_eq!(desk.rules().len(), 1);
        desk.load();
        let screen = desk.draw();
        let kept = format!("This bot won't ask again for {place}");
        let title = "✓ Allowed, and saved as a rule";
        let edit = "Edit or remove it with: workmux bot rule";
        assert_shows(&screen, &[title, "1 of 20 allow rules", LINT, &kept, edit]);
        assert!(!screen.contains("Needs your answer"), "{screen}");
        assert!(!screen.contains("Answer │"), "{screen}");

        desk.press(KeyCode::Char('j'));
        let screen = desk.draw();
        assert!(!screen.contains("saved as a rule"), "{screen}");
    }
}

#[test]
fn the_saved_rule_leaves_for_the_bots_next_question() {
    let mut desk = Desk::opened(&delete_screen());
    desk.ask(LINT);
    desk.read();
    desk.press(KeyCode::Char('a'));
    desk.ask("npm publish");
    let screen = desk.read();
    assert_shows(&screen, &["Needs your answer", "npm publish"]);
    desk.press(KeyCode::Char('y'));
    let screen = desk.draw();
    assert!(!screen.contains("saved as a rule"), "{screen}");
}

#[test]
fn a_full_list_names_the_rule_that_went() {
    let mut desk = Desk::opened(&delete_screen());
    let full = (0..MAX_RULES_PER_ANSWER as u64)
        .map(|at| rule(&format!("gh run view {at}"), RuleAnswer::AlwaysAllow, at));
    desk.add_rules(full);
    desk.ask(LINT);
    desk.read();
    desk.press(KeyCode::Char('a'));
    let screen = desk.draw();
    let gone = "The list was full, so your oldest allow rule is gone: gh run view 0 everywhere.";
    assert_shows(&screen, &[gone, "20 of 20 allow rules"]);
    assert_eq!(desk.rules().len(), MAX_RULES_PER_ANSWER);
}

#[test]
fn a_question_no_rule_can_answer_says_why_and_has_no_a() {
    let deletes = "No rule can allow a command that deletes, so it asks every time.";
    let asks_first = "Your rule asks first for commands that start with: gh pr merge \
                      Edit it with: workmux bot rule y allow once";
    let from_bot = "Another bot's message started this, so you can only allow it once.";
    let cases = [
        ("rm -rf build", None, deletes),
        ("gh pr merge 214 --squash", None, asks_first),
        (
            "sudo ls",
            None,
            "No rule can allow this, so it asks every time.",
        ),
        (LINT, Some(TurnFrom::Bot), from_bot),
    ];
    for (command, turn, why) in cases {
        let mut desk = Desk::opened(&delete_screen());
        desk.add_rules([rule("gh pr merge", RuleAnswer::AskFirst, 1)]);
        desk.ask_from(command, turn);
        let screen = desk.read();
        assert_shows(
            &screen,
            &[command, why, "y allow once   n deny", "y/n Answer"],
        );

        let kept = desk.rules();
        desk.press(KeyCode::Char('a'));
        assert!(desk.typed().is_empty(), "{command}");
        assert_eq!(desk.rules(), kept);
        desk.read();
        desk.press(KeyCode::Char('y'));
        assert_eq!(desk.typed(), to_chat("1"));
    }
}

#[test]
fn an_offer_that_comes_later_has_to_be_read_too() {
    let mut desk = Desk::opened(&screen(&["Bash command", LINT], &OPTIONS));
    let screen = desk.read();
    assert!(!screen.contains("a always allow"), "{screen}");
    desk.press(KeyCode::Char('a'));
    desk.ask(LINT);
    desk.draw();
    assert!(!desk.has_working_keys());
    desk.press(KeyCode::Char('a'));
    assert!(desk.typed().is_empty());
}

#[test]
fn a_card_says_when_its_rule_could_not_be_saved_or_its_answer_not_sent() {
    let mut desk = Desk::opened(&delete_screen());
    desk.ask(LINT);
    desk.read();
    let record = desk.store.dir(&desk.id).join("bot.json");
    let kept = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, "{").unwrap();
    desk.press(KeyCode::Char('a'));
    let screen = desk.draw();
    assert_shows(&screen, &["Not sent: the rule could not be saved:"]);
    assert!(desk.typed().is_empty());

    std::fs::write(&record, kept).unwrap();
    assert!(desk.rules().is_empty());
    desk.load();
    desk.read();
    desk.mux.fail_send_keys.store(true, Ordering::SeqCst);
    desk.press(KeyCode::Char('a'));
    let screen = desk.draw();
    let saved = "The rule is saved, so this bot won't ask again for this exact command in";
    let not_sent = "But the answer was not sent: send-keys failed";
    assert_shows(&screen, &[saved, not_sent, "y allow once   n deny"]);
    assert_eq!(desk.rules().len(), 1);
}

#[test]
fn a_question_that_closed_still_says_that_its_answer_was_not_sent() {
    let mut desk = Desk::opened(&delete_screen());
    desk.ask(LINT);
    desk.read();
    desk.mux.fail_send_keys.store(true, Ordering::SeqCst);
    desk.mux.close_on_failed_key.store(true, Ordering::SeqCst);
    desk.press(KeyCode::Char('a'));
    let screen = desk.draw_at((220, 40));
    assert_shows(&screen, &["But the answer was not sent: send-keys failed"]);
    assert_eq!(desk.rules().len(), 1);
}

#[test]
fn a_dashboard_that_a_bot_opened_answers_nothing() {
    for code in ['y', 'a', 'n'] {
        let mut desk = Desk::opened(&delete_screen());
        desk.ask(LINT);
        *desk.mux.current_pane.lock().unwrap() = Some(CHAT.to_string());
        desk.read();
        desk.press(KeyCode::Char(code));
        let screen = desk.draw();
        assert_shows(
            &screen,
            &["Not sent: Only a person can answer a bot's question."],
        );
        assert!(desk.typed().is_empty(), "{code}");
        assert!(desk.rules().is_empty(), "{code}");
    }
}

#[test]
fn a_narrow_screen_shows_the_same_words() {
    let mut desk = Desk::opened(&delete_screen());
    desk.ask(LINT);
    let screen = desk.draw_at((72, 30));
    let keys = "y allow once   a always allow   n deny";
    assert_shows(
        &screen,
        &[keys, "y/a/n Answer", "Always allow saves a rule for"],
    );
    desk.read();
    desk.press(KeyCode::Char('a'));
    let screen = desk.draw_at((72, 30));
    assert_shows(
        &screen,
        &["✓ Allowed, and saved as a rule", "1 of 20 allow rules"],
    );
}
