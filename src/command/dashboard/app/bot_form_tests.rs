use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use crossterm::event::Event;

use super::super::bots::tests::{
    render_text, sample_chat_loaded, sample_foreman_loaded, test_app_on,
};
use super::*;
use crate::bot_store::Damaged;
use crate::command::bot::tests::{store_with_bot, write_foreman};
use crate::command::dashboard::app::types::DashboardTab;
use crate::command::dashboard::bots::{Loaded, LoadedBot};
use crate::command::dashboard::handle_terminal_event;
use crate::command::foreman_state::ForemanState;
use crate::command::foreman_store::State;
use crate::multiplexer::types::ChatPane;
use crate::repos::RepoSource;
use crate::test_support::init_repo;
use crate::workflow::create::tests::TestMux;

const WIDE: (u16, u16) = (120, 38);

static TURN: Mutex<()> = Mutex::new(());
static JOBS: Mutex<Vec<FormJob>> = Mutex::new(Vec::new());
static ANSWER: Mutex<Option<Result<Saved, FormError>>> = Mutex::new(None);

fn locked<T>(mutex: &'static Mutex<T>) -> MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record_job(job: &FormJob, _mux: &Arc<dyn Multiplexer>) -> Result<Saved, FormError> {
    locked(&JOBS).push(job.clone());
    locked(&ANSWER).clone().unwrap()
}

fn row(name: &str) -> RepoRow {
    RepoRow {
        name: format!("acme/{name}"),
        path: PathBuf::from(format!("/repos/{name}")),
        codemaxxing: name == "harbor",
        missing: false,
    }
}

fn three_repos(_config: &ReposConfig, _always: &[PathBuf]) -> Result<Vec<RepoRow>, String> {
    Ok(["harbor", "lantern", "beacon"].map(row).to_vec())
}

fn seven_repos(_config: &ReposConfig, _always: &[PathBuf]) -> Result<Vec<RepoRow>, String> {
    let names = [
        "harbor", "lantern", "beacon", "anchor", "compass", "sail", "tide",
    ];
    Ok(names.map(row).to_vec())
}

fn missing_repo(_config: &ReposConfig, _always: &[PathBuf]) -> Result<Vec<RepoRow>, String> {
    let missing = RepoRow {
        missing: true,
        ..row("harbor")
    };
    Ok(vec![missing, row("lantern")])
}

fn no_repos(_config: &ReposConfig, _always: &[PathBuf]) -> Result<Vec<RepoRow>, String> {
    Ok(Vec::new())
}

fn unreadable_repos(_config: &ReposConfig, _always: &[PathBuf]) -> Result<Vec<RepoRow>, String> {
    Err("repos.json is not valid".to_string())
}

fn saved(message: &str, select: Option<Select>) -> Result<Saved, FormError> {
    Ok(Saved {
        message: message.to_string(),
        select,
    })
}

fn loaded(bots: Vec<LoadedBot>) -> Loaded {
    Loaded {
        bots,
        damaged: Vec::new(),
        chat_agents: Vec::new(),
        facts: Default::default(),
    }
}

fn harbor_foreman() -> LoadedBot {
    let state = ForemanState::Stopped;
    sample_foreman_loaded("f-1", "harbor", state, Vec::new(), Vec::new())
}

struct Bench {
    app: App,
    mux: Arc<TestMux>,
    events: mpsc::Receiver<AppEvent>,
    _turn: MutexGuard<'static, ()>,
}

impl Bench {
    fn new(bots: Vec<LoadedBot>) -> Self {
        let turn = locked(&TURN);
        locked(&JOBS).clear();
        *locked(&ANSWER) = Some(saved("Saved", None));
        let mux = Arc::new(TestMux::default());
        let (mut app, events) = test_app_on(mux.clone());
        app.bots.run_form_job = record_job;
        app.bots.list_repos = three_repos;
        app.apply_bots_loaded(Ok(loaded(bots)));
        Self {
            app,
            mux,
            events,
            _turn: turn,
        }
    }

    fn with_bot() -> Self {
        Self::new(vec![sample_chat_loaded("b-1", "release helper")])
    }

