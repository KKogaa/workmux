use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use time::{OffsetDateTime, PrimitiveDateTime};

use crate::command::codemaxxing;
use crate::command::foreman_breaker;
use crate::command::foreman_overview;
use crate::command::foreman_policy::{self, Cycle, MuxHost, Policy};
use crate::command::foreman_store::{
    Action, ConfigSnapshot, InFlight, Record, SCHEMA_VERSION, State, Store, Window, now,
};
use crate::command::foreman_tend::Tend;
use crate::command::foreman_watchdog;
use crate::command::foreman_watchdog_timer;
use crate::config::{self, Config, ForemanConfig};
use crate::costs;
use crate::events::{EventEnvelope, Subscription, SubscriptionItem, Topic, subscribe};
use crate::multiplexer::{
    CreateWindowInSessionParams, CreateWindowParams, create_backend, detect_backend,
};
use crate::notifications::{ForemanNotifier, local_offset};
use crate::repos::{self, RepoSource};
use crate::{git, shell, xdg};

pub(crate) const WINDOW_NAME: &str = "foreman";
const BOT_HINT: &str = "This is a bot. See all bots with workmux bot list.";
const HANDOVER_POLLS: u32 = 200;
const STATUS_DECISIONS: usize = 5;
const SUBSCRIBED_TOPICS: &[Topic] = &[
    Topic::AgentStatus,
    Topic::PaneLifecycle,
    Topic::Foreman,
    Topic::GitPr,
];
const INITIAL_RECONNECT_BACKOFF: Duration = Duration::from_millis(250);
const MAX_RECONNECT_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Args, Debug)]
pub struct ForemanArgs {
    /// Target repository path or known name (defaults to the current git repo)
    #[arg(long, global = true, value_name = "PATH|NAME")]
    pub repo: Option<String>,
    #[command(subcommand)]
    pub action: ForemanAction,
}

#[derive(Subcommand, Debug)]
pub enum ForemanAction {
    /// Start the foreman for this repository, or recover it after a crash
    Start {
        /// What the loop works towards; required the first time
        #[arg(long)]
        objective: Option<String>,
    },
    /// Show the state, cycle and last decisions
    Status {
        /// Show every repo: records, and repos with agents but no foreman
        #[arg(long)]
        all: bool,
        /// With --all, print the rows as JSON
        #[arg(long, requires = "all")]
        json: bool,
    },
    /// Run no more cycles until `resume`; orchestrators keep running
    Pause,
    /// Undo `pause`
    Resume,
    /// Reset a parked item's attempts so that it can be dispatched again
    Unpark {
        /// The item: owner/repo#n, ci:<workflow> or alert:<n>
        item: String,
    },
    /// End the loop and close its window; orchestrators and workers keep running
    Stop,
    /// Restore the tmux server and every foreman whose record says running
    Watchdog {
        #[command(subcommand)]
        action: Option<WatchdogAction>,
    },
    /// The loop process inside the foreman window
    #[command(hide = true)]
    Run { state_dir: PathBuf },
}

#[derive(Subcommand, Debug)]
pub enum WatchdogAction {
    /// Install and enable the systemd user timer that runs the watchdog
    Install,
    /// Stop, disable and remove the systemd user timer
    Uninstall,
    /// Show the watchdog timer and linger status
    Status,
}

