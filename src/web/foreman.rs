use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::command::foreman;
use crate::command::foreman_policy;
use crate::command::foreman_store::{Decision, InFlight, Record, State, Store, Window};
use crate::multiplexer::Multiplexer;
use crate::web::foreman_quota::{self, QuotaView};
use crate::web::foreman_words::{self, Summary, Words};
use crate::web::nesting::ItemView;
use crate::web::start::{Place, StartError};

const DECISIONS: usize = 20;

#[derive(Serialize)]
pub struct ForemanView {
    loop_id: String,
    repo: PathBuf,
    objective: String,
    state: State,
    loop_alive: bool,
    sleeping: bool,
    cycle: u64,
    window: Option<Window>,
    in_flight: Vec<InFlight>,
    pub items: Vec<ItemView>,
    parked: Vec<String>,
    decisions: Vec<DecisionView>,
    summary: Summary,
    quota: Option<QuotaView>,
}

#[derive(Serialize)]
struct DecisionView {
    #[serde(flatten)]
    decision: Decision,
    #[serde(flatten)]
    words: Words,
}

#[derive(Clone, Copy)]
pub enum Control {
    Pause,
    Resume,
    Stop,
}

impl Control {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }

    fn apply(self, store: &Store) -> Result<String> {
        match self {
            Self::Pause => foreman::pause(store),
            Self::Resume => foreman::resume(store),
            Self::Stop => foreman::request_stop(store).map(|()| "foreman stopping".to_string()),
        }
    }
}

pub enum Outcome {
    Done(String),
    NoForeman,
    Ambiguous,
    Refused(anyhow::Error),
}

#[derive(Default, Deserialize)]
pub struct Target {
    loop_id: Option<String>,
}

fn records(state_dir: &Path) -> Result<Vec<Result<(Store, Record)>>> {
    Ok(Store::all(state_dir)?
        .into_iter()
        .filter_map(|store| match store.load() {
            Ok(record) => record.map(|record| Ok((store, record))),
            Err(error) => Some(Err(error)),
        })
        .collect())
}

fn view((store, record): (Store, Record)) -> Result<ForemanView> {
    let mut decisions = store.decisions()?;
    decisions.drain(..decisions.len().saturating_sub(DECISIONS));
    let sleeping = record
        .paused_until
        .as_ref()
        .is_some_and(foreman_policy::sleeping);
    let summary = foreman_words::summarize(
        record.state,
        record.paused_until.as_ref(),
        sleeping,
        record.last_decision.as_ref(),
        record.in_flight.len(),
    );
    let decisions = decisions
        .into_iter()
        .map(|decision| DecisionView {
            words: foreman_words::translate(&decision),
            decision,
        })
        .collect();
    let quota = foreman_quota::view(
        record.policy_state.get("quota"),
        time::OffsetDateTime::now_utc(),
    );
    Ok(ForemanView {
        loop_alive: store.loop_alive()?,
        sleeping,
        loop_id: record.loop_id,
        repo: record.repo,
        objective: record.objective,
        state: record.state,
        cycle: record.cycle,
        window: record.window,
        in_flight: record.in_flight,
        items: Vec::new(),
        parked: record.parked,
        decisions,
        summary,
        quota,
    })
}

impl ForemanView {
    pub fn in_flight(&self) -> &[InFlight] {
        &self.in_flight
    }

    pub fn loop_id(&self) -> &str {
        &self.loop_id
    }
}

pub struct Listing {
    pub foremen: Vec<ForemanView>,
    pub warnings: Vec<String>,
}

fn newest_per_repo(found: Vec<(Store, Record)>) -> (Vec<(Store, Record)>, Vec<String>) {
    let mut shown: Vec<(Store, Record)> = Vec::new();
    let mut warnings = Vec::new();
    for mut entry in found {
        let Some(slot) = shown
            .iter()
            .position(|(_, record)| record.repo == entry.1.repo)
        else {
            shown.push(entry);
            continue;
        };
        if entry.1.updated_at > shown[slot].1.updated_at {
            std::mem::swap(&mut entry, &mut shown[slot]);
        }
        warnings.push(ignored(&entry.0, &shown[slot].0, &shown[slot].1));
    }
    (shown, warnings)
}

