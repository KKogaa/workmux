use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::*;
use crate::bot_trigger::tests::{SINCE, bot, trigger};

const NOW: u64 = 1_798_549_200;

fn utc(_: u64) -> i64 {
    0
}

fn clock() -> Calendar<'static> {
    Calendar {
        now: NOW,
        offset_of: &utc,
    }
}

fn saved(id: &str, on: Value) -> Trigger {
    let mut saved = trigger(id, 1);
    saved.on = serde_json::from_value(on).unwrap();
    saved
}

fn view_of(bot: &Bot, held: Option<Held>) -> TriggerView {
    let mut view = bot_trigger::views(bot, Some(&Wake::default()), Some(true), NOW).remove(0);
    view.held = held;
    view.held_until = (held == Some(Held::Gap)).then_some(NOW + HOUR);
    view.count = Some(3);
    view.next = None;
    view
}

fn row_of(held: Option<Held>, waits_for_trust: bool) -> TriggerRow {
    let bot = bot(vec![trigger("t1", 5)]);
    let view = view_of(&bot, held);
    rows(&bot, &[view], waits_for_trust, NOW, &utc).remove(0)
}

#[test]
fn a_webhook_trigger_says_where_to_send_and_when_it_cant_be_reached() {
    let mut hook = saved("t1", json!({"event": "webhook", "every": 1}));
    hook.min_gap_secs = 0;
    assert_eq!(project_words(&hook), "-");
    assert_eq!(
        wake_words(&hook, Some("http://127.0.0.1:3000/hooks/t1")),
        "after 1 request. Send to http://127.0.0.1:3000/hooks/t1"
    );

    let bot = bot(vec![hook]);
    let mut view = view_of(&bot, None);
    view.unreachable = Some("down".to_string());
    let row = rows(&bot, &[view], false, NOW, &utc).remove(0);
    assert_eq!(row.state, TriggerState::CantRun);
    assert!(row.now.contains("workmux web --detach"), "{}", row.now);
}

#[test]
fn what_holds_a_trigger_gives_its_state_and_reason() {
    use TriggerState::{CantRun, Held as Waiting, Paused, Watching};

    let cases: [(Option<Held>, TriggerState, &str, &str); 10] = [
        (
            Some(Held::UnknownEvent),
            CantRun,
            "can't run",
            "this workmux doesn't know its event. Update workmux, or remove it with D.",
        ),
        (
            Some(Held::CountsUnreadable),
            CantRun,
            "can't run",
            "its counts can't be read from /state/bots/b1/wake.json",
        ),
        (
            Some(Held::UpdatesOff),
            CantRun,
            "can't run",
            "the bot's updates are off. r starts them.",
        ),
        (
            Some(Held::NotWatched),
            CantRun,
            "can't run",
            "not watched yet. Window loop-b1 says why.",
        ),
        (
            Some(Held::TriggerPaused),
            Paused,
            "paused",
            "you paused it. What happens until you resume it doesn't count.",
        ),
        (
            Some(Held::BotPaused),
            Waiting,
            "held, bot paused",
            "the bot is paused. Esc, then r resumes it.",
        ),
        (
            Some(Held::Gap),
            Waiting,
            "held until 14:00",
            "goes at 14:00: it wakes at most once an hour. Nothing is lost.",
        ),
        (
            Some(Held::DailyCap),
            Waiting,
            "held until tomorrow",
            "the bot used its 5 wakes for today. Nothing is lost.",
        ),
        (
            Some(Held::ChatBusy),
            Waiting,
            "held, chat is busy",
            "goes when the chat is free. Nothing is lost.",
        ),
        (None, Watching, "3 of 5", "3 of 5 since its last wake"),
    ];

    let mut held_trigger = bot(vec![trigger("t1", 5)]);
    held_trigger.triggers[0].min_gap_secs = HOUR;
    for (held, state, short, now) in cases {
        let mut view = view_of(&held_trigger, held);
        view.wakes_per_day = 5;
        let row = rows(&held_trigger, &[view], false, NOW, &utc).remove(0);
        assert_eq!(
            (row.state, row.short.as_str(), row.now.as_str()),
            (state, short, now),
            "{held:?}"
        );
        assert_eq!(row.updates_off, held == Some(Held::UpdatesOff), "{held:?}");
    }
}

#[test]
fn an_open_trust_question_holds_what_would_otherwise_run() {
    for held in [None, Some(Held::Gap), Some(Held::ChatBusy)] {
        let row = row_of(held, true);
        assert_eq!(
            (row.state, row.short.as_str()),
            (TriggerState::Held, "held until you answer"),
            "{held:?}"
        );
    }
    assert_eq!(row_of(Some(Held::TriggerPaused), true).short, "paused");
    assert_eq!(row_of(Some(Held::UpdatesOff), true).short, "can't run");
}