pub fn run(args: ForemanArgs) -> Result<()> {
    if let ForemanAction::Watchdog { action } = args.action {
        return match action {
            None => foreman_watchdog::run(),
            Some(WatchdogAction::Install) => foreman_watchdog_timer::install(),
            Some(WatchdogAction::Uninstall) => foreman_watchdog_timer::uninstall(),
            Some(WatchdogAction::Status) => foreman_watchdog_timer::status(),
        };
    }
    if let ForemanAction::Run { state_dir } = args.action {
        let store = Store::at(state_dir);
        let record = store.load()?.context("the foreman record is gone")?;
        let config = Config::load_with_location_from(Path::new(&record.repo), None)?.0;
        let codemaxxing_on = config::global_codemaxxing_enabled()
            || config::project_codemaxxing_enabled(Path::new(&record.repo));
        let cycle = Cycle {
            policy: Policy::new(&config.foreman),
            breaker: config.foreman.breaker.clone(),
            thrash: config.foreman.thrash.clone(),
            host: &MuxHost {
                repo: record.repo.clone(),
            },
            poll: Duration::from_secs(record.config.boundary_poll_secs),
            window: config.foreman.window(),
            clock: &local_time,
            idle_after: config.foreman.idle_after(),
            codemaxxing_on,
        };
        crate::command::daemon::ensure_if_configured(&config);
        let notifier = ForemanNotifier::new(
            config.notifications.ntfy,
            config.foreman.digest_at(),
            config.foreman.window(),
        );
        return serve(&store, &cycle, notifier);
    }
    if let ForemanAction::Status { all: true, json } = args.action {
        println!(
            "{}",
            with_bot_hint(status_all(&xdg::state_dir()?, json)?, json)
        );
        return Ok(());
    }
    let state_dir = xdg::state_dir()?;
    let repo = match args.repo.as_deref() {
        Some(query) => {
            let config = Config::load(None)?;
            repos::resolve_repo(query, &state_dir, &config.repos)?
        }
        None => git::get_main_worktree_root()?,
    };
    let store = Store::for_repo(&state_dir, &repo);
    let message = match args.action {
        ForemanAction::Start { objective } => run_start(&store, &repo, objective)?,
        ForemanAction::Status { .. } => status(&store, &repo)?,
        ForemanAction::Pause => pause(&store)?,
        ForemanAction::Resume => resume(&store)?,
        ForemanAction::Unpark { item } => unpark_item(&store, &repo, &item)?,
        ForemanAction::Stop => stop_repo(&store, &repo)?,
        ForemanAction::Watchdog { .. } | ForemanAction::Run { .. } => bail!("handled above"),
    };
    println!("{}", with_bot_hint(message, false));
    Ok(())
}

fn with_bot_hint(output: String, json: bool) -> String {
    if json {
        return output;
    }
    format!("{output}\n{BOT_HINT}")
}

struct StartRequest<'a> {
    repo: &'a Path,
    objective: Option<String>,
    config: ForemanConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestartOutcome {
    Restarted,
    Skipped,
}

pub(crate) fn run_start(store: &Store, repo: &Path, objective: Option<String>) -> Result<String> {
    let mux = create_backend(detect_backend());
    run_start_with_mux(store, repo, objective, mux.as_ref(), None, false).map(|(_, msg)| msg)
}

/// `workmux foreman start --repo <repo>` with the foreman window opened in
/// `session` instead of the session the caller happens to be in.
pub(crate) fn start_in_session(
    store: &Store,
    repo: &Path,
    objective: Option<String>,
    mux: &dyn crate::multiplexer::Multiplexer,
    session: &str,
) -> Result<String> {
    run_start_with_mux(store, repo, objective, mux, Some(session), false).map(|(_, msg)| msg)
}

pub(crate) fn restart_if_running(
    store: &Store,
    repo: &Path,
    mux: &dyn crate::multiplexer::Multiplexer,
) -> Result<()> {
    restart_if_running_outcome(store, repo, mux).map(drop)
}

pub(crate) fn restart_if_running_outcome(
    store: &Store,
    repo: &Path,
    mux: &dyn crate::multiplexer::Multiplexer,
) -> Result<RestartOutcome> {
    run_start_with_mux(store, repo, None, mux, None, true).map(|(outcome, _)| outcome)
}

fn run_start_with_mux(
    store: &Store,
    repo: &Path,
    objective: Option<String>,
    mux: &dyn crate::multiplexer::Multiplexer,
    session: Option<&str>,
    only_if_running: bool,
) -> Result<(RestartOutcome, String)> {
    if let Ok(state_dir) = xdg::state_dir() {
        repos::remember(&state_dir, repo, RepoSource::Foreman);
    }
    let request = StartRequest {
        repo,
        objective,
        config: Config::load_with_location_from(repo, None)?.0.foreman,
    };
    if !mux.is_running().unwrap_or(false) {
        bail!("No {} server running.", mux.name());
    }
    let exe = std::env::current_exe().context("Failed to locate the workmux binary")?;
    let command = format!(
        "exec {} foreman run {}",
        shell::shell_quote(&exe.to_string_lossy()),
        shell::shell_quote(&store.dir().to_string_lossy()),
    );
    let codemaxxing_on =
        config::global_codemaxxing_enabled() || config::project_codemaxxing_enabled(repo);
    start_with_mode(
        store,
        request,
        || codemaxxing::exposed_items_in(repo),
        || {
            let created = match session {
                Some(session_name) => mux.create_window_in_session(CreateWindowInSessionParams {
                    session_name,
                    name: Some(WINDOW_NAME),
                    cwd: repo,
                }),
                None => mux.create_window(CreateWindowParams {
                    prefix: "",
                    name: WINDOW_NAME,
                    cwd: repo,
                    after_window: None,
                }),
            };
            let pane_id = created.context("Failed to create the foreman window")?;
            mux.send_keys(&pane_id, &command)
                .context("Failed to launch the foreman loop")?;
            Ok(Window {
                name: WINDOW_NAME.to_string(),
                session: session
                    .map(str::to_string)
                    .or_else(|| mux.current_session()),
                pane_id,
            })
        },
        only_if_running,
        codemaxxing_on,
    )
}

