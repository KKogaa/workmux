//! The foreman popup: start, pause, resume, stop and unpark from the dashboard.

use std::path::PathBuf;

use anyhow::Result;
use crossterm::event::KeyCode;

use super::app::{App, AppEvent};
use super::foreman_row::{ForemanRow, ForemanState};
use crate::command::foreman;
use crate::command::foreman_store::Store;

#[derive(Clone)]
pub struct ForemanTarget {
    pub repo: PathBuf,
    pub store: Store,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForemanJob {
    Start { objective: Option<String> },
    Pause,
    Resume,
    Stop,
    Unpark(String),
}

impl ForemanJob {
    fn busy_label(&self) -> &'static str {
        match self {
            Self::Start { .. } => "Starting the foreman...",
            Self::Pause => "Pausing the foreman...",
            Self::Resume => "Resuming the foreman...",
            Self::Stop => "Stopping the foreman...",
            Self::Unpark(_) => "Unparking...",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    Start,
    Pause,
    Resume,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForemanPanel {
    Menu { cursor: usize },
    Objective(String),
    ConfirmStop,
    Busy(&'static str),
    Message(String),
}

pub type ForemanResult = Result<String, String>;

pub type ForemanPerform = fn(&ForemanJob, &ForemanTarget) -> Result<String>;

pub fn offered(row: Option<&ForemanRow>) -> Vec<Offer> {
    let status = match row {
        None => return vec![Offer::Start],
        Some(ForemanRow::Unreadable) => return Vec::new(),
        Some(ForemanRow::Status(status)) => status,
    };
    match status.state {
        ForemanState::Running | ForemanState::OutsideWindow => vec![Offer::Pause, Offer::Stop],
        ForemanState::PausedByPolicy { .. } => vec![Offer::Pause, Offer::Resume, Offer::Stop],
        ForemanState::Paused => vec![Offer::Resume, Offer::Stop],
        ForemanState::Stopping => Vec::new(),
        ForemanState::Stopped => vec![Offer::Start],
    }
}

pub fn parked(row: Option<&ForemanRow>) -> &[String] {
    match row {
        Some(ForemanRow::Status(status)) => &status.parked,
        _ => &[],
    }
}

pub fn perform(job: &ForemanJob, target: &ForemanTarget) -> Result<String> {
    let ForemanTarget { repo, store } = target;
    match job {
        ForemanJob::Start { objective } => foreman::run_start(store, repo, objective.clone()),
        ForemanJob::Pause => foreman::pause(store),
        ForemanJob::Resume => foreman::resume(store),
        ForemanJob::Stop => foreman::request_stop(store).map(|()| "foreman stopping".to_string()),
        ForemanJob::Unpark(item) => foreman::unpark_item(store, repo, item),
    }
}

impl App {
    pub fn open_foreman_panel(&mut self) {
        if self.foreman_target.is_none() {
            self.set_status("Foreman: no repository".to_string());
            return;
        }
        self.refresh_foreman_row();
        self.foreman_panel = Some(ForemanPanel::Menu { cursor: 0 });
    }

    pub fn handle_foreman_panel_key(&mut self, code: KeyCode) {
        let Some(panel) = self.foreman_panel.take() else {
            return;
        };
        self.foreman_panel = match panel {
            ForemanPanel::Busy(label) => {
                (code != KeyCode::Esc).then_some(ForemanPanel::Busy(label))
            }
            ForemanPanel::Message(text) => message_key(code, text),
            ForemanPanel::Objective(text) => self.objective_key(code, text),
            ForemanPanel::ConfirmStop => self.confirm_stop_key(code),
            ForemanPanel::Menu { cursor } => self.menu_key(code, cursor),
        };
    }

    fn menu_key(&mut self, code: KeyCode, cursor: usize) -> Option<ForemanPanel> {
        let offers = offered(self.foreman_row.as_ref());
        let parked = parked(self.foreman_row.as_ref()).to_vec();
        let menu = |cursor| Some(ForemanPanel::Menu { cursor });
        match code {
            KeyCode::Esc | KeyCode::Char('q') => None,
            KeyCode::Char('s') if offers.contains(&Offer::Start) => self.start_key(),
            KeyCode::Char('p') if offers.contains(&Offer::Pause) => {
                self.run_foreman_job(ForemanJob::Pause)
            }
            KeyCode::Char('r') if offers.contains(&Offer::Resume) => {
                self.run_foreman_job(ForemanJob::Resume)
            }
            KeyCode::Char('X') if offers.contains(&Offer::Stop) => Some(ForemanPanel::ConfirmStop),
            KeyCode::Char('u') => self.unpark_key(parked.get(cursor), cursor),
            KeyCode::Char('j') | KeyCode::Down => {
                menu((cursor + 1).min(parked.len().saturating_sub(1)))
            }
            KeyCode::Char('k') | KeyCode::Up => menu(cursor.saturating_sub(1)),
            _ => menu(cursor),
        }
    }

    fn confirm_stop_key(&mut self, code: KeyCode) -> Option<ForemanPanel> {
        if code == KeyCode::Char('y') {
            return self.run_foreman_job(ForemanJob::Stop);
        }
        Some(ForemanPanel::Menu { cursor: 0 })
    }

    fn unpark_key(&mut self, item: Option<&String>, cursor: usize) -> Option<ForemanPanel> {
        let Some(item) = item else {
            return Some(ForemanPanel::Menu { cursor });
        };
        self.run_foreman_job(ForemanJob::Unpark(item.clone()))
    }

    /// The first start has no recorded objective to reuse, so it asks for one.
    fn start_key(&mut self) -> Option<ForemanPanel> {
        match self.foreman_row {
            None => Some(ForemanPanel::Objective(String::new())),
            Some(_) => self.run_foreman_job(ForemanJob::Start { objective: None }),
        }
    }

    fn objective_key(&mut self, code: KeyCode, mut text: String) -> Option<ForemanPanel> {
        match code {
            KeyCode::Esc => Some(ForemanPanel::Menu { cursor: 0 }),
            KeyCode::Enter if text.trim().is_empty() => Some(ForemanPanel::Objective(text)),
            KeyCode::Enter => self.run_foreman_job(ForemanJob::Start {
                objective: Some(text.trim().to_string()),
            }),
            KeyCode::Backspace => {
                text.pop();
                Some(ForemanPanel::Objective(text))
            }
            KeyCode::Char(c) => {
                text.push(c);
                Some(ForemanPanel::Objective(text))
            }
            _ => Some(ForemanPanel::Objective(text)),
        }
    }

    /// Run on a thread: a start waits for the loop to take over.
    fn run_foreman_job(&mut self, job: ForemanJob) -> Option<ForemanPanel> {
        let target = self.foreman_target.clone()?;
        let label = job.busy_label();
        let perform = self.foreman_perform;
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = perform(&job, &target).map_err(|error| format!("{error:#}"));
            let _ = tx.send(AppEvent::Foreman(result));
        });
        Some(ForemanPanel::Busy(label))
    }

    pub fn apply_foreman_result(&mut self, result: ForemanResult) {
        self.refresh_foreman_row();
        if !matches!(self.foreman_panel, Some(ForemanPanel::Busy(_))) {
            let message = result.unwrap_or_else(|error| format!("Foreman: {error}"));
            self.set_status(message);
            return;
        }
        self.foreman_panel = Some(match result {
            Ok(message) => {
                self.set_status(message);
                ForemanPanel::Menu { cursor: 0 }
            }
            Err(error) => ForemanPanel::Message(error),
        });
    }
}

fn message_key(code: KeyCode, text: String) -> Option<ForemanPanel> {
    match code {
        KeyCode::Esc => None,
        KeyCode::Enter => Some(ForemanPanel::Menu { cursor: 0 }),
        _ => Some(ForemanPanel::Message(text)),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};

    use crossterm::event::{Event, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use serde_json::{Value, json};

    use super::*;
    use crate::command::dashboard::actions::{Action, apply_action};
    use crate::command::dashboard::foreman_row::ForemanStatus;
    use crate::command::dashboard::ui::ui;
    use crate::test_support::{ISOLATED_TEST_CANARY, is_isolated_child, run_isolated_test};
    use crate::workflow::create::tests::TestMux;

    macro_rules! isolated {
        ($name:ident, $body:block) => {
            #[test]
            fn $name() {
                let name = concat!(
                    "command::dashboard::foreman_panel::tests::",
                    stringify!($name)
                );
                if !is_isolated_child(name) {
                    let home = tempfile::TempDir::new().unwrap();
                    run_isolated_test(
                        name,
                        home.path(),
                        &[
                            ("HOME", home.path()),
                            ("XDG_CONFIG_HOME", home.path()),
                            ("XDG_STATE_HOME", home.path()),
                            ("XDG_CACHE_HOME", home.path()),
                        ],
                    );
                    return;
                }
                println!("{}", ISOLATED_TEST_CANARY);
                $body
            }
        };
    }

    fn status(state: ForemanState) -> ForemanRow {
        ForemanRow::Status(ForemanStatus {
            objective: "ship it".into(),
            state,
            cycle: 1,
            live_orchestrators: 0,
            max_orchestrators: None,
            parked: Vec::new(),
            last_reason: None,
        })
    }

    #[test]
    fn each_state_offers_its_own_controls() {
        let until = || ForemanState::PausedByPolicy {
            until: "9999-01-01T00:00:00Z".into(),
        };
        let offers = |state| offered(Some(&status(state)));
        assert_eq!(offered(None), [Offer::Start]);
        assert_eq!(offered(Some(&ForemanRow::Unreadable)), []);
        assert_eq!(offers(ForemanState::Running), [Offer::Pause, Offer::Stop]);
        assert_eq!(
            offers(ForemanState::OutsideWindow),
            [Offer::Pause, Offer::Stop]
        );
        assert_eq!(offers(until()), [Offer::Pause, Offer::Resume, Offer::Stop]);
        assert_eq!(offers(ForemanState::Paused), [Offer::Resume, Offer::Stop]);
        assert_eq!(offers(ForemanState::Stopping), []);
        assert_eq!(offers(ForemanState::Stopped), [Offer::Start]);
    }

    fn record(state: &str, parked: &[&str]) -> Value {
        json!({
            "v": 1,
            "loop_id": "loop",
            "repo": "/repo",
            "objective": "ship it",
            "config": {"cycle_interval_secs": 600, "boundary_poll_secs": 1},
            "cycle": 4,
            "state": state,
            "paused_at": null,
            "started_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "last_decision": null,
            "window": null,
            "parked": parked,
        })
    }

    struct Fixture {
        app: App,
        rx: Receiver<AppEvent>,
        store: Store,
        _dir: tempfile::TempDir,
    }

    fn fixture(contents: Option<String>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        if let Some(contents) = contents {
            std::fs::write(dir.path().join("record.json"), contents).unwrap();
        }
        let store = Store::at(dir.path().to_path_buf());
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(Arc::new(TestMux::default()), false, tx).unwrap();
        app.foreman_target = Some(ForemanTarget {
            repo: PathBuf::from("/nonexistent/repo"),
            store: store.clone(),
        });
        app.refresh_foreman_row();
        Fixture {
            app,
            rx,
            store,
            _dir: dir,
        }
    }

    fn with_record(value: Value) -> Fixture {
        fixture(Some(value.to_string()))
    }

    impl Fixture {
        fn press(&mut self, code: KeyCode) {
            let event = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
            let mut last_preview_refresh = Instant::now();
            crate::command::dashboard::handle_terminal_event(
                &mut self.app,
                event,
                &mut last_preview_refresh,
            );
        }

        fn keys(&mut self, keys: &str) {
            keys.chars().for_each(|c| self.press(KeyCode::Char(c)));
        }

        fn settle(&mut self) {
            let result =
                std::iter::from_fn(|| Some(self.rx.recv_timeout(Duration::from_secs(60)).unwrap()))
                    .find_map(|event| match event {
                        AppEvent::Foreman(result) => Some(result),
                        _ => None,
                    })
                    .expect("the channel iterator never ends");
            self.app.apply_foreman_result(result);
        }

        fn no_job_ran(&self) -> bool {
            std::iter::from_fn(|| self.rx.try_recv().ok())
                .all(|event| !matches!(event, AppEvent::Foreman(_)))
        }

        fn saved(&self) -> Value {
            self.store.load_as::<Value>().unwrap().unwrap()
        }

        fn status(&self) -> String {
            self.app.status_message.clone().unwrap().0
        }

        fn screen(&mut self) -> String {
            let mut terminal = Terminal::new(TestBackend::new(120, 40)).unwrap();
            terminal.draw(|f| ui(f, &mut self.app)).unwrap();
            let buffer = terminal.backend().buffer();
            buffer.content().iter().map(|cell| cell.symbol()).collect()
        }

        fn state(&self) -> Option<ForemanState> {
            match self.app.foreman_row.as_ref()? {
                ForemanRow::Status(status) => Some(status.state.clone()),
                ForemanRow::Unreadable => None,
            }
        }
    }

    fn echo(job: &ForemanJob, _: &ForemanTarget) -> Result<String> {
        Ok(format!("{job:?}"))
    }

    isolated!(pause_resume_and_stop_change_the_record_like_the_cli, {
        let mut t = with_record(record("running", &[]));
        let _loop = t.store.lock_loop().unwrap();
        t.app.refresh_foreman_row();

        t.press(KeyCode::Char('F'));
        let shown = t.screen();
        assert!(shown.contains("Foreman"), "{shown}");
        assert!(shown.contains("Pause") && shown.contains("Stop"), "{shown}");
        assert!(
            !shown.contains("Resume") && !shown.contains("Start"),
            "{shown}"
        );

        t.keys("p");
        t.settle();
        assert_eq!(t.saved()["state"], "paused");
        assert_eq!(t.saved()["last_decision"]["reason"], "paused by user");
        assert_eq!(t.status(), "foreman paused");
        assert_eq!(t.state(), Some(ForemanState::Paused));

        t.keys("r");
        t.settle();
        assert_eq!(t.saved()["state"], "running");
        assert_eq!(t.state(), Some(ForemanState::Running));

        for cancel in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Enter] {
            t.keys("X");
            assert_eq!(t.app.foreman_panel, Some(ForemanPanel::ConfirmStop));
            assert!(t.screen().contains("Stop the foreman?"));
            t.press(cancel);
            assert!(t.no_job_ran());
            assert_eq!(t.saved()["state"], "running");
        }

        t.keys("Xy");
        t.settle();
        assert_eq!(t.saved()["state"], "stopped");
        assert_eq!(t.saved()["last_decision"]["reason"], "stopped by user");
        assert_eq!(t.state(), Some(ForemanState::Stopping));
        assert!(t.screen().contains("stopping"));
        drop(_loop);
        t.app.refresh_foreman_row();
        assert_eq!(t.state(), Some(ForemanState::Stopped));
    });

    isolated!(a_parked_item_is_unparked_from_the_list, {
        let mut t = with_record(record("running", &["o/r#1", "o/r#2"]));

        t.press(KeyCode::Char('F'));
        let shown = t.screen();
        assert!(
            shown.contains("> o/r#1") && shown.contains("  o/r#2"),
            "{shown}"
        );
        t.keys("jju");
        t.settle();

        assert_eq!(t.saved()["parked"], json!(["o/r#1"]));
        assert_eq!(t.status(), "unparked o/r#2");
        t.keys("u");
        t.settle();
        assert_eq!(t.saved()["parked"], json!([]));
        t.keys("u");
        assert!(t.no_job_ran());
    });

    isolated!(a_first_start_asks_for_the_objective, {
        let mut t = fixture(None);
        t.app.foreman_perform = echo;

        t.press(KeyCode::Char('F'));
        assert!(t.screen().contains("Start"));
        t.keys("pX");
        assert_eq!(t.app.foreman_panel, Some(ForemanPanel::Menu { cursor: 0 }));
        t.keys("s");
        assert!(t.screen().contains("Objective for the foreman"));
        t.press(KeyCode::Enter);
        t.keys("  ");
        t.press(KeyCode::Enter);
        assert!(matches!(
            t.app.foreman_panel,
            Some(ForemanPanel::Objective(_))
        ));
        t.keys("shipx");
        t.press(KeyCode::Backspace);
        t.keys(" it ");
        t.press(KeyCode::Enter);
        assert!(matches!(t.app.foreman_panel, Some(ForemanPanel::Busy(_))));
        t.keys("s");
        t.settle();

        assert_eq!(t.status(), r#"Start { objective: Some("ship it") }"#);
        assert!(t.no_job_ran());

        t.keys("s");
        t.press(KeyCode::Esc);
        assert_eq!(t.app.foreman_panel, Some(ForemanPanel::Menu { cursor: 0 }));
    });

    isolated!(a_later_start_reuses_the_recorded_objective, {
        let mut t = with_record(record("stopped", &[]));
        t.app.foreman_perform = echo;

        t.press(KeyCode::Char('F'));
        t.keys("s");
        assert!(t.screen().contains("Starting the foreman"));
        t.settle();

        assert_eq!(t.status(), "Start { objective: None }");
    });

    isolated!(refusals_are_shown_and_never_crash_the_dashboard, {
        fn refuse(job: &ForemanJob, _: &ForemanTarget) -> Result<String> {
            match job {
                ForemanJob::Start { .. } => {
                    anyhow::bail!("foreman is already running in 'foreman' (session main, pane %7)")
                }
                _ => anyhow::bail!(
                    "orchestrators expose secrets:\n  env:FAKE_TOKEN\n  gh:fake\nstate dir is not writable"
                ),
            }
        }
        let mut t = with_record(record("stopped", &[]));
        t.app.foreman_perform = refuse;

        t.press(KeyCode::Char('F'));
        t.keys("s");
        t.settle();
        let shown = t.screen();
        assert!(shown.contains("already running in 'foreman'"), "{shown}");
        t.press(KeyCode::Enter);
        assert_eq!(t.app.foreman_panel, Some(ForemanPanel::Menu { cursor: 0 }));

        t.app.foreman_row = Some(status(ForemanState::Running));
        t.keys("p");
        t.settle();
        let shown = t.screen();
        assert!(
            shown.contains("env:FAKE_TOKEN") && shown.contains("gh:fake"),
            "{shown}"
        );
        assert!(shown.contains("not writable"), "{shown}");
        t.press(KeyCode::Esc);
        assert!(t.app.foreman_panel.is_none());
        assert!(!t.screen().contains("env:FAKE_TOKEN"));
    });

    isolated!(a_result_after_the_popup_closed_goes_to_the_status_line, {
        let mut t = with_record(record("stopped", &[]));
        t.app.foreman_perform = echo;
        t.press(KeyCode::Char('F'));
        t.keys("s");
        t.press(KeyCode::Esc);
        assert!(t.app.foreman_panel.is_none());
        t.settle();
        assert_eq!(t.status(), "Start { objective: None }");
        assert!(t.app.foreman_panel.is_none());
    });

    isolated!(a_real_refusal_reads_like_the_cli, {
        let t = with_record(record("stopped", &[]));
        let target = t.app.foreman_target.clone().unwrap();

        let error = perform(&ForemanJob::Pause, &target).unwrap_err();
        assert!(error.to_string().contains("stopped"), "{error:#}");
        let error = perform(&ForemanJob::Stop, &target).unwrap_err();
        assert_eq!(error.to_string(), "foreman is already stopped");
        let error = perform(&ForemanJob::Unpark("o/r#9".into()), &target).unwrap_err();
        assert_eq!(error.to_string(), "o/r#9 is not parked");
    });

    isolated!(an_unreadable_record_offers_no_actions, {
        let mut t = fixture(Some("{not json".to_string()));
        t.app.foreman_perform = echo;

        t.press(KeyCode::Char('F'));
        let shown = t.screen();
        assert!(shown.contains("record unreadable"), "{shown}");
        assert!(
            !shown.contains("Pause") && !shown.contains("Start"),
            "{shown}"
        );
        t.keys("prXsyu");
        assert_eq!(t.app.foreman_panel, Some(ForemanPanel::Menu { cursor: 0 }));
        assert!(t.no_job_ran());
        t.press(KeyCode::Esc);
        assert!(t.screen().contains("unreadable record"));
    });

    isolated!(f_without_a_repository_says_so, {
        let mut t = fixture(None);
        t.app.foreman_target = None;
        apply_action(&mut t.app, Action::OpenForeman);
        assert!(t.app.foreman_panel.is_none());
        assert_eq!(t.status(), "Foreman: no repository");
    });
}
