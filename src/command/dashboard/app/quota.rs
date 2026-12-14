//! View model for `toktop quota --json`.

use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const SUPPORTED_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Deserialize)]
struct Report {
    schema_version: u32,
    #[serde(default)]
    quotas: Vec<Row>,
}

#[derive(Debug, Deserialize)]
struct Row {
    harness: String,
    group: String,
    window: String,
    used_pct: Option<f64>,
    resets_at: Option<String>,
    fetched_at: Option<String>,
    window_seconds: Option<i64>,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    stale: bool,
    error: Option<String>,
    plan: Option<String>,
}

/// One quota pool of a harness, with its windows.
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaPool {
    pub harness: String,
    pub group: String,
    pub plan: Option<String>,
    pub stale: bool,
    pub error: Option<String>,
    /// Unix epoch seconds.
    pub fetched_at: Option<i64>,
    pub windows: Vec<QuotaGauge>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaGauge {
    pub label: String,
    pub used_pct: Option<f64>,
    /// Unix epoch seconds.
    pub resets_at: Option<i64>,
    /// Length of the whole window.
    pub window_seconds: Option<i64>,
    pub disabled: bool,
}

/// Points below the block threshold at which a pool is flagged as tight.
const TIGHT_MARGIN_PCT: f64 = 10.0;
/// Share of a window that must pass before its usage rate is projected.
const PROJECTION_MIN_ELAPSED_PCT: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolStatus {
    Free,
    Tight,
    Blocked,
    Stale,
    Unknown,
}

/// Which pools can take work, and when that changes. Times are Unix epoch seconds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QuotaSummary {
    pub total: usize,
    /// Pools under the block threshold, tight ones included.
    pub free: Vec<String>,
    pub blocked: Vec<String>,
    /// Stale or unknown pools.
    pub unreadable: usize,
    pub next_unblock: Option<(i64, String)>,
    pub next_reset: Option<i64>,
}

impl QuotaGauge {
    /// Used percentage of an enabled window with a reading.
    pub fn known_used(&self) -> Option<f64> {
        self.used_pct.filter(|_| !self.disabled)
    }

    /// Free, tight or blocked for this window alone; unknown without a reading.
    pub fn status(&self, fetched_at: Option<i64>, block_at: f64) -> PoolStatus {
        if self.known_used().is_none() {
            PoolStatus::Unknown
        } else if self.reached(block_at) {
            PoolStatus::Blocked
        } else if self.reached(block_at - TIGHT_MARGIN_PCT)
            || self.runs_out_at(fetched_at).is_some()
        {
            PoolStatus::Tight
        } else {
            PoolStatus::Free
        }
    }

    /// Whether the usage, rounded as it is displayed, has reached `pct`.
    pub fn reached(&self, pct: f64) -> bool {
        self.known_used().is_some_and(|used| used.round() >= pct)
    }

    /// Seconds of the window gone by, once that is enough to project from.
    pub fn projectable_elapsed(&self, fetched_at: Option<i64>) -> Option<f64> {
        let (window, resets_at, fetched_at) = (self.window_seconds?, self.resets_at?, fetched_at?);
        let elapsed = (window - (resets_at - fetched_at)) as f64;
        let enough = window as f64 * PROJECTION_MIN_ELAPSED_PCT / 100.0;
        Some(elapsed).filter(|elapsed| *elapsed > 0.0 && *elapsed >= enough)
    }

    /// When the window fills up at its average rate so far, if that is before the reset.
    pub fn runs_out_at(&self, fetched_at: Option<i64>) -> Option<i64> {
        let used = self
            .known_used()
            .filter(|used| *used > 0.0 && *used < 100.0)?;
        let elapsed = self.projectable_elapsed(fetched_at)?;
        let (resets_at, fetched_at) = (self.resets_at?, fetched_at?);
        let runs_out = fetched_at + ((100.0 - used) * elapsed / used).round() as i64;
        (runs_out < resets_at).then_some(runs_out)
    }
}

impl QuotaPool {
    /// Harness and pool, e.g. "agy Gemini Models".
    pub fn name(&self) -> String {
        match self.group_label() {
            Some(group) => format!("{} {group}", self.harness),
            None => self.harness.clone(),
        }
    }

