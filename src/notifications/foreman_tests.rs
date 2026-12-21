use std::io::Write;

use tempfile::TempDir;

use super::*;
use crate::command::foreman_store::{ConfigSnapshot, SCHEMA_VERSION};
use crate::command::foreman_window::parse_clock;

const ALL_EVENTS: &str =
    "[foreman-parked, foreman-paused, foreman-idle, foreman-stopped, foreman-digest]";
const ITEM: &str = "octo/repo#1";

fn utc(_: OffsetDateTime) -> UtcOffset {
    UtcOffset::UTC
}

fn at(time: &str) -> OffsetDateTime {
    parse_time(time).unwrap()
}

fn notifier(events: &str) -> ForemanNotifier {
    let ntfy = serde_yaml::from_str(&format!("{{url: 'not-a-url', events: {events}}}")).unwrap();
    let digest_at = Time::from_hms(7, 30, 0).unwrap();
    let mut notifier = ForemanNotifier::new(Some(ntfy), digest_at, RunWindow::Always).unwrap();
    notifier.offset = utc;
    notifier
}

fn setup() -> (TempDir, Store) {
    let dir = TempDir::new().unwrap();
    let store = Store::at(dir.path().to_path_buf());
    store.save(&record()).unwrap();
    (dir, store)
}

fn record() -> Record {
    Record {
        v: SCHEMA_VERSION,
        loop_id: "loop".into(),
        repo: "/work/repo".into(),
        objective: "ship it".into(),
        config: ConfigSnapshot {
            cycle_interval_secs: 600,
            boundary_poll_secs: 1,
            max_orchestrators: None,
        },
        cycle: 0,
        state: State::Running,
        paused_at: None,
        started_at: "2026-01-01T22:00:00Z".into(),
        updated_at: "2026-01-01T22:00:00Z".into(),
        last_decision: None,
        window: None,
        policy_state: Default::default(),
        attempts: Default::default(),
        parked: Vec::new(),
        breaker: Default::default(),
        in_flight: Vec::new(),
        paused_until: None,
        logged_window_opening: None,
        policy_errors: 0,
    }
}

fn log(store: &Store, time: &str, action: Action, item: Option<&str>, reason: &str) {
    let decision = Decision {
        time: time.into(),
        cycle: store.decisions().unwrap().len() as u64 + 1,
        state: State::Running,
        action,
        item: item.map(String::from),
        reason: reason.into(),
    };
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(store.dir().join("decisions.jsonl"))
        .unwrap();
    writeln!(file, "{}", serde_json::to_string(&decision).unwrap()).unwrap();
    let mut record = store.load().unwrap().unwrap();
    record.last_decision = Some(decision);
    store.save(&record).unwrap();
}

fn pushes(notifier: &mut ForemanNotifier, store: &Store, now: &str) -> Vec<(String, String)> {
    let mut sent = Vec::new();
    notifier.flush(store, at(now), |push| {
        sent.push((push.title.clone(), push.message.clone()));
    });
    sent
}

fn push(title: &str, message: &str) -> (String, String) {
    (title.into(), message.into())
}

#[test]
fn each_matching_decision_pushes_once_per_item_and_window() {
    let (_dir, store) = setup();
    let mut notifier = notifier(ALL_EVENTS);
    let night = "2026-01-01T23:00:00Z";
    log(&store, night, Action::Parked, Some(ITEM), "failed twice");
    log(&store, night, Action::Parked, Some(ITEM), "failed twice");
    log(&store, night, Action::Idle, None, "backlog empty");
    log(&store, night, Action::Paused, None, "breaker");
    log(&store, night, Action::Stopped, None, "stopped by user");
    log(&store, night, Action::Tick, None, "no policy configured");

    assert_eq!(
        pushes(&mut notifier, &store, night),
        [
            push("repo: foreman parked", "octo/repo#1: failed twice"),
            push("repo: foreman idle", "backlog empty"),
            push("repo: foreman paused", "breaker"),
            push("repo: foreman stopped", "stopped by user"),
        ]
    );

    log(
        &store,
        "2026-01-02T01:00:00Z",
        Action::Idle,
        None,
        "backlog empty",
    );
    assert_eq!(pushes(&mut notifier, &store, "2026-01-02T01:00:00Z"), []);

    log(
        &store,
        "2026-01-02T08:00:00Z",
        Action::Parked,
        Some(ITEM),
        "again",
    );
    let next = pushes(&mut notifier, &store, "2026-01-02T08:00:00Z");
    assert!(next.contains(&push("repo: foreman parked", "octo/repo#1: again")));
}

