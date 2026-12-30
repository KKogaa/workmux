use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

use crate::agent_error::{AgentErrorKind, kind_of};
use crate::bot_agents::{Lookup, Observed};
use crate::bot_clock::system_offset;
use crate::bot_news::{Carried, ChatTurn, Fact, Facts, Sending, View, Wake, What};
use crate::bot_start::{BotOwner, Kind, has_tmux_server};
use crate::bot_store::{Bot, BotStore};
use crate::bot_trigger::{
    ClockLook, Found, Trigger, ended_runs, github_facts, merged_prs, stopped_agents,
    webhook_deliveries,
};
use crate::bot_webhook::{self, Delivery};
use crate::cmd::Cmd;
use crate::command::bots::{BotWork, WorkByBot};
use crate::command::chat::{self, BOT_SESSION, Running};
use crate::command::foreman::{EventWaiter, wait_for_loop};
use crate::command::foreman_store::{self, Action, Decision, State, Store};
use crate::command::{bot_chat, daemon, send};
use crate::config::Config;
use crate::costs::ledger::{RunLedger, RunRecord, canonical_ledger_path};
use crate::dialog;
use crate::events::{EventLog, Topic};
use crate::git;
use crate::github_facts::{FactStore, GithubFact};
use crate::merged_prs::{Merge, MergeStore};
use crate::multiplexer::{AgentPane, Multiplexer, create_backend, detect_backend};
use crate::notifications;
use crate::notifications::foreman::{local_offset, notify_watchdog};
use crate::remote::cache;
use crate::shell::shell_quote;
use crate::state::StateStore;
use crate::xdg;

const WINDOW_PREFIX: &str = "loop-";
// lint-allow(hardcoded-limit): safety net for a missed event; events wake the loop sooner
const QUIET_WAIT: Duration = Duration::from_secs(30);
// lint-allow(hardcoded-limit): clearing unsent text publishes no event, so waiting news looks again this often
const NEWS_WAIT: Duration = Duration::from_secs(5);
// lint-allow(hardcoded-limit): a chat that can't start or keeps ending is not opened again right away
const CHAT_RETRY_SECS: u64 = 300;
// lint-allow(hardcoded-limit): how long a command waits for the loop it started
const START_TIMEOUT: Duration = Duration::from_secs(5);
// lint-allow(hardcoded-limit): removing a worktree by hand publishes no event, so its run is looked for this often
const RECONCILE_SECS: u64 = 300;
const SUBSCRIBED_TOPICS: &[Topic] = &[
    Topic::AgentStatus,
    Topic::PaneLifecycle,
    Topic::Foreman,
    Topic::GitPr,
    Topic::CostsRuns,
];

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Exit,
    Quiet,
    NewsWaits,
}

struct Deps<'a> {
    now: &'a dyn Fn() -> u64,
    folder_mark: &'a dyn Fn(&Path) -> Result<String>,
    open_chat: &'a dyn Fn(&Config) -> Result<()>,
    send: &'a dyn Fn(&Config, AgentPane, &str) -> Result<()>,
    notify: &'a dyn Fn(&Config, &str, &str),
    notify_turn_end: &'a dyn Fn(&Config, &str, &str),
    local_day: &'a dyn Fn(u64) -> String,
    offset_of: &'a dyn Fn(u64) -> i64,
    runs: &'a dyn Fn() -> Result<Rc<Vec<RunRecord>>>,
    agents: &'a dyn Fn() -> Result<Option<Observed>>,
    merges: &'a dyn Fn() -> Result<Vec<Merge>>,
    facts: &'a dyn Fn() -> Result<Vec<GithubFact>>,
    webhooks: &'a dyn Fn(&str) -> Result<Vec<Delivery>>,
}

type LedgerStamp = Option<(u64, SystemTime)>;

struct RunsReader {
    ledger: RunLedger,
    reconciled_at: Cell<Option<u64>>,
    cached: RefCell<Option<(LedgerStamp, Rc<Vec<RunRecord>>)>>,
}

impl RunsReader {
    fn new(ledger: RunLedger) -> Self {
        Self {
            ledger,
            reconciled_at: Cell::new(None),
            cached: RefCell::new(None),
        }
    }