    fn event(&mut self, event: Event) {
        handle_terminal_event(&mut self.app, event, Instant::now(), &mut Instant::now());
    }

    fn press(&mut self, code: KeyCode) {
        self.event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn keys(&mut self, text: &str) {
        for ch in text.chars() {
            self.press(KeyCode::Char(ch));
        }
    }

    fn save(&mut self) {
        let key = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        self.event(Event::Key(key));
    }

    fn answer(&mut self, answer: Result<Saved, FormError>) {
        *locked(&ANSWER) = Some(answer);
    }

    fn wait_for(&mut self, is_wanted: fn(&AppEvent) -> bool) {
        let events = &self.events;
        let mut arrived = std::iter::from_fn(|| events.recv_timeout(Duration::from_secs(10)).ok());
        let wanted = arrived.find(is_wanted).expect("an answer should arrive");
        self.app.apply_event(wanted);
    }

    fn finish(&mut self) {
        self.wait_for(|event| matches!(event, AppEvent::BotForm(_) | AppEvent::BotRemoved(..)));
    }

    fn open(&mut self, key: char) {
        self.press(KeyCode::Char(key));
        self.wait_for(|event| matches!(event, AppEvent::BotFormRepos(..)));
    }

    fn list(&mut self, bots: Vec<LoadedBot>) {
        self.app.apply_bots_loaded(Ok(loaded(bots)));
    }

    fn draw(&mut self) -> String {
        self.draw_at(WIDE)
    }

    fn draw_at(&mut self, (width, height): (u16, u16)) -> String {
        render_text(&mut self.app, width, height)
    }

    fn form(&self) -> &BotForm {
        match &self.app.bots.popup {
            Some(BotPopup::Form(form)) => form,
            _ => panic!("the form should be open"),
        }
    }

    fn status(&self) -> &str {
        let status = self.app.status_message.as_ref();
        status.map_or("", |(message, _)| message)
    }

    fn fill_new_bot(&mut self) {
        self.open('c');
        self.keys("issue triage");
        self.press(KeyCode::Tab);
        self.keys("Label new issues.");
        self.press(KeyCode::Enter);
        self.keys("Fix the small ones.");
        self.press(KeyCode::Tab);
        self.keys(" ");
        self.press(KeyCode::Down);
        self.keys(" ");
    }
}

fn jobs() -> Vec<FormJob> {
    locked(&JOBS).clone()
}

fn line_after<'a>(screen: &'a str, text: &str) -> &'a str {
    let mut lines = screen.lines().skip_while(|line| !line.contains(text));
    lines.nth(1).unwrap_or_default()
}

#[test]
fn a_filled_form_creates_one_bot_with_exactly_what_was_typed() {
    let mut bench = Bench::new(Vec::new());
    bench.answer(saved(
        "Created bot 'issue triage'",
        Some(Select::Bot("b-9".to_string())),
    ));
    bench.fill_new_bot();
    bench.save();
    bench.finish();

    let expected = FormJob::Create {
        name: "issue triage".to_string(),
        job: "Label new issues.\nFix the small ones.".to_string(),
        repos: vec!["/repos/harbor".to_string(), "/repos/lantern".to_string()],
        at_once: "2".to_string(),
        ask_first: false,
    };
    assert_eq!(jobs(), [expected]);
    assert!(bench.app.bots.popup.is_none());
    assert_eq!(bench.status(), "Created bot 'issue triage'");

    let old = sample_chat_loaded("b-1", "release helper");
    bench.list(vec![old]);
    assert_eq!(
        bench.app.bots.selected,
        Some(NodeId::Bot("b-1".to_string()))
    );
    bench.list(vec![
        sample_chat_loaded("b-1", "release helper"),
        sample_chat_loaded("b-9", "issue triage"),
    ]);
    assert_eq!(
        bench.app.bots.selected,
        Some(NodeId::Bot("b-9".to_string()))
    );
    assert_eq!(bench.app.bots.opened, None);
    assert!(bench.app.bot_chats.is_empty());
    assert!(bench.draw().contains("issue triage"));
}