#[test]
fn a_restarted_notifier_does_not_repeat_and_skips_earlier_history() {
    let (_dir, store) = setup();
    let night = "2026-01-01T23:00:00Z";
    log(&store, night, Action::Idle, None, "before pushes were on");
    notifier(ALL_EVENTS).skip_history_on_first_use(&store);
    assert_eq!(pushes(&mut notifier(ALL_EVENTS), &store, night), []);

    log(&store, night, Action::Stopped, None, "stopped by user");
    assert_eq!(pushes(&mut notifier(ALL_EVENTS), &store, night).len(), 1);
    notifier(ALL_EVENTS).skip_history_on_first_use(&store);
    assert_eq!(pushes(&mut notifier(ALL_EVENTS), &store, night), []);
}

#[test]
fn only_the_configured_events_push() {
    let (_dir, store) = setup();
    let night = "2026-01-01T23:00:00Z";
    log(&store, night, Action::Idle, None, "backlog empty");
    log(&store, night, Action::PauseUntil, None, "quota");

    assert_eq!(
        pushes(&mut notifier("[foreman-paused]"), &store, night),
        [push("repo: foreman paused", "quota")]
    );
    let agent_only = serde_yaml::from_str("url: https://ntfy.example/t").unwrap();
    assert!(ForemanNotifier::new(Some(agent_only), Time::MIDNIGHT, RunWindow::Always).is_none());
}

#[test]
fn thrash_pause_pushes_separately_from_breaker_pause() {
    let (_dir, store) = setup();
    let mut notifier = notifier("[foreman-paused]");
    let night = "2026-01-01T23:00:00Z";
    log(&store, night, Action::Paused, None, "breaker");
    log(
        &store,
        night,
        Action::Paused,
        None,
        "thrash: no merge in 12 cycles",
    );

    assert_eq!(
        pushes(&mut notifier, &store, night),
        [
            push("repo: foreman paused", "breaker"),
            push("repo: foreman paused", "thrash: no merge in 12 cycles"),
        ]
    );
}

#[test]
fn one_digest_is_sent_when_digest_at_passes() {
    let (_dir, store) = setup();
    let mut notifier = notifier("[foreman-digest]");
    let night = "2026-01-01T23:00:00Z";
    log(
        &store,
        night,
        Action::Dispatch,
        Some("octo/repo#2"),
        "board",
    );
    log(&store, night, Action::Parked, Some(ITEM), "failed twice");
    log(&store, night, Action::PolicyError, None, "gh failed");
    log(&store, night, Action::OutsideWindow, None, "07:00");
    let mut with_quota = store.load().unwrap().unwrap();
    with_quota.policy_state.insert("quota".into(), "12%".into());
    with_quota.parked = vec![ITEM.into(), "octo/repo#3".into()];
    store.save(&with_quota).unwrap();

    assert_eq!(pushes(&mut notifier, &store, "2026-01-02T07:29:00Z"), []);
    assert_eq!(
        pushes(&mut notifier, &store, "2026-01-02T07:30:00Z"),
        [push(
            "repo: foreman digest",
            "cycles: 3\n\
             merged PRs: none\n\
             needs a yes: none\n\
             quota used: 12%\n\
             errors: 1, last: gh failed\n\
             parked: octo/repo#1 (failed twice), octo/repo#3"
        )]
    );
    assert_eq!(pushes(&mut notifier, &store, "2026-01-02T09:00:00Z"), []);
}

