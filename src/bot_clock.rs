//! The clock behind time triggers: local times, and the one publisher that sleeps until the next.

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use clap::ValueEnum;
use notify::{EventKindMask, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use time::{Date, OffsetDateTime};

use crate::bot_store::{BotStore, RECORD_FILE};
use crate::events::{ClockPayload, EventBroker, EventEnvelope, Topic};
use crate::notifications::foreman::local_offset;

// lint-allow(hardcoded-limit): the length of a day
const DAY_SECS: i64 = 24 * 60 * 60;
// lint-allow(hardcoded-limit): a calendar fact
const UNIX_EPOCH_JULIAN_DAY: i64 = 2_440_588;
// lint-allow(hardcoded-limit): a week plus a day, so a weekly time is always inside the look
const LOOK_DAYS: i64 = 8;
// lint-allow(hardcoded-limit): a sleep doesn't count suspend or a clock change, so the clock is read again this often
const MAX_SLEEP: Duration = Duration::from_secs(5 * 60);

/// A wall-clock time of day, written `HH:MM`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ClockTime {
    hour: u8,
    minute: u8,
}

impl FromStr for ClockTime {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let number = |part: &str, below: u8| {
            let digits = (1..=2).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
            part.parse::<u8>().ok().filter(|n| digits && *n < below)
        };
        text.split_once(':')
            .filter(|(_, minute)| minute.len() == 2)
            .and_then(|(hour, minute)| {
                Some(Self {
                    hour: number(hour, 24)?,
                    minute: number(minute, 60)?,
                })
            })
            .ok_or_else(|| format!("'{text}' is not a time of day from 00:00 to 23:59"))
    }
}

impl TryFrom<String> for ClockTime {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<ClockTime> for String {
    fn from(time: ClockTime) -> Self {
        time.to_string()
    }
}

impl fmt::Display for ClockTime {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    const ALL: [Self; 7] = [
        Self::Mon,
        Self::Tue,
        Self::Wed,
        Self::Thu,
        Self::Fri,
        Self::Sat,
        Self::Sun,
    ];

    fn of(day: i64) -> Self {
        // Day 0 of the Unix epoch was a Thursday.
        Self::ALL[(day + 3).rem_euclid(7) as usize]
    }

    pub fn name(self) -> &'static str {
        ["mon", "tue", "wed", "thu", "fri", "sat", "sun"][self as usize]
    }
}

/// One occurrence of a time: the local date it belongs to and the moment it comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Occurrence {
    pub day: i64,
    pub at: u64,
}

/// When a time trigger comes. `offset_of` is the local offset from UTC, in seconds, at a moment.
pub struct Schedule<'a> {
    pub at: ClockTime,
    pub weekdays: &'a BTreeSet<Weekday>,
    pub offset_of: &'a dyn Fn(u64) -> i64,
}

impl Schedule<'_> {
    fn day_of(&self, now: u64) -> i64 {
        (now as i64 + (self.offset_of)(now)).div_euclid(DAY_SECS)
    }

    /// The one moment of a local date. A time the clock skips comes that much later; a time it
    /// repeats comes the first time.
    fn on(&self, day: i64) -> Option<Occurrence> {
        if !self.weekdays.is_empty() && !self.weekdays.contains(&Weekday::of(day)) {
            return None;
        }
        let wall = day * DAY_SECS + i64::from(self.at.hour) * 3600 + i64::from(self.at.minute) * 60;
        let offset = |at: i64| (self.offset_of)(at.max(0) as u64);
        let before = offset(wall - DAY_SECS);
        let exists = [before, offset(wall + DAY_SECS)]
            .into_iter()
            .map(|offset| wall - offset)
            .filter(|at| offset(*at) == wall - at)
            .min();
        Some(Occurrence {
            day,
            at: exists.unwrap_or(wall - before).max(0) as u64,
        })
    }

    /// The latest occurrence from `after` up to `now`: however many were missed, there is one.
    pub fn latest(&self, after: u64, now: u64) -> Option<Occurrence> {
        let today = self.day_of(now);
        (today - LOOK_DAYS..=today + 1)
            .rev()
            .filter_map(|day| self.on(day))
            .find(|found| found.at >= after && found.at <= now)
    }

    /// The next occurrence after `now` on a date after `served`. A served date later than
    /// tomorrow comes from a clock that was wrong, and doesn't hold anything back.
    pub fn next(&self, served: Option<i64>, now: u64) -> Option<Occurrence> {
        let today = self.day_of(now);
        let served = served.filter(|day| *day <= today + 1);
        (today - 1..=today + LOOK_DAYS)
            .filter(|day| served.is_none_or(|served| *day > served))
            .filter_map(|day| self.on(day))
            .find(|found| found.at > now)
    }

    /// The local date and time of an occurrence, for a person to read.
    pub fn words(&self, found: Occurrence) -> String {
        let date = i32::try_from(found.day + UNIX_EPOCH_JULIAN_DAY)
            .ok()
            .and_then(|day| Date::from_julian_day(day).ok());
        match date {
            Some(date) => format!("{date} {}", self.at),
            None => self.at.to_string(),
        }
    }
}