fn ignored(older: &Store, newer: &Store, record: &Record) -> String {
    let name = |store: &Store| {
        store
            .dir()
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    format!(
        "{} also records a foreman for {}; showing {}, which is newer",
        name(older),
        record.repo.display(),
        name(newer)
    )
}

pub fn list(state_dir: &Path) -> Result<Listing> {
    let found = records(state_dir)?
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let (shown, warnings) = newest_per_repo(found);
    let foremen = shown.into_iter().map(view).collect::<Result<_>>()?;
    Ok(Listing { foremen, warnings })
}

pub fn readable(state_dir: &Path) -> Result<Vec<ForemanView>> {
    let mut foremen = Vec::new();
    for entry in records(state_dir)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "web: skipping unreadable foreman");
                continue;
            }
        };
        match view(entry) {
            Ok(foreman) => foremen.push(foreman),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "web: skipping unreadable foreman");
            }
        }
    }
    Ok(foremen)
}

pub fn places(state_dir: &Path) -> Result<Vec<(PathBuf, Option<String>)>> {
    Ok(records(state_dir)?
        .into_iter()
        .flatten()
        .map(|(_, record)| {
            let session = record.window.and_then(|window| window.session);
            (record.repo, session)
        })
        .collect())
}

pub fn control(state_dir: &Path, control: Control, target: Target) -> Result<Outcome> {
    let (readable, unreadable): (Vec<_>, Vec<_>) =
        records(state_dir)?.into_iter().partition(Result::is_ok);
    let mut found: Vec<_> = readable
        .into_iter()
        .flatten()
        .filter(|(_, record)| {
            target
                .loop_id
                .as_ref()
                .is_none_or(|id| *id == record.loop_id)
        })
        .collect();
    let named = target.loop_id.is_some() && !found.is_empty();
    if let Some(Err(error)) = unreadable.into_iter().next()
        && !named
    {
        return Err(error);
    }
    if found.len() > 1 {
        return Ok(Outcome::Ambiguous);
    }
    let Some((store, _)) = found.pop() else {
        return Ok(Outcome::NoForeman);
    };
    Ok(control
        .apply(&store)
        .map_or_else(Outcome::Refused, Outcome::Done))
}

#[derive(Deserialize)]
pub struct StartForeman {
    pub place: String,
    pub objective: Option<String>,
}