#[cfg(test)]
fn start(
    store: &Store,
    request: StartRequest<'_>,
    exposed: impl FnOnce() -> Result<Vec<String>>,
    launch: impl FnOnce() -> Result<Window>,
) -> Result<String> {
    start_with_mode(store, request, exposed, launch, false, false).map(|(_, msg)| msg)
}

fn start_with_mode(
    store: &Store,
    request: StartRequest<'_>,
    exposed: impl FnOnce() -> Result<Vec<String>>,
    launch: impl FnOnce() -> Result<Window>,
    only_if_running: bool,
    codemaxxing_on: bool,
) -> Result<(RestartOutcome, String)> {
    store.ensure_writable()?;
    let _record = store.lock_record()?;
    let previous = store.load()?;
    if only_if_running
        && !previous
            .as_ref()
            .is_some_and(|record| record.state == State::Running)
    {
        return Ok((
            RestartOutcome::Skipped,
            "foreman is not running; leaving it as is".to_string(),
        ));
    }
    if store.loop_alive()? {
        if only_if_running {
            return Ok((
                RestartOutcome::Skipped,
                "foreman is already running".to_string(),
            ));
        }
        let window = previous.and_then(|record| record.window);
        let window = window.map_or_else(|| format!("'{WINDOW_NAME}'"), |w| w.to_string());
        bail!("foreman is already running for this repository in window {window}");
    }
    let exposed = exposed()?;
    let audit_warning = if !exposed.is_empty() {
        if codemaxxing_on {
            let list = exposed.join(", ");
            eprintln!(
                "warning: codemaxxing audit found exposed items not listed in codemaxxing.accept: {list}"
            );
            Some(list)
        } else {
            bail!(
                "codemaxxing audit found exposed items not listed in codemaxxing.accept:\n  {}",
                exposed.join("\n  ")
            );
        }
    } else {
        None
    };

    let recovered = previous.is_some();
    let mut record = match previous {
        Some(record) => record,
        None => new_record(&request)?,
    };
    if let Some(objective) = request.objective {
        record.objective = objective;
    }
    record.config = snapshot(&request.config);
    let logged = store
        .decisions()?
        .last()
        .map_or(0, |decision| decision.cycle);
    record.cycle = record.cycle.max(logged);
    if record.state == State::Stopped {
        record.state = State::Running;
        record.breaker.failure_streak = 0;
    }
    record.window = None;
    if only_if_running {
        record.logged_window_opening = None;
    }
    let mut reason = if recovered {
        format!("continued from cycle {}", record.cycle)
    } else {
        "new loop".to_string()
    };
    if let Some(warning) = audit_warning {
        reason = format!("{reason} (audit warnings: {warning})");
    }
    store.record_decision(&mut record, Action::Start, &reason)?;

    let window = launch()?;
    record.window = Some(window.clone());
    store.save(&record)?;
    if !wait_for_loop(store, true, request.config.handover_timeout())? {
        bail!("the foreman loop did not start in window {window}; see the workmux log");
    }
    let paused = if record.state == State::Paused {
        "; it is still paused, run `workmux foreman resume`"
    } else {
        ""
    };
    Ok((
        RestartOutcome::Restarted,
        format!("foreman started in window {window}{paused}"),
    ))
}

fn snapshot(config: &ForemanConfig) -> ConfigSnapshot {
    ConfigSnapshot {
        cycle_interval_secs: config.cycle_interval_secs(),
        boundary_poll_secs: config.boundary_poll_secs(),
        max_orchestrators: Some(config.max_orchestrators()),
    }
}

