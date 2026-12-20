//! The foreman popup: start, pause, resume, stop and unpark from the dashboard.

use std::path::PathBuf;

use anyhow::Result;
use crossterm::event::KeyCode;

use super::app::{App, AppEvent};
use super::foreman_row::{ForemanRow, ForemanState};
use crate::command::foreman;
use crate::command::foreman_store::Store;
use crate::config::global_config_path;
use crate::repos::{self, KnownRepo};

#[derive(Clone)]
pub struct ForemanTarget {
    pub repo: PathBuf,
    pub name: String,
    pub store: Store,
}

#[derive(Clone)]
pub struct ForemanEntry {
    pub target: ForemanTarget,
    pub row: Option<ForemanRow>,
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
    PickRepo {
        cursor: usize,
        filter: String,
        filtering: bool,
    },
    Menu {
        cursor: usize,
    },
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
        Some(ForemanRow::Unmanaged) => return vec![Offer::Start],
        Some(ForemanRow::Status(status)) => status,
    };
    match status.state {
        ForemanState::Running | ForemanState::OutsideWindow => vec![Offer::Pause, Offer::Stop],
        ForemanState::PausedByPolicy { .. } => vec![Offer::Pause, Offer::Resume, Offer::Stop],
        ForemanState::Paused => vec![Offer::Resume, Offer::Stop],
        ForemanState::Stopping => Vec::new(),
        ForemanState::Stopped | ForemanState::Dead => vec![Offer::Start],
    }
}

pub fn parked(row: Option<&ForemanRow>) -> &[String] {
    match row {
        Some(ForemanRow::Status(status)) => &status.parked,
        _ => &[],
    }
}

pub fn perform(job: &ForemanJob, target: &ForemanTarget) -> Result<String> {
    let ForemanTarget { repo, store, .. } = target;
    match job {
        ForemanJob::Start { objective } => foreman::run_start(store, repo, objective.clone()),
        ForemanJob::Pause => foreman::pause(store),
        ForemanJob::Resume => foreman::resume(store),
        ForemanJob::Stop => foreman::request_stop(store).map(|()| "foreman stopping".to_string()),
        ForemanJob::Unpark(item) => foreman::unpark_item(store, repo, item),
    }
}

pub(in crate::command::dashboard) fn filtered_known_repos<'a>(
    known: &'a [KnownRepo],
    filter: &str,
) -> Vec<&'a KnownRepo> {
    let needle = filter.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return known.iter().collect();
    }
    known
        .iter()
        .filter(|repo| {
            repo.name.to_ascii_lowercase().contains(&needle)
                || repo
                    .path
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains(&needle)
        })
        .collect()
}

impl App {
    pub fn open_foreman_panel(&mut self) {
        if let Ok(state_dir) = crate::xdg::state_dir()
            && let Ok(known) = repos::list_known(&state_dir, &self.config.repos, false)
        {
            self.known_repos = known;
        }
        if let Some(repo) = self.default_foreman_repo.clone() {
            self.active_foreman_repo = Some(repo);
            self.foreman_panel = Some(ForemanPanel::Menu { cursor: 0 });
            self.refresh_foreman_row();
            return;
        }
        self.foreman_panel = Some(ForemanPanel::PickRepo {
            cursor: 0,
            filter: String::new(),
            filtering: false,
        });
        self.refresh_foreman_row();
    }

    pub fn open_foreman_repo(&mut self, index: usize) {
        let Some(repo) = self
            .visible_foreman_entries()
            .get(index)
            .map(|entry| entry.target.repo.clone())
        else {
            self.open_foreman_panel();
            return;
        };
        self.active_foreman_repo = Some(repo);
        self.refresh_foreman_row();
        self.foreman_panel = Some(ForemanPanel::Menu { cursor: 0 });
    }