    /// The pool name, unless the harness has a single catch-all pool.
    pub fn group_label(&self) -> Option<&str> {
        Some(self.group.as_str()).filter(|group| *group != "all")
    }

    pub fn status(&self, block_at: f64) -> PoolStatus {
        if self.stale {
            return PoolStatus::Stale;
        }
        let windows: Vec<PoolStatus> = self
            .windows
            .iter()
            .map(|w| w.status(self.fetched_at, block_at))
            .collect();
        [PoolStatus::Blocked, PoolStatus::Tight, PoolStatus::Free]
            .into_iter()
            .find(|status| windows.contains(status))
            .unwrap_or(PoolStatus::Unknown)
    }

    /// When the last blocking window resets; unknown if any of them has no future reset.
    fn unblocks_at(&self, now: i64, block_at: f64) -> Option<i64> {
        self.windows
            .iter()
            .filter(|w| w.reached(block_at))
            .map(|w| w.resets_at.filter(|at| *at > now))
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .max()
    }
}

pub fn summarize(pools: &[QuotaPool], now: i64, block_at: f64) -> QuotaSummary {
    let mut summary = QuotaSummary {
        total: pools.len(),
        ..QuotaSummary::default()
    };
    for pool in pools {
        match pool.status(block_at) {
            PoolStatus::Free | PoolStatus::Tight => summary.free.push(pool.name()),
            PoolStatus::Blocked => summary.blocked.push(pool.name()),
            PoolStatus::Stale | PoolStatus::Unknown => summary.unreadable += 1,
        }
    }
    summary.next_unblock = pools
        .iter()
        .filter(|pool| pool.status(block_at) == PoolStatus::Blocked)
        .filter_map(|pool| Some((pool.unblocks_at(now, block_at)?, pool.name())))
        .min_by_key(|(at, _)| *at);
    summary.next_reset = pools
        .iter()
        .filter(|pool| !pool.stale)
        .flat_map(|pool| &pool.windows)
        .filter(|w| w.known_used().is_some())
        .filter_map(|w| w.resets_at.filter(|at| *at > now))
        .min();
    summary
}

fn harness_label(name: &str) -> &str {
    match name {
        "claude-code" => "Claude Code",
        "opencode" => "OpenCode",
        "copilot" => "GitHub Copilot",
        other => other,
    }
}

fn window_label(name: &str) -> &str {
    match name {
        "five_hour" => "5h",
        other => other,
    }
}

fn epoch_secs(timestamp: Option<&str>) -> Option<i64> {
    OffsetDateTime::parse(timestamp?, &Rfc3339)
        .ok()
        .map(OffsetDateTime::unix_timestamp)
}