    fn read(&self, now: u64) -> Result<Rc<Vec<RunRecord>>> {
        let last = self.reconciled_at.get();
        if last.is_none_or(|at| now.saturating_sub(at) >= RECONCILE_SECS) {
            self.ledger.reconcile(now)?;
            self.reconciled_at.set(Some(now));
        }
        let stamp = self.stamp()?;
        let mut cached = self.cached.borrow_mut();
        if let Some((_, runs)) = cached.as_ref().filter(|(read_at, _)| *read_at == stamp) {
            return Ok(runs.clone());
        }
        let runs = Rc::new(self.ledger.load()?);
        *cached = Some((stamp, runs.clone()));
        Ok(runs)
    }

    fn stamp(&self) -> Result<LedgerStamp> {
        let path = self.ledger.runs_path();
        match std::fs::metadata(&path) {
            Ok(file) => Ok(Some((file.len(), file.modified()?))),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("Failed to read {}", path.display())),
        }
    }
}

fn local(at: u64) -> time::OffsetDateTime {
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(at);
    let utc = time::OffsetDateTime::from(at);
    utc.to_offset(local_offset(utc))
}

pub(crate) fn local_day(at: u64) -> String {
    local(at).date().to_string()
}

pub(crate) fn local_time(at: u64) -> String {
    let at = local(at);
    format!("{} {:02}:{:02}", at.date(), at.hour(), at.minute())
}

pub(crate) fn window_name(id: &str) -> String {
    format!("{WINDOW_PREFIX}{id}")
}

struct BotLoop<'a> {
    mux: &'a dyn Multiplexer,
    bots: &'a BotStore,
    state: &'a StateStore,
    home: &'a Path,
    id: &'a str,
    deps: Deps<'a>,
    log: Store,
    wake: Wake,
    saved: Wake,
    open_chat_at: u64,
    said: Option<String>,
    trust_notified: bool,
}

pub fn run(id: &str) -> Result<()> {
    let bots = BotStore::new(&xdg::state_dir()?);
    bots.load(id)?;
    let log = Store::at(bots.dir(id));
    if log.loop_alive()? {
        return Ok(());
    }
    let _alive = log.lock_loop()?;
    let mux = create_backend(detect_backend());
    let state = StateStore::new()?;
    let home = bot_chat::home_dir()?;
    let runs = RunsReader::new(RunLedger::open_default()?);
    let merges = MergeStore::new(bots.state_dir());
    let facts = FactStore::new(bots.state_dir());
    let deps = Deps {
        now: &cache::now,
        folder_mark: &folder_mark,
        open_chat: &|config| bot_chat::ensure(mux.as_ref(), config, &bots, id).map(drop),
        send: &|config, agent, text| send::send_text_if_free(config, mux.as_ref(), agent, text),
        notify: &|config, title, text| {
            notify_watchdog(config.notifications.ntfy.as_ref(), title, text);
        },
        notify_turn_end: &|config, title, text| {
            notifications::notify_set_up(&config.notifications, title, text);
        },
        local_day: &local_day,
        offset_of: &system_offset,
        runs: &|| runs.read(cache::now()),
        agents: &|| observed(mux.as_ref(), &state),
        merges: &|| merges.load(),
        facts: &|| facts.load(),
        webhooks: &|trigger_id| bot_webhook::load_deliveries(&bots.dir(id), trigger_id),
    };
    let mut events = EventWaiter::new(Some(mux.instance_id()), SUBSCRIBED_TOPICS);
    let mut bot_loop = BotLoop::new(mux.as_ref(), &bots, &state, &home, id, deps)?;
    daemon::ensure_if_configured(&Config::load(None)?);
    // lint-allow(unbounded-loop): a bot's updates run until the bot is removed
    loop {
        let next = Config::load(None).and_then(|config| bot_loop.pass(&config));
        let wait = match next {
            Ok(Next::Exit) => return Ok(()),
            Ok(Next::Quiet) => QUIET_WAIT,
            Ok(Next::NewsWaits) => NEWS_WAIT,
            Err(error) => {
                bot_loop.say_once(format!("{error:#}"));
                QUIET_WAIT
            }
        };
        events.wait(wait, NEWS_WAIT);
    }
}

