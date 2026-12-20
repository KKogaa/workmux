use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tracing::error;

use crate::command::foreman::{self, RestartOutcome};
use crate::command::foreman_store::{Action, Record, State, Store};
use crate::command::resurrect;
use crate::config::Config;
use crate::multiplexer::{Multiplexer, create_backend, detect_backend};
use crate::notifications::foreman as notify_foreman;
use crate::util::write_atomic_durable;
use crate::xdg;

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WatchdogState {
    #[serde(default)]
    failing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct WatchdogReport {
    pub restored_server: bool,
    pub restarted: Vec<String>,
}

impl WatchdogReport {
    pub(crate) fn acted(&self) -> bool {
        self.restored_server || !self.restarted.is_empty()
    }

    pub(crate) fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.restored_server {
            parts.push("tmux server restored".to_string());
        }
        if !self.restarted.is_empty() {
            parts.push(format!("restarted foreman: {}", self.restarted.join(", ")));
        }
        parts.join("; ")
    }
}

struct WatchdogDeps<'a> {
    server_running: &'a dyn Fn() -> Result<bool>,
    resurrect: &'a dyn Fn() -> Result<()>,
    window_live: &'a dyn Fn(&Record) -> Result<bool>,
    restart: &'a dyn Fn(&Store, &Record) -> Result<RestartOutcome>,
    notify: &'a dyn Fn(&str, &str),
}

pub fn run() -> Result<()> {
    let state_dir = xdg::state_dir()?;
    let mux = create_backend(detect_backend());
    let ntfy = Config::load(None).ok().and_then(|c| c.notifications.ntfy);
    let deps = WatchdogDeps {
        server_running: &|| mux.is_running(),
        resurrect: &|| resurrect::run(false, true),
        window_live: &|record| window_live(mux.as_ref(), record),
        restart: &|store, record| {
            foreman::restart_if_running_outcome(store, &record.repo, mux.as_ref())
        },
        notify: &|title, message| notify_foreman::notify_watchdog(ntfy.as_ref(), title, message),
    };
    let report = run_with(&state_dir, &deps)?;
    if report.acted() {
        println!("foreman watchdog: {}", report.summary());
    }
    Ok(())
}

fn window_live(mux: &dyn Multiplexer, record: &Record) -> Result<bool> {
    let Some(window) = &record.window else {
        return Ok(false);
    };
    mux.get_live_pane_info(&window.pane_id)
        .map(|info| info.is_some())
}

fn run_with(state_dir: &Path, deps: &WatchdogDeps<'_>) -> Result<WatchdogReport> {
    let running = match load_running(state_dir) {
        Ok(running) => running,
        Err(err) => {
            return Err(handle_failure(
                state_dir,
                deps.notify,
                vec![err.to_string()],
            ));
        }
    };
    if running.is_empty() {
        clear_failure(state_dir);
        return Ok(WatchdogReport::default());
    }

    let server_up = match (deps.server_running)() {
        Ok(up) => up,
        Err(err) => {
            return Err(handle_failure(
                state_dir,
                deps.notify,
                vec![err.to_string()],
            ));
        }
    };

    let mut report = WatchdogReport::default();
    let mut was_down = BTreeSet::new();
    let mut errors = Vec::new();

    if !server_up {
        for (store, _) in &running {
            if !store.loop_alive().unwrap_or(false) {
                was_down.insert(store.dir().to_path_buf());
            }
        }
        if let Err(err) = (deps.resurrect)() {
            return Err(handle_failure(
                state_dir,
                deps.notify,
                vec![format!("workmux resurrect failed: {err:#}")],
            ));
        }
        report.restored_server = true;
    }

    for (store, record) in &running {
        match tend_foreman(store, record, &was_down, report.restored_server, deps) {
            Ok(Some(label)) => report.restarted.push(label),
            Ok(None) => {}
            Err(err) => errors.push(format!("{}: {err:#}", repo_label(&record.repo))),
        }
    }

    if !errors.is_empty() {
        return Err(handle_failure(state_dir, deps.notify, errors));
    }

    clear_failure(state_dir);
    if report.acted() {
        (deps.notify)("foreman watchdog", &report.summary());
    }
    Ok(report)
}

fn tend_foreman(
    store: &Store,
    record: &Record,
    was_down: &BTreeSet<PathBuf>,
    restored_server: bool,
    deps: &WatchdogDeps<'_>,
) -> Result<Option<String>> {
    let fresh_record = if restored_server {
        store.load()?.unwrap_or_else(|| record.clone())
    } else {
        record.clone()
    };
    let alive = store.loop_alive()?;
    let live_window = if alive {
        (deps.window_live)(&fresh_record)?
    } else {
        false
    };
    let in_was_down = was_down.contains(store.dir());
    let reason = if restored_server {
        "restored server and restarted loop"
    } else {
        "restarted missing loop"
    };

    if alive && live_window {
        if in_was_down {
            record_watchdog(store, reason)?;
            return Ok(Some(repo_label(&record.repo)));
        }
        return Ok(None);
    }

    match (deps.restart)(store, &fresh_record)? {
        RestartOutcome::Restarted => {
            record_watchdog(store, reason)?;
            Ok(Some(repo_label(&record.repo)))
        }
        RestartOutcome::Skipped if in_was_down => {
            record_watchdog(store, reason)?;
            Ok(Some(repo_label(&record.repo)))
        }
        RestartOutcome::Skipped => Ok(None),
    }
}

fn record_watchdog(store: &Store, reason: &str) -> Result<()> {
    let _record = store.lock_record()?;
    let Some(mut record) = store.load()? else {
        return Ok(());
    };
    store.record_decision(&mut record, Action::Watchdog, reason)
}

fn load_running(state_dir: &Path) -> Result<Vec<(Store, Record)>> {
    let mut running = Vec::new();
    for store in Store::all(state_dir)? {
        let Some(record) = store.load()? else {
            continue;
        };
        if record.state == State::Running {
            running.push((store, record));
        }
    }
    Ok(running)
}

fn repo_label(repo: &Path) -> String {
    repo.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| repo.display().to_string())
}

fn state_path(state_dir: &Path) -> PathBuf {
    state_dir.join("foreman").join("watchdog.json")
}

fn load_state(state_dir: &Path) -> WatchdogState {
    let path = state_path(state_dir);
    let Ok(bytes) = fs::read(&path) else {
        return WatchdogState::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_state(state_dir: &Path, state: &WatchdogState) -> Result<()> {
    let path = state_path(state_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    write_atomic_durable(&path, &serde_json::to_vec(state)?)
}

fn clear_failure(state_dir: &Path) {
    let state = load_state(state_dir);
    if !state.failing {
        return;
    }
    if let Err(err) = save_state(state_dir, &WatchdogState::default()) {
        error!(%err, "failed to clear foreman watchdog failure state");
    }
}

fn handle_failure(
    state_dir: &Path,
    notify: &dyn Fn(&str, &str),
    errors: Vec<String>,
) -> anyhow::Error {
    let message = errors.join("; ");
    error!(error = %message, "foreman watchdog failed");
    let state = load_state(state_dir);
    if !state.failing {
        notify("foreman watchdog failed", &message);
        let next = WatchdogState {
            failing: true,
            last_error: Some(message.clone()),
        };
        if let Err(err) = save_state(state_dir, &next) {
            error!(%err, "failed to save foreman watchdog failure state");
        }
    }
    anyhow::anyhow!("foreman watchdog failed: {message}")
}

#[cfg(test)]
#[path = "foreman_watchdog_tests.rs"]
mod tests;