#[test]
fn the_new_bot_form_shows_every_field_and_what_the_marks_mean() {
    let mut bench = Bench::new(Vec::new());
    bench.fill_new_bot();
    let screen = bench.draw();
    let shown = [
        "New bot",
        "> Chat bot",
        "Foreman bot   a command picks issues in one repository",
        "issue triage",
        "Fix the small ones.",
        "[x] acme/harbor ⚡",
        "[x] acme/lantern",
        "[ ] acme/beacon",
        "what it starts there works without asking you",
        "from the chat settings",
        "2 workers or orchestrators",
        "On its own",
        "up to 2 at once",
        "Ask me first",
        "It always asks before it deletes",
        "Tab next field",
        "Space mark",
        "Ctrl+s create",
        "Esc cancel",
    ];
    for text in shown {
        assert!(screen.contains(text), "missing {text}\n{screen}");
    }
}

#[test]
fn a_failed_save_puts_each_message_under_its_field_and_keeps_the_text() {
    let mut bench = Bench::new(Vec::new());
    bench.answer(Err(FormError::Fields(vec![
        (
            FormField::Name,
            "The name 'issue triage' is already used".to_string(),
        ),
        (
            FormField::AtOnce,
            "Enter a whole number, 1 or more".to_string(),
        ),
    ])));
    bench.fill_new_bot();
    bench.save();
    bench.finish();

    let screen = bench.draw();
    let under_name = line_after(&screen, "Name ");
    assert!(under_name.contains("is already used"), "{screen}");
    let under_at_once = line_after(&screen, "At once");
    assert!(
        under_at_once.contains("Enter a whole number, 1 or more"),
        "{screen}"
    );
    assert!(screen.contains("Fix the small ones."), "{screen}");
    assert!(screen.contains("[x] acme/lantern"), "{screen}");
    assert_eq!(bench.form().focus, FormField::Name);
    assert!(!bench.form().saving);

    bench.keys("2");
    assert_eq!(bench.form().name.text(), "issue triage2");
    assert_eq!(bench.form().error(FormField::Name), None);
    assert!(bench.form().error(FormField::AtOnce).is_some());
}

#[test]
fn an_error_without_a_field_shows_above_the_keys() {
    let mut bench = Bench::new(Vec::new());
    bench.answer(Err(FormError::Other(
        "Could not write the bot folder".to_string(),
    )));
    bench.fill_new_bot();
    bench.save();
    bench.finish();

    let screen = bench.draw();
    assert!(
        screen.contains("Could not write the bot folder"),
        "{screen}"
    );
    assert!(screen.contains("Ctrl+s create"), "{screen}");
    assert_eq!(bench.form().name.text(), "issue triage");
}

#[test]
fn escape_creates_nothing_and_letters_and_pastes_stay_in_the_form() {
    let mut bench = Bench::with_bot();
    bench.open('c');
    bench.keys("qXsD");
    bench.event(Event::Paste("two\nlines".to_string()));
    assert_eq!(bench.form().name.text(), "qXsDtwo lines");
    assert!(!bench.app.should_quit);
    assert!(bench.app.bots.confirm_stop.is_none());

    bench.press(KeyCode::Tab);
    bench.event(Event::Paste("two\r\nlines".to_string()));
    assert_eq!(bench.form().job.text(), "two\nlines");
    bench.press(KeyCode::Esc);

    assert!(bench.app.bots.popup.is_none());
    assert_eq!(jobs(), []);
    assert!(bench.mux.typed.lock().unwrap().is_empty());
    assert!(bench.mux.sent_keys.lock().unwrap().is_empty());
}

#[test]
fn a_form_that_is_saving_ignores_keys() {
    let mut bench = Bench::new(Vec::new());
    bench.fill_new_bot();
    bench.save();
    bench.save();
    bench.press(KeyCode::Esc);
    bench.press(KeyCode::Tab);
    bench.event(Event::Paste("late".to_string()));
    assert!(bench.form().saving);
    assert_eq!(bench.form().focus, FormField::Repos);
    assert!(bench.draw().contains("Creating the bot..."));
    bench.finish();
    assert_eq!(jobs().len(), 1);
}

