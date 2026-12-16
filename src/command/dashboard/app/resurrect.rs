//! Agents left behind by an earlier multiplexer server, listed below the live
//! ones and restored on request.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::state::StateStore;
use crate::workflow::resurrect::{
    self, RecoverableKey, ResurrectAction, ResurrectCandidate, ResurrectItemOutcome, ResurrectScope,
};

use super::App;
use super::types::{AppEvent, ResurrectProgress};

impl App {
    /// Rebuild the recoverable list off the UI thread once it is stale.
    pub(super) fn spawn_resurrect_fetch(&mut self, force: bool) {
        if !force
            && self.last_resurrect_fetch.is_some_and(|at| {
                at.elapsed() < Duration::from_secs(self.config.dashboard.resurrect_interval())
            })
        {
            return;
        }
        if self.is_resurrect_fetching.swap(true, Ordering::SeqCst) {
            return;
        }
        self.last_resurrect_fetch = Some(Instant::now());
        let tx = self.event_tx.clone();
        let mux = self.mux.clone();
        let fetching = self.is_resurrect_fetching.clone();
        let generation = self.resurrect_generation;
        std::thread::spawn(move || {
            let plan = StateStore::new()
                .and_then(|store| resurrect::plan(&store, mux.as_ref(), &ResurrectScope::AllRepos));
            fetching.store(false, Ordering::SeqCst);
            match plan {
                Ok(plan) => {
                    let _ = tx.send(AppEvent::ResurrectPlan(generation, plan.candidates));
                }
                Err(error) => tracing::warn!(%error, "dashboard: resurrect plan failed"),
            }
        });
    }

    pub(crate) fn apply_resurrect_plan(
        &mut self,
        generation: u64,
        candidates: Vec<ResurrectCandidate>,
    ) {
        // A plan taken before or during a restore may still list what it restores.
        if generation != self.resurrect_generation || self.resurrect_progress.is_some() {
            return;
        }
        let recoverable: Vec<ResurrectCandidate> = candidates
            .into_iter()
            .filter(|candidate| candidate.action == ResurrectAction::Restore)
            .collect();
        let keys: HashSet<&RecoverableKey> = recoverable.iter().map(|c| &c.key).collect();
        self.resurrect_errors.retain(|key, _| keys.contains(key));
        self.all_recoverable = recoverable;
        self.apply_filters();
    }

    pub(super) fn filter_recoverable(&mut self) {
        let filter = self.filter_text.to_lowercase();
        self.recoverable = self
            .all_recoverable
            .iter()
            .filter(|candidate| {
                [
                    &candidate.repo_name,
                    &candidate.handle,
                    &candidate.agent_display,
                ]
                .iter()
                .any(|field| field.to_lowercase().contains(&filter))
            })
            .cloned()
            .collect();
    }

    /// Rows of the agents table: live agents, then recoverable ones.
    pub fn total_agent_rows(&self) -> usize {
        self.agents.len() + self.recoverable.len()
    }

    pub fn selected_recoverable(&self) -> Option<&ResurrectCandidate> {
        let index = self
            .table_state
            .selected()?
            .checked_sub(self.agents.len())?;
        self.recoverable.get(index)
    }

    pub(crate) fn resurrect_selected(&mut self) {
        let Some(candidate) = self.selected_recoverable().cloned() else {
            return;
        };
        self.start_resurrect(vec![candidate]);
    }

    pub(crate) fn request_resurrect_all(&mut self) {
        if self.resurrect_progress.is_some() || self.recoverable.is_empty() {
            return;
        }
        self.pending_resurrect_all = Some(self.recoverable.clone());
    }

    pub(crate) fn confirm_resurrect_all(&mut self) {
        let Some(batch) = self.pending_resurrect_all.take() else {
            return;
        };
        self.start_resurrect(batch);
    }