pub fn start(
    mux: &dyn Multiplexer,
    state_dir: &Path,
    places: &[Place],
    request: &StartForeman,
) -> Result<String, StartError> {
    let Some(place) = places.iter().find(|place| place.id == request.place) else {
        return Err(StartError::Invalid("unknown place".to_string()));
    };
    let store = Store::for_repo(state_dir, &place.dir);
    let recorded = store.load().map_err(StartError::Failed)?.is_some();
    let objective = request
        .objective
        .as_deref()
        .map(str::trim)
        .filter(|objective| !objective.is_empty() && !recorded);
    if !recorded && objective.is_none() {
        return Err(StartError::Invalid(
            "an objective is required the first time a foreman starts for a repository".to_string(),
        ));
    }
    foreman::start_in_session(
        &store,
        &place.dir,
        objective.map(str::to_string),
        mux,
        &place.session,
    )
    .map_err(StartError::Failed)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::*;
    use crate::test_support::{is_isolated_child, run_isolated_test};

    const TEST: &str = "web::foreman::tests::refuses_before_starting_anything";

    fn tmux(socket: &Path, args: &[&str]) -> String {
        let output = Command::new("tmux")
            .env_remove("TMUX")
            .arg("-S")
            .arg(socket)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn message(result: Result<String, StartError>) -> String {
        match result {
            Ok(message) => panic!("started: {message}"),
            Err(StartError::Invalid(message)) => message,
            Err(StartError::Failed(error)) => format!("{error:#}"),
        }
    }

    #[test]
    fn refuses_before_starting_anything() {
        let home = if is_isolated_child(TEST) {
            println!("{}", crate::test_support::ISOLATED_TEST_CANARY);
            std::env::current_dir().unwrap()
        } else {
            if Command::new("tmux").arg("-V").output().is_err() {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path();
            fs::write(home.join(".zshrc"), "").unwrap();
            run_isolated_test(
                TEST,
                home,
                &[
                    ("HOME", home),
                    ("XDG_CONFIG_HOME", &home.join("config")),
                    ("XDG_STATE_HOME", &home.join("state")),
                    ("TMUX", Path::new("")),
                    ("TMUX_PANE", Path::new("")),
                ],
            );
            return;
        };
        let socket = home.join("tmux.sock");
        let repo = home.join("app");
        fs::create_dir(&repo).unwrap();
        assert!(
            Command::new("git")
                .arg("init")
                .arg("-q")
                .arg(&repo)
                .status()
                .unwrap()
                .success()
        );
        tmux(
            &socket,
            &[
                "new-session",
                "-d",
                "-s",
                "main",
                "-c",
                home.to_str().unwrap(),
                "sleep 20",
            ],
        );
        let mux = crate::multiplexer::TmuxBackend::for_socket(socket.to_str().unwrap());
        let places = [Place {
            id: "p1".to_string(),
            session: "main".to_string(),
            dir: repo.clone(),
            label: "main · app".to_string(),
            codemaxxing: false,
            orchestrators: Vec::new(),
        }];
        let state_dir = home.join("foreman-state");
        fs::create_dir(&state_dir).unwrap();
        let windows = || tmux(&socket, &["list-windows", "-a", "-F", "#{window_name}"]);
        let ask = |place: &str, objective: Option<&str>| StartForeman {
            place: place.to_string(),
            objective: objective.map(str::to_string),
        };

        assert_eq!(
            message(start(
                &mux,
                &state_dir,
                &places,
                &ask("elsewhere", Some("x"))
            )),
            "unknown place"
        );
        assert!(
            message(start(&mux, &state_dir, &places, &ask("p1", Some("  ")))).contains("objective")
        );

        fs::write(repo.join(".workmux.yaml"), "foreman:\n  window: nonsense\n").unwrap();
        let bad = message(start(&mux, &state_dir, &places, &ask("p1", Some("ship"))));
        assert!(bad.contains("window"), "{bad}");

        fs::remove_file(repo.join(".workmux.yaml")).unwrap();
        if unsafe { libc::geteuid() } != 0 {
            fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o500)).unwrap();
            let blocked = message(start(&mux, &state_dir, &places, &ask("p1", Some("ship"))));
            fs::set_permissions(&state_dir, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(blocked.contains("not writable"), "{blocked}");
        }

        assert!(!windows().lines().any(|name| name == "foreman"));
        tmux(&socket, &["kill-server"]);
    }

    #[test]
    fn readable_skips_broken_records_and_keeps_two_for_one_repo() {
        use crate::command::foreman_store::ConfigSnapshot;

        let temp = tempfile::tempdir().unwrap();
        let state_dir = temp.path();
        let repo = PathBuf::from("/src/shared");
        let make = |folder: &str, loop_id: &str| {
            let store = Store::at(state_dir.join("foreman").join(folder));
            store.ensure_writable().unwrap();
            store
                .save(&Record {
                    v: 1,
                    loop_id: loop_id.to_string(),
                    repo: repo.clone(),
                    objective: "ship".to_string(),
                    config: ConfigSnapshot {
                        cycle_interval_secs: 600,
                        boundary_poll_secs: 1,
                        max_orchestrators: None,
                    },
                    cycle: 1,
                    state: State::Running,
                    paused_at: None,
                    started_at: "2026-12-01T10:00:00Z".to_string(),
                    updated_at: "2026-12-01T10:00:00Z".to_string(),
                    last_decision: None,
                    window: None,
                    policy_state: Default::default(),
                    attempts: Default::default(),
                    breaker: Default::default(),
                    parked: Vec::new(),
                    in_flight: Vec::new(),
                    paused_until: None,
                    logged_window_opening: None,
                    policy_errors: 0,
                })
                .unwrap();
        };
        make("shared-111111111111", "loop-1");
        make("shared-222222222222", "loop-2");
        let broken = state_dir.join("foreman/broken-333333333333");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("record.json"), "{not json").unwrap();

        let shown = readable(state_dir).unwrap();
        let mut ids: Vec<&str> = shown.iter().map(ForemanView::loop_id).collect();
        ids.sort();
        assert_eq!(ids, vec!["loop-1", "loop-2"]);
    }
}