fn observed(mux: &dyn Multiplexer, state: &StateStore) -> Result<Option<Observed>> {
    if mux.name() != "tmux" {
        return Ok(None);
    }
    let Some(boot) = mux.server_boot_id()? else {
        return Ok(None);
    };
    let instance = mux.instance_id();
    let max_log_bytes = Config::load(None)?.events.max_log_bytes;
    let log = EventLog::new(state.base_path(), max_log_bytes);
    let mut statuses = log.read_all(Topic::AgentStatus);
    statuses.retain(|event| event.payload["pane_key"]["instance"] == instance.as_str());
    let mut saved = state.list_all_agents()?;
    saved.retain(|agent| agent.pane_key.backend == "tmux" && agent.pane_key.instance == instance);
    Ok(Some(Observed {
        boot,
        saved,
        panes: mux.get_all_live_pane_info_strict()?,
        statuses,
        lifecycle: log.read_all(Topic::PaneLifecycle),
        tags: mux
            .bot_owned_panes()?
            .into_iter()
            .filter_map(|pane| Some((pane.pane_id.clone(), BotOwner::of_pane(&pane)?)))
            .collect(),
    }))
}

fn project_of(dir: &Path) -> Option<PathBuf> {
    let root = git::get_main_worktree_root_in(Some(dir)).ok()?;
    Some(canonical_ledger_path(&root))
}

pub fn ensure_or_warn(mux: &dyn Multiplexer, bots: &BotStore, id: &str) {
    if let Err(error) = ensure(mux, bots, id) {
        eprintln!("Warning: bot {id} won't hear about its work: {error:#}");
    }
}

pub fn ensure_or_notice(mux: &dyn Multiplexer, bots: &BotStore, id: &str) -> Option<&'static str> {
    let error = ensure(mux, bots, id).err()?;
    tracing::warn!(bot = id, "the bot's updates did not start: {error:#}");
    Some("This bot won't hear about its work")
}

pub fn stopped_with_work(bots: &BotStore) -> Result<Vec<Bot>> {
    let mut found = bots.list()?.bots;
    found.retain(|bot| {
        let watches = bot.triggers.iter().any(|trigger| !trigger.paused);
        !runs(bots, &bot.id).unwrap_or(false)
            && Wake::load(&bot.dir).map_or(!bot.paused, |wake| {
                wake.awaits_turn() || (!bot.paused && (watches || wake.has_work()))
            })
    });
    Ok(found)
}

pub fn restart_stopped(mux: &dyn Multiplexer) -> Result<()> {
    let bots = BotStore::new(&xdg::state_dir()?);
    stopped_with_work(&bots)?
        .iter()
        .for_each(|bot| ensure_or_warn(mux, &bots, &bot.id));
    Ok(())
}

pub fn ensure(mux: &dyn Multiplexer, bots: &BotStore, id: &str) -> Result<()> {
    if !has_tmux_server(mux)? {
        return Ok(());
    }
    ensure_within(mux, bots, &bot_chat::home_dir()?, id, START_TIMEOUT)
}

pub fn restart(mux: &dyn Multiplexer, bots: &BotStore, id: &str) -> Result<()> {
    ensure(mux, bots, id)?;
    let reason = "restarted its missing updates".to_string();
    let log = Store::at(bots.dir(id));
    record(&log, State::Running, Action::Watchdog, reason)
}

pub fn runs(bots: &BotStore, id: &str) -> Result<bool> {
    Store::at(bots.dir(id)).loop_alive()
}

fn ensure_within(
    mux: &dyn Multiplexer,
    bots: &BotStore,
    home: &Path,
    id: &str,
    timeout: Duration,
) -> Result<()> {
    let store = Store::at(bots.dir(id));
    if store.loop_alive()? {
        return Ok(());
    }
    Wake::load(&bots.dir(id))?;
    let _starting = store.lock_record()?;
    if store.loop_alive()? {
        return Ok(());
    }
    let exe = std::env::current_exe().context("Failed to locate the workmux binary")?;
    let command = format!(
        "exec {} bot run {}",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(id)
    );
    let window = window_name(id);
    let pane_id = chat::open_window(mux, home, BOT_SESSION, &window)
        .context("Failed to open the window for the bot's updates")?;
    mux.send_keys(&pane_id, &command)
        .context("Failed to start the bot's updates")?;
    if !wait_for_loop(&store, true, timeout)? {
        bail!("The bot's updates did not start; see window '{window}' in session '{BOT_SESSION}'");
    }
    Ok(())
}

