use std::sync::{Arc, Mutex};

use time::Date;

use super::bots::{self, DecisionLogs, Loaded};
use crate::bot_clock::{ClockTime, Weekday, system_offset};
use crate::bot_news::Wake;
use crate::bot_store::Bot;
use crate::bot_store::BotStore;
use crate::bot_trigger::{On, Projects, SavedEvent, Trigger};
use crate::command::bot_chat::ChatStatus;
use crate::command::bot_loop;
use crate::command::bot_trigger::{self, Held, TriggerView};
use crate::command::bots::AnyBot;
use crate::command::dashboard::bot_memory_view::{self, MemoryView};
use crate::costs::ledger::now_unix_secs;
use crate::dialog;
use crate::multiplexer::Multiplexer;

const HOUR: u64 = 60 * 60;
const DAY: u64 = 24 * HOUR;
const UNIX_EPOCH_JULIAN_DAY: i64 = 2_440_588;

#[derive(Debug, Clone, Default)]
pub struct ChatFacts {
    pub memory: MemoryView,
    pub triggers: Vec<TriggerRow>,
    pub wakes: Option<(u32, u32)>,
    pub waits_for_trust: bool,
    pub chat_started: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TriggerState {
    CantRun,
    Held,
    Paused,
    Watching,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerRow {
    pub id: String,
    pub state: TriggerState,
    pub event: String,
    pub projects: String,
    pub count: String,
    pub last_wake: String,
    pub short: String,
    pub now: String,
    pub asks: String,
    pub wakes: String,
    pub updates_off: bool,
    pub paused: bool,
}

pub fn load_bots(mux: Arc<dyn Multiplexer>, logs: &Mutex<DecisionLogs>) -> Result<Loaded, String> {
    let mut loaded = bots::load_bots(mux.clone(), logs)?;
    let now = now_unix_secs();
    loaded.facts = loaded
        .bots
        .iter()
        .filter_map(|loaded| match &loaded.bot {
            AnyBot::Chat(chat) => {
                let waits_for_trust = matches!(
                    &chat.chat,
                    ChatStatus::Running { pane_id, .. }
                        if dialog::has_trust_prompt(mux.as_ref(), pane_id)
                );
                let facts = facts(
                    &chat.bot,
                    chat.updates,
                    waits_for_trust,
                    now,
                    &system_offset,
                );
                let chat_started = waits_for_trust
                    .then(|| chat_record_modified(&chat.bot))
                    .flatten();
                Some((
                    chat.bot.id.clone(),
                    ChatFacts {
                        chat_started,
                        ..facts
                    },
                ))
            }
            AnyBot::Foreman(_) => None,
        })
        .collect();
    Ok(loaded)
}

/// The memory of one bot as the screen shows it, read again after a change to it.
pub fn read_memory(bot_id: &str) -> Option<MemoryView> {
    let store = BotStore::new(&crate::xdg::state_dir().ok()?);
    let bot = store
        .load(bot_id)
        .inspect_err(|error| tracing::warn!(bot = bot_id, "{error:#}"))
        .ok()?;
    Some(bot_memory_view::load(&bot, now_unix_secs()))
}

fn chat_record_modified(bot: &Bot) -> Option<u64> {
    let record = bot.dir.join(crate::command::chat::CHAT_STATE_FILE);
    let changed = std::fs::metadata(record).and_then(|meta| meta.modified());
    let since = changed.ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(since.as_secs())
}

pub fn facts(
    bot: &Bot,
    updates: Option<bool>,
    waits_for_trust: bool,
    now: u64,
    offset_of: &dyn Fn(u64) -> i64,
) -> ChatFacts {
    let memory = bot_memory_view::load(bot, now);
    if bot.triggers.is_empty() {
        return ChatFacts {
            memory,
            waits_for_trust,
            ..ChatFacts::default()
        };
    }
    let wake = Wake::load(&bot.dir)
        .inspect_err(|error| tracing::warn!(bot = bot.id, "{error:#}"))
        .ok();
    let views = bot_trigger::views_with_web_panel(bot, wake.as_ref(), updates, now);
    let wakes = views
        .first()
        .and_then(|view| view.wakes_today.map(|used| (used, view.wakes_per_day)));
    ChatFacts {
        memory,
        triggers: rows(bot, &views, waits_for_trust, now, offset_of),
        wakes,
        waits_for_trust,
        chat_started: None,
    }
}

fn rows(
    bot: &Bot,
    views: &[TriggerView],
    waits_for_trust: bool,
    now: u64,
    offset_of: &dyn Fn(u64) -> i64,
) -> Vec<TriggerRow> {
    let clock = Calendar { now, offset_of };
    let mut rows: Vec<TriggerRow> = bot
        .triggers
        .iter()
        .zip(views)
        .map(|(trigger, view)| row(bot, trigger, view, waits_for_trust, &clock))
        .collect();
    rows.sort_by_key(|row| row.state);
    rows
}

fn row(
    bot: &Bot,
    trigger: &Trigger,
    view: &TriggerView,
    waits_for_trust: bool,
    clock: &Calendar,
) -> TriggerRow {
    let (state, short, now) = status(bot, trigger, view, waits_for_trust, clock);
    TriggerRow {
        id: trigger.id.clone(),
        state,
        event: event_words(&trigger.on),
        projects: project_words(trigger),
        count: count_words(trigger, view),
        last_wake: view
            .last_wake
            .map(|at| format!("woke {}", clock.since(at)))
            .unwrap_or_else(|| "never woke".to_string()),
        short,
        now,
        asks: printable(&trigger.instruction),
        wakes: wake_words(trigger, view.address.as_deref()),
        updates_off: view.held == Some(Held::UpdatesOff),
        paused: trigger.paused,
    }
}

fn status(
    bot: &Bot,
    trigger: &Trigger,
    view: &TriggerView,
    waits_for_trust: bool,
    clock: &Calendar,
) -> (TriggerState, String, String) {
    use TriggerState::{CantRun, Held as Waiting, Paused, Watching};

    let cant = |now: String| (CantRun, "can't run".to_string(), now);
    let held = |short: &str, now: &str| (Waiting, short.to_string(), now.to_string());
    let trusted = |status: (TriggerState, String, String)| {
        if !waits_for_trust {
            return status;
        }
        held(
            "held until you answer",
            "the chat asks you to trust a folder. Nothing is lost.",
        )
    };
    match view.held {
        Some(Held::UnknownEvent) => cant(
            "this workmux doesn't know its event. Update workmux, or remove it with D.".to_string(),
        ),
        Some(Held::CountsUnreadable) => cant(format!(
            "its counts can't be read from {}",
            Wake::path(&bot.dir).display()
        )),
        Some(Held::UpdatesOff) => cant("the bot's updates are off. r starts them.".to_string()),
        Some(Held::NotWatched) => cant(format!(
            "not watched yet. Window {} says why.",
            bot_loop::window_name(&bot.id)
        )),
        Some(Held::TriggerPaused) => (
            Paused,
            "paused".to_string(),
            "you paused it. What happens until you resume it doesn't count.".to_string(),
        ),
        Some(Held::BotPaused) => trusted(held(
            "held, bot paused",
            "the bot is paused. Esc, then r resumes it.",
        )),
        Some(Held::Gap) => {
            let until = view
                .held_until
                .map(|at| clock.moment(at))
                .unwrap_or_else(|| "later".to_string());
            trusted((
                Waiting,
                format!("held until {until}"),
                format!(
                    "goes at {until}: it wakes at most {}. Nothing is lost.",
                    once_every(trigger.min_gap_secs)
                ),
            ))
        }
        Some(Held::DailyCap) => trusted(held(
            "held until tomorrow",
            &format!(
                "the bot used its {} for today. Nothing is lost.",
                plural(u64::from(view.wakes_per_day), "wake", "wakes")
            ),
        )),
        Some(Held::ChatBusy) => trusted(held(
            "held, chat is busy",
            "goes when the chat is free. Nothing is lost.",
        )),
        None if view.unreachable.is_some() => cant(
            "the web panel isn't running in the background. Start it with: workmux web --detach"
                .to_string(),
        ),
        None => {
            let (short, told) = watching_words(trigger, view, clock);
            trusted((Watching, short, told))
        }
    }
}

/// The state column of a watching trigger, and what the selected row says about it.
fn watching_words(trigger: &Trigger, view: &TriggerView, clock: &Calendar) -> (String, String) {
    match (trigger.time(), view.next) {
        (Some(_), Some(at)) => {
            let next = format!("next at {}", clock.next(at));
            (next.clone(), next)
        }
        (Some(_), None) => ("waiting".to_string(), "waits for its time".to_string()),
        (None, _) => {
            let count = count_words(trigger, view);
            let told = format!("{count} since its last wake");
            (count, told)
        }
    }
}

fn event_words(event: &SavedEvent) -> String {
    let SavedEvent::Known(on) = event else {
        return printable(event.name());
    };
    let each = |every: u32, one: &str, many: &str| match every {
        1 => format!("Each {one}"),
        _ => format!("Every {every} {many}"),
    };
    match on {
        On::RunEnded { every } => each(every.get(), "ended run", "ended runs"),
        On::AgentStopped { every } => each(every.get(), "stopped agent", "stopped agents"),
        On::PrMerged { every } => each(every.get(), "merged pull request", "merged pull requests"),
        On::CiFailed { every } => each(every.get(), "CI failure", "CI failures"),
        On::PrOpened { every } => each(every.get(), "opened pull request", "opened pull requests"),
        On::PrReviewed { every } => {
            each(every.get(), "pull request review", "pull request reviews")
        }
        On::IssueAssigned { every } => each(every.get(), "assigned issue", "assigned issues"),
        On::Webhook { every, .. } => each(every.get(), "webhook request", "webhook requests"),
        On::Time { at, weekdays, .. } => {
            format!(
                "At {}",
                time_of_week(*at, weekdays.iter().copied().collect())
            )
        }
    }
}

fn time_of_week(at: ClockTime, days: Vec<Weekday>) -> String {
    if days.is_empty() || days.len() == 7 {
        return format!("{at} every day");
    }
    let ranges: Vec<String> = days
        .chunk_by(|day, next| *next as u8 == *day as u8 + 1)
        .map(|run| match run {
            [first, .., last] if run.len() > 2 => format!("{}-{}", first.name(), last.name()),
            _ => run
                .iter()
                .map(|day| day.name())
                .collect::<Vec<_>>()
                .join(", "),
        })
        .collect();
    format!("{at} on {}", ranges.join(", "))
}

fn project_words(trigger: &Trigger) -> String {
    if trigger.is_webhook() {
        return "-".to_string();
    }
    let projects = match &trigger.projects {
        Projects::Bot => "its own projects".to_string(),
        Projects::All => "all projects".to_string(),
        Projects::Named(paths) => paths
            .iter()
            .map(|path| {
                let name = path.file_name().unwrap_or(path.as_os_str());
                printable(&name.to_string_lossy())
            })
            .collect::<Vec<_>>()
            .join(", "),
    };
    if trigger.time().is_none() {
        return projects;
    }
    match trigger.min_runs() {
        Some(runs) => format!(
            "{projects}, if {} ended",
            plural(u64::from(runs.get()), "run", "runs")
        ),
        None => "-".to_string(),
    }
}

fn count_words(trigger: &Trigger, view: &TriggerView) -> String {
    if trigger.paused {
        return "-".to_string();
    }
    let SavedEvent::Known(on) = &trigger.on else {
        return "?".to_string();
    };
    let (wanted, noun) = match on {
        On::RunEnded { every } => (u64::from(every.get()), "ended"),
        On::AgentStopped { every } => (u64::from(every.get()), "stopped"),
        On::PrMerged { every } => (u64::from(every.get()), "merged"),
        On::CiFailed { every } => (u64::from(every.get()), "failed"),
        On::PrOpened { every } => (u64::from(every.get()), "opened"),
        On::PrReviewed { every } => (u64::from(every.get()), "reviewed"),
        On::IssueAssigned { every } => (u64::from(every.get()), "assigned"),
        On::Webhook { every, .. } => (u64::from(every.get()), "received"),
        On::Time {
            min_runs: Some(runs),
            ..
        } => (u64::from(runs.get()), "ended"),
        On::Time { .. } => return "-".to_string(),
    };
    match view.count {
        None => "?".to_string(),
        Some(count) if count >= wanted => format!("{count} {noun}"),
        Some(count) => format!("{count} of {wanted}"),
    }
}

fn wake_words(trigger: &Trigger, address: Option<&str>) -> String {
    let SavedEvent::Known(on) = &trigger.on else {
        return "on an event this workmux doesn't know".to_string();
    };
    let after = |every: u32, one: &str, many: &str| {
        format!("after {}", plural(u64::from(every), one, many))
    };
    let mut words = match on {
        On::RunEnded { every } => after(every.get(), "run", "runs"),
        On::AgentStopped { every } => after(every.get(), "stopped agent", "stopped agents"),
        On::PrMerged { every } => after(every.get(), "merge", "merges"),
        On::CiFailed { every } => after(every.get(), "CI failure", "CI failures"),
        On::PrOpened { every } => after(every.get(), "opened pull request", "opened pull requests"),
        On::PrReviewed { every } => after(every.get(), "review", "reviews"),
        On::IssueAssigned { every } => after(every.get(), "assigned issue", "assigned issues"),
        On::Webhook { every, .. } => after(every.get(), "request", "requests"),
        On::Time {
            at,
            weekdays,
            min_runs,
        } => {
            let mut words = format!(
                "at {}",
                time_of_week(*at, weekdays.iter().copied().collect())
            );
            if let Some(runs) = min_runs {
                let runs = plural(u64::from(runs.get()), "run", "runs");
                words.push_str(&format!(", if {runs} ended"));
            }
            words
        }
    };
    if trigger.min_gap_secs > 0 {
        words.push_str(&format!(", at most {}", once_every(trigger.min_gap_secs)));
    }
    if let Some(address) = address {
        words.push_str(&format!(". Send to {address}"));
    }
    if trigger.notify {
        words.push_str(". Notifies you when it is done.");
    }
    words
}

fn once_every(secs: u64) -> String {
    match secs {
        HOUR => "once an hour".to_string(),
        DAY => "once a day".to_string(),
        secs if secs % HOUR == 0 => format!("once every {} hours", secs / HOUR),
        secs if secs % 60 == 0 => format!("once every {}", plural(secs / 60, "minute", "minutes")),
        secs => format!("once every {}", plural(secs, "second", "seconds")),
    }
}

fn plural(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn printable(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

struct Calendar<'a> {
    now: u64,
    offset_of: &'a dyn Fn(u64) -> i64,
}

impl Calendar<'_> {
    fn local(&self, at: u64) -> u64 {
        at.saturating_add_signed((self.offset_of)(at))
    }

    fn day(&self, at: u64) -> u64 {
        self.local(at) / DAY
    }

    fn time(&self, at: u64) -> String {
        let secs = self.local(at) % DAY;
        format!("{:02}:{:02}", secs / HOUR, secs % HOUR / 60)
    }

    fn weekday(&self, at: u64) -> &'static str {
        // Day 0 of the Unix epoch was a Thursday.
        ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(self.day(at) % 7) as usize]
    }

