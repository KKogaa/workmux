use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use tracing::{error, warn};

use crate::bot_store::{Bot, BotStore};
use crate::command::bot_loop;
use crate::command::foreman::{self, RestartOutcome};
use crate::command::foreman_store::{Action, Record, State, Store};
use crate::command::resurrect;
use crate::config::Config;
use crate::multiplexer::{CreateSessionParams, Multiplexer, create_backend, detect_backend};
use crate::notifications::foreman as notify_foreman;
use crate::util::write_atomic_durable;
use crate::xdg;

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WatchdogState {
    #[serde(default)]
    failing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bot_errors: Option<String>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct WatchdogReport {
    pub restored_server: bool,
    pub restarted: Vec<String>,
    pub restarted_bots: Vec<String>,
}

impl WatchdogReport {
    pub(crate) fn acted(&self) -> bool {
        self.restored_server || !self.restarted.is_empty() || !self.restarted_bots.is_empty()
    }

    pub(crate) fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.restored_server {
            parts.push("tmux server restored".to_string());
        }
        if !self.restarted.is_empty() {
            parts.push(format!("restarted foreman: {}", self.restarted.join(", ")));
        }
        if !self.restarted_bots.is_empty() {
            parts.push(format!("restarted bot: {}", self.restarted_bots.join(", ")));
        }
        parts.join("; ")
    }
}

struct WatchdogDeps<'a> {
    server_running: &'a dyn Fn() -> Result<bool>,
    start_server: &'a dyn Fn(&Path) -> Result<()>,
    resurrect: &'a dyn Fn() -> Result<()>,
    window_live: &'a dyn Fn(&Record) -> Result<bool>,
    restart: &'a dyn Fn(&Store, &Record) -> Result<RestartOutcome>,
    stopped_bots: &'a dyn Fn() -> Result<Vec<Bot>>,
    restart_bot: &'a dyn Fn(&Bot) -> Result<()>,
    home: &'a Path,
    notify: &'a dyn Fn(&str, &str),
    fallback_state: Option<&'a Path>,
}

pub fn run() -> Result<()> {
    let state_dir = xdg::state_dir()?;
    let mux = create_backend(detect_backend());
    let ntfy = match Config::load(None) {
        Ok(config) => config.notifications.ntfy,
        Err(err) => {
            warn!(error = %format!("{err:#}"), "failed to load config for watchdog notifications");
            None
        }
    };
    let fallback = fallback_state_path();
    let bots = BotStore::new(&state_dir);
    let home = home::home_dir().unwrap_or_else(|| state_dir.clone());
    let deps = WatchdogDeps {
        server_running: &|| mux.is_running(),
        start_server: &|cwd| {
            mux.create_session(CreateSessionParams {
                prefix: "",
                name: "main",
                cwd,
                initial_window_name: None,
            })
            .map(drop)
        },
        resurrect: &|| resurrect::run(false, true),
        window_live: &|record| window_live(mux.as_ref(), record),
        restart: &|store, record| {
            foreman::restart_if_running_outcome(store, &record.repo, mux.as_ref())
        },
        stopped_bots: &|| bot_loop::stopped_with_work(&bots),
        restart_bot: &|bot| bot_loop::restart(mux.as_ref(), &bots, &bot.id),
        home: &home,
        notify: &|title, message| notify_foreman::notify_watchdog(ntfy.as_ref(), title, message),
        fallback_state: fallback.as_deref(),
    };
    let report = run_with(&state_dir, &deps)?;
    if report.acted() {
        println!("foreman watchdog: {}", report.summary());
    }
    Ok(())
}

pub(crate) fn window_live(mux: &dyn Multiplexer, record: &Record) -> Result<bool> {
    let Some(window) = &record.window else {
        return Ok(false);
    };
    mux.get_live_pane_info(&window.pane_id)
        .map(|info| info.is_some())
}

fn try_lock_watchdog(state_dir: &Path) -> Result<Option<Flock<fs::File>>> {
    let dir = state_dir.join("foreman");
    fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    let path = dir.join("watchdog.lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
        Ok(lock) => Ok(Some(lock)),
        Err((_file, Errno::EWOULDBLOCK)) => Ok(None),
        Err((_file, errno)) => {
            Err(errno).with_context(|| format!("Failed to lock {}", path.display()))
        }
    }
}