impl<'a> BotLoop<'a> {
    fn new(
        mux: &'a dyn Multiplexer,
        bots: &'a BotStore,
        state: &'a StateStore,
        home: &'a Path,
        id: &'a str,
        deps: Deps<'a>,
    ) -> Result<Self> {
        let wake = Wake::load(&bots.dir(id))?;
        Ok(Self {
            mux,
            bots,
            state,
            home,
            id,
            deps,
            log: Store::at(bots.dir(id)),
            saved: wake.clone(),
            wake,
            open_chat_at: 0,
            said: None,
            trust_notified: false,
        })
    }

    fn pass(&mut self, config: &Config) -> Result<Next> {
        if !self.bots.dir(self.id).exists() {
            return Ok(Next::Exit);
        }
        let bot = self.bots.load(self.id)?;
        self.expire_webhooks(&bot);
        self.wake.note_paused(bot.paused);
        let works = self.read_works(&bot)?;
        if let Err(error) = self.take_events(&bot) {
            self.say_once(format!("Can't count what the triggers watch: {error:#}"));
        }
        self.save()?;
        let chat = bot_chat::running(self.mux, self.state, self.id)?;
        if !self.settle(config, chat.as_ref())? {
            return Ok(Next::NewsWaits);
        }
        self.tell_turn_end(config, chat.as_ref())?;
        if bot.paused || (self.wake.news().is_empty() && self.due(&bot).is_empty()) {
            return Ok(Next::Quiet);
        }
        let Some(works) = works else {
            return Ok(Next::NewsWaits);
        };
        let ready = match &chat {
            Some(chat) => self.is_free(config, chat)?,
            None => (self.deps.now)() >= self.open_chat_at,
        };
        if !ready {
            return Ok(Next::NewsWaits);
        }
        let facts = self.facts(&works);
        let stuck = self.wake.stuck(&facts);
        if let Some(reason) = stuck.or_else(|| self.wake.stuck_stop(&self.due_marked(&bot))) {
            self.pause(config, &bot, &reason)?;
            return Ok(Next::Quiet);
        }
        match chat {
            Some(chat) => self.send(config, &chat.pane_id, facts),
            None => {
                self.open_chat(config);
                Ok(Next::NewsWaits)
            }
        }
    }

    fn expire_webhooks(&self, bot: &Bot) {
        let now = (self.deps.now)();
        for trigger in bot.triggers.iter().filter(|trigger| trigger.is_webhook()) {
            if let Err(error) = bot_webhook::expire_content(self.bots, self.id, &trigger.id, now) {
                tracing::warn!(%error, trigger = trigger.id, "failed to expire webhook content");
            }
        }
    }