fn new_record(request: &StartRequest<'_>) -> Result<Record> {
    let objective = request
        .objective
        .clone()
        .context("--objective is required the first time foreman starts")?;
    let started_at = now()?;
    Ok(Record {
        v: SCHEMA_VERSION,
        loop_id: new_loop_id()?,
        repo: request.repo.to_path_buf(),
        objective,
        config: snapshot(&request.config),
        cycle: 0,
        state: State::Running,
        paused_at: None,
        updated_at: started_at.clone(),
        started_at,
        last_decision: None,
        window: None,
        policy_state: Default::default(),
        attempts: Default::default(),
        parked: Vec::new(),
        in_flight: Vec::new(),
        breaker: Default::default(),
        paused_until: None,
        logged_window_opening: None,
        policy_errors: 0,
    })
}

fn new_loop_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).context("Failed to generate a loop id")?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

pub(super) fn wait_for_loop(store: &Store, alive: bool, timeout: Duration) -> Result<bool> {
    let interval = timeout / HANDOVER_POLLS;
    for _ in 0..HANDOVER_POLLS {
        if store.loop_alive()? == alive {
            return Ok(true);
        }
        std::thread::sleep(interval);
    }
    Ok(store.loop_alive()? == alive)
}

enum Boundary {
    Stop,
    Waiting,
    Closed { next_in: Duration },
    Ran { next_in: Duration },
}

fn local_time() -> PrimitiveDateTime {
    let now = OffsetDateTime::now_utc();
    let local = now.to_offset(local_offset(now));
    PrimitiveDateTime::new(local.date(), local.time())
}

fn boundary(store: &Store, due: bool, cycle: &Cycle<'_>) -> Result<Boundary> {
    let record = {
        let _record = store.lock_record()?;
        let mut record = store.load()?.context("the foreman record is gone")?;
        match record.state {
            State::Stopped => return Ok(Boundary::Stop),
            State::Paused => return Ok(Boundary::Waiting),
            State::Running => {}
        }
        let due = match &record.paused_until {
            Some(pause) => !foreman_policy::sleeping(pause),
            None => due,
        };
        if !due {
            return Ok(Boundary::Waiting);
        }
        record.paused_until = None;
        let at = (cycle.clock)();
        if let Some(opens) = cycle.window.opens_after(at) {
            foreman_policy::log_outside_window_once(store, &mut record, cycle.window, opens)?;
            adopt(cycle, &mut record);
            cycle.tend(
                store,
                &mut record,
                Tend::Unanswered,
                &foreman_policy::OrchestratorSpec::default(),
            )?;
            drop(_record);
            cycle.observe(&record);
            let interval = Duration::from_secs(record.config.cycle_interval_secs);
            let next_in = interval.min((opens - at).unsigned_abs());
            return Ok(Boundary::Closed { next_in });
        }
        record.logged_window_opening = None;
        record.cycle += 1;
        if let Ok(cap) = cycle.host.max_orchestrators() {
            record.config.max_orchestrators = Some(cap);
        }
        adopt(cycle, &mut record);
        store.save(&record)?;
        record
    };
    Ok(Boundary::Ran {
        next_in: cycle.run(store, &record)?,
    })
}

fn adopt(cycle: &Cycle<'_>, record: &mut Record) {
    if let Err(error) = cycle.repoint_restored(record) {
        tracing::warn!(%error, "failed to look for moved foreman orchestrators");
    }
}

pub(super) struct EventWaiter {
    instance_id: Option<String>,
    topics: &'static [Topic],
    sub: Option<Subscription>,
    last_seq: HashMap<Topic, u64>,
    backoff: Duration,
    next_reconnect_at: Instant,
    logged_disconnect: bool,
}

impl EventWaiter {
    pub(super) fn new(instance_id: Option<String>, topics: &'static [Topic]) -> Self {
        Self {
            instance_id,
            topics,
            sub: None,
            last_seq: HashMap::new(),
            backoff: INITIAL_RECONNECT_BACKOFF,
            next_reconnect_at: Instant::now(),
            logged_disconnect: false,
        }
    }

