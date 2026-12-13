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
    pace: Option<f64>,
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
    pub pace: Option<f64>,
    pub disabled: bool,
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
            pace: row.pace,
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

    #[test]
    fn rejects_unknown_schema_and_garbage() {
        let err = parse_quota_report(r#"{"schema_version": 2, "quotas": []}"#).unwrap_err();
        assert!(err.contains("schema version 2"), "{err}");
        assert!(parse_quota_report("quota table").is_err());
    }
}
