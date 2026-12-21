use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};
use tracing::warn;

use super::ntfy::{self, NtfyConfig, NtfyEvent};
use crate::command::foreman_store::{Action, Decision, Record, State, Store};
use crate::command::foreman_window::RunWindow;
use crate::util::write_atomic_durable;

/// ntfy turns longer messages into attachments.
const MAX_MESSAGE_BYTES: usize = 3500;

#[derive(Default, Serialize, Deserialize)]
struct Sent {
    handled_decisions: usize,
    digested_until_unix: i64,
    pushed: BTreeSet<PushKey>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct PushKey {
    window_start_unix: i64,
    event: NtfyEvent,
    item: String,
}

struct Push {
    title: String,
    message: String,
}

pub fn notify_watchdog(ntfy: Option<&NtfyConfig>, title: &str, message: &str) {
    let Some(config) = ntfy else {
        return;
    };
    ntfy::notify(config, title, &bounded(message.to_string()));
}

pub struct ForemanNotifier {
    ntfy: NtfyConfig,
    digest_at: Time,
    run_window: RunWindow,
    offset: fn(OffsetDateTime) -> UtcOffset,
    handled: Option<Decision>,
}

impl ForemanNotifier {
    pub fn new(ntfy: Option<NtfyConfig>, digest_at: Time, run_window: RunWindow) -> Option<Self> {
        let ntfy = ntfy.filter(|ntfy| ntfy.events.iter().any(|event| event.is_foreman()))?;
        Some(Self {
            ntfy,
            digest_at,
            run_window,
            offset: local_offset,
            handled: None,
        })
    }

    pub fn skip_history_on_first_use(&self, store: &Store) {
        if sent_path(store).exists() && load(store).is_ok() {
            return;
        }
        let fresh = store.decisions().and_then(|decisions| {
            save(
                store,
                &Sent {
                    handled_decisions: decisions.len(),
                    ..Sent::default()
                },
            )
        });
        if let Err(error) = fresh {
            warn!(error = %format!("{error:#}"), "failed to start foreman notifications");
        }
    }

    pub fn after_boundary(&mut self, store: &Store) {
        let config = self.ntfy.clone();
        self.flush(store, OffsetDateTime::now_utc(), |push| {
            ntfy::notify(&config, &push.title, &push.message);
        });
    }

    fn flush(&mut self, store: &Store, now: OffsetDateTime, send: impl FnMut(&Push)) {
        match self.take_due(store, now) {
            Ok(pushes) => pushes.iter().for_each(send),
            Err(error) => {
                warn!(error = %format!("{error:#}"), "failed to prepare foreman notifications");
            }
        }
    }

    fn take_due(&mut self, store: &Store, now: OffsetDateTime) -> Result<Vec<Push>> {
        let record = store.load()?.context("the foreman record is gone")?;
        let mut sent = load(store)?;
        let end = self.window_start(now)?;
        let digest_due = sent.digested_until_unix < end.unix_timestamp();
        if !digest_due && record.last_decision == self.handled {
            return Ok(Vec::new());
        }
        let decisions = store.decisions()?;
        let repo = repo_name(&record);
        let mut pushes: Vec<Push> = decisions
            .iter()
            .skip(sent.handled_decisions)
            .filter_map(|decision| self.event_push(&repo, decision, &mut sent))
            .collect();
        if digest_due {
            pushes.extend(self.digest(&record, &decisions, end)?);
            sent.digested_until_unix = end.unix_timestamp();
        }
        sent.handled_decisions = decisions.len();
        let oldest = (end - Duration::days(2)).unix_timestamp();
        sent.pushed.retain(|key| key.window_start_unix >= oldest);
        save(store, &sent)?;
        self.handled = record.last_decision;
        Ok(pushes)
    }

    fn event_push(&self, repo: &str, decision: &Decision, sent: &mut Sent) -> Option<Push> {
        let (event, verb) = match decision.action {
            Action::Parked => (NtfyEvent::ForemanParked, "parked"),
            Action::Paused | Action::PauseUntil => (NtfyEvent::ForemanPaused, "paused"),
            Action::Idle => (NtfyEvent::ForemanIdle, "idle"),
            Action::Stopped => (NtfyEvent::ForemanStopped, "stopped"),
            _ => return None,
        };
        if !self.ntfy.events.contains(&event) {
            return None;
        }
        let window = self.window_start(parse_time(&decision.time)?).ok()?;
        let item = match &decision.item {
            Some(item) => item.clone(),
            None if decision.reason == "breaker" || decision.reason.starts_with("thrash:") => {
                decision.reason.clone()
            }
            None => String::new(),
        };
        let message = match &decision.item {
            Some(item) => format!("{item}: {}", decision.reason),
            None => decision.reason.clone(),
        };
        sent.pushed
            .insert(PushKey {
                window_start_unix: window.unix_timestamp(),
                event,
                item,
            })
            .then(|| Push {
                title: format!("{repo}: foreman {verb}"),
                message: bounded(message),
            })
    }