    fn moment(&self, at: u64) -> String {
        if self.day(at) == self.day(self.now) {
            return self.time(at);
        }
        format!("{} {}", self.weekday(at), self.time(at))
    }

    fn next(&self, at: u64) -> String {
        format!("{} on {}", self.time(at), self.weekday(at))
    }

    fn since(&self, at: u64) -> String {
        let age = self.now.saturating_sub(at);
        let days = self.day(self.now).saturating_sub(self.day(at));
        match (age, days) {
            (0..60, _) => "just now".to_string(),
            (60..HOUR, _) => format!("{}m ago", age / 60),
            (_, 0) => format!("{}h ago", age / HOUR),
            (_, 1) => "yesterday".to_string(),
            (_, 2..7) => format!("{days} days ago"),
            _ => self.date(at),
        }
    }

    fn date(&self, at: u64) -> String {
        i32::try_from(self.day(at) as i64 + UNIX_EPOCH_JULIAN_DAY)
            .ok()
            .and_then(|day| Date::from_julian_day(day).ok())
            .map(|date| {
                let month = date.month().to_string();
                format!("{} {}", date.day(), &month[..3])
            })
            .unwrap_or_else(|| "long ago".to_string())
    }
}

#[cfg(test)]
#[path = "bot_triggers_tests.rs"]
mod tests;