    fn take_events(&mut self, bot: &Bot) -> Result<()> {
        let reads_merges = bot.triggers.iter().any(Trigger::reads_merges);
        let reads_facts = bot.triggers.iter().any(Trigger::reads_facts);
        let counts_runs = |trigger: &Trigger| {
            trigger.reads_runs() || (trigger.reads_clock() && trigger.min_runs().is_some())
        };
        let runs = if reads_merges || reads_facts || bot.triggers.iter().any(counts_runs) {
            (self.deps.runs)()?
        } else {
            Rc::default()
        };
        let merges = if reads_merges {
            (self.deps.merges)()?
        } else {
            Vec::new()
        };
        let facts = if reads_facts {
            (self.deps.facts)()?
        } else {
            Vec::new()
        };
        let webhooks: HashMap<&str, Vec<Delivery>> = bot
            .triggers
            .iter()
            .filter(|trigger| trigger.reads_webhooks())
            .map(|trigger| {
                let loaded = (self.deps.webhooks)(&trigger.id)?;
                Ok((trigger.id.as_str(), loaded))
            })
            .collect::<Result<_>>()?;
        let now = (self.deps.now)();
        let chat_dir = canonical_ledger_path(self.home);
        let watched = self.watch_agents(bot, now);
        let last_wakes: HashMap<&str, u64> = bot
            .triggers
            .iter()
            .filter_map(|trigger| {
                let last_wake = self.wake.counted(trigger).last_wake?;
                Some((trigger.id.as_str(), last_wake))
            })
            .collect();
        let offset_of = self.deps.offset_of;
        let skipped = self.wake.take_events(bot, |trigger, from, watch| {
            if trigger.reads_clock() {
                let look = ClockLook {
                    trigger,
                    bot,
                    chat_dir: &chat_dir,
                    runs: &runs,
                    last_wake: last_wakes.get(trigger.id.as_str()).copied(),
                    now,
                    offset_of,
                };
                look.came(from)
            } else if trigger.reads_runs() {
                ended_runs(trigger, bot, &chat_dir, &runs, from, now)
            } else if trigger.reads_agents() {
                stopped_agents(trigger, bot, &chat_dir, watch.stops(), from, now)
            } else if trigger.reads_merges() {
                merged_prs(trigger, bot, &runs, &merges, from, now)
            } else if trigger.reads_facts() {
                github_facts(trigger, bot, &runs, &facts, from, now)
            } else if trigger.reads_webhooks() {
                let list = webhooks
                    .get(trigger.id.as_str())
                    .map_or(&[][..], Vec::as_slice);
                webhook_deliveries(trigger, list, from, now)
            } else {
                Found::nothing(from)
            }
        });
        if !skipped.is_empty() {
            // Saved first, so a time is written to the log only once.
            self.save()?;
            skipped
                .into_iter()
                .try_for_each(|reason| record(&self.log, State::Running, Action::Idle, reason))?;
        }
        watched
    }

    fn watch_agents(&mut self, bot: &Bot, now: u64) -> Result<()> {
        let since = bot.triggers.iter().filter(|trigger| trigger.reads_agents());
        let Some(after) = since.map(|trigger| trigger.since).min() else {
            self.wake.watch_mut().forget_agents();
            return Ok(());
        };
        let Some(observed) = (self.deps.agents)()? else {
            return Ok(());
        };
        let lookup = Lookup {
            project: &project_of,
            owner: &|dir| {
                let runs = (self.deps.runs)().ok()?;
                let own = runs.iter().rev().find(|run| run.worktree_path == dir)?;
                own.bot.clone()
            },
        };
        self.wake
            .watch_mut()
            .observe(&observed, after, now, &lookup);
        Ok(())
    }

    fn due(&self, bot: &Bot) -> Vec<Carried> {
        let now = (self.deps.now)();
        self.wake.due(bot, now, &(self.deps.local_day)(now))
    }

    fn due_marked(&self, bot: &Bot) -> Vec<Carried> {
        let mut due = self.due(bot);
        let mark = |dir: &Path| (self.deps.folder_mark)(dir).unwrap_or_default();
        due.iter_mut().for_each(|carried| carried.mark_stops(mark));
        due
    }

    fn read_works(&mut self, bot: &Bot) -> Result<Option<Vec<BotWork>>> {
        let Some(works) = WorkByBot::read(self.mux, self.state).take(self.id) else {
            return Ok(None);
        };
        let Some(server) = self.mux.server_boot_id()? else {
            return Ok(None);
        };
        self.wake.observe(&View {
            works: &works,
            server: &server,
            now: (self.deps.now)(),
            has_triggers: !bot.triggers.is_empty(),
        });
        Ok(Some(works))
    }

    fn save(&mut self) -> Result<()> {
        if self.wake != self.saved {
            self.wake.save(&self.bots.dir(self.id))?;
            self.saved = self.wake.clone();
        }
        Ok(())
    }