    pub(super) fn wait(&mut self, timeout: Duration, poll: Duration) {
        if timeout.is_zero() {
            return;
        }
        let fallback = poll.min(timeout);
        let Some(instance_id) = self.instance_id.as_deref() else {
            std::thread::sleep(fallback);
            return;
        };
        if self.sub.is_none() {
            if Instant::now() < self.next_reconnect_at {
                std::thread::sleep(fallback);
                return;
            }
            match subscribe(instance_id, self.topics, &self.last_seq) {
                Ok(sub) => {
                    self.sub = Some(sub);
                    self.backoff = INITIAL_RECONNECT_BACKOFF;
                    self.logged_disconnect = false;
                }
                Err(error) => {
                    self.on_disconnect(Some(&error));
                    std::thread::sleep(fallback);
                    return;
                }
            }
        }
        let Some(sub) = self.sub.as_mut() else {
            std::thread::sleep(fallback);
            return;
        };
        match sub.recv_timeout(timeout) {
            SubscriptionItem::Event(event) => self.record_event(&event),
            SubscriptionItem::ResyncRequired {
                topic,
                earliest_seq,
            } => {
                self.record_resync(topic, earliest_seq);
                std::thread::sleep(fallback);
            }
            SubscriptionItem::Timeout => {}
            SubscriptionItem::Disconnected => {
                self.sub = None;
                self.on_disconnect(None);
                std::thread::sleep(fallback);
            }
        }
    }

    fn record_event(&mut self, event: &EventEnvelope) {
        let entry = self.last_seq.entry(event.topic).or_insert(0);
        if event.seq > *entry {
            *entry = event.seq;
        }
    }

    fn record_resync(&mut self, topic: Topic, earliest_seq: u64) {
        let target = earliest_seq.saturating_sub(1);
        let entry = self.last_seq.entry(topic).or_insert(0);
        if target > *entry {
            *entry = target;
        }
    }

    fn on_disconnect(&mut self, error: Option<&std::io::Error>) {
        if !self.logged_disconnect {
            match error {
                Some(err) => {
                    tracing::warn!(%err, "event broker unreachable; falling back to polling")
                }
                None => tracing::warn!("event broker disconnected; falling back to polling"),
            }
            self.logged_disconnect = true;
        }
        self.next_reconnect_at = Instant::now() + self.backoff;
        self.backoff = self.backoff.saturating_mul(2).min(MAX_RECONNECT_BACKOFF);
    }
}

fn serve(store: &Store, cycle: &Cycle<'_>, mut notifier: Option<ForemanNotifier>) -> Result<()> {
    let _alive = store.lock_loop()?;
    notifier
        .iter()
        .for_each(|notifier| notifier.skip_history_on_first_use(store));
    let mut waiter = EventWaiter::new(store.event_instance(), SUBSCRIBED_TOPICS);
    let mut next_due = Instant::now();
    std::iter::repeat_with(|| -> Result<bool> {
        let due = Instant::now() >= next_due;
        let reached = boundary(store, due, cycle)?;
        notifier
            .iter_mut()
            .for_each(|notifier| notifier.after_boundary(store));
        let timeout = match reached {
            Boundary::Stop => return Ok(true),
            Boundary::Closed { next_in } | Boundary::Ran { next_in } => {
                next_due = Instant::now() + next_in;
                next_in
            }
            Boundary::Waiting if due => cycle.poll,
            Boundary::Waiting => next_due.saturating_duration_since(Instant::now()),
        };
        waiter.wait(timeout, cycle.poll);
        Ok(false)
    })
    .find(|stopped| !matches!(stopped, Ok(false)))
    .transpose()
    .map(drop)
}

fn update<T>(store: &Store, change: impl FnOnce(&mut Record) -> Result<T>) -> Result<T> {
    if store.load()?.is_none() {
        bail!("foreman has never been started for this repository");
    }
    let _record = store.lock_record()?;
    let mut record = store.load()?.context("the foreman record is gone")?;
    change(&mut record)
}

pub(crate) const PAUSED_BY_USER: &str = "paused by user";

pub(crate) fn pause(store: &Store) -> Result<String> {
    update(store, |record| match record.state {
        State::Stopped => bail!("foreman is stopped"),
        State::Paused => bail!("foreman is already paused"),
        State::Running => {
            record.state = State::Paused;
            record.paused_at = Some(now()?);
            store.record_decision(record, Action::Paused, PAUSED_BY_USER)?;
            Ok("foreman paused".to_string())
        }
    })
}

