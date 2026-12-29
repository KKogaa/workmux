use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::*;
use crate::bot_start::{BotOwner, Link};
use crate::bot_store::{Bot, StartRules};
use crate::command::foreman_store::{
    ConfigSnapshot, InFlight, Record, SCHEMA_VERSION, State, Store,
};
use crate::multiplexer::LivePaneInfo;
use crate::test_support::init_repo;
use crate::workflow::create::tests::TestMux;

const NOW: i64 = 1_800_000_000;
const OLD_TIME: &str = "2020-01-01T00:00:00Z";

fn rfc3339(ts: i64) -> String {
    OffsetDateTime::from_unix_timestamp(ts)
        .unwrap()
        .format(&Rfc3339)
        .unwrap()
}

struct Fixture {
    temp: tempfile::TempDir,
    store: BotStore,
    repo: PathBuf,
    mux: TestMux,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = BotStore::new(&temp.path().join("state"));
        let repo = temp.path().join("app");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        Self {
            temp,
            store,
            repo: repo.canonicalize().unwrap(),
            mux: TestMux::default(),
        }
    }

    fn state_dir(&self) -> &Path {
        self.store.state_dir()
    }

    fn create_bot(&self, name: &str) -> Bot {
        self.store
            .create(
                name,
                "Keep it green",
                &[self.repo.to_str().unwrap().to_string()],
                StartRules::default(),
            )
            .unwrap()
    }

    fn mark_chat_work(
        &self,
        pane_id: &str,
        bot_id: &str,
        issue: &str,
        command: &str,
        marked_at: Option<i64>,
    ) {
        let owner = BotOwner {
            bot_id: bot_id.to_string(),
            link: Link::Direct,
            work_id: format!("w{}", pane_id.trim_start_matches('%')),
            issue: Some(issue.parse().unwrap()),
            from_person: false,
        };
        self.mux
            .bot_owners
            .lock()
            .unwrap()
            .insert(pane_id.to_string(), owner.encode());
        self.mux
            .bot_pane_commands
            .lock()
            .unwrap()
            .insert(pane_id.to_string(), command.to_string());
        if let Some(ts) = marked_at {
            self.mux
                .bot_pane_marked_at
                .lock()
                .unwrap()
                .insert(pane_id.to_string(), ts);
        }
    }

    fn write_foreman(&self, repo_name: &str, loop_id: &str, state: State, flights: Vec<InFlight>) {
        let repo = self.temp.path().join(repo_name);
        fs::create_dir_all(&repo).unwrap();
        let store = Store::for_repo(self.state_dir(), &repo);
        fs::create_dir_all(store.dir()).unwrap();
        let record = Record {
            v: SCHEMA_VERSION,
            loop_id: loop_id.to_string(),
            repo,
            objective: "Ship".to_string(),
            config: ConfigSnapshot {
                cycle_interval_secs: 600,
                boundary_poll_secs: 1,
                max_orchestrators: Some(2),
            },
            cycle: 1,
            state,
            paused_at: None,
            started_at: OLD_TIME.to_string(),
            updated_at: OLD_TIME.to_string(),
            last_decision: None,
            window: None,
            policy_state: Default::default(),
            attempts: Default::default(),
            parked: Vec::new(),
            in_flight: flights,
            breaker: Default::default(),
            paused_until: None,
            logged_window_opening: None,
            policy_errors: 0,
        };
        store.save(&record).unwrap();
    }

    fn add_live_pane(&self, pane_id: &str, window: &str, command: &str, loop_id: Option<&str>) {
        self.mux.live_panes.lock().unwrap().insert(
            pane_id.to_string(),
            LivePaneInfo {
                pid: None,
                current_command: Some(command.to_string()),
                working_dir: self.repo.clone(),
                title: None,
                session: None,
                window: Some(window.to_string()),
                session_id: None,
                window_id: None,
                window_index: None,
            },
        );
        if let Some(id) = loop_id {
            self.mux
                .foreman_loops
                .lock()
                .unwrap()
                .insert(pane_id.to_string(), id.to_string());
        }
    }
}

fn flight(item: &str, window: &str, pane_id: &str, started_at: &str) -> InFlight {
    InFlight {
        item: item.to_string(),
        window: window.to_string(),
        pane_id: pane_id.to_string(),
        started_at: started_at.to_string(),
        ..InFlight::default()
    }
}

#[test]
fn chat_against_chat_and_foreman_refuse_and_name_the_owner() {
    let fx = Fixture::new();
    let triage = fx.create_bot("triage");
    let issue: IssueRef = "Acme/App#12".parse().unwrap();

    fx.mark_chat_work("%1", &triage.id, "acme/app#12", "claude", None);
    let err = check_free(&fx.mux, &fx.store, "other", &issue, NOW)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "acme/app#12 already belongs to bot 'triage' (window window-%1), so nothing was started."
    );
    check_free(&fx.mux, &fx.store, &triage.id, &issue, NOW).unwrap();

    fx.store.remove(&triage.id).unwrap();
    let err = check_free(&fx.mux, &fx.store, "other", &issue, NOW)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(&format!("bot '{}'", triage.id)),
        "expected bot id fallback: {err}"
    );

    fx.mux.bot_owners.lock().unwrap().clear();
    fx.write_foreman(
        "app",
        "loop-app",
        State::Running,
        vec![flight("Acme/App#12", "orch-12", "%9", OLD_TIME)],
    );
    fx.add_live_pane("%9", "orch-12", "claude", Some("loop-app"));
    let err = check_free(&fx.mux, &fx.store, "other", &issue, NOW)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "acme/app#12 already belongs to foreman 'app' (window orch-12), so nothing was started."
    );
    check_free(&fx.mux, &fx.store, "loop-app", &issue, NOW).unwrap();
}