    fn open_picker_at_active(&self) -> ForemanPanel {
        let cursor = self
            .active_foreman_repo
            .as_deref()
            .and_then(|active| self.known_repos.iter().position(|r| r.path == active))
            .unwrap_or(0);
        ForemanPanel::PickRepo {
            cursor,
            filter: String::new(),
            filtering: false,
        }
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
            ForemanPanel::PickRepo {
                cursor,
                filter,
                filtering,
            } => self.pick_repo_key(code, cursor, filter, filtering),
            ForemanPanel::Menu { cursor } => self.menu_key(code, cursor),
        };
    }

    fn pick_repo_key(
        &mut self,
        code: KeyCode,
        cursor: usize,
        mut filter: String,
        filtering: bool,
    ) -> Option<ForemanPanel> {
        if filtering {
            return match code {
                KeyCode::Esc | KeyCode::Enter => Some(ForemanPanel::PickRepo {
                    cursor: 0,
                    filter,
                    filtering: false,
                }),
                KeyCode::Backspace => {
                    filter.pop();
                    Some(ForemanPanel::PickRepo {
                        cursor: 0,
                        filter,
                        filtering: true,
                    })
                }
                KeyCode::Char(c) => {
                    filter.push(c);
                    Some(ForemanPanel::PickRepo {
                        cursor: 0,
                        filter,
                        filtering: true,
                    })
                }
                _ => Some(ForemanPanel::PickRepo {
                    cursor,
                    filter,
                    filtering: true,
                }),
            };
        }

        let items = filtered_known_repos(&self.known_repos, &filter);
        let max_cursor = items.len().saturating_sub(1);
        let cursor = cursor.min(max_cursor);
        let stay = |cursor, filter| {
            Some(ForemanPanel::PickRepo {
                cursor,
                filter,
                filtering: false,
            })
        };
        match code {
            KeyCode::Esc | KeyCode::Char('q') => None,
            KeyCode::Char('j') | KeyCode::Down => stay((cursor + 1).min(max_cursor), filter),
            KeyCode::Char('k') | KeyCode::Up => stay(cursor.saturating_sub(1), filter),
            KeyCode::Char('/') => Some(ForemanPanel::PickRepo {
                cursor,
                filter,
                filtering: true,
            }),
            KeyCode::Enter => {
                let Some(repo) = items.get(cursor).map(|r| r.path.clone()) else {
                    return stay(cursor, filter);
                };
                self.active_foreman_repo = Some(repo);
                self.refresh_foreman_row();
                Some(ForemanPanel::Menu { cursor: 0 })
            }
            KeyCode::Char('f') => {
                let Some(selected) = items.get(cursor).map(|r| (*r).clone()) else {
                    return stay(cursor, filter);
                };
                let next_focused = !selected.focused;
                let Some(cfg_path) = self.config_path.clone().or_else(global_config_path) else {
                    return Some(ForemanPanel::Message(
                        "could not determine global config path".to_string(),
                    ));
                };
                let path_str = selected.path.to_string_lossy().into_owned();
                match repos::set_focus(&cfg_path, &path_str, next_focused) {
                    Ok(focus) => {
                        self.config.repos.focus = focus;
                        self.reload_known_repos();
                        let next_cursor = filtered_known_repos(&self.known_repos, &filter)
                            .iter()
                            .position(|r| r.path == selected.path)
                            .unwrap_or(cursor);
                        let state = if next_focused { "Focused" } else { "Unfocused" };
                        self.set_status(format!("{state} {}", selected.name));
                        stay(next_cursor, filter)
                    }
                    Err(err) => Some(ForemanPanel::Message(format!("{err:#}"))),
                }
            }
            _ => stay(cursor, filter),
        }
    }

    fn menu_key(&mut self, code: KeyCode, cursor: usize) -> Option<ForemanPanel> {
        let row = self.active_foreman_row();
        let offers = offered(row);
        let parked = parked(row).to_vec();
        let menu = |cursor| Some(ForemanPanel::Menu { cursor });
        match code {
            KeyCode::Esc | KeyCode::Char('q') => None,
            KeyCode::Tab => {
                let picker = self.open_picker_at_active();
                self.foreman_panel = Some(picker.clone());
                self.refresh_foreman_row();
                Some(picker)
            }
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
        match self.active_foreman_row() {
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
        let target = self.active_foreman_target()?;
        let repo = target.repo.clone();
        let label = job.busy_label();
        let perform = self.foreman_perform;
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = perform(&job, &target).map_err(|error| format!("{error:#}"));
            let _ = tx.send(AppEvent::Foreman(repo, result));
        });
        Some(ForemanPanel::Busy(label))
    }

    pub fn apply_foreman_result(&mut self, _repo: PathBuf, result: ForemanResult) {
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
        let repo = PathBuf::from("/nonexistent/repo");
        app.default_foreman_repo = Some(repo.clone());
        app.active_foreman_repo = Some(repo.clone());
        app.foreman_entries = vec![ForemanEntry {
            target: ForemanTarget {
                repo,
                name: "repo".to_string(),
                store: store.clone(),
            },
            row: None,
        }];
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
            let (repo, result) =
                std::iter::from_fn(|| Some(self.rx.recv_timeout(Duration::from_secs(60)).unwrap()))
                    .find_map(|event| match event {
                        AppEvent::Foreman(repo, result) => Some((repo, result)),
                        _ => None,
                    })
                    .expect("the channel iterator never ends");
            self.app.apply_foreman_result(repo, result);
        }

        fn no_job_ran(&self) -> bool {
            std::iter::from_fn(|| self.rx.try_recv().ok())
                .all(|event| !matches!(event, AppEvent::Foreman(_, _)))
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
            match self.app.active_foreman_row()? {
                ForemanRow::Status(status) => Some(status.state.clone()),
                ForemanRow::Unreadable | ForemanRow::Unmanaged => None,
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

        t.app.foreman_entries[0].row = Some(status(ForemanState::Running));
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
        let target = t.app.active_foreman_target().unwrap();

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

    isolated!(f_without_a_repository_opens_picker_empty_state, {
        let mut t = fixture(None);
        t.app.default_foreman_repo = None;
        t.app.active_foreman_repo = None;
        t.app.foreman_entries.clear();
        t.app.known_repos.clear();
        apply_action(&mut t.app, Action::OpenForeman);
        assert!(matches!(
            t.app.foreman_panel,
            Some(ForemanPanel::PickRepo { .. })
        ));
        let shown = t.screen();
        assert!(shown.contains("No repositories found"), "{shown}");
        assert!(shown.contains("workmux repos add"), "{shown}");
    });

    isolated!(tab_in_menu_switches_to_picker_and_f_toggles_focus, {
        let mut t = with_record(record("running", &[]));
        let r1 = tempfile::tempdir().unwrap();
        let r2 = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(r1.path().join(".git")).unwrap();
        std::fs::create_dir_all(r2.path().join(".git")).unwrap();
        let state_dir = crate::xdg::state_dir().unwrap();
        crate::repos::remember(&state_dir, r1.path(), crate::repos::RepoSource::Manual);
        crate::repos::remember(&state_dir, r2.path(), crate::repos::RepoSource::Manual);
        let p1 = std::fs::canonicalize(r1.path()).unwrap();
        let p2 = std::fs::canonicalize(r2.path()).unwrap();

        t.app.default_foreman_repo = None;
        t.app.active_foreman_repo = None;
        t.app.reload_known_repos();
        apply_action(&mut t.app, Action::OpenForeman);
        assert!(matches!(
            t.app.foreman_panel,
            Some(ForemanPanel::PickRepo { .. })
        ));

        t.press(KeyCode::Char('f'));
        assert!(!t.app.config.repos.focus.is_empty());
        assert!(t.app.known_repos.iter().any(|r| r.focused));

        t.press(KeyCode::Enter);
        assert!(matches!(
            t.app.foreman_panel,
            Some(ForemanPanel::Menu { cursor: 0 })
        ));
        assert!(
            t.app.active_foreman_repo.as_ref() == Some(&p1)
                || t.app.active_foreman_repo.as_ref() == Some(&p2)
        );
        t.press(KeyCode::Tab);
        assert!(matches!(
            t.app.foreman_panel,
            Some(ForemanPanel::PickRepo { .. })
        ));
    });
}