    fn digest(
        &self,
        record: &Record,
        decisions: &[Decision],
        end: OffsetDateTime,
    ) -> Result<Option<Push>> {
        let started_before = parse_time(&record.started_at).is_some_and(|at| at < end);
        if !self.ntfy.events.contains(&NtfyEvent::ForemanDigest) || !started_before {
            return Ok(None);
        }
        let (start, until) = self.digest_period(end)?;
        let window: Vec<&Decision> = decisions
            .iter()
            .filter(|d| parse_time(&d.time).is_some_and(|at| at >= start && at < until))
            .collect();
        Ok(Some(Push {
            title: format!("{}: foreman digest", repo_name(record)),
            message: bounded(digest_message(record, &window)),
        }))
    }

    fn window_start(&self, at: OffsetDateTime) -> Result<OffsetDateTime> {
        let local = at.to_offset((self.offset)(at));
        let today = local.date();
        let date = if local.time() < self.digest_at {
            previous_day(today)?
        } else {
            today
        };
        Ok(self.instant(date.with_time(self.digest_at), local.offset()))
    }

    fn digest_period(&self, end: OffsetDateTime) -> Result<(OffsetDateTime, OffsetDateTime)> {
        let RunWindow::Daily {
            start: opens,
            end: closes,
        } = self.run_window
        else {
            return Ok((self.window_start(end - Duration::seconds(1))?, end));
        };
        let local = end.to_offset((self.offset)(end));
        let closed_on = if local.time() < closes {
            previous_day(local.date())?
        } else {
            local.date()
        };
        let opened_on = if opens < closes {
            closed_on
        } else {
            previous_day(closed_on)?
        };
        let opening = opened_on.with_time(opens);
        let start = self.instant(opening, local.offset());
        let next_opening = self.instant(opening + Duration::DAY, local.offset());
        Ok((start, next_opening))
    }