    fn settle(&mut self, config: &Config, chat: Option<&Running>) -> Result<bool> {
        let Some(sending) = self.wake.sending().cloned() else {
            return Ok(true);
        };
        if let Some(chat) = chat.filter(|chat| chat.pane_id == sending.pane_id) {
            let turn = self
                .state
                .sent_turn(&chat::pane_key(self.mux, &chat.pane_id));
            let status_ts = chat.state.as_ref().and_then(|state| state.status_ts);
            if turn.is_some_and(|turn| turn.sent_at >= sending.at)
                || (sending.maybe_typed && status_ts.is_some_and(|ts| ts >= sending.at))
            {
                self.delivered(&sending)?;
                return Ok(true);
            }
            if !self.is_free(config, chat)? {
                return Ok(false);
            }
        }
        self.wake.not_delivered();
        self.save()?;
        Ok(true)
    }

    fn delivered(&mut self, sending: &Sending) -> Result<()> {
        let mut lines = self.wake.lines(&sending.facts);
        lines.extend(sending.triggers.iter().map(Carried::line));
        let turn = self
            .state
            .sent_turn(&chat::pane_key(self.mux, &sending.pane_id));
        self.wake
            .delivered(&(self.deps.local_day)(sending.at), turn);
        self.save()?;
        record(&self.log, State::Running, Action::Woke, lines.join("; "))
    }

    fn tell_turn_end(&mut self, config: &Config, chat: Option<&Running>) -> Result<()> {
        if !self.wake.awaits_turn() {
            return Ok(());
        }
        let chat = chat.map(|chat| {
            let state = chat.state.as_ref();
            ChatTurn {
                pane_id: &chat.pane_id,
                status: state.and_then(|state| state.status),
                status_ts: state.and_then(|state| state.status_ts),
            }
        });
        let Some(end) = self.wake.take_turn_end(chat.as_ref()) else {
            return Ok(());
        };
        let title = end.title(&self.bots.load(self.id)?.name);
        self.save()?;
        (self.deps.notify_turn_end)(config, &title, &end.lines.join("\n"));
        Ok(())
    }

    fn agent(&self, config: &Config, chat: &Running) -> AgentPane {
        chat.agent(config, self.home, BOT_SESSION, &chat::bot_window(self.id))
    }

    fn is_free(&mut self, config: &Config, chat: &Running) -> Result<bool> {
        if dialog::has_trust_prompt(self.mux, &chat.pane_id) {
            self.notify_trust_once(config);
            return Ok(false);
        }
        self.trust_notified = false;
        let agent = self.agent(config, chat);
        let turn = self
            .state
            .sent_turn(&chat::pane_key(self.mux, &chat.pane_id));
        let now = (self.deps.now)();
        if turn.is_some_and(|turn| !turn.admits(agent.status, agent.status_ts) && !turn.lapsed(now))
        {
            return Ok(false);
        }
        let Err(refusal) = send::check_free(self.mux, &agent) else {
            return Ok(true);
        };
        if kind_of(&refusal) == Some(AgentErrorKind::StatusUnknown) {
            self.say_once(format!("{refusal:#}"));
        }
        Ok(false)
    }

    fn facts(&self, works: &[BotWork]) -> Facts {
        self.wake
            .news()
            .into_iter()
            .map(|(id, outcome)| {
                let work = works
                    .iter()
                    .find(|work| work.id == id && outcome.what != What::Closed);
                let mark = work.map_or_else(String::new, |work| self.mark(work, works));
                (id, Fact { outcome, mark })
            })
            .collect()
    }

    fn mark(&self, work: &BotWork, works: &[BotWork]) -> String {
        match work.kind {
            Kind::Worker => (self.deps.folder_mark)(&work.dir).unwrap_or_else(|error| {
                tracing::warn!(dir = %work.dir.display(), "can't tell whether a bot's worker changed anything: {error:#}");
                String::new()
            }),
            Kind::Orchestrator => orchestrator_mark(works),
        }
    }

    fn pause(&mut self, config: &Config, bot: &Bot, reason: &str) -> Result<()> {
        self.bots.pause_because(self.id, reason)?;
        self.wake.note_paused(true);
        self.save()?;
        let title = format!("bot {} paused itself", bot.name);
        (self.deps.notify)(config, &title, reason);
        record(&self.log, State::Paused, Action::Paused, reason.to_string())
    }