    fn start_resurrect(&mut self, batch: Vec<ResurrectCandidate>) {
        if self.resurrect_progress.is_some() {
            return;
        }
        self.resurrect_progress = Some(ResurrectProgress {
            current: 0,
            total: batch.len(),
            label: String::new(),
        });
        for candidate in &batch {
            self.resurrect_errors.remove(&candidate.key);
        }
        let tx = self.event_tx.clone();
        let mux = self.mux.clone();
        let session = self.launch_session.clone();
        std::thread::spawn(move || {
            let outcomes = match StateStore::new() {
                Ok(store) => resurrect::execute_batch(
                    &batch,
                    &store,
                    &mux,
                    session.as_deref(),
                    |current, total, candidate| {
                        let _ = tx.send(AppEvent::ResurrectProgress(
                            current,
                            total,
                            candidate.label(),
                        ));
                    },
                ),
                Err(error) => batch
                    .iter()
                    .map(|candidate| ResurrectItemOutcome {
                        key: candidate.key.clone(),
                        label: candidate.label(),
                        result: Err(format!("{error:#}")),
                    })
                    .collect(),
            };
            let _ = tx.send(AppEvent::ResurrectComplete(outcomes));
        });
    }

    pub(crate) fn finish_resurrect(&mut self, outcomes: Vec<ResurrectItemOutcome>) {
        self.resurrect_progress = None;
        let mut restored = HashSet::new();
        let mut failures = Vec::new();
        for outcome in outcomes {
            match outcome.result {
                Ok(()) => {
                    restored.insert(outcome.key);
                }
                Err(error) => {
                    failures.push(format!("{}: {error}", outcome.label));
                    self.resurrect_errors.insert(outcome.key, error);
                }
            }
        }
        self.all_recoverable
            .retain(|candidate| !restored.contains(&candidate.key));
        let message = match failures.first() {
            None => format!("Resurrected {}", restored.len()),
            Some(first) => format!(
                "Resurrected {}, failed {}: {first}",
                restored.len(),
                failures.len()
            ),
        };
        self.status_message = Some((message, Instant::now()));
        // A plan still in flight predates the restore.
        self.resurrect_generation += 1;
        self.last_resurrect_fetch = None;
        self.refresh();
    }