#[test]
fn ended_work_is_free_while_running_or_fresh_work_holds_the_issue() {
    let fx = Fixture::new();
    let triage = fx.create_bot("triage");
    let issue: IssueRef = "acme/app#12".parse().unwrap();

    fx.mark_chat_work("%1", &triage.id, "acme/app#12", "bash", Some(NOW - 5));
    assert!(check_free(&fx.mux, &fx.store, "other", &issue, NOW).is_err());

    fx.mux
        .bot_pane_marked_at
        .lock()
        .unwrap()
        .insert("%1".to_string(), NOW - 60);
    check_free(&fx.mux, &fx.store, "other", &issue, NOW).unwrap();

    fx.mark_chat_work("%2", &triage.id, "acme/app#12", "claude", None);
    assert!(check_free(&fx.mux, &fx.store, "other", &issue, NOW).is_err());

    fx.mux.bot_owners.lock().unwrap().clear();
    fx.write_foreman(
        "stopped-app",
        "loop-stop",
        State::Stopped,
        vec![flight("acme/app#12", "orch-12", "%old", OLD_TIME)],
    );
    check_free(&fx.mux, &fx.store, "other", &issue, NOW).unwrap();

    fx.add_live_pane("%new", "orch-12", "claude", Some("loop-stop"));
    let err = check_free(&fx.mux, &fx.store, "other", &issue, NOW)
        .unwrap_err()
        .to_string();
    assert!(err.contains("foreman 'stopped-app'"), "{err}");

    fx.mux.live_panes.lock().unwrap().clear();
    let fresh = rfc3339(NOW - 5);
    fx.write_foreman(
        "fresh-app",
        "loop-fresh",
        State::Running,
        vec![flight("acme/app#12", "orch-fresh", "%f", &fresh)],
    );
    fx.add_live_pane("%f", "orch-fresh", "bash", Some("loop-fresh"));
    assert!(check_free(&fx.mux, &fx.store, "other", &issue, NOW).is_err());
    check_free(&fx.mux, &fx.store, "other", &issue, NOW + 60).unwrap();
}

#[test]
fn unreadable_marks_panes_untagged_windows_and_damaged_foremen_refuse() {
    let fx = Fixture::new();
    let issue: IssueRef = "acme/app#12".parse().unwrap();

    fx.mux
        .bot_owners
        .lock()
        .unwrap()
        .insert("%bad".to_string(), "garbage".to_string());
    let err = check_free(&fx.mux, &fx.store, "other", &issue, NOW)
        .unwrap_err()
        .to_string();
    assert!(err.contains("window-%bad"), "{err}");
    fx.mux.bot_owners.lock().unwrap().clear();

    fx.write_foreman(
        "app",
        "loop-app",
        State::Running,
        vec![flight("acme/app#12", "orch-12", "%old", OLD_TIME)],
    );
    fx.add_live_pane("%new", "orch-12", "claude", None);
    let err = check_free(&fx.mux, &fx.store, "other", &issue, NOW)
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "Can't tell whether foreman 'app' is still working on acme/app#12, so nothing was started."
    );

    fx.mux.fail_live_panes.store(true, Ordering::SeqCst);
    let err = check_free(&fx.mux, &fx.store, "other", &issue, NOW)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Can't tell whether foreman 'app'"), "{err}");
    fx.mux.fail_live_panes.store(false, Ordering::SeqCst);
    fx.mux.live_panes.lock().unwrap().clear();

    let corrupt = fx.state_dir().join("foreman").join("broken-0123456789ab");
    fs::create_dir_all(&corrupt).unwrap();
    fs::write(corrupt.join("record.json"), "{").unwrap();
    let err = check_free(&fx.mux, &fx.store, "other", &issue, NOW)
        .unwrap_err()
        .to_string();
    assert!(err.contains("broken-0123456789ab"), "{err}");
}

#[test]
fn foreman_claim_locks_issues_and_skips_ci_and_alert_items() {
    let fx = Fixture::new();
    let bot = fx.create_bot("triage");
    let ci = claim_for_foreman(&fx.mux, &fx.store, "loop-app", "ci:build").unwrap();
    let alert = claim_for_foreman(&fx.mux, &fx.store, "loop-app", "alert:7").unwrap();
    assert!(!fx.store.start_lock_file().exists());
    drop((ci, alert));

    let claim = claim_for_foreman(&fx.mux, &fx.store, "loop-app", "acme/app#12").unwrap();
    let chat_caller = bot_start::Caller::Chat {
        bot_id: bot.id,
        pane_id: "%chat".to_string(),
    };
    let issue: IssueRef = "acme/app#12".parse().unwrap();
    let request = bot_start::Request {
        dir: &fx.repo,
        kind: bot_start::Kind::Worker,
        count: 1,
        issue: Some(&issue),
    };
    let err = bot_start::begin_single_try(&fx.mux, &fx.store, &chat_caller, &request)
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("Another start is running"), "{err}");

    fx.write_foreman(
        "app",
        "loop-app",
        State::Running,
        vec![flight("acme/app#12", "orch-12", "%9", OLD_TIME)],
    );
    fx.add_live_pane("%9", "orch-12", "claude", Some("loop-app"));
    drop(claim);

    let err = bot_start::begin_single_try(&fx.mux, &fx.store, &chat_caller, &request)
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("foreman 'app'"), "{err}");
}