#[test]
fn events_and_projects_are_said_in_words() {
    let cases = [
        (
            json!({"event": "run-ended", "every": 1}),
            "Each ended run",
            "after 1 run",
        ),
        (
            json!({"event": "run-ended", "every": 5}),
            "Every 5 ended runs",
            "after 5 runs",
        ),
        (
            json!({"event": "agent-stopped", "every": 3}),
            "Every 3 stopped agents",
            "after 3 stopped agents",
        ),
        (
            json!({"event": "pr-merged", "every": 1}),
            "Each merged pull request",
            "after 1 merge",
        ),
        (
            json!({"event": "ci-failed", "every": 1}),
            "Each CI failure",
            "after 1 CI failure",
        ),
        (
            json!({"event": "pr-opened", "every": 2}),
            "Every 2 opened pull requests",
            "after 2 opened pull requests",
        ),
        (
            json!({"event": "pr-reviewed", "every": 1}),
            "Each pull request review",
            "after 1 review",
        ),
        (
            json!({"event": "issue-assigned", "every": 2}),
            "Every 2 assigned issues",
            "after 2 assigned issues",
        ),
        (
            json!({"event": "webhook", "every": 1}),
            "Each webhook request",
            "after 1 request",
        ),
        (
            json!({"event": "time", "at": "09:00", "weekdays": ["mon", "tue", "wed", "thu", "fri"]}),
            "At 09:00 on mon-fri",
            "at 09:00 on mon-fri",
        ),
        (
            json!({"event": "time", "at": "18:00", "weekdays": [], "min_runs": 3}),
            "At 18:00 every day",
            "at 18:00 every day, if 3 runs ended",
        ),
        (
            json!({"event": "ci-failed\u{1b}[2J"}),
            "ci-failed [2J",
            "on an event this workmux doesn't know",
        ),
    ];
    for (on, event, wakes) in cases {
        let trigger = saved("t1", on);
        assert_eq!(event_words(&trigger.on), event);
        assert_eq!(wake_words(&trigger, None), wakes);
    }

    let mut named = trigger("t1", 1);
    named.projects = Projects::Named(vec![
        PathBuf::from("/code/atlas"),
        PathBuf::from("/code/harbor"),
    ]);
    assert_eq!(project_words(&named), "atlas, harbor");
    named.projects = Projects::Bot;
    assert_eq!(project_words(&named), "its own projects");
    let timed = saved(
        "t2",
        json!({"event": "time", "at": "09:00", "weekdays": []}),
    );
    assert_eq!(project_words(&timed), "-");
    let gated = saved(
        "t3",
        json!({"event": "time", "at": "09:00", "weekdays": [], "min_runs": 1}),
    );
    assert_eq!(project_words(&gated), "all projects, if 1 run ended");
}

#[test]
fn counts_show_how_far_a_trigger_is() {
    let bot = bot(vec![saved("t1", json!({"event": "pr-merged", "every": 2}))]);
    let mut view = view_of(&bot, None);
    let cases = [(Some(1), "1 of 2"), (Some(2), "2 merged"), (None, "?")];
    for (count, words) in cases {
        view.count = count;
        assert_eq!(count_words(&bot.triggers[0], &view), words);
    }
    let mut paused = bot.triggers[0].clone();
    paused.paused = true;
    assert_eq!(count_words(&paused, &view), "-");
}

#[test]
fn a_last_wake_is_told_by_how_long_ago_it_was() {
    let cases = [
        (30, "just now"),
        (52 * 60, "52m ago"),
        (2 * HOUR, "2h ago"),
        (14 * HOUR, "yesterday"),
        (4 * DAY, "4 days ago"),
        (7 * DAY, "22 Dec"),
    ];
    for (age, words) in cases {
        assert_eq!(clock().since(NOW - age), words);
    }
    assert_eq!(clock().moment(NOW + HOUR), "14:00");
    assert_eq!(clock().moment(NOW + DAY + HOUR), "Wed 14:00");
    assert_eq!(clock().next(NOW + 3 * DAY), "13:00 on Fri");
}

#[test]
fn rows_that_need_a_person_come_first() {
    let mut paused = trigger("paused", 1);
    paused.paused = true;
    let unknown = saved("unknown", json!({"event": "ci-failed"}));
    let temp = tempfile::tempdir().unwrap();
    let mut bot = bot(vec![trigger("watching", 1), paused, unknown]);
    bot.dir = temp.path().to_path_buf();

    let facts = facts(&bot, Some(true), false, SINCE, &utc);

    let order: Vec<&str> = facts.triggers.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(order, ["unknown", "paused", "watching"]);
    assert_eq!(facts.wakes, Some((0, bot.trigger_wakes_per_day)));
}

#[test]
fn counts_that_cannot_be_read_show_on_the_row() {
    let temp = tempfile::tempdir().unwrap();
    let mut bot = bot(vec![trigger("t1", NonZeroU32::MIN.get() + 4)]);
    bot.dir = temp.path().to_path_buf();
    fs::write(Wake::path(&bot.dir), "not json").unwrap();

    let facts = facts(&bot, Some(true), false, SINCE, &utc);

    let row = &facts.triggers[0];
    assert_eq!(
        (row.state, row.count.as_str(), row.last_wake.as_str()),
        (TriggerState::CantRun, "?", "never woke")
    );
    assert_eq!(facts.wakes, None);
}