    fn open_chat(&mut self, config: &Config) {
        self.open_chat_at = (self.deps.now)() + CHAT_RETRY_SECS;
        if let Err(error) = (self.deps.open_chat)(config) {
            self.say_once(format!("Can't open the bot's chat: {error:#}"));
        }
    }

    fn send(&mut self, config: &Config, pane_id: &str, facts: Facts) -> Result<Next> {
        let chat = bot_chat::running(self.mux, self.state, self.id)?
            .filter(|chat| chat.pane_id == pane_id);
        let Some(chat) = chat else {
            return Ok(Next::NewsWaits);
        };
        let bot = self.bots.load(self.id)?;
        if bot.paused || !self.is_free(config, &chat)? {
            return Ok(Next::NewsWaits);
        }
        self.tell_turn_end(config, Some(&chat))?;
        let triggers = self.due_marked(&bot);
        if facts.is_empty() && triggers.is_empty() {
            return Ok(Next::Quiet);
        }
        let message = self.wake.message(&facts, &bot, &triggers);
        let sending = Sending {
            at: (self.deps.now)(),
            pane_id: chat.pane_id.clone(),
            facts,
            maybe_typed: false,
            triggers,
        };
        self.wake.start_sending(sending.clone());
        self.save()?;
        match (self.deps.send)(config, self.agent(config, &chat), &message) {
            Ok(()) => {
                self.delivered(&sending)?;
                Ok(Next::Quiet)
            }
            Err(error) => {
                if error.is::<send::MaybeTyped>() {
                    self.wake.maybe_typed();
                } else {
                    self.wake.not_delivered();
                }
                self.save()?;
                if !chat_not_free(&error) {
                    self.say_once(format!("Can't send the update: {error:#}"));
                }
                Ok(Next::NewsWaits)
            }
        }
    }

    fn notify_trust_once(&mut self, config: &Config) {
        if self.trust_notified {
            return;
        }
        self.trust_notified = true;
        let name = self
            .bots
            .load(self.id)
            .map_or_else(|_| self.id.to_string(), |bot| bot.name);
        let title = format!("bot {name} waits for folder trust");
        let reason =
            format!("Answer the folder-trust question in its chat: workmux bot chat {name}");
        (self.deps.notify)(config, &title, &reason);
        self.say_once(reason);
    }

    fn say_once(&mut self, message: String) {
        if self.said.as_ref() != Some(&message) {
            tracing::warn!(bot = self.id, "{message}");
            eprintln!("{message}");
            self.said = Some(message);
        }
    }
}

pub(crate) fn log_allowed(bot_dir: &Path, reason: String) -> Result<()> {
    record(
        &Store::at(bot_dir.to_path_buf()),
        State::Running,
        Action::Allowed,
        reason,
    )
}

fn record(log: &Store, state: State, action: Action, reason: String) -> Result<()> {
    log.append(&Decision {
        time: foreman_store::now()?,
        cycle: 0,
        state,
        action,
        item: None,
        reason,
    })
}

fn chat_not_free(error: &anyhow::Error) -> bool {
    matches!(
        kind_of(error),
        Some(
            AgentErrorKind::Busy
                | AgentErrorKind::Waiting
                | AgentErrorKind::StatusUnknown
                | AgentErrorKind::Gone
        )
    )
}

fn folder_mark(dir: &Path) -> Result<String> {
    let git = |args: &[&str]| {
        Cmd::new("git")
            .args(args)
            .workdir(dir)
            .run_and_capture_stdout()
    };
    let parts = [
        git(&["rev-parse", "HEAD"])?,
        git(&["status", "--porcelain"])?,
        git(&["diff", "HEAD", "--shortstat"])?,
    ];
    Ok(hash(&parts.join("\n")))
}

fn orchestrator_mark(works: &[BotWork]) -> String {
    let mut parts: Vec<String> = works
        .iter()
        .filter(|work| work.through_orchestrator)
        .map(|work| {
            let state = work.state.map_or("unknown", |state| state.name());
            format!("{} {state}", work.id)
        })
        .collect();
    parts.sort();
    hash(&parts.join("\n"))
}

fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))
}

#[cfg(test)]
#[path = "bot_loop_tests.rs"]
mod tests;
