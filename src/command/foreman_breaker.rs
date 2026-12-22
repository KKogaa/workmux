use std::collections::BTreeMap;

use anyhow::Result;

use crate::command::foreman_store::{Action, Record, State, Store, now};
use crate::config::{BreakerConfig, ThrashConfig};

const SAME_OUTPUT_MAX_LINES: usize = 40;
const SAME_OUTPUT_MAX_CHARS: usize = 4000;
const SAME_OUTPUT_SIMILARITY: f64 = 0.9;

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
    record.breaker.cycles_without_merge = 0;
    record.breaker.dispatched_since_merge = !record.in_flight.is_empty();
}

pub fn record_dispatch(record: &mut Record) {
    record.breaker.dispatched_since_merge = true;
}

pub fn observe_output(record: &mut Record, item: &str, output: &str, threshold: u32) -> bool {
    if is_parked(record, item) {
        return false;
    }
    let normalized = normalize_output(output);
    if normalized.is_empty() {
        return false;
    }
    let snapshot = normalized.join("\n");
    let Some(flight) = record
        .in_flight
        .iter_mut()
        .find(|f| same_item(&f.item, item))
    else {
        return false;
    };
    let similar = flight
        .last_output
        .as_deref()
        .is_some_and(|prev| nearly_identical(prev, &normalized));
    flight.last_output = Some(snapshot);
    flight.same_output_count = if similar {
        flight.same_output_count + 1
    } else {
        1
    };
    if flight.same_output_count < threshold {
        return false;
    }
    flight.same_output_count = 0;
    flight.last_output = None;
    failed(record, item, "same-output");
    true
}

pub fn check_stalled(
    store: &Store,
    record: &mut Record,
    config: &ThrashConfig,
    merged_this_cycle: bool,
    codemaxxing_on: bool,
) -> Result<()> {
    if record.state != State::Running || merged_this_cycle {
        return Ok(());
    }
    if !record.breaker.dispatched_since_merge && record.in_flight.is_empty() {
        return Ok(());
    }
    record.breaker.cycles_without_merge += 1;
    let cycles = record.breaker.cycles_without_merge;
    if cycles < config.cycles_without_merge() {
        return Ok(());
    }
    if codemaxxing_on {
        record.breaker.cycles_without_merge = 0;
        return store.record_decision(
            record,
            Action::Idle,
            &format!(
                "codemaxxing auto-decision: continue past stall ({cycles} cycles without merge)"
            ),
        );
    }
    pause(
        store,
        record,
        &format!("thrash: no merge in {cycles} cycles"),
    )
}

pub fn check_quota_per_merge(
    store: &Store,
    record: &mut Record,
    config: &ThrashConfig,
    codemaxxing_on: bool,
) -> Result<()> {
    if record.state != State::Running {
        return Ok(());
    }
    let Some(max) = config.max_quota_per_merge else {
        return Ok(());
    };
    let Some(used) = record
        .policy_state
        .get("quota_per_merge")
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite())
    else {
        return Ok(());
    };
    if used <= max {
        return Ok(());
    }
    if codemaxxing_on {
        return store.record_decision(
            record,
            Action::Idle,
            &format!("codemaxxing auto-decision: continue past quota_per_merge ({used} > {max})"),
        );
    }
    pause(
        store,
        record,
        &format!("thrash: quota per merge {used} exceeds max {max}"),
    )
}

fn pause(store: &Store, record: &mut Record, reason: &str) -> Result<()> {
    record.state = State::Paused;
    record.paused_at = Some(now()?);
    store.record_decision(record, Action::Paused, reason)
}

fn normalize_output(output: &str) -> Vec<String> {
    let lines: Vec<String> = output
        .lines()
        .map(normalize_line)
        .filter(|line| !line.is_empty())
        .collect();
    let start = lines.len().saturating_sub(SAME_OUTPUT_MAX_LINES);
    let mut kept = Vec::new();
    let mut chars = 0;
    for line in &lines[start..] {
        if chars + line.len() > SAME_OUTPUT_MAX_CHARS && !kept.is_empty() {
            break;
        }
        chars += line.len();
        kept.push(line.clone());
    }
    kept
}

fn normalize_line(line: &str) -> String {
    line.split_whitespace()
        .map(|token| {
            token
                .chars()
                .filter(|c| !('\u{2800}'..='\u{28FF}').contains(c))
                .collect::<String>()
        })
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn nearly_identical(previous: &str, current: &[String]) -> bool {
    let prev: Vec<&str> = previous.lines().collect();
    if prev.is_empty() || current.is_empty() {
        return false;
    }
    if prev.len() == current.len() && prev.iter().zip(current).all(|(a, b)| *a == b.as_str()) {
        return true;
    }
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for line in &prev {
        *counts.entry(*line).or_default() += 1;
    }
    let overlap = current
        .iter()
        .filter(|line| {
            let Some(count) = counts.get_mut(line.as_str()) else {
                return false;
            };
            if *count == 0 {
                return false;
            }
            *count -= 1;
            true
        })
        .count();
    let total = prev.len().max(current.len());
    (overlap as f64) / (total as f64) >= SAME_OUTPUT_SIMILARITY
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

pub fn trip(
    store: &Store,
    record: &mut Record,
    config: &BreakerConfig,
    codemaxxing_on: bool,
) -> Result<()> {
    if record.state != State::Running || record.breaker.failure_streak < config.loop_failures() {
        return Ok(());
    }
    if codemaxxing_on {
        let failures = record.breaker.failure_streak;
        record.breaker.failure_streak = 0;
        return store.record_decision(
            record,
            Action::Idle,
            &format!(
                "codemaxxing auto-decision: reset breaker after {failures} failures and continue"
            ),
        );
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