pub(crate) fn resume(store: &Store) -> Result<String> {
    update(store, |record| {
        let sleeping = record
            .paused_until
            .as_ref()
            .is_some_and(foreman_policy::sleeping);
        if record.state != State::Paused && !(record.state == State::Running && sleeping) {
            bail!("foreman is not paused");
        }
        if record.state == State::Paused {
            record.breaker.failure_streak = 0;
            record.breaker.cycles_without_merge = 0;
        }
        record.state = State::Running;
        record.paused_at = None;
        record.paused_until = None;
        record.policy_errors = 0;
        store.record_decision(record, Action::Start, "resumed by user")?;
        Ok(if store.loop_alive()? {
            "foreman resumed".to_string()
        } else {
            "foreman resumed, but its loop is not running; run `workmux foreman start`".to_string()
        })
    })
}

pub(crate) fn unpark_item(store: &Store, repo: &Path, item: &str) -> Result<String> {
    unpark(store, item, |flight| {
        costs::record_loop_orchestrator_end_best_effort(repo, &flight.window)
    })
}

fn unpark(store: &Store, item: &str, release: impl Fn(&InFlight)) -> Result<String> {
    update(store, |record| {
        let tracked = record.in_flight.clone();
        if !foreman_breaker::unpark_and_release(record, item) {
            bail!("{item} is not parked");
        }
        store.save(record)?;
        store.publish_state_event(
            record,
            "unpark",
            Some(item.to_string()),
            &format!("unparked {item}"),
        );
        tracked
            .iter()
            .filter(|flight| !record.in_flight.contains(flight))
            .for_each(&release);
        Ok(format!("unparked {item}"))
    })
}

pub(crate) fn request_stop(store: &Store) -> Result<()> {
    update(store, |record| {
        if record.state == State::Stopped {
            bail!("foreman is already stopped");
        }
        record.state = State::Stopped;
        record.paused_at = None;
        store.record_decision(record, Action::Stopped, "stopped by user")
    })
}

pub(crate) fn stop_repo(store: &Store, repo: &Path) -> Result<String> {
    let foreman_cfg = Config::load_with_location_from(repo, None)?.0.foreman;
    stop(store, &foreman_cfg)
}

fn stop(store: &Store, config: &ForemanConfig) -> Result<String> {
    request_stop(store)?;
    let timeout = config.handover_timeout() + Duration::from_secs(config.boundary_poll_secs());
    if !wait_for_loop(store, false, timeout)? {
        bail!("foreman was told to stop but its loop is still running");
    }
    Ok("foreman stopped".to_string())
}

fn status_all(state_dir: &Path, json: bool) -> Result<String> {
    let mux = create_backend(detect_backend());
    let agents = foreman_overview::agent_repos(mux.as_ref(), &mut Default::default())?;
    let rows = foreman_overview::rows(state_dir, &agents, &|record| {
        foreman_watchdog::window_live(mux.as_ref(), record)
    })?;
    foreman_overview::report(&rows, json)
}

pub(crate) fn status(store: &Store, repo: &Path) -> Result<String> {
    let Some(record) = store.load()? else {
        return Ok(format!("foreman: never started for {}", repo.display()));
    };
    let mut state = match &record.paused_until {
        Some(pause) if record.state == State::Running && foreman_policy::sleeping(pause) => {
            format!("paused by policy until {} ({})", pause.until, pause.reason)
        }
        _ => record.state.to_string(),
    };
    if let Some(paused_at) = &record.paused_at {
        state.push_str(&format!(" since {paused_at}"));
    }
    if record.state != State::Stopped && !store.loop_alive()? {
        state.push_str(" (loop not running; run `workmux foreman start` to recover)");
    }
    let mut lines = vec![
        format!("foreman: {state}"),
        format!("objective: {}", record.objective),
        format!("cycle: {}", record.cycle),
    ];
    if let Some(window) = &record.window {
        lines.push(format!("window: {window}"));
    }
    lines.push(format!("state dir: {}", store.dir().display()));
    lines.push("last decisions:".to_string());
    let decisions = store.decisions()?;
    let skipped = decisions.len().saturating_sub(STATUS_DECISIONS);
    lines.extend(decisions.iter().skip(skipped).map(|d| {
        format!(
            "  {}  cycle {}  {}  {}",
            d.time, d.cycle, d.action, d.reason
        )
    }));
    Ok(lines.join("\n"))
}

#[cfg(test)]
#[path = "foreman_tests.rs"]
mod tests;