#[test]
fn format_quota_handles_nested_flat_and_string_values() {
    assert_eq!(format_quota(&serde_json::json!("12%")), "12%");
    assert_eq!(
        format_quota(&serde_json::json!({
            "5h": { "used_pct": 3, "baseline_pct": 0 },
            "weekly": { "used_pct": 57.5, "baseline_pct": 50 }
        })),
        "5h: 3%, weekly: 57.5%"
    );
    assert_eq!(
        format_quota(&serde_json::json!({
            "claude-code": {
                "5h": { "used_pct": 3, "baseline_pct": 0 },
                "weekly": { "used_pct": 57, "baseline_pct": 50 }
            },
            "opencode": {
                "5h": { "used_pct": 0 },
                "weekly": { "used_pct": 0 }
            }
        })),
        "claude-code (5h: 3%, weekly: 57%); opencode (5h: 0%, weekly: 0%)"
    );
}

fn digest_after(store: &Store) -> String {
    let sent = pushes(
        &mut notifier("[foreman-digest]"),
        store,
        "2026-01-02T07:30:00Z",
    );
    sent[0].1.lines().next().unwrap().to_string()
}

#[test]
fn a_night_without_dispatch_says_why() {
    for (action, reason, expected) in [
        (
            Action::Idle,
            "backlog empty",
            "nothing ran: idle (backlog empty)",
        ),
        (
            Action::PauseUntil,
            "quota limit",
            "nothing ran: pause_until (quota limit)",
        ),
    ] {
        let (_dir, store) = setup();
        log(&store, "2026-01-01T23:00:00Z", action, None, reason);
        log(
            &store,
            "2026-01-02T07:00:00Z",
            Action::OutsideWindow,
            None,
            "07:00",
        );
        assert_eq!(digest_after(&store), expected);
    }

    let (_dir, store) = setup();
    log(
        &store,
        "2026-01-01T23:00:00Z",
        Action::OutsideWindow,
        None,
        "23:00-07:00",
    );
    assert_eq!(
        digest_after(&store),
        "nothing ran: outside-window (23:00-07:00)"
    );

    let (_dir, store) = setup();
    let mut paused = store.load().unwrap().unwrap();
    paused.state = State::Paused;
    store.save(&paused).unwrap();
    assert_eq!(digest_after(&store), "nothing ran: paused");
}

#[test]
fn the_digest_counts_the_dry_run_picks() {
    let (_dir, store) = setup();
    for item in [ITEM, "octo/repo#2"] {
        let night = "2026-01-01T23:00:00Z";
        log(
            &store,
            night,
            Action::WouldDispatch,
            Some(item),
            "board: P0",
        );
    }

    let sent = pushes(
        &mut notifier("[foreman-digest]"),
        &store,
        "2026-01-02T07:30:00Z",
    );

    assert!(sent[0].1.contains("\nwould dispatch: 2\n"), "{}", sent[0].1);
}

#[test]
fn the_digest_lists_merged_items_and_the_ones_that_need_a_yes() {
    let (_dir, store) = setup();
    let night = "2026-01-01T23:00:00Z";
    for (action, item, detail) in [
        (Action::Merged, ITEM, "PR #8 merged"),
        (Action::Merged, "octo/repo#2", ""),
        (Action::Gated, "octo/repo#3", "PR #9 waits"),
        (Action::Gated, "octo/repo#3", "PR #9 waits"),
        (Action::Gated, "octo/repo#4", "asks"),
        (Action::Merged, "octo/repo#4", "PR #10 merged"),
    ] {
        log(&store, night, action, Some(item), detail);
    }

    let sent = pushes(
        &mut notifier("[foreman-digest]"),
        &store,
        "2026-01-02T07:30:00Z",
    );

    assert!(
        sent[0].1.contains(
            "\nmerged PRs: octo/repo#1 (PR #8 merged), octo/repo#2, octo/repo#4 (PR #10 merged)\n\
             needs a yes: octo/repo#3 (PR #9 waits)\n"
        ),
        "{}",
        sent[0].1
    );
}