#[test]
fn at_once_takes_digits_only() {
    let mut bench = Bench::new(Vec::new());
    bench.open('c');
    bench.press(KeyCode::BackTab);
    bench.press(KeyCode::BackTab);
    bench.press(KeyCode::BackTab);
    assert_eq!(bench.form().focus, FormField::AtOnce);
    bench.press(KeyCode::Backspace);
    bench.keys("x1-5");
    bench.event(Event::Paste("a7".to_string()));
    assert_eq!(bench.form().at_once.text(), "157");
}

#[test]
fn marks_stay_when_the_repositories_are_filtered() {
    let mut bench = Bench::new(Vec::new());
    bench.app.bots.list_repos = seven_repos;
    bench.fill_new_bot();
    assert!(bench.draw().contains("7 of 7, 2 marked"));
    bench.keys("tide");
    let screen = bench.draw();
    assert!(screen.contains("[ ] acme/tide"), "{screen}");
    assert!(!screen.contains("acme/sail"), "{screen}");
    assert!(screen.contains("1 of 7, 2 marked"), "{screen}");
    bench.keys(" ");
    assert_eq!(bench.form().repos.marked.len(), 3);
}

#[test]
fn repositories_that_cannot_be_offered_are_explained() {
    let mut bench = Bench::new(Vec::new());
    bench.app.bots.list_repos = no_repos;
    bench.open('c');
    let screen = bench.draw();
    assert!(screen.contains("Add one with workmux repos"), "{screen}");
    bench.press(KeyCode::Esc);

    bench.app.bots.list_repos = unreadable_repos;
    bench.open('c');
    let screen = bench.draw();
    let reason = "Could not list the repositories: repos.json is not valid";
    assert!(screen.contains(reason), "{screen}");
    assert!(!screen.contains("Add one with workmux repos"), "{screen}");
}

#[test]
fn the_form_opens_before_its_repositories_are_listed() {
    let mut bench = Bench::with_bot();
    bench.keys("e 2");
    let screen = bench.draw();
    assert!(screen.contains("Loading the repositories..."), "{screen}");
    bench.save();
    bench.finish();
    let sent = jobs();
    let [FormJob::Edit { name, repos, .. }] = &sent[..] else {
        panic!("one edit is expected: {sent:?}");
    };
    assert_eq!(name.as_deref(), Some("release helper 2"));
    assert_eq!(*repos, None);
}

#[test]
fn a_late_list_of_another_form_is_ignored() {
    let mut bench = Bench::with_bot();
    bench.keys("e");
    let listed = AppEvent::BotFormRepos(Vec::new(), Ok(vec![row("tide")]));
    bench.app.apply_event(listed);
    assert_eq!(bench.form().repo_list, RepoList::Loading);
    bench.press(KeyCode::Esc);
    bench.wait_for(|event| matches!(event, AppEvent::BotFormRepos(..)));
    assert!(bench.app.bots.popup.is_none());
}

#[test]
fn an_edit_sends_only_what_changed() {
    let mut bench = Bench::with_bot();
    bench.answer(saved("Updated bot 'release helper 2'", None));
    bench.open('e');
    let screen = bench.draw();
    assert!(screen.contains("Edit release helper"), "{screen}");
    assert!(screen.contains("Ctrl+s save"), "{screen}");
    assert!(!screen.contains("Kind"), "{screen}");
    assert!(!screen.contains("Its chat uses the old job"), "{screen}");
    bench.keys(" 2");
    bench.save();
    bench.finish();

    let expected = FormJob::Edit {
        id: "b-1".to_string(),
        name: Some("release helper 2".to_string()),
        job: None,
        repos: None,
        at_once: None,
        ask_first: None,
    };
    assert_eq!(jobs(), [expected]);
    assert_eq!(bench.status(), "Updated bot 'release helper 2'");
}

#[test]
fn an_edit_that_changes_nothing_sends_nothing() {
    let mut bench = Bench::with_bot();
    bench.open('e');
    bench.save();
    assert!(bench.app.bots.popup.is_none());
    assert_eq!(jobs(), []);
}