    fn instant(&self, local: PrimitiveDateTime, near: UtcOffset) -> OffsetDateTime {
        let guess = local.assume_offset(near);
        guess.replace_offset((self.offset)(guess))
    }
}

fn previous_day(date: Date) -> Result<Date> {
    date.previous_day().context("no previous day")
}

fn digest_message(record: &Record, window: &[&Decision]) -> String {
    let cycles: BTreeSet<u64> = window
        .iter()
        .filter(|d| !ran_no_cycle(d.action))
        .map(|d| d.cycle)
        .collect();
    let errors: Vec<&&Decision> = window
        .iter()
        .filter(|d| d.action == Action::PolicyError)
        .collect();
    let errors = errors.last().map_or_else(
        || "none".to_string(),
        |last| format!("{}, last: {}", errors.len(), last.reason),
    );
    let quota = record
        .policy_state
        .get("quota")
        .map_or_else(|| "not reported".to_string(), format_quota);
    let ran = window.iter().any(|d| d.action == Action::Dispatch);
    let would_dispatch = window
        .iter()
        .filter(|d| d.action == Action::WouldDispatch)
        .count();
    let would_dispatch = (would_dispatch > 0).then(|| format!("would dispatch: {would_dispatch}"));
    let idle_reason = (!ran).then(|| format!("nothing ran: {}", why_nothing_ran(record, window)));
    idle_reason
        .into_iter()
        .chain([format!("cycles: {}", cycles.len())])
        .chain(would_dispatch)
        .chain([
            format!("merged PRs: {}", ended_as(window, Action::Merged)),
            format!("needs a yes: {}", ended_as(window, Action::Gated)),
            format!("quota used: {quota}"),
            format!("errors: {errors}"),
            format!("parked: {}", parked(record, window)),
        ])
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_quota(quota: &serde_json::Value) -> String {
    if let Some(text) = quota.as_str() {
        return text.to_string();
    }
    let Some(map) = quota.as_object() else {
        return quota.to_string();
    };
    if let Some(flat) = format_window_map(map) {
        return flat;
    }
    let mut keys = Vec::with_capacity(map.len());
    for (key, value) in map {
        let Some(windows) = value.as_object().and_then(format_window_map) else {
            return quota.to_string();
        };
        keys.push(format!("{key} ({windows})"));
    }
    if keys.is_empty() {
        quota.to_string()
    } else {
        keys.join("; ")
    }
}

fn format_window_map(map: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    let mut parts = Vec::with_capacity(map.len());
    for (window, value) in map {
        let pct = window_pct(value)?;
        parts.push(format!("{window}: {pct}%"));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn window_pct(value: &serde_json::Value) -> Option<String> {
    if let Some(n) = value.as_f64() {
        return Some(format_pct(n));
    }
    let obj = value.as_object()?;
    let n = obj
        .get("used_pct")
        .or_else(|| obj.get("baseline_pct"))
        .and_then(serde_json::Value::as_f64)?;
    Some(format_pct(n))
}

fn format_pct(n: f64) -> String {
    if n.fract() == 0.0 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn ended_as(window: &[&Decision], result: Action) -> String {
    let latest: BTreeMap<&str, &Decision> = window
        .iter()
        .filter(|d| matches!(d.action, Action::Merged | Action::Failed | Action::Gated))
        .filter_map(|d| Some((d.item.as_deref()?, *d)))
        .collect();
    let items = latest
        .into_iter()
        .filter(|(_, d)| d.action == result)
        .map(|(item, d)| match d.reason.as_str() {
            "" => item.to_string(),
            detail => format!("{item} ({detail})"),
        });
    listed(items.collect())
}

fn listed(items: Vec<String>) -> String {
    if items.is_empty() {
        "none".to_string()
    } else {
        items.join(", ")
    }
}

fn ran_no_cycle(action: Action) -> bool {
    matches!(
        action,
        Action::Start
            | Action::Paused
            | Action::Stopped
            | Action::OutsideWindow
            | Action::Watchdog
            | Action::Failover
    )
}

fn why_nothing_ran(record: &Record, window: &[&Decision]) -> String {
    if record.state == State::Paused {
        return "paused".to_string();
    }
    let explains = |d: &&&Decision| !matches!(d.action, Action::Start | Action::OutsideWindow);
    let last = window.iter().rev().find(explains).or(window.last());
    last.map_or_else(
        || "no cycle ran".to_string(),
        |d| format!("{} ({})", d.action, d.reason),
    )
}

fn parked(record: &Record, window: &[&Decision]) -> String {
    let logged: Vec<(&str, &str)> = window
        .iter()
        .filter(|d| d.action == Action::Parked)
        .filter_map(|d| Some((d.item.as_deref()?, d.reason.as_str())))
        .collect();
    let earlier = record
        .parked
        .iter()
        .filter(|item| logged.iter().all(|(seen, _)| seen != item))
        .cloned();
    let items: Vec<String> = logged
        .iter()
        .map(|(item, reason)| format!("{item} ({reason})"))
        .chain(earlier)
        .collect();
    listed(items)
}

fn bounded(mut message: String) -> String {
    let end = message
        .char_indices()
        .map(|(start, c)| start + c.len_utf8())
        .take_while(|end| *end <= MAX_MESSAGE_BYTES)
        .last()
        .unwrap_or_default();
    message.truncate(end);
    message
}

fn repo_name(record: &Record) -> String {
    let name = record.repo.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn parse_time(time: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(time, &Rfc3339).ok()
}

pub(crate) fn local_offset(at: OffsetDateTime) -> UtcOffset {
    let seconds = at.unix_timestamp() as libc::time_t;
    let mut parts = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid for the call, and a zeroed `tm` is a
    // valid value if it fails.
    let parts = unsafe {
        libc::localtime_r(&seconds, parts.as_mut_ptr());
        parts.assume_init()
    };
    UtcOffset::from_whole_seconds(parts.tm_gmtoff as i32).unwrap_or(UtcOffset::UTC)
}

fn sent_path(store: &Store) -> PathBuf {
    store.dir().join("notify.json")
}

fn load(store: &Store) -> Result<Sent> {
    let path = sent_path(store);
    if !path.exists() {
        return Ok(Sent::default());
    }
    let content = fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
    serde_json::from_slice(&content).with_context(|| format!("Invalid {}", path.display()))
}

fn save(store: &Store, sent: &Sent) -> Result<()> {
    write_atomic_durable(&sent_path(store), &serde_json::to_vec(sent)?)
}

#[cfg(test)]
#[path = "foreman_tests.rs"]
mod tests;