fn run_with(state_dir: &Path, deps: &WatchdogDeps<'_>) -> Result<WatchdogReport> {
    let running = match load_running(state_dir) {
        Ok(running) => running,
        Err(err) => {
            return Err(handle_failure(
                state_dir,
                deps.fallback_state,
                deps.notify,
                vec![err.to_string()],
            ));
        }
    };
    let mut errors = Vec::new();
    let mut bot_errors = Vec::new();
    let stopped_bots = (deps.stopped_bots)().unwrap_or_else(|error| {
        bot_errors.push(format!("{error:#}"));
        Vec::new()
    });
    if running.is_empty() && stopped_bots.is_empty() {
        return finish(
            state_dir,
            deps,
            errors,
            bot_errors,
            WatchdogReport::default(),
        );
    }

    let _watchdog_lock = match try_lock_watchdog(state_dir) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Ok(WatchdogReport::default()),
        Err(err) => {
            return Err(handle_failure(
                state_dir,
                deps.fallback_state,
                deps.notify,
                vec![err.to_string()],
            ));
        }
    };

    let server_up = match (deps.server_running)() {
        Ok(up) => up,
        Err(err) => {
            return Err(handle_failure(
                state_dir,
                deps.fallback_state,
                deps.notify,
                vec![err.to_string()],
            ));
        }
    };

    let mut report = WatchdogReport::default();
    let mut was_down = BTreeSet::new();

    if !server_up {
        for (store, _) in &running {
            if !store.loop_alive().unwrap_or(false) {
                was_down.insert(store.dir().to_path_buf());
            }
        }
        let cwd = running
            .first()
            .map_or(deps.home, |(_, record)| &record.repo);
        if let Err(err) = (deps.start_server)(cwd) {
            return Err(handle_failure(
                state_dir,
                deps.fallback_state,
                deps.notify,
                vec![format!("failed to start tmux server: {err:#}")],
            ));
        }
        if let Err(err) = (deps.resurrect)() {
            return Err(handle_failure(
                state_dir,
                deps.fallback_state,
                deps.notify,
                vec![format!("workmux resurrect failed: {err:#}")],
            ));
        }
        match (deps.server_running)() {
            Ok(true) => report.restored_server = true,
            Ok(false) => {
                return Err(handle_failure(
                    state_dir,
                    deps.fallback_state,
                    deps.notify,
                    vec!["tmux server is still not running after resurrect".to_string()],
                ));
            }
            Err(err) => {
                return Err(handle_failure(
                    state_dir,
                    deps.fallback_state,
                    deps.notify,
                    vec![err.to_string()],
                ));
            }
        }
    }

    for (store, record) in &running {
        match tend_foreman(store, record, &was_down, report.restored_server, deps) {
            Ok(Some(label)) => report.restarted.push(label),
            Ok(None) => {}
            Err(err) => errors.push(format!("{}: {err:#}", repo_label(&record.repo))),
        }
    }
    for bot in stopped_bots {
        match (deps.restart_bot)(&bot) {
            Ok(()) => report.restarted_bots.push(bot.name),
            Err(err) => bot_errors.push(format!("{}: {err:#}", bot.name)),
        }
    }
    finish(state_dir, deps, errors, bot_errors, report)
}

fn finish(
    state_dir: &Path,
    deps: &WatchdogDeps<'_>,
    errors: Vec<String>,
    bot_errors: Vec<String>,
    report: WatchdogReport,
) -> Result<WatchdogReport> {
    let bot_errors = Some(bot_errors.join("; ")).filter(|message| !message.is_empty());
    tell_bot_errors(state_dir, deps, bot_errors.as_deref());
    if !errors.is_empty() {
        return Err(handle_failure(
            state_dir,
            deps.fallback_state,
            deps.notify,
            errors,
        ));
    }

    clear_failure(state_dir, deps.fallback_state);
    if report.acted() {
        (deps.notify)("foreman watchdog", &report.summary());
    }
    match bot_errors {
        Some(message) => bail!("bot updates did not restart: {message}"),
        None => Ok(report),
    }
}

fn tell_bot_errors(state_dir: &Path, deps: &WatchdogDeps<'_>, message: Option<&str>) {
    let state = load_state(state_dir, deps.fallback_state);
    if state.bot_errors.as_deref() == message {
        return;
    }
    if let Some(message) = message {
        error!(error = %message, "bot updates did not restart");
        (deps.notify)("bot updates did not restart", message);
    }
    let next = WatchdogState {
        bot_errors: message.map(str::to_string),
        ..state
    };
    if let Err(err) = save_state(state_dir, deps.fallback_state, &next) {
        error!(%err, "failed to save which bot errors were told");
    }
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

fn fallback_state_path() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .or_else(|| xdg::cache_dir().ok())
        .map(|dir| dir.join("workmux").join("foreman-watchdog.json"))
}

fn load_state_from(path: &Path) -> Option<WatchdogState> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn load_state(state_dir: &Path, fallback: Option<&Path>) -> WatchdogState {
    load_state_from(&state_path(state_dir))
        .or_else(|| fallback.and_then(load_state_from))
        .unwrap_or_default()
}

fn save_state_to(path: &Path, state: &WatchdogState) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    write_atomic_durable(path, &serde_json::to_vec(state)?)
}

fn save_state(state_dir: &Path, fallback: Option<&Path>, state: &WatchdogState) -> Result<()> {
    let primary = state_path(state_dir);
    let err = match save_state_to(&primary, state) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    let Some(fallback_path) = fallback else {
        return Err(err);
    };
    save_state_to(fallback_path, state).with_context(|| {
        format!(
            "failed to persist watchdog state to {} ({err:#}) and fallback {}",
            primary.display(),
            fallback_path.display()
        )
    })
}

fn clear_failure(state_dir: &Path, fallback: Option<&Path>) {
    let state = load_state(state_dir, fallback);
    if !state.failing {
        return;
    }
    let cleared = WatchdogState {
        failing: false,
        last_error: None,
        ..state
    };
    if state_path(state_dir).exists()
        && let Err(err) = save_state_to(&state_path(state_dir), &cleared)
    {
        error!(%err, "failed to clear foreman watchdog failure state");
    }
    if let Some(fallback_path) = fallback
        && fallback_path.exists()
        && let Err(err) = fs::remove_file(fallback_path)
    {
        error!(%err, "failed to remove fallback foreman watchdog failure state");
    }
}

fn handle_failure(
    state_dir: &Path,
    fallback: Option<&Path>,
    notify: &dyn Fn(&str, &str),
    errors: Vec<String>,
) -> anyhow::Error {
    let message = errors.join("; ");
    error!(error = %message, "foreman watchdog failed");
    let state = load_state(state_dir, fallback);
    if !state.failing {
        notify("foreman watchdog failed", &message);
        let next = WatchdogState {
            failing: true,
            last_error: Some(message.clone()),
            ..state
        };
        if let Err(err) = save_state(state_dir, fallback, &next) {
            error!(%err, "failed to save foreman watchdog failure state");
        }
    }
    anyhow::anyhow!("foreman watchdog failed: {message}")
}

#[cfg(test)]
#[path = "foreman_watchdog_tests.rs"]
mod tests;