#[test]
fn a_missing_repository_is_named_and_does_not_block_a_rename() {
    let mut bench = Bench::with_bot();
    bench.app.bots.list_repos = missing_repo;
    bench.open('e');
    let screen = bench.draw();
    assert!(screen.contains("[x] acme/harbor"), "{screen}");
    assert!(screen.contains("not found"), "{screen}");
    bench.keys("s");
    bench.save();
    bench.finish();
    assert!(matches!(&jobs()[..], [FormJob::Edit { repos: None, .. }]));
}

#[test]
fn editing_a_bot_whose_chat_runs_says_when_the_change_is_used() {
    let mut bot = sample_chat_loaded("b-1", "release helper");
    if let AnyBot::Chat(chat) = &mut bot.bot {
        chat.chat = ChatStatus::Running {
            pane_id: "%7".to_string(),
            old: Vec::new(),
        };
    }
    let mut bench = Bench::new(vec![bot]);
    bench.open('e');
    let screen = bench.draw();
    assert!(
        screen.contains("Its chat uses the old job and repositories until its next start."),
        "{screen}"
    );
}

#[test]
fn removing_asks_first_and_says_what_is_lost() {
    let mut bench = Bench::with_bot();
    bench.answer(saved("Removed bot 'release helper'", None));
    bench.keys("D");
    let screen = bench.draw();
    for text in [
        "Remove release helper",
        "Remove this bot?",
        "Deleted: its name, job, settings",
        "chat is closed.",
        "Kept: any agents it started go on without a bot",
        "y remove",
        "n cancel",
    ] {
        assert!(screen.contains(text), "missing {text}\n{screen}");
    }
    bench.keys("xqD");
    assert!(bench.app.bots.popup.is_some());
    bench.keys("n");
    assert!(bench.app.bots.popup.is_none());
    bench.keys("D");
    bench.press(KeyCode::Esc);
    assert!(bench.app.bots.popup.is_none());
    assert_eq!(jobs(), []);

    bench.keys("Dy");
    assert!(bench.draw().contains("being removed..."));
    bench.finish();
    let expected = FormJob::Remove {
        id: "b-1".to_string(),
        name: "release helper".to_string(),
    };
    assert_eq!(jobs(), [expected]);
    assert!(bench.app.bots.nodes.is_empty());
    assert_eq!(bench.status(), "Removed bot 'release helper'");
}

#[test]
fn a_bot_removed_from_its_chat_goes_back_to_the_list() {
    let mut bench = Bench::with_bot();
    bench.app.bots.opened = Some("b-1".to_string());
    bench.keys("Dy");
    bench.finish();
    assert_eq!(bench.app.bots.opened, None);
    assert!(bench.app.bot_chats.is_empty());
    assert!(bench.app.bots.nodes.is_empty());
}

#[test]
fn a_failed_removal_keeps_the_bot_and_its_reason() {
    let mut bench = Bench::with_bot();
    bench.answer(Err(FormError::Other("tmux did not answer".to_string())));
    bench.keys("Dy");
    bench.finish();
    let screen = bench.draw();
    assert_eq!(bench.app.bots.nodes.len(), 1);
    assert!(screen.contains("tmux did not answer"), "{screen}");
}

#[test]
fn what_is_kept_names_the_agents() {
    let work = |kind| BotWork {
        id: "w".to_string(),
        kind,
        window: "w".to_string(),
        pane_id: "%1".to_string(),
        dir: PathBuf::from("/repos/harbor"),
        state: None,
        since: None,
        runs: true,
        through_orchestrator: false,
        from_person: false,
        issue: None,
    };
    let history = "the conversation stays in the agent's own history.";
    assert_eq!(kept_text(Some(&[])), format!("Kept: {history}"));
    let one = [work(WorkKind::Worker)];
    let text = kept_text(Some(&one));
    assert!(text.ends_with(&format!("goes on without a bot, and {history}")));
    let ended = BotWork {
        runs: false,
        ..work(WorkKind::Worker)
    };
    assert_eq!(kept_text(Some(&[ended])), format!("Kept: {history}"));
    let both = [work(WorkKind::Orchestrator), work(WorkKind::Worker)];
    let text = kept_text(Some(&both));
    assert!(text.contains(" go on without a bot"), "{text}");
}

