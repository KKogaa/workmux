//! Quota of a foreman's harnesses for the web panel, read from `policy_state.quota`.
//!
//! The policy stores one object per harness or pool, each holding one object per window
//! (`5h`, `weekly`) with `used_pct`, `resets_at` and, when it reports them, `ceiling_pct`
//! (the foreman's cap) and `fetched_at` (when the quota was read). A harness stored as
//! `null` or without windows has no reading.

use serde::Serialize;
use serde_json::{Map, Value};
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

const STALE_AFTER: Duration = Duration::minutes(15);

#[derive(Serialize, Debug, PartialEq)]
pub struct QuotaView {
    pub harnesses: Vec<HarnessQuota>,
    pub all_over_cap: bool,
    pub all_over_cap_until: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct HarnessQuota {
    pub name: String,
    pub windows: Vec<WindowQuota>,
    pub skipped: bool,
    pub skipped_until: Option<String>,
    pub age_minutes: Option<i64>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct WindowQuota {
    pub name: String,
    pub used_pct: f64,
    pub cap_pct: Option<f64>,
    pub resets_at: Option<String>,
    pub over_cap: bool,
    #[serde(skip)]
    fetched_at: Option<OffsetDateTime>,
}

pub fn view(quota: Option<&Value>, now: OffsetDateTime) -> Option<QuotaView> {
    let harnesses = harnesses(quota?.as_object()?, now);
    if harnesses.is_empty() {
        return None;
    }
    let all_over_cap = harnesses.iter().all(|h| h.skipped);
    let all_over_cap_until = all_over_cap.then(|| earliest_reset(&harnesses)).flatten();
    Some(QuotaView {
        harnesses,
        all_over_cap,
        all_over_cap_until,
    })
}

fn harnesses(quota: &Map<String, Value>, now: OffsetDateTime) -> Vec<HarnessQuota> {
    if quota.values().any(is_window) {
        return vec![harness("quota", Some(quota), now)];
    }
    quota
        .iter()
        .map(|(name, value)| harness(name, value.as_object(), now))
        .collect()
}

fn is_window(value: &Value) -> bool {
    value.as_object().is_some_and(|window| {
        window.contains_key("used_pct") || window.contains_key("baseline_pct")
    })
}

fn harness(name: &str, windows: Option<&Map<String, Value>>, now: OffsetDateTime) -> HarnessQuota {
    let windows: Vec<WindowQuota> = windows
        .into_iter()
        .flatten()
        .filter_map(|(window, value)| window_quota(window, value.as_object()?))
        .collect();
    HarnessQuota {
        name: name.to_string(),
        skipped: windows.iter().any(|w| w.over_cap),
        skipped_until: skipped_until(&windows),
        age_minutes: stale_minutes(&windows, now),
        windows,
    }
}

fn stale_minutes(windows: &[WindowQuota], now: OffsetDateTime) -> Option<i64> {
    let oldest = windows.iter().filter_map(|w| w.fetched_at).min()?;
    let age = now - oldest;
    (age > STALE_AFTER).then(|| age.whole_minutes())
}

fn window_quota(name: &str, window: &Map<String, Value>) -> Option<WindowQuota> {
    let used_pct = window
        .get("used_pct")
        .or_else(|| window.get("baseline_pct"))?
        .as_f64()?;
    let cap_pct = window.get("ceiling_pct").and_then(Value::as_f64);
    Some(WindowQuota {
        name: name.to_string(),
        used_pct,
        cap_pct,
        resets_at: window
            .get("resets_at")
            .and_then(Value::as_str)
            .map(str::to_string),
        over_cap: cap_pct.is_some_and(|cap| used_pct >= cap),
        fetched_at: window
            .get("fetched_at")
            .and_then(Value::as_str)
            .and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok()),
    })
}

fn skipped_until(windows: &[WindowQuota]) -> Option<String> {
    windows
        .iter()
        .filter(|w| w.over_cap)
        .filter_map(|w| w.resets_at.as_deref())
        .filter_map(|at| Some((OffsetDateTime::parse(at, &Rfc3339).ok()?, at)))
        .max_by_key(|(parsed, _)| *parsed)
        .map(|(_, at)| at.to_string())
}

fn earliest_reset(harnesses: &[HarnessQuota]) -> Option<String> {
    harnesses
        .iter()
        .filter_map(|h| h.skipped_until.as_deref())
        .filter_map(|at| Some((OffsetDateTime::parse(at, &Rfc3339).ok()?, at)))
        .min_by_key(|(parsed, _)| *parsed)
        .map(|(_, at)| at.to_string())
}

#[cfg(test)]
#[path = "foreman_quota_tests.rs"]
mod tests;
