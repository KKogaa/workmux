use std::num::NonZeroU32;

use anyhow::{Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;

use crate::bot_clock::{ClockTime, Schedule, Weekday, system_offset};
use crate::bot_news::{Counted, Wake};
use crate::bot_start::{self, Caller};
use crate::bot_store::{Bot, BotStore, new_id, unique_main_worktree_roots};
use crate::bot_trigger::{On, Projects, Start, Trigger, check_instruction};
use crate::bot_webhook::{
    self, DYNAMIC_PORT_NOTICE, HEADER_DELIVERY, HEADER_SIGNATURE, HEADER_TIMESTAMP,
    UNREACHABLE_REASON, WebhookSecret,
};
use crate::command::bot::{old_details_notice, repo_list};
use crate::command::bot_loop::{self, local_day, local_time};
use crate::command::bots::{self, ForemanBot, Pick};
use crate::command::chat::BOT_SESSION;
use crate::config::{Config, parse_duration_secs};
use crate::costs::aggregate::format_duration_compact;
use crate::costs::ledger::{RunLedger, now_unix_secs};
use crate::multiplexer::Multiplexer;
use crate::notifications;
use crate::web::{self, WebServerState};

// lint-allow(hardcoded-limit): updates that haven't looked at a new trigger by then come from an older workmux
const NOT_WATCHED_AFTER_SECS: u64 = 2 * 60;

#[derive(Subcommand, Debug)]
pub enum TriggerAction {
    /// Wake a chat bot when something happens
    Add(AddArgs),
    /// List triggers with their counts and why they wait
    List {
        /// Name or id of one bot [default: all bots]
        bot: Option<String>,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Pause a trigger: what happens until you resume it doesn't count
    Pause {
        /// Name or id
        bot: String,
        trigger_id: String,
    },
    /// Resume a paused trigger: it counts from this moment
    Resume {
        /// Name or id
        bot: String,
        trigger_id: String,
    },
    /// Remove a trigger
    Remove {
        /// Name or id
        bot: String,
        trigger_id: String,
    },
    /// Replace a webhook trigger's secret; the old one stops working at once
    NewSecret {
        /// Name or id
        bot: String,
        trigger_id: String,
    },
    /// Show the saved body of a webhook request, marked as outside text
    Content {
        /// Name or id
        bot: String,
        trigger_id: String,
        item: String,
    },
}

#[derive(Args, Debug)]
pub struct AddArgs {
    /// Name or id
    bot: String,
    /// What to count
    #[arg(long, value_enum)]
    on: Event,
    /// Wake the bot after this many [default: 1]
    #[arg(long, value_name = "N")]
    every: Option<NonZeroU32>,
    /// With --on time: the local time, such as 09:00
    #[arg(long, value_name = "HH:MM", required_if_eq("on", "time"))]
    at: Option<ClockTime>,
    /// With --on time: only on these days, such as mon,fri [default: every day]
    #[arg(long = "weekday", value_name = "DAY", value_delimiter = ',')]
    weekdays: Vec<Weekday>,
    /// With --on time: wake the bot only when this many runs ended since the trigger's last wake
    #[arg(long, value_name = "N")]
    min_runs: Option<NonZeroU32>,
    /// Shortest time between two wakes of this trigger, such as 30m, 1h or 7d; 0 for none
    #[arg(long, value_name = "TIME", default_value = "1h", value_parser = parse_duration_secs)]
    min_gap: u64,
    /// Git repository to watch (repeatable) [default: the bot's own repositories]
    #[arg(long = "project", value_name = "PATH", conflicts_with = "all")]
    projects: Vec<String>,
    /// Watch every project
    #[arg(long)]
    all: bool,
    /// What the bot should do when it wakes
    #[arg(long = "do", value_name = "TEXT")]
    instruction: String,
    /// Notify me when a turn this trigger started ends, through the notifications set up
    #[arg(long)]
    notify: bool,
    /// With --on webhook: save each request body for 7 days so the bot can read it as outside text
    #[arg(long)]
    keep_content: bool,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum Event {
    /// An agent's run ended
    RunEnded,
    /// An agent stopped at a usage limit or exited unexpectedly
    AgentStopped,
    /// A pull request merged on GitHub
    PrMerged,
    /// Checks failed on an open pull request or the default branch
    CiFailed,
    /// A pull request opened on GitHub
    PrOpened,
    /// A review was submitted on a pull request
    PrReviewed,
    /// An open issue was assigned to the account signed in to gh
    IssueAssigned,
    /// A signed HTTP request arrived at the web panel
    Webhook,
    /// A set local time came
    Time,
}

impl TriggerAction {
    pub fn changes_a_bot(&self) -> bool {
        !matches!(self, Self::List { .. } | Self::Content { .. })
    }
}

pub fn run(
    mux: &dyn Multiplexer,
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    action: TriggerAction,
) -> Result<()> {
    let ledger = RunLedger::open_default()?;
    let now = now_unix_secs();
    match action {
        TriggerAction::Add(args) => {
            let config = Config::load(None)?;
            let (id, trigger_id, secret) = add(store, foremen, &ledger, &args, now)?;
            println!("Added trigger {trigger_id} to '{}'", args.bot);
            if let Some(secret) = secret {
                print_webhook_setup(&trigger_id, &secret, web::running().ok().flatten(), &config);
            }
            if args.notify
                && let Some(notice) = no_channel_notice(&config)
            {
                println!("{notice}");
            }
            bot_loop::ensure_or_warn(mux, store, &id);
            print_old_details(mux, store, &id)?;
        }
        TriggerAction::List { bot, json } => {
            print!("{}", list(store, foremen, bot.as_deref(), json, now)?);
        }
        TriggerAction::Pause { bot, trigger_id } => {
            store.pause_trigger(&chat_bot(store, foremen, &bot)?, &trigger_id)?;
            println!("Paused trigger {trigger_id}: what happens until you resume it doesn't count");
        }
        TriggerAction::Resume { bot, trigger_id } => {
            let id = chat_bot(store, foremen, &bot)?;
            store.resume_trigger(&id, &trigger_id, Start::now(&ledger, now)?)?;
            println!("Resumed trigger {trigger_id}: it counts from now");
            bot_loop::ensure_or_warn(mux, store, &id);
        }
        TriggerAction::Remove { bot, trigger_id } => {
            let id = chat_bot(store, foremen, &bot)?;
            store.remove_trigger(&id, &trigger_id)?;
            println!("Removed trigger {trigger_id}");
            print_old_details(mux, store, &id)?;
        }
        TriggerAction::NewSecret { bot, trigger_id } => {
            let id = chat_bot(store, foremen, &bot)?;
            let secret = store.replace_webhook_secret(&id, &trigger_id)?;
            println!(
                "Replaced secret for webhook trigger {trigger_id}. The old secret no longer works."
            );
            println!("Secret (shown once): {}", secret.expose());
        }
        TriggerAction::Content {
            bot,
            trigger_id,
            item,
        } => {
            let text = read_content(store, foremen, &bot, &trigger_id, &item, || {
                bot_start::caller(mux)
            })?;
            print!("{text}");
        }
    }
    Ok(())
}

fn read_content(
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    bot_key: &str,
    trigger_id: &str,
    item: &str,
    caller: impl FnOnce() -> Result<Caller>,
) -> Result<String> {
    let id = chat_bot(store, foremen, bot_key)?;
    authorize_content_reader(caller, &id)?;
    if !bot_webhook::valid_trigger_id(trigger_id) || !bot_webhook::valid_content_id(item) {
        bail!("Webhook content not found");
    }
    let bot = store.load(&id)?;
    let has_trigger = bot
        .triggers
        .iter()
        .any(|trigger| trigger.id == trigger_id && trigger.is_webhook());
    if !has_trigger {
        bail!("Webhook trigger '{trigger_id}' not found");
    }
    let Some(raw) = bot_webhook::read_content(&bot.dir, trigger_id, item)? else {
        bail!("Webhook content '{item}' not found or expired");
    };
    Ok(bot_webhook::format_content(&raw))
}

fn authorize_content_reader(caller: impl FnOnce() -> Result<Caller>, id: &str) -> Result<()> {
    match caller()? {
        Caller::Person => Ok(()),
        Caller::Chat { bot_id, .. } if bot_id == id => Ok(()),
        Caller::Chat { .. } => bail!("A bot can only read content from its own webhooks"),
        Caller::Work { .. } => bail!("Work started by a bot can't read webhook content"),
    }
}

fn print_old_details(mux: &dyn Multiplexer, store: &BotStore, id: &str) -> Result<()> {
    if let Some(notice) = old_details_notice(mux, &store.load(id)?) {
        println!("{notice}");
    }
    Ok(())
}

fn chat_bot(store: &BotStore, foremen: Vec<ForemanBot>, key: &str) -> Result<String> {
    match bots::pick(store, foremen, key)? {
        Pick::Chat(id) => Ok(id),
        Pick::Foreman(_) => bail!("Triggers are for chat bots; '{key}' is a foreman"),
    }
}

fn print_webhook_setup(
    trigger_id: &str,
    secret: &WebhookSecret,
    panel: Option<WebServerState>,
    config: &Config,
) {
    let address = panel.as_ref().map_or_else(
        || format!("/hooks/{trigger_id}"),
        |p| bot_webhook::address(p, trigger_id),
    );
    println!("Address: POST {address}");
    if panel.is_none() {
        println!("{UNREACHABLE_REASON}");
    }
    if config.web.port.is_none() {
        println!("{DYNAMIC_PORT_NOTICE}");
    }
    println!(
        "Headers: {HEADER_TIMESTAMP}: <unix secs>, {HEADER_DELIVERY}: <unique id>, \
         {HEADER_SIGNATURE}: sha256=<hex HMAC-SHA256(secret, \"<timestamp>.<delivery>.\" + body)>"
    );
    println!("Secret (shown once): {}", secret.expose());
}

fn add(
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    ledger: &RunLedger,
    args: &AddArgs,
    now: u64,
) -> Result<(String, String, Option<WebhookSecret>)> {
    let id = chat_bot(store, foremen, &args.bot)?;
    let instruction = check_instruction(&args.instruction)?;
    let on = event(args)?;
    let is_webhook = matches!(on, On::Webhook { .. });
    let projects = if args.all {
        Projects::All
    } else if args.projects.is_empty() {
        Projects::Bot
    } else {
        Projects::Named(unique_main_worktree_roots(&args.projects)?)
    };
    let trigger_id = new_id()?;
    let start = Start::now(ledger, now)?;
    let mut trigger = Trigger::new(
        trigger_id.clone(),
        on,
        projects,
        args.min_gap,
        instruction,
        start,
    );
    trigger.notify = args.notify;
    let secret = if is_webhook {
        Some(store.add_webhook_trigger(&id, trigger)?)
    } else {
        store.add_trigger(&id, trigger)?;
        None
    };
    Ok((id, trigger_id, secret))
}

fn no_channel_notice(config: &Config) -> Option<&'static str> {
    (!notifications::is_set_up(&config.notifications)).then_some(
        "No notifications are set up, so this trigger notifies nobody until you set `notifications.desktop` or `notifications.ntfy` in the config. It still wakes the bot.",
    )
}

fn event(args: &AddArgs) -> Result<On> {
    if args.keep_content && !matches!(args.on, Event::Webhook) {
        bail!("--keep-content needs --on webhook");
    }
    let every = args.every.unwrap_or(NonZeroU32::MIN);
    let counted = match args.on {
        Event::RunEnded => On::RunEnded { every },
        Event::AgentStopped => On::AgentStopped { every },
        Event::PrMerged => On::PrMerged { every },
        Event::CiFailed => On::CiFailed { every },
        Event::PrOpened => On::PrOpened { every },
        Event::PrReviewed => On::PrReviewed { every },
        Event::IssueAssigned => On::IssueAssigned { every },
        Event::Webhook => {
            if !args.projects.is_empty() || args.all {
                bail!("--on webhook takes no --project or --all");
            }
            if args.at.is_some() || !args.weekdays.is_empty() || args.min_runs.is_some() {
                bail!("--at, --weekday and --min-runs need --on time");
            }
            return Ok(On::Webhook {
                every,
                keep_content: args.keep_content,
            });
        }
        Event::Time => return time(args),
    };
    if args.at.is_some() || !args.weekdays.is_empty() || args.min_runs.is_some() {
        bail!("--at, --weekday and --min-runs need --on time");
    }
    Ok(counted)
}

fn time(args: &AddArgs) -> Result<On> {
    let Some(at) = args.at else {
        bail!("--on time needs --at HH:MM");
    };
    if args.every.is_some() {
        bail!("--every counts events; --on time takes --min-runs");
    }
    if (args.all || !args.projects.is_empty()) && args.min_runs.is_none() {
        bail!("--on time takes --project or --all only with --min-runs, to say which runs count");
    }
    Ok(On::Time {
        at,
        weekdays: args.weekdays.iter().copied().collect(),
        min_runs: args.min_runs,
    })
}

fn list(
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    key: Option<&str>,
    json: bool,
    now: u64,
) -> Result<String> {
    let bots = match key {
        Some(key) => vec![store.load(&chat_bot(store, foremen, key)?)?],
        None => all_bots(store)?,
    };
    let found: Vec<(&Bot, Vec<TriggerView>)> = bots
        .iter()
        .map(|bot| {
            let updates = bot_loop::runs(store, &bot.id).ok();
            (bot, views_or_warn(bot, updates, now))
        })
        .filter(|(_, views)| !views.is_empty())
        .collect();
    if json {
        let rows: Vec<Row> = found
            .iter()
            .flat_map(|(bot, views)| views.iter().map(|trigger| Row::new(bot, trigger)))
            .collect();
        return Ok(format!("{}\n", serde_json::to_string_pretty(&rows)?));
    }
    if found.is_empty() {
        return Ok("No triggers.\n".to_string());
    }
    Ok(found
        .iter()
        .map(|(bot, views)| format!("{} ({})\n{}", bot.name, bot.id, lines(bot, views)))
        .collect())
}

pub(super) fn all_bots(store: &BotStore) -> Result<Vec<Bot>> {
    let listing = store.list()?;
    listing.damaged.iter().for_each(|damaged| {
        eprintln!(
            "Damaged bot in {}: {}",
            damaged.dir.display(),
            damaged.error
        );
    });
    Ok(listing.bots)
}

#[derive(Serialize)]
struct Row<'a> {
    bot: &'a str,
    bot_id: &'a str,
    #[serde(flatten)]
    trigger: &'a TriggerView,
}

impl<'a> Row<'a> {
    fn new(bot: &'a Bot, trigger: &'a TriggerView) -> Self {
        Self {
            bot: &bot.name,
            bot_id: &bot.id,
            trigger,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Held {
    UnknownEvent,
    TriggerPaused,
    BotPaused,
    CountsUnreadable,
    UpdatesOff,
    NotWatched,
    Gap,
    DailyCap,
    ChatBusy,
}

#[derive(Debug, Serialize)]
pub struct TriggerView {
    pub(crate) id: String,
    event: String,
    every: Option<u64>,
    projects: Projects,
    instruction: String,
    notify: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<ClockTime>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    weekdays: Vec<Weekday>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_runs: Option<NonZeroU32>,
    /// When a time trigger comes next.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) next: Option<u64>,
    pub(crate) count: Option<u64>,
    pub(crate) last_wake: Option<u64>,
    pub(crate) min_gap_secs: u64,
    pub(crate) wakes_today: Option<u32>,
    pub(crate) wakes_per_day: u32,
    pub(crate) held: Option<Held>,
    pub(crate) held_until: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) unreachable: Option<String>,
    #[serde(skip)]
    port_configured: bool,
}

pub fn views_or_warn(bot: &Bot, updates: Option<bool>, now: u64) -> Vec<TriggerView> {
    if bot.triggers.is_empty() {
        return Vec::new();
    }
    let wake = Wake::load(&bot.dir)
        .inspect_err(|error| eprintln!("Can't tell the counts of '{}': {error:#}", bot.name))
        .ok();
    views_with_web_panel(bot, wake.as_ref(), updates, now)
}

pub(crate) fn views_with_web_panel(
    bot: &Bot,
    wake: Option<&Wake>,
    updates: Option<bool>,
    now: u64,
) -> Vec<TriggerView> {
    let has_webhook = bot.triggers.iter().any(Trigger::is_webhook);
    let panel = has_webhook.then(|| web::running().ok().flatten()).flatten();
    let port_configured = !has_webhook
        || Config::load(None)
            .ok()
            .is_some_and(|config| config.web.port.is_some());
    views_with_panel(bot, wake, updates, now, panel.as_ref(), port_configured)
}

#[cfg(test)]
pub(crate) fn views(
    bot: &Bot,
    wake: Option<&Wake>,
    updates: Option<bool>,
    now: u64,
) -> Vec<TriggerView> {
    views_with_panel(bot, wake, updates, now, None, true)
}

fn views_with_panel(
    bot: &Bot,
    wake: Option<&Wake>,
    updates: Option<bool>,
    now: u64,
    panel: Option<&WebServerState>,
    port_configured: bool,
) -> Vec<TriggerView> {
    views_at(
        bot,
        wake,
        updates,
        now,
        &system_offset,
        panel,
        port_configured,
    )
}

fn next_time(
    trigger: &Trigger,
    served: Option<i64>,
    now: u64,
    offset_of: &dyn Fn(u64) -> i64,
) -> Option<u64> {
    let (at, weekdays) = trigger.time().filter(|_| !trigger.paused)?;
    let schedule = Schedule {
        at,
        weekdays,
        offset_of,
    };
    schedule.next(served, now).map(|found| found.at)
}

fn views_at(
    bot: &Bot,
    wake: Option<&Wake>,
    updates: Option<bool>,
    now: u64,
    offset_of: &dyn Fn(u64) -> i64,
    panel: Option<&WebServerState>,
    port_configured: bool,
) -> Vec<TriggerView> {
    let wakes_today = wake.map(|wake| wake.wakes_on(&local_day(now)));
    bot.triggers
        .iter()
        .map(|trigger| {
            let counted = wake.map(|wake| wake.counted(trigger));
            let held = held(bot, trigger, counted.as_ref(), wakes_today, updates, now);
            let last_wake = counted.as_ref().and_then(|counted| counted.last_wake);
            let served = counted.as_ref().and_then(|counted| counted.served_day);
            let time = trigger.time();
            let (address, unreachable) = if trigger.is_webhook() {
                let address = panel.map_or_else(
                    || format!("/hooks/{}", trigger.id),
                    |panel| bot_webhook::address(panel, &trigger.id),
                );
                let unreachable = panel.is_none().then(|| UNREACHABLE_REASON.to_string());
                (Some(address), unreachable)
            } else {
                (None, None)
            };
            TriggerView {
                id: trigger.id.clone(),
                event: trigger.on.name().to_string(),
                every: trigger.threshold().filter(|_| time.is_none()),
                at: time.map(|(at, _)| at),
                weekdays: time
                    .map(|(_, days)| days.iter().copied().collect())
                    .unwrap_or_default(),
                min_runs: trigger.min_runs(),
                next: next_time(trigger, served, now, offset_of),
                projects: trigger.projects.clone(),
                instruction: trigger.instruction.clone(),
                notify: trigger.notify,
                count: counted.map(|counted| counted.runs.unwrap_or(0)),
                last_wake,
                min_gap_secs: trigger.min_gap_secs,
                wakes_today,
                wakes_per_day: bot.trigger_wakes_per_day,
                held,
                held_until: trigger
                    .gap_end(last_wake)
                    .filter(|_| held == Some(Held::Gap)),
                address,
                unreachable,
                port_configured,
            }
        })
        .collect()
}

fn held(
    bot: &Bot,
    trigger: &Trigger,
    counted: Option<&Counted>,
    wakes_today: Option<u32>,
    updates: Option<bool>,
    now: u64,
) -> Option<Held> {
    let Some(every) = trigger.threshold() else {
        return Some(Held::UnknownEvent);
    };
    let is_new = now < trigger.since.saturating_add(NOT_WATCHED_AFTER_SECS);
    let runs = counted.and_then(|counted| counted.runs);
    let last_wake = counted.and_then(|counted| counted.last_wake);
    let not_watched = runs.is_none() && updates == Some(true) && !is_new;
    let enough = runs.is_some_and(|runs| runs >= every);
    let in_gap = trigger.gap_end(last_wake).is_some_and(|end| now < end);
    let over_cap = wakes_today.is_some_and(|wakes| wakes >= bot.trigger_wakes_per_day);
    [
        (trigger.paused, Held::TriggerPaused),
        (bot.paused, Held::BotPaused),
        (counted.is_none(), Held::CountsUnreadable),
        (updates == Some(false), Held::UpdatesOff),
        (not_watched, Held::NotWatched),
        (enough && in_gap, Held::Gap),
        (enough && over_cap, Held::DailyCap),
        (enough, Held::ChatBusy),
    ]
    .into_iter()
    .find_map(|(applies, held)| applies.then_some(held))
}

pub fn section(bot: &Bot, updates: Option<bool>) -> String {
    let views = views_or_warn(bot, updates, now_unix_secs());
    if views.is_empty() {
        return String::new();
    }
    format!("\nTriggers:\n{}", lines(bot, &views))
}

fn lines(bot: &Bot, views: &[TriggerView]) -> String {
    let triggers: String = views.iter().map(|view| view.lines(bot)).collect();
    let wakes_today = views.first().and_then(|view| view.wakes_today);
    format!(
        "Wakes today: {} of {}\n{triggers}",
        or_unknown(wakes_today),
        bot.trigger_wakes_per_day
    )
}

fn or_unknown(count: Option<impl ToString>) -> String {
    count.map_or_else(|| "?".to_string(), |count| count.to_string())
}

impl TriggerView {
    fn lines(&self, bot: &Bot) -> String {
        let never = if self.count.is_some() { "never" } else { "?" };
        let projects = match &self.projects {
            Projects::Bot => "its own projects".to_string(),
            Projects::Named(repos) => repo_list(repos),
            Projects::All => "all projects".to_string(),
        };
        let held = self
            .held
            .map(|held| format!("  Held: {}\n", self.reason(held, bot)))
            .unwrap_or_default();
        let what = match self.at {
            Some(at) => self.time_words(at, &projects),
            None if self.event == "webhook" => format!(
                "{}, {} of {}",
                self.event,
                or_unknown(self.count),
                or_unknown(self.every),
            ),
            None => format!(
                "{} in {projects}, {} of {}",
                self.event,
                or_unknown(self.count),
                or_unknown(self.every),
            ),
        };
        let address = self
            .address
            .as_deref()
            .map(|addr| format!("  Address: {addr}\n"))
            .unwrap_or_default();
        let unreachable = self
            .unreachable
            .as_deref()
            .map(|reason| format!("  Webhook {reason}\n"))
            .unwrap_or_default();
        let dynamic_port = if self.event == "webhook" && !self.port_configured {
            format!("  Note: {DYNAMIC_PORT_NOTICE}\n")
        } else {
            String::new()
        };
        let next = self
            .next
            .map(|next| format!("  Next: {}\n", local_time(next)))
            .unwrap_or_default();
        let notify = if self.notify { ", notifies you" } else { "" };
        format!(
            "- {}: {what}\n{address}{unreachable}{dynamic_port}{next}  Last wake: {}, gap: {}{notify}\n{held}  Asks: {}\n",
            self.id,
            self.last_wake.map_or_else(|| never.to_string(), local_time),
            format_duration_compact(self.min_gap_secs),
            self.instruction.replace('\n', "\n  "),
        )
    }

    fn time_words(&self, at: ClockTime, projects: &str) -> String {
        let days: Vec<&str> = self.weekdays.iter().map(|day| day.name()).collect();
        let days = if days.is_empty() {
            "every day".to_string()
        } else {
            format!("on {}", days.join(", "))
        };
        let wanted = self
            .min_runs
            .map(|runs| format!(", if {runs} or more runs ended in {projects}"))
            .unwrap_or_default();
        format!("at {at} {days}{wanted}")
    }

    fn reason(&self, held: Held, bot: &Bot) -> String {
        let name = &bot.name;
        match held {
            Held::UnknownEvent => "this workmux doesn't know its event".to_string(),
            Held::TriggerPaused => "the trigger is paused".to_string(),
            Held::BotPaused => "the bot is paused".to_string(),
            Held::UpdatesOff => {
                format!("the bot's updates are off, run 'workmux bot chat {name}' to start them")
            }
            Held::CountsUnreadable => format!(
                "its counts can't be read from {}",
                Wake::path(&bot.dir).display()
            ),
            Held::NotWatched => format!(
                "not watched yet. Look at window {} in the {BOT_SESSION} session: it says so if \
                 what it watches can't be read. If it doesn't, the bot's updates run an older \
                 workmux: close that window, then run 'workmux bot resume {name}'.",
                bot_loop::window_name(&bot.id)
            ),
            Held::Gap => format!(
                "gap until {}",
                self.held_until.map(local_time).unwrap_or_default()
            ),
            Held::DailyCap => format!(
                "daily cap reached ({} of {} today)",
                or_unknown(self.wakes_today),
                self.wakes_per_day
            ),
            Held::ChatBusy => "waiting for the chat to be free".to_string(),
        }
    }
}

#[cfg(test)]
#[path = "bot_trigger_tests.rs"]
mod tests;