#[test]
fn a_foreman_bot_shows_where_its_settings_live() {
    let mut bench = Bench::new(vec![harbor_foreman()]);
    bench.keys("e");
    let screen = bench.draw();
    for text in [
        "Settings of harbor",
        "config.yaml, under foreman",
        "policy_command",
        "max_orchestrators",
        "window",
        "breaker",
        "o open config.yaml",
        "Esc close",
    ] {
        assert!(screen.contains(text), "missing {text}\n{screen}");
    }
    bench.keys("o");
    assert!(bench.app.bots.popup.is_none());
    assert_eq!(bench.mux.opened_panes.load(Ordering::SeqCst), 1);
    let sent = bench.mux.sent_keys.lock().unwrap().clone();
    assert!(
        matches!(&sent[..], [command] if command.ends_with(" config edit")),
        "{sent:?}"
    );

    bench.mux.fail_send_keys.store(true, Ordering::SeqCst);
    bench.keys("eo");
    assert_eq!(
        bench.status(),
        "Could not open config.yaml: send-keys failed"
    );

    bench.keys("D");
    assert!(bench.app.bots.popup.is_none());
    assert_eq!(
        bench.status(),
        "A foreman bot can't be removed here. X stops it."
    );
    assert_eq!(jobs(), []);
}

#[test]
fn a_foreman_bot_starts_in_a_repository_that_has_none() {
    let mut bench = Bench::new(vec![harbor_foreman()]);
    bench.answer(saved(
        "Started lantern",
        Some(Select::ForemanOf(PathBuf::from("/repos/lantern"))),
    ));
    bench.open('c');
    bench.press(KeyCode::BackTab);
    bench.press(KeyCode::Down);
    let screen = bench.draw();
    assert!(screen.contains("> Foreman bot"), "{screen}");
    assert!(!screen.contains("acme/harbor"), "{screen}");
    assert!(screen.contains("Only repositories without"), "{screen}");
    assert!(screen.contains("Ctrl+s start"), "{screen}");

    bench.save();
    let screen = bench.draw();
    assert!(screen.contains("Choose a repository"), "{screen}");
    assert!(screen.contains("The goal is empty"), "{screen}");
    assert_eq!(bench.form().focus, FormField::Repos);

    bench.keys(" ");
    bench.press(KeyCode::Tab);
    bench.keys("Ship 2.0");
    bench.save();
    assert!(bench.draw().contains("Starting the foreman bot..."));
    bench.finish();
    let expected = FormJob::StartForeman {
        repo: PathBuf::from("/repos/lantern"),
        goal: "Ship 2.0".to_string(),
    };
    assert_eq!(jobs(), [expected]);

    let state = ForemanState::Running;
    let lantern = sample_foreman_loaded("f-2", "lantern", state, Vec::new(), Vec::new());
    bench.list(vec![harbor_foreman(), lantern]);
    assert_eq!(
        bench.app.bots.selected,
        Some(NodeId::Bot("f-2".to_string()))
    );
}

#[test]
fn an_unreadable_or_busy_bot_cannot_be_changed() {
    let mut bench = Bench::with_bot();
    let busy = "being removed...";
    bench.app.bots.busy.insert("b-1".to_string(), busy);
    bench.keys("e");
    assert_eq!(bench.status(), "release helper is being removed...");
    bench.app.bots.busy.clear();

    let mut damaged = loaded(Vec::new());
    damaged.damaged.push(Damaged {
        dir: PathBuf::from("/state/bots/broken"),
        error: "invalid JSON".to_string(),
    });
    bench.app.apply_bots_loaded(Ok(damaged));
    bench.keys("D");
    assert_eq!(bench.status(), "This bot's saved state cannot be read");
    assert!(bench.app.bots.popup.is_none());
}

