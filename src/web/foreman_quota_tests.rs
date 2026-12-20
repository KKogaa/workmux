use super::*;
use serde_json::json;

fn now() -> OffsetDateTime {
    OffsetDateTime::parse("2026-12-20T12:00:00Z", &Rfc3339).unwrap()
}

fn window(used: f64, cap: f64, resets: &str) -> Value {
    json!({"used_pct": used, "ceiling_pct": cap, "resets_at": resets})
}

#[test]
fn a_window_under_its_cap_is_not_skipped() {
    let quota = json!({"claude-code": {
        "5h": window(40.0, 60.0, "2026-12-20T15:00:00Z"),
        "weekly": window(50.0, 80.0, "2026-12-25T00:00:00Z"),
    }});
    let view = view(Some(&quota), now()).unwrap();
    let h = &view.harnesses[0];
    assert_eq!(h.windows.len(), 2);
    assert_eq!(h.windows[0].cap_pct, Some(60.0));
    assert!(!h.skipped && h.skipped_until.is_none());
    assert!(!view.all_over_cap);
}

#[test]
fn at_the_cap_counts_as_over_and_waits_for_the_last_over_window() {
    let quota = json!({"claude-code": {
        "5h": window(60.0, 60.0, "2026-12-20T15:00:00Z"),
        "weekly": window(90.0, 80.0, "2026-12-25T00:00:00Z"),
    }});
    let h = &view(Some(&quota), now()).unwrap().harnesses[0];
    assert!(h.skipped);
    assert_eq!(h.skipped_until.as_deref(), Some("2026-12-25T00:00:00Z"));
}

#[test]
fn a_harness_without_a_reading_is_not_a_bar_and_not_skipped() {
    let quota = json!({"copilot": null, "agy": {}});
    let view = view(Some(&quota), now()).unwrap();
    assert!(
        view.harnesses
            .iter()
            .all(|h| h.windows.is_empty() && !h.skipped)
    );
    assert!(!view.all_over_cap);
}

#[test]
fn all_over_cap_names_the_earliest_reset() {
    let quota = json!({
        "claude-code": {"weekly": window(70.0, 60.0, "2026-12-22T00:00:00Z")},
        "agy": {"5h": window(99.0, 85.0, "2026-12-20T14:00:00Z")},
    });
    let view = view(Some(&quota), now()).unwrap();
    assert!(view.all_over_cap);
    assert_eq!(
        view.all_over_cap_until.as_deref(),
        Some("2026-12-20T14:00:00Z")
    );
}

#[test]
fn one_harness_with_room_clears_the_banner() {
    let quota = json!({
        "claude-code": {"weekly": window(70.0, 60.0, "2026-12-22T00:00:00Z")},
        "agy": {"5h": window(10.0, 85.0, "2026-12-20T14:00:00Z")},
    });
    assert!(!view(Some(&quota), now()).unwrap().all_over_cap);
}

#[test]
fn a_window_without_a_known_cap_is_never_over() {
    let quota =
        json!({"claude-code": {"5h": {"used_pct": 99.0, "resets_at": "2026-12-20T14:00:00Z"}}});
    let h = &view(Some(&quota), now()).unwrap().harnesses[0];
    assert_eq!(h.windows[0].cap_pct, None);
    assert!(!h.skipped);
}

#[test]
fn a_reading_older_than_fifteen_minutes_reports_its_age() {
    let mut fresh = window(10.0, 60.0, "2026-12-20T15:00:00Z");
    fresh["fetched_at"] = json!("2026-12-20T11:50:00Z");
    let mut old = window(10.0, 60.0, "2026-12-25T00:00:00Z");
    old["fetched_at"] = json!("2026-12-20T11:30:00Z");
    let quota = json!({"a": {"5h": fresh.clone()}, "b": {"5h": fresh, "weekly": old}});
    let view = view(Some(&quota), now()).unwrap();
    assert_eq!(view.harnesses[0].age_minutes, None);
    assert_eq!(view.harnesses[1].age_minutes, Some(30));
}

#[test]
fn a_flat_policy_state_is_one_harness() {
    let quota = json!({"5h": {"baseline_pct": 20.0, "resets_at": "2026-12-20T15:00:00Z"}});
    let view = view(Some(&quota), now()).unwrap();
    assert_eq!(view.harnesses.len(), 1);
    assert_eq!(view.harnesses[0].windows[0].used_pct, 20.0);
}

#[test]
fn no_quota_in_policy_state_means_no_section() {
    assert!(view(None, now()).is_none());
    assert!(view(Some(&json!("not reported")), now()).is_none());
    assert!(view(Some(&json!({})), now()).is_none());
}
