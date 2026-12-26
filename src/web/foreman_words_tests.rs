use super::*;

const AT_CAP: &str = "1 of 1 running: board: P1 M #115 [opencode zai-coding-plan/glm-5.4; skipped agy:gemini: weekly 99/85, claude-code: weekly 63/60, copilot: quota unknown (no 5h or weekly reading)]";

fn decision(action: Action, item: Option<&str>, reason: &str) -> Decision {
    Decision {
        time: "2026-12-20T17:41:45Z".to_string(),
        cycle: 3,
        state: State::Running,
        action,
        item: item.map(str::to_string),
        reason: reason.to_string(),
    }
}

fn words(action: Action, item: Option<&str>, reason: &str) -> Words {
    translate(&decision(action, item, reason))
}

#[test]
fn every_action_has_a_short_label_and_a_sentence() {
    let expected = [
        (Action::Start, "started"),
        (Action::Tick, "checked in"),
        (Action::Dispatch, "dispatched"),
        (Action::Idle, "idle"),
        (Action::PauseUntil, "paused until later"),
        (Action::OutsideWindow, "outside run window"),
        (Action::AtCap, "waiting for slot"),
        (Action::WouldDispatch, "would dispatch"),
        (Action::PolicyError, "policy error"),
        (Action::Parked, "parked"),
        (Action::Merged, "merged"),
        (Action::Failed, "failed"),
        (Action::Gated, "gated"),
        (Action::Revived, "revived"),
        (Action::Killed, "killed"),
        (Action::Paused, "paused"),
        (Action::Stopped, "stopped"),
        (Action::Watchdog, "watchdog"),
        (Action::Failover, "failed over"),
    ];
    for (action, label) in expected {
        let with_item = words(action, Some("o/r#7"), "why");
        let without = words(action, None, "why");
        assert_eq!(with_item.label, label);
        assert!(
            !with_item.text.is_empty() && !without.text.is_empty(),
            "{action}"
        );
    }
}

#[test]
fn at_cap_names_the_slot_and_the_next_item() {
    let words = words(Action::AtCap, Some("KKogaa/workmux#115"), AT_CAP);
    assert_eq!(
        words.text,
        "Waiting for a free slot (1 of 1 in use); next is #115 on opencode glm-5.4"
    );
}

#[test]
fn dispatch_names_the_item_and_harness() {
    let reason =
        "board [claude-code sonnet/high; skipped agy:gemini: weekly 96/85]; outcomes: o/r#1 merged";
    let words = words(Action::Dispatch, Some("o/r#129"), reason);
    assert_eq!(words.text, "Started #129 on claude-code sonnet high");
}

#[test]
fn skipped_harnesses_read_as_sentences() {
    let at_cap = words(Action::AtCap, Some("o/r#1"), AT_CAP);
    assert_eq!(
        at_cap.skipped,
        [
            "gemini skipped: weekly 99% used, cap 85%",
            "claude-code skipped: weekly 63% used, cap 60%",
            "copilot skipped: quota unknown (no 5h or weekly reading)",
        ]
    );
    assert!(
        words(Action::Idle, None, "backlog empty")
            .skipped
            .is_empty()
    );
}

#[test]
fn outside_window_gives_the_opening_time() {
    let tonight = words(
        Action::OutsideWindow,
        None,
        "window 23:00-06:00; opens 2026-12-20 23:00",
    );
    assert_eq!(
        tonight.text,
        "Outside the run window; it opens 2026-12-20 23:00"
    );
    let later = words(
        Action::OutsideWindow,
        None,
        "window 23:00-06:00; opens 2026-12-21 23:00",
    );
    assert_eq!(
        later.text,
        "Outside the run window; it opens 2026-12-21 23:00"
    );
    assert_eq!(
        words(Action::OutsideWindow, None, "odd").text,
        "Outside the run window"
    );
}