#[test]
fn the_focused_field_stays_in_view_on_small_screens() {
    let mut bench = Bench::new(Vec::new());
    bench.app.bots.list_repos = seven_repos;
    bench.fill_new_bot();
    for size in [(100, 24), (60, 30), (60, 12)] {
        let screen = bench.draw_at(size);
        assert!(screen.contains("[x] acme/lantern"), "{size:?}\n{screen}");
        assert!(screen.contains("Ctrl+s create"), "{size:?}\n{screen}");
    }
    bench.press(KeyCode::BackTab);
    let screen = bench.draw_at((60, 10));
    assert!(screen.contains("Fix the small ones._"), "{screen}");

    bench.press(KeyCode::Tab);
    bench.press(KeyCode::Tab);
    bench.press(KeyCode::Tab);
    let screen = bench.draw_at((60, 12));
    assert!(screen.contains("Ask me first"), "{screen}");
    assert!(screen.contains("changes these settings."), "{screen}");
}

#[test]
fn the_chat_tab_keeps_its_own_advice() {
    let mut bench = Bench::new(Vec::new());
    bench.app.active_tab = DashboardTab::Chat;
    bench.app.chat.view = super::super::ChatView::Failed {
        reason: "claude is not installed".to_string(),
    };
    let screen = bench.draw();
    assert!(
        screen.contains("or change the chat settings in the workmux config."),
        "{screen}"
    );
    assert!(!screen.contains("Press e"), "{screen}");
}

#[test]
fn known_repositories_follow_the_ones_the_bot_has() {
    let known = |name: &str, path: &Path| KnownRepo {
        name: name.to_string(),
        path: path.to_path_buf(),
        focused: false,
        source: RepoSource::Manual,
    };
    let temp = tempfile::tempdir().unwrap();
    let gone = PathBuf::from("/nowhere/gone");
    let other = known("acme/other", temp.path());
    let rows = repo_rows(vec![other], std::slice::from_ref(&gone), |path| {
        path == temp.path()
    });
    assert_eq!(rows[0].path, gone);
    assert!(rows[0].missing && !rows[0].codemaxxing);
    assert_eq!(rows[1].name, "acme/other");
    assert!(!rows[1].missing && rows[1].codemaxxing);
}

fn never_starts(_job: &ForemanJob, _target: &ForemanTarget) -> anyhow::Result<String> {
    panic!("no foreman should start")
}

fn says_started(job: &ForemanJob, target: &ForemanTarget) -> anyhow::Result<String> {
    let ForemanJob::Start { objective } = job else {
        panic!("only a start is expected");
    };
    Ok(format!("{}: {objective:?}", target.repo.display()))
}

fn new_bot(name: &str, repo: &Path, at_once: &str) -> FormJob {
    FormJob::Create {
        name: name.to_string(),
        job: "Label new issues".to_string(),
        repos: vec![repo.to_string_lossy().into_owned()],
        at_once: at_once.to_string(),
        ask_first: true,
    }
}

fn test_mux() -> (Arc<TestMux>, Arc<dyn Multiplexer>) {
    let mux = Arc::new(TestMux::default());
    (mux.clone(), mux)
}

#[test]
fn the_create_job_writes_the_bot_or_names_every_wrong_field() {
    let (temp, store, triage) = store_with_bot();
    let (_, mux) = test_mux();
    let run = |job| run_in(temp.path(), &job, &mux, never_starts);
    let repo = &triage.repos[0];

    let created = run(new_bot("labels", repo, "3")).unwrap();
    assert_eq!(created.message, "Created bot 'labels'");
    let Some(Select::Bot(id)) = created.select else {
        panic!("the new bot should be selected");
    };
    let bot = store.load(&id).unwrap();
    assert_eq!((bot.limit.get(), bot.ask_first), (3, true));
    assert_eq!(bot.repos, triage.repos);

    let error = run(new_bot("triage", &temp.path().join("none"), "0")).unwrap_err();
    let FormError::Fields(errors) = error else {
        panic!("each field should have its own message: {error:?}");
    };
    let fields: Vec<_> = errors.iter().map(|(field, _)| *field).collect();
    assert_eq!(
        fields,
        [FormField::Name, FormField::Repos, FormField::AtOnce]
    );
    assert_eq!(errors[2].1, "Enter a whole number, 1 or more");
}