fn merged_line_for(run_window: &str, digest_at: &str, now: &str) -> String {
    let (_dir, store) = setup();
    let mut record = store.load().unwrap().unwrap();
    record.started_at = "2025-12-01T00:00:00Z".into();
    store.save(&record).unwrap();
    let decided = [
        "2026-01-01T08:00:00Z",
        "2026-01-01T12:00:00Z",
        "2026-01-01T23:30:00Z",
        "2026-01-02T07:10:00Z",
        "2026-01-02T12:00:00Z",
    ];
    decided
        .iter()
        .enumerate()
        .filter(|(_, time)| at(time) < at(now))
        .for_each(|(index, time)| {
            let item = (index + 1).to_string();
            log(&store, time, Action::Merged, Some(&item), "");
        });
    let mut notifier = notifier("[foreman-digest]");
    notifier.run_window = run_window.parse().unwrap();
    notifier.digest_at = parse_clock(digest_at).unwrap();

    let sent = pushes(&mut notifier, &store, now);

    let merged = sent[0]
        .1
        .lines()
        .find(|line| line.starts_with("merged PRs: "));
    merged.unwrap().to_string()
}

#[test]
fn the_digest_covers_the_run_window_that_just_ended() {
    for (run_window, digest_at, now, covered) in [
        ("23:00-07:00", "07:30", "2026-01-02T07:30:00Z", "3, 4"),
        ("23:00-07:00", "07:00", "2026-01-02T07:15:00Z", "3, 4"),
        ("09:00-17:00", "07:30", "2026-01-02T07:30:00Z", "2, 3, 4"),
        ("23:00-07:00", "02:00", "2026-01-03T02:00:00Z", "3, 4, 5"),
        ("always", "07:30", "2026-01-02T07:30:00Z", "1, 2, 3, 4"),
    ] {
        assert_eq!(
            merged_line_for(run_window, digest_at, now),
            format!("merged PRs: {covered}"),
            "{run_window} digest_at {digest_at}"
        );
    }
}

#[test]
fn a_late_digest_leaves_out_the_next_run_window() {
    let (_dir, store) = setup();
    for (time, item) in [
        ("2026-01-01T23:30:00Z", "in-window"),
        ("2026-01-02T22:59:59Z", "before-next-opening"),
        ("2026-01-02T23:00:00Z", "at-next-opening"),
        ("2026-01-02T23:30:00Z", "after-next-opening"),
    ] {
        log(&store, time, Action::Merged, Some(item), "");
    }
    let mut notifier = notifier("[foreman-digest]");
    notifier.run_window = "23:00-07:00".parse().unwrap();

    let sent = pushes(&mut notifier, &store, "2026-01-02T23:45:00Z");

    assert!(
        sent[0]
            .1
            .contains("\nmerged PRs: before-next-opening, in-window\n"),
        "{}",
        sent[0].1
    );
}

#[test]
fn a_loop_younger_than_the_window_has_no_digest() {
    let (_dir, store) = setup();
    let mut notifier = notifier("[foreman-digest]");
    assert_eq!(pushes(&mut notifier, &store, "2026-01-01T23:00:00Z"), []);
}

#[test]
fn an_unreachable_ntfy_or_unwritable_state_never_fails() {
    let (_dir, store) = setup();
    log(
        &store,
        "2026-01-01T23:00:00Z",
        Action::Stopped,
        None,
        "stopped",
    );
    notifier(ALL_EVENTS).after_boundary(&store);

    fs::remove_file(sent_path(&store)).unwrap();
    fs::create_dir(sent_path(&store)).unwrap();
    assert_eq!(
        pushes(&mut notifier(ALL_EVENTS), &store, "2026-01-02T08:00:00Z"),
        []
    );
}

#[test]
fn long_messages_are_cut_by_bytes_on_a_character_boundary() {
    let cut = bounded("é".repeat(MAX_MESSAGE_BYTES));
    assert_eq!(cut.len(), MAX_MESSAGE_BYTES);
    assert_eq!(bounded("short".to_string()), "short");
}