pub fn parse_quota_report(json: &str) -> Result<Vec<QuotaPool>, String> {
    let report: Report =
        serde_json::from_str(json).map_err(|err| format!("invalid toktop output: {err}"))?;
    if report.schema_version != SUPPORTED_SCHEMA_VERSION {
        return Err(format!(
            "unsupported toktop schema version {}",
            report.schema_version
        ));
    }

    let mut pools: Vec<QuotaPool> = Vec::new();
    for row in report.quotas {
        let harness = harness_label(&row.harness);
        let gauge = QuotaGauge {
            label: window_label(&row.window).to_string(),
            used_pct: row.used_pct,
            resets_at: epoch_secs(row.resets_at.as_deref()),
            window_seconds: row.window_seconds,
            disabled: row.disabled,
        };
        if let Some(pool) = pools
            .iter_mut()
            .find(|p| p.harness == harness && p.group == row.group)
        {
            pool.stale |= row.stale;
            pool.windows.push(gauge);
            continue;
        }
        pools.push(QuotaPool {
            harness: harness.to_string(),
            group: row.group,
            plan: row.plan,
            stale: row.stale,
            error: row.error,
            fetched_at: epoch_secs(row.fetched_at.as_deref()),
            windows: vec![gauge],
        });
    }
    Ok(pools)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../testdata/quota.json");

    #[test]
    fn groups_rows_into_labelled_pools() {
        let pools = parse_quota_report(FIXTURE).unwrap();
        let names: Vec<(&str, &str)> = pools
            .iter()
            .map(|p| (p.harness.as_str(), p.group.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("Claude Code", "all"),
                ("agy", "Gemini Models"),
                ("GitHub Copilot", "premium")
            ]
        );

        let claude = &pools[0];
        assert_eq!(claude.plan.as_deref(), Some("max"));
        assert!(!claude.stale);
        assert_eq!(claude.windows[0].label, "5h");
        assert_eq!(claude.windows[0].used_pct, Some(49.0));
        assert_eq!(claude.windows[0].resets_at, Some(1_797_185_400));
        assert_eq!(claude.windows[1].label, "weekly");

        assert!(pools[1].stale);
        assert_eq!(pools[1].error.as_deref(), Some("agy timed out"));
        assert_eq!(pools[1].windows[0].used_pct, None);
        assert!(pools[2].windows[0].disabled);
    }

    const NOW: i64 = 1_000_000;
    const BLOCK_AT: f64 = 80.0;
    const WEEK: i64 = 604_800;

    fn gauge(used_pct: f64, resets_in: i64) -> QuotaGauge {
        QuotaGauge {
            label: "weekly".to_string(),
            used_pct: Some(used_pct),
            resets_at: Some(NOW + resets_in),
            window_seconds: Some(WEEK),
            disabled: false,
        }
    }

    fn pool(harness: &str, windows: Vec<QuotaGauge>) -> QuotaPool {
        QuotaPool {
            harness: harness.to_string(),
            group: "all".to_string(),
            plan: None,
            stale: false,
            error: None,
            fetched_at: Some(NOW),
            windows,
        }
    }

    #[test]
    fn runs_out_only_when_the_rate_beats_the_reset() {
        // Half the window gone.
        let half = WEEK / 2;
        assert_eq!(
            gauge(80.0, half).runs_out_at(Some(NOW)),
            Some(NOW + half / 4)
        );
        assert_eq!(gauge(40.0, half).runs_out_at(Some(NOW)), None);
        assert_eq!(gauge(100.0, half).runs_out_at(Some(NOW)), None);
        assert_eq!(gauge(80.0, half).runs_out_at(None), None);
        // 5% of the window is too little to project from.
        assert_eq!(gauge(50.0, WEEK * 95 / 100).runs_out_at(Some(NOW)), None);
    }

    #[test]
    fn status_follows_the_worst_enabled_window() {
        let status = |windows| pool("p", windows).status(BLOCK_AT);
        // Almost at the reset, so nothing is projected to run out.
        assert_eq!(status(vec![gauge(10.0, 60)]), PoolStatus::Free);
        assert_eq!(status(vec![gauge(70.0, 60)]), PoolStatus::Tight);
        assert_eq!(status(vec![gauge(60.0, WEEK / 2)]), PoolStatus::Tight);
        assert_eq!(
            status(vec![gauge(10.0, 60), gauge(80.0, 60)]),
            PoolStatus::Blocked
        );
        let disabled = QuotaGauge {
            disabled: true,
            ..gauge(100.0, 60)
        };
        assert_eq!(status(vec![disabled]), PoolStatus::Unknown);
        let mut stale = pool("p", vec![gauge(10.0, 60)]);
        stale.stale = true;
        assert_eq!(stale.status(BLOCK_AT), PoolStatus::Stale);
    }

    #[test]
    fn summary_reports_the_soonest_unblock() {
        let mut stale = pool("stale", vec![gauge(10.0, 60)]);
        stale.stale = true;
        let pools = [
            pool("free", vec![gauge(10.0, 500)]),
            // Blocked until its later window resets.
            pool("twice", vec![gauge(90.0, 100), gauge(100.0, 900)]),
            pool("once", vec![gauge(90.0, 300)]),
            stale,
        ];
        let summary = summarize(&pools, NOW, BLOCK_AT);
        assert_eq!(summary.total, 4);
        assert_eq!(summary.free, ["free"]);
        assert_eq!(summary.blocked, ["twice", "once"]);
        assert_eq!(summary.unreadable, 1);
        assert_eq!(summary.next_unblock, Some((NOW + 300, "once".to_string())));
        assert_eq!(summary.next_reset, Some(NOW + 100));
    }

    #[test]
    fn rejects_unknown_schema_and_garbage() {
        let err = parse_quota_report(r#"{"schema_version": 2, "quotas": []}"#).unwrap_err();
        assert!(err.contains("schema version 2"), "{err}");
        assert!(parse_quota_report("quota table").is_err());
    }
}