#[test]
fn the_edit_job_saves_what_changed_and_keeps_the_rest() {
    let (temp, store, triage) = store_with_bot();
    let (_, mux) = test_mux();
    let run = |job| run_in(temp.path(), &job, &mux, never_starts);
    let lib = temp.path().join("lib");
    std::fs::create_dir(&lib).unwrap();
    init_repo(&lib);

    let everything = FormJob::Edit {
        id: triage.id.clone(),
        name: Some("release".to_string()),
        job: Some("Ship it".to_string()),
        repos: Some(as_text(std::slice::from_ref(&lib))),
        at_once: Some("4".to_string()),
        ask_first: Some(!triage.ask_first),
    };
    let updated = run(everything).unwrap();
    assert_eq!(updated.message, "Updated bot 'release'");
    assert_eq!(updated.select, None);
    let release = store.load(&triage.id).unwrap();
    assert_eq!((&*release.name, &*release.job), ("release", "Ship it"));
    assert_eq!(release.repos, [lib.canonicalize().unwrap()]);
    assert_eq!(release.limit.get(), 4);
    assert_eq!(release.ask_first, !triage.ask_first);

    let only_limit = |name: Option<&str>, at_once: &str| FormJob::Edit {
        id: triage.id.clone(),
        name: name.map(str::to_string),
        job: None,
        repos: None,
        at_once: Some(at_once.to_string()),
        ask_first: None,
    };
    run(only_limit(Some("release"), "5")).unwrap();
    let limited = store.load(&triage.id).unwrap();
    assert_eq!(limited.limit.get(), 5);
    assert_eq!((&limited.name, &limited.job), (&release.name, &release.job));
    assert_eq!(limited.repos, release.repos);
    assert_eq!(limited.ask_first, release.ask_first);

    let refused = run(only_limit(None, "0")).unwrap_err();
    let reason = "Enter a whole number, 1 or more".to_string();
    assert_eq!(
        refused,
        FormError::Fields(vec![(FormField::AtOnce, reason)])
    );
    assert_eq!(store.load(&triage.id).unwrap().limit.get(), 5);
}

#[test]
fn the_remove_job_closes_the_chat_and_deletes_the_folder() {
    let (temp, _store, bot) = store_with_bot();
    let (test, mux) = test_mux();
    let pane = ChatPane {
        pane_id: "%7".to_string(),
        session_id: None,
    };
    test.bot_chats.lock().unwrap().insert(bot.id.clone(), pane);
    let job = FormJob::Remove {
        id: bot.id,
        name: bot.name,
    };
    let removed = run_in(temp.path(), &job, &mux, never_starts).unwrap();
    assert_eq!(removed.message, "Removed bot 'triage'");
    assert_eq!(*test.killed_panes.lock().unwrap(), ["%7"]);
    assert!(!bot.dir.exists());
}

#[test]
fn the_foreman_job_starts_only_where_there_is_no_foreman() {
    let (temp, _store, bot) = store_with_bot();
    let (_, mux) = test_mux();
    let repo = bot.repos[0].clone();
    let job = FormJob::StartForeman {
        repo: repo.clone(),
        goal: "Ship 2.0".to_string(),
    };
    let started = run_in(temp.path(), &job, &mux, says_started).unwrap();
    assert_eq!(
        started.message,
        format!("{}: Some(\"Ship 2.0\")", repo.display())
    );

    let store = write_foreman(temp.path(), &repo, "f-1", State::Stopped);
    let before = store.load().unwrap().unwrap().updated_at;
    let refused = run_in(temp.path(), &job, &mux, never_starts).unwrap_err();
    let reason = "This repository already has a foreman bot".to_string();
    assert_eq!(refused, FormError::Fields(vec![(FormField::Repos, reason)]));
    assert_eq!(store.load().unwrap().unwrap().updated_at, before);
}
