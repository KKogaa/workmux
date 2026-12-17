use anyhow::Result;

use crate::command::foreman_store::{Action, Record, State, Store, now};
use crate::config::BreakerConfig;

/// GitHub slugs are case-insensitive.
pub fn same_item(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

pub fn is_parked(record: &Record, item: &str) -> bool {
    record.parked.iter().any(|parked| same_item(parked, item))
}

pub fn failed(record: &mut Record, item: &str, reason: &str) {
    *record.attempts.entry(item.to_string()).or_default() += 1;
    let reasons = record.breaker.failures.entry(item.to_string()).or_default();
    reasons.push(reason.to_string());
    record.breaker.failure_streak += 1;
}

pub fn merged(record: &mut Record, item: &str) {
    unpark_and_release(record, item);
    record.breaker.failure_streak = 0;
}

pub fn unpark_and_release(record: &mut Record, item: &str) -> bool {
    let was_parked = is_parked(record, item);
    record.parked.retain(|parked| !same_item(parked, item));
    record.attempts.retain(|tried, _| !same_item(tried, item));
    record
        .breaker
        .failures
        .retain(|tried, _| !same_item(tried, item));
    if was_parked {
        record.in_flight.retain(|f| !same_item(&f.item, item));
    }
    was_parked
}

pub fn park_gated(store: &Store, record: &mut Record, item: &str, detail: &str) -> Result<()> {
    if is_parked(record, item) {
        return Ok(());
    }
    let mut reason = format!("gated: {detail}");
    if let Some(history) = history(record, item) {
        reason = format!("{reason}; {history}");
    }
    park(store, record, item, &reason)
}

pub fn parks_instead_of_dispatch(
    store: &Store,
    record: &mut Record,
    config: &BreakerConfig,
    item: &str,
) -> Result<bool> {
    let attempts: u32 = record
        .attempts
        .iter()
        .filter(|(tried, _)| same_item(tried, item))
        .map(|(_, count)| count)
        .sum();
    if attempts < config.max_attempts() {
        return Ok(false);
    }
    let reason = history(record, item).unwrap_or_else(|| format!("{attempts} failed attempts"));
    park(store, record, item, &reason)?;
    Ok(true)
}

pub fn trip(store: &Store, record: &mut Record, config: &BreakerConfig) -> Result<()> {
    if record.state != State::Running || record.breaker.failure_streak < config.loop_failures() {
        return Ok(());
    }
    record.state = State::Paused;
    record.paused_at = Some(now()?);
    store.record_decision(record, Action::Paused, "breaker")
}

fn park(store: &Store, record: &mut Record, item: &str, reason: &str) -> Result<()> {
    record.parked.push(item.to_string());
    let reason = reason.lines().collect::<Vec<_>>().join(" ");
    store.record_item_decision(record, Action::Parked, Some(item.to_string()), &reason)
}

fn history(record: &Record, item: &str) -> Option<String> {
    let reasons: Vec<String> = record
        .breaker
        .failures
        .iter()
        .filter(|(tried, _)| same_item(tried, item))
        .flat_map(|(_, reasons)| reasons)
        .enumerate()
        .map(|(index, reason)| format!("[{}] {reason}", index + 1))
        .collect();
    (!reasons.is_empty())
        .then(|| format!("{} failed attempts: {}", reasons.len(), reasons.join("; ")))
}