    /// Say why a pane action does nothing on a row that is not running.
    pub(crate) fn report_not_running(&mut self) {
        self.status_message = Some((
            "Recoverable item is not running; press u to resurrect".to_string(),
            Instant::now(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver};

    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::command::dashboard::actions::{Action, apply_action};
    use crate::command::dashboard::grouping::Heading;
    use crate::command::dashboard::ui::ui;
    use crate::config::MuxMode;
    use crate::multiplexer::AgentPane;
    use crate::test_support::{ISOLATED_TEST_CANARY, is_isolated_child, run_isolated_test};
    use crate::workflow::create::tests::TestMux;
    use crate::workflow::resurrect::ResurrectTarget;

    fn candidate(handle: &str, missing: &Path) -> ResurrectCandidate {
        ResurrectCandidate {
            key: RecoverableKey::Worker {
                repo_root: missing.to_path_buf(),
                handle: handle.to_string(),
            },
            repo_name: "proj".to_string(),
            handle: handle.to_string(),
            agent_display: "claude".to_string(),
            target: ResurrectTarget::Worker {
                repo_root: missing.to_path_buf(),
                handle: handle.to_string(),
                mode: MuxMode::Window,
                agent: None,
                codemaxxing: false,
            },
            action: ResurrectAction::Restore,
            stale_sources: Vec::new(),
            last_active_ts: None,
            pane_title: None,
        }
    }

    fn live_agent(pane_id: &str) -> AgentPane {
        AgentPane {
            parent: None,
            waiting_reason: None,
            label: None,
            codemaxxing: false,
            session: "main".to_string(),
            window_name: "wm-live".to_string(),
            pane_id: pane_id.to_string(),
            window_id: "@1".to_string(),
            window_index: Some(1),
            path: PathBuf::from("/nonexistent/live"),
            pane_title: None,
            status: None,
            status_ts: None,
            activity_ts: None,
            updated_ts: None,
            window_cmd: None,
            agent_command: None,
            agent_kind: None,
            prompt: None,
            remote: None,
        }
    }

    /// One live agent followed by two recoverable workers.
    fn app_with_recoverable(missing: &Path) -> (App, Receiver<AppEvent>) {
        let (tx, rx) = mpsc::channel();
        let mut app = App::new(Arc::new(TestMux::default()), false, tx).unwrap();
        app.all_agents = vec![live_agent("%1")];
        app.apply_resurrect_plan(
            0,
            vec![candidate("one", missing), candidate("two", missing)],
        );
        app.set_selection(Some(0));
        (app, rx)
    }

    fn press(app: &mut App, code: KeyCode) {
        let event = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let mut last_preview_refresh = Instant::now();
        crate::command::dashboard::handle_terminal_event(app, event, &mut last_preview_refresh);
    }

    fn screen(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(160, 40)).unwrap();
        terminal.draw(|f| ui(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        buffer.content().iter().map(|cell| cell.symbol()).collect()
    }

    fn completed(rx: &Receiver<AppEvent>) -> Vec<ResurrectItemOutcome> {
        std::iter::from_fn(|| Some(rx.recv_timeout(Duration::from_secs(60)).unwrap()))
            .find_map(|event| match event {
                AppEvent::ResurrectComplete(outcomes) => Some(outcomes),
                _ => None,
            })
            .expect("the channel iterator never ends")
    }

    #[test]
    fn recoverable_rows_share_selection_and_restore_from_the_dashboard() {
        const NAME: &str = "command::dashboard::app::resurrect::tests::recoverable_rows_share_selection_and_restore_from_the_dashboard";
        if !is_isolated_child(NAME) {
            let home = tempfile::TempDir::new().unwrap();
            run_isolated_test(
                NAME,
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
        let missing = PathBuf::from("/nonexistent/repo");
        let (mut app, rx) = app_with_recoverable(&missing);

        assert_eq!(app.total_agent_rows(), 3);
        assert_eq!(app.layout.headings, vec![(1, Heading::Recoverable(2))]);
        assert!(app.selected_recoverable().is_none());
        app.next();
        assert_eq!(app.selected_recoverable().unwrap().handle, "one");
        app.apply_filters();
        assert_eq!(app.selected_recoverable().unwrap().handle, "one");
        app.previous();
        app.previous();
        assert_eq!(app.selected_recoverable().unwrap().handle, "two");

        for width in [60, 100] {
            let mut narrow = Terminal::new(TestBackend::new(width, 24)).unwrap();
            narrow.draw(|f| ui(f, &mut app)).unwrap();
        }
        let shown = screen(&mut app);
        assert!(shown.contains("Recoverable (2)"), "{shown}");
        assert!(shown.contains("↺ crashed"), "{shown}");
        assert!(shown.contains("Recoverable: proj / two"), "{shown}");

        for action in [
            Action::LoadWipDiff,
            Action::SendCommitDashboard,
            Action::TriggerMergeDashboard,
            Action::KillSelected,
            Action::ApproveSelected,
            Action::MergePr,
            Action::RemoveSelectedWorktree,
            Action::ShowBaseBranchPicker,
            Action::OpenPr,
            Action::OpenPrChecks,
        ] {
            app.status_message = None;
            apply_action(&mut app, action);
            assert!(app.status_message.as_ref().unwrap().0.contains("press u"));
        }
        assert!(app.pending_remove.is_none() && app.pending_kill_pane_id.is_none());

        for cancel in [KeyCode::Char('n'), KeyCode::Esc] {
            press(&mut app, KeyCode::Char('U'));
            assert_eq!(app.pending_resurrect_all.as_ref().unwrap().len(), 2);
            assert!(screen(&mut app).contains("Resurrect 2 item(s)?"));
            press(&mut app, cancel);
            assert!(app.pending_resurrect_all.is_none());
            assert!(app.resurrect_progress.is_none());
        }

        press(&mut app, KeyCode::Enter);
        assert!(!app.input_mode);
        assert_eq!(app.resurrect_progress.as_ref().unwrap().total, 1);
        app.request_resurrect_all();
        assert!(app.pending_resurrect_all.is_none());
        app.finish_resurrect(completed(&rx));
        assert_eq!(app.resurrect_errors.len(), 1);
        assert!(screen(&mut app).contains("! failed"));

        press(&mut app, KeyCode::Char('U'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.resurrect_progress.as_ref().unwrap().total, 2);
        assert!(screen(&mut app).contains("Resurrecting..."));
        assert_eq!(completed(&rx).len(), 2);
    }
}
