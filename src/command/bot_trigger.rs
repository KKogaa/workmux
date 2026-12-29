use std::num::NonZeroU32;

use anyhow::{Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;

use crate::bot_news::{Counted, Wake};
use crate::bot_store::{Bot, BotStore, new_id, unique_main_worktree_roots};
use crate::bot_trigger::{On, Projects, Start, Trigger, check_instruction};
use crate::command::bot::{old_details_notice, repo_list};
use crate::command::bot_loop::{self, local_day, local_time};
use crate::command::bots::{self, ForemanBot, Pick};
use crate::command::chat::BOT_SESSION;
use crate::config::parse_duration_secs;
use crate::costs::aggregate::format_duration_compact;
use crate::costs::ledger::{RunLedger, now_unix_secs};
use crate::multiplexer::Multiplexer;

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
}

#[derive(Args, Debug)]
pub struct AddArgs {
    /// Name or id
    bot: String,
    /// What to count
    #[arg(long, value_enum)]
    on: Event,
    /// Wake the bot after this many
    #[arg(long, value_name = "N", default_value = "1")]
    every: NonZeroU32,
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
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum Event {
    /// An agent's run ended
    RunEnded,
}

impl TriggerAction {
    pub fn changes_a_bot(&self) -> bool {
        !matches!(self, Self::List { .. })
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
            let (id, trigger_id) = add(store, foremen, &ledger, &args, now)?;
            println!("Added trigger {trigger_id} to '{}'", args.bot);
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
    }
    Ok(())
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

fn add(
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    ledger: &RunLedger,
    args: &AddArgs,
    now: u64,
) -> Result<(String, String)> {
    let id = chat_bot(store, foremen, &args.bot)?;
    let instruction = check_instruction(&args.instruction)?;
    let projects = if args.all {
        Projects::All
    } else if args.projects.is_empty() {
        Projects::Bot
    } else {
        Projects::Named(unique_main_worktree_roots(&args.projects)?)
    };
    let on = match args.on {
        Event::RunEnded => On::RunEnded { every: args.every },
    };
    let trigger_id = new_id()?;
    let start = Start::now(ledger, now)?;
    let trigger = Trigger::new(
        trigger_id.clone(),
        on,
        projects,
        args.min_gap,
        instruction,
        start,
    );
    store.add_trigger(&id, trigger)?;
    Ok((id, trigger_id))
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

fn all_bots(store: &BotStore) -> Result<Vec<Bot>> {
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
enum Held {
    UnknownEvent,
    TriggerPaused,
    BotPaused,
    UpdatesOff,
    NotWatched,
    Gap,
    DailyCap,
    ChatBusy,
}

#[derive(Debug, Serialize)]
pub struct TriggerView {
    id: String,
    event: String,
    every: Option<u64>,
    projects: Projects,
    instruction: String,
    count: u64,
    last_wake: Option<u64>,
    min_gap_secs: u64,
    wakes_today: u32,
    wakes_per_day: u32,
    held: Option<Held>,
    held_until: Option<u64>,
}

pub fn views_or_warn(bot: &Bot, updates: Option<bool>, now: u64) -> Vec<TriggerView> {
    if bot.triggers.is_empty() {
        return Vec::new();
    }
    match Wake::load(&bot.dir) {
        Ok(wake) => views(bot, &wake, updates, now),
        Err(error) => {
            eprintln!("Can't tell the triggers of '{}': {error:#}", bot.name);
            Vec::new()
        }
    }
}

fn views(bot: &Bot, wake: &Wake, updates: Option<bool>, now: u64) -> Vec<TriggerView> {
    let wakes_today = wake.wakes_on(&local_day(now));
    bot.triggers
        .iter()
        .map(|trigger| {
            let counted = wake.counted(trigger);
            let held = held(bot, trigger, &counted, wakes_today, updates, now);
            TriggerView {
                id: trigger.id.clone(),
                event: trigger.on.name().to_string(),
                every: trigger.threshold(),
                projects: trigger.projects.clone(),
                instruction: trigger.instruction.clone(),
                count: counted.runs.unwrap_or(0),
                last_wake: counted.last_wake,
                min_gap_secs: trigger.min_gap_secs,
                wakes_today,
                wakes_per_day: bot.trigger_wakes_per_day,
                held,
                held_until: trigger
                    .gap_end(counted.last_wake)
                    .filter(|_| held == Some(Held::Gap)),
            }
        })
        .collect()
}

fn held(
    bot: &Bot,
    trigger: &Trigger,
    counted: &Counted,
    wakes_today: u32,
    updates: Option<bool>,
    now: u64,
) -> Option<Held> {
    let Some(every) = trigger.threshold() else {
        return Some(Held::UnknownEvent);
    };
    let is_new = now < trigger.since.saturating_add(NOT_WATCHED_AFTER_SECS);
    let not_watched = counted.runs.is_none() && updates == Some(true) && !is_new;
    let enough = counted.runs.is_some_and(|runs| runs >= every);
    let in_gap = trigger
        .gap_end(counted.last_wake)
        .is_some_and(|end| now < end);
    let over_cap = wakes_today >= bot.trigger_wakes_per_day;
    [
        (trigger.paused, Held::TriggerPaused),
        (bot.paused, Held::BotPaused),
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
    views.iter().map(|view| view.lines(bot)).collect()
}

impl TriggerView {
    fn lines(&self, bot: &Bot) -> String {
        let every = self
            .every
            .map_or_else(|| "?".to_string(), |every| every.to_string());
        let projects = match &self.projects {
            Projects::Bot => "its own projects".to_string(),
            Projects::Named(repos) => repo_list(repos),
            Projects::All => "all projects".to_string(),
        };
        let held = self
            .held
            .map(|held| format!("  Held: {}\n", self.reason(held, bot)))
            .unwrap_or_default();
        format!(
            "- {}: {} in {projects}, {} of {every}\n  Last wake: {}, gap: {}\n{held}  Asks: {}\n",
            self.id,
            self.event,
            self.count,
            self.last_wake
                .map_or_else(|| "never".to_string(), local_time),
            format_duration_compact(self.min_gap_secs),
            self.instruction.replace('\n', "\n  "),
        )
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
            Held::NotWatched => format!(
                "not watched yet. This bot's updates run an older workmux. Close window {} in the \
                 {BOT_SESSION} session, then run 'workmux bot resume {name}'.",
                bot_loop::window_name(&bot.id)
            ),
            Held::Gap => format!(
                "gap until {}",
                self.held_until.map(local_time).unwrap_or_default()
            ),
            Held::DailyCap => format!(
                "daily cap reached ({} of {} today)",
                self.wakes_today, self.wakes_per_day
            ),
            Held::ChatBusy => "waiting for the chat to be free".to_string(),
        }
    }
}

#[cfg(test)]
#[path = "bot_trigger_tests.rs"]
mod tests;