#[test]
fn a_policy_pause_hands_the_end_time_to_the_browser() {
    let paused = words(
        Action::PauseUntil,
        None,
        "until 2026-12-21T21:00:00-05:00: quota: every harness over its cap",
    );
    assert_eq!(paused.until.as_deref(), Some("2026-12-21T21:00:00-05:00"));
    assert_eq!(
        paused.text,
        "Paused until {time}: quota: every harness over its cap"
    );
    assert_eq!(words(Action::PauseUntil, None, "garbled").until, None);
}

#[test]
fn a_breaker_pause_says_so() {
    let words = words(Action::Paused, None, "breaker");
    assert!(words.text.contains("circuit breaker"), "{}", words.text);
}

#[test]
fn item_actions_name_the_issue() {
    assert_eq!(
        words(Action::Merged, Some("o/r#4"), "PR merged").text,
        "#4 merged"
    );
    assert_eq!(words(Action::Failed, Some("o/r#4"), "x").text, "#4 failed");
    assert_eq!(
        words(Action::Parked, Some("o/r#4"), "3 failures").text,
        "#4 parked: 3 failures"
    );
    assert_eq!(
        words(Action::Killed, Some("o/r#4"), "idle").text,
        "#4 killed: idle"
    );
    assert_eq!(
        words(Action::Idle, None, "backlog empty").text,
        "Idle: backlog empty"
    );
}

fn waiting(
    state: State,
    pause: Option<&PolicyPause>,
    sleeping: bool,
    last: Option<Decision>,
    running: usize,
) -> Summary {
    summarize(state, pause, sleeping, last.as_ref(), running)
}

#[test]
fn waiting_on_the_slot_gives_the_next_item() {
    let last = decision(Action::AtCap, Some("o/r#115"), AT_CAP);
    let summary = waiting(State::Running, None, false, Some(last), 1);
    assert_eq!(
        summary.waiting_on,
        "a free slot (1 of 1 in use); next is #115 on opencode glm-5.4"
    );
    assert_eq!(summary.next.as_deref(), Some("#115 on opencode glm-5.4"));
}

#[test]
fn waiting_on_the_run_window_names_when_it_opens() {
    let last = decision(
        Action::OutsideWindow,
        None,
        "window 23:00-06:00; opens 2026-12-20 23:00",
    );
    let summary = waiting(State::Running, None, false, Some(last), 0);
    assert_eq!(summary.waiting_on, "run window opens 2026-12-20 23:00");
    assert_eq!(summary.next, None);
}

#[test]
fn waiting_out_a_quota_pause_gives_the_end_time() {
    let pause = PolicyPause {
        until: "2026-12-21T21:00:00-05:00".to_string(),
        reason: "quota: every harness over its cap".to_string(),
    };
    let summary = waiting(State::Running, Some(&pause), true, None, 0);
    assert_eq!(
        summary.waiting_on,
        "quota: every harness over its cap until {time}"
    );
    assert_eq!(summary.until.as_deref(), Some("2026-12-21T21:00:00-05:00"));
    let over = waiting(State::Running, Some(&pause), false, None, 0);
    assert_eq!(over.until, None);
}

#[test]
fn waiting_after_a_breaker_trip_or_a_stop() {
    let tripped = decision(Action::Paused, None, "breaker");
    let summary = waiting(State::Paused, None, false, Some(tripped), 0);
    assert!(
        summary.waiting_on.starts_with("you to resume"),
        "{}",
        summary.waiting_on
    );
    assert!(summary.waiting_on.contains("circuit breaker"));
    assert_eq!(
        waiting(State::Stopped, None, false, None, 0).waiting_on,
        "you to start it again"
    );
}

#[test]
fn waiting_with_nothing_to_dispatch() {
    let idle = decision(Action::Idle, None, "backlog empty");
    assert_eq!(
        waiting(State::Running, None, false, Some(idle), 0).waiting_on,
        "new work (backlog empty)"
    );
    let dispatched = decision(Action::Dispatch, Some("o/r#1"), "r");
    assert_eq!(
        waiting(State::Running, None, false, Some(dispatched), 1).waiting_on,
        "the running items to finish"
    );
}