pub fn system_offset(at: u64) -> i64 {
    let utc = OffsetDateTime::from_unix_timestamp(at as i64).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    i64::from(local_offset(utc).whole_seconds())
}

struct Tick {
    due: Vec<ClockPayload>,
    wait: Option<Duration>,
}

/// Looks at every time trigger: which came after `seen`, and how long until the next one does.
fn tick(bots: &BotStore, seen: u64, now: u64, offset_of: &dyn Fn(u64) -> i64) -> Tick {
    let listing = match bots.list() {
        Ok(listing) => listing,
        Err(error) => {
            tracing::warn!("the clock can't read the bots: {error:#}");
            // Without this it would wait for a record to change, with triggers still set.
            return Tick {
                due: Vec::new(),
                wait: Some(MAX_SLEEP),
            };
        }
    };
    let schedules = listing.bots.iter().flat_map(|bot| {
        bot.triggers.iter().filter_map(move |trigger| {
            let (at, weekdays) = trigger.time().filter(|_| !trigger.paused)?;
            let schedule = Schedule {
                at,
                weekdays,
                offset_of,
            };
            Some((bot, trigger, schedule))
        })
    });
    let mut due = Vec::new();
    let mut next: Option<u64> = None;
    schedules.for_each(|(bot, trigger, schedule)| {
        let after = trigger.since.max(seen.saturating_add(1));
        if let Some(found) = schedule.latest(after, now) {
            due.push(ClockPayload {
                bot_id: bot.id.clone(),
                trigger_id: trigger.id.clone(),
                due: found.at,
            });
        }
        let coming = schedule.next(None, now).map(|found| found.at);
        next = next.into_iter().chain(coming).min();
    });
    let wait = next.map(|at| Duration::from_secs(at.saturating_sub(now)).min(MAX_SLEEP));
    Tick { due, wait }
}

fn changes_triggers(root: &Path, event: &notify::Event) -> bool {
    !matches!(event.kind, notify::EventKind::Access(_))
        && event.paths.iter().any(|path| {
            path.parent() == Some(root) || path.file_name().is_some_and(|name| name == RECORD_FILE)
        })
}

/// Publishes a `clock` event when a time trigger's time comes. It sleeps until the next one, and
/// wakes early when a bot's record changes.
pub fn spawn(broker: Arc<EventBroker>, state_dir: &Path) -> anyhow::Result<()> {
    let bots = BotStore::new(state_dir);
    let root = bots.root().to_path_buf();
    std::fs::create_dir_all(&root)?;
    let (changed_tx, changed_rx) = mpsc::sync_channel::<()>(1);
    let watched = root.canonicalize()?;
    let mut watcher = notify::RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            if event.map_or(true, |event| changes_triggers(&watched, &event)) {
                let _ = changed_tx.try_send(());
            }
        },
        notify::Config::default().with_event_kinds(EventKindMask::CORE),
    )?;
    watcher.watch(&root.canonicalize()?, RecursiveMode::Recursive)?;
    std::thread::spawn(move || {
        let _watcher = watcher;
        let mut seen = 0;
        // lint-allow(unbounded-loop): the clock runs as long as its daemon
        loop {
            let now = crate::costs::ledger::now_unix_secs();
            let tick = tick(&bots, seen, now, &system_offset);
            seen = now;
            tick.due.into_iter().for_each(|due| publish(&broker, due));
            let changed = match tick.wait {
                Some(wait) => changed_rx.recv_timeout(wait),
                None => changed_rx
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            if changed == Err(mpsc::RecvTimeoutError::Disconnected) {
                return;
            }
        }
    });
    Ok(())
}

fn publish(broker: &EventBroker, due: ClockPayload) {
    let payload = serde_json::to_value(due).unwrap_or_default();
    broker.publish(EventEnvelope::new(Topic::CostsRuns, "clock", None, payload));
}

#[cfg(test)]
#[path = "bot_clock_tests.rs"]
pub(crate) mod tests;
