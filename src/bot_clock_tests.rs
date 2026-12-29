use super::*;
use crate::bot_news::{Carried, Sending, Wake};
use crate::bot_trigger::ClockLook;

fn none(_: u64) -> i64 {
    0
}

pub(crate) fn utc(month: u8, day: u8, hour: u8, minute: u8) -> u64 {
    let month = time::Month::try_from(month).unwrap();
    let date = Date::from_calendar_date(2026, month, day).unwrap();
    let at = date.with_hms(hour, minute, 0).unwrap().assume_utc();
    at.unix_timestamp() as u64
}

/// Central Europe in 2026: an hour ahead, two from 29 March 01:00 to 25 October 01:00 UTC.
fn summer_time(at: u64) -> i64 {
    let summer = utc(3, 29, 1, 0)..utc(10, 25, 1, 0);
    if summer.contains(&at) { 7200 } else { 3600 }
}

const DAILY: &BTreeSet<Weekday> = &BTreeSet::new();

fn daily<'a>(at: &str, offset_of: &'a dyn Fn(u64) -> i64) -> Schedule<'a> {
    Schedule {
        at: at.parse().unwrap(),
        weekdays: DAILY,
        offset_of,
    }
}

fn came(schedule: &Schedule, after: u64, now: u64) -> Option<u64> {
    schedule.latest(after, now).map(|found| found.at)
}

#[test]
fn a_time_of_day_is_read_or_refused_with_the_reason() {
    assert_eq!("9:05".parse::<ClockTime>().unwrap().to_string(), "09:05");
    ["24:00", "09:60", "0900", "9", "09:5", "+9:00", "noon", ""]
        .into_iter()
        .for_each(|text| {
            let error = text.parse::<ClockTime>().unwrap_err();
            assert!(error.contains("is not a time of day"), "{text}: {error}");
        });
}

#[test]
fn a_time_comes_once_it_is_due_and_not_before_the_trigger() {
    let schedule = daily("09:00", &none);
    let added = utc(6, 1, 10, 0);
    assert_eq!(came(&schedule, added, utc(6, 1, 23, 0)), None);
    assert_eq!(came(&schedule, added, utc(6, 2, 8, 59)), None);
    assert_eq!(
        came(&schedule, added, utc(6, 2, 9, 0)),
        Some(utc(6, 2, 9, 0))
    );
}

#[test]
fn missed_times_give_the_latest_one() {
    let schedule = daily("09:00", &none);
    assert_eq!(
        came(&schedule, utc(5, 1, 0, 0), utc(6, 20, 8, 0)),
        Some(utc(6, 19, 9, 0))
    );
}

#[test]
fn only_the_named_weekdays_count() {
    let fridays = BTreeSet::from([Weekday::Fri]);
    let schedule = Schedule {
        weekdays: &fridays,
        ..daily("09:00", &none)
    };
    // 5 June 2026 is a Friday.
    assert_eq!(
        schedule.next(None, utc(6, 1, 0, 0)).unwrap().at,
        utc(6, 5, 9, 0)
    );
    assert_eq!(came(&schedule, 0, utc(6, 11, 12, 0)), Some(utc(6, 5, 9, 0)));
}

#[test]
fn a_time_the_clock_skips_comes_an_hour_later_and_once() {
    let schedule = daily("02:30", &summer_time);
    let found = schedule
        .latest(utc(3, 28, 12, 0), utc(3, 29, 12, 0))
        .unwrap();
    // 02:30 doesn't exist that night: it comes at 03:30, which is 01:30 UTC.
    assert_eq!(found.at, utc(3, 29, 1, 30));
    assert_eq!(schedule.words(found), "2026-03-29 02:30");
    assert_eq!(schedule.next(None, found.at).unwrap().at, utc(3, 30, 0, 30));
}

#[test]
fn a_time_the_clock_repeats_comes_the_first_time_only() {
    let schedule = daily("02:30", &summer_time);
    let first = utc(10, 25, 0, 30);
    assert_eq!(
        came(&schedule, utc(10, 24, 12, 0), utc(10, 25, 3, 0)),
        Some(first)
    );
    let next = schedule.next(None, first).unwrap();
    assert_eq!(next.at, utc(10, 26, 1, 30));
}

#[test]
fn a_daily_time_keeps_its_local_hour_across_the_change() {
    let schedule = daily("09:00", &summer_time);
    assert_eq!(
        schedule.next(None, utc(3, 28, 12, 0)).unwrap().at,
        utc(3, 29, 7, 0)
    );
    assert_eq!(
        schedule.next(None, utc(10, 24, 12, 0)).unwrap().at,
        utc(10, 25, 8, 0)
    );
}

#[test]
fn the_next_time_is_after_the_date_already_served() {
    let schedule = daily("09:00", &none);
    let now = utc(6, 1, 8, 0);
    let today = schedule.next(None, now).unwrap();
    let tomorrow = schedule.next(Some(today.day), now).unwrap();
    assert_eq!(tomorrow.day, today.day + 1);
    // A date far ahead comes from a clock that was wrong.
    assert_eq!(schedule.next(Some(today.day + 40), now), Some(today));
}

fn store_with_time(at: &str, since: u64, paused: bool) -> (tempfile::TempDir, BotStore, String) {
    let root = tempfile::tempdir().unwrap();
    let bots = BotStore::new(root.path());
    let repo = root.path().join("app");
    std::fs::create_dir_all(&repo).unwrap();
    crate::test_support::init_repo(&repo);
    let repos = [repo.to_str().unwrap().to_string()];
    let bot = bots
        .create("coach", "Review", &repos, Default::default())
        .unwrap();
    let trigger = serde_json::from_value(serde_json::json!({
        "id": "t1",
        "on": {"event": "time", "at": at},
        "projects": "bot",
        "min_gap_secs": 0,
        "instruction": "Review",
        "round": 0,
        "since": since,
        "paused": paused,
    }))
    .unwrap();
    bots.add_trigger(&bot.id, trigger).unwrap();
    (root, bots, bot.id)
}

#[test]
fn the_clock_publishes_once_for_missed_times_and_sleeps_until_the_next() {
    let (_root, bots, id) = store_with_time("09:00", utc(6, 1, 0, 0), false);
    let now = utc(6, 5, 8, 58);
    let first = tick(&bots, 0, now, &none);
    let due: Vec<_> = first.due.iter().map(|due| (&due.bot_id, due.due)).collect();
    assert_eq!(due, [(&id, utc(6, 4, 9, 0))]);
    assert_eq!(first.wait, Some(Duration::from_secs(120)));
    assert!(tick(&bots, now, now + 60, &none).due.is_empty());
    let on_time = tick(&bots, now, utc(6, 5, 9, 0), &none);
    assert_eq!(on_time.due.len(), 1);
    assert_eq!(on_time.wait, Some(MAX_SLEEP));
}

#[test]
fn the_clock_waits_for_a_change_without_a_time_to_wait_for() {
    let (_root, bots, _) = store_with_time("09:00", 0, true);
    let tick = tick(&bots, 0, utc(6, 5, 8, 0), &none);
    assert!(tick.due.is_empty());
    assert_eq!(tick.wait, None);
}

#[test]
fn the_clock_wakes_for_a_record_or_a_bot_and_not_for_reads_or_logs() {
    let root = Path::new("/state/bots");
    let event = |kind, path: &str| notify::Event::new(kind).add_path(path.into());
    let written = notify::EventKind::Modify(notify::event::ModifyKind::Any);
    let read = notify::EventKind::Access(notify::event::AccessKind::Any);
    assert!(changes_triggers(
        root,
        &event(written, "/state/bots/b1/bot.json")
    ));
    assert!(changes_triggers(root, &event(written, "/state/bots/b1")));
    assert!(!changes_triggers(
        root,
        &event(written, "/state/bots/b1/wake.json")
    ));
    assert!(!changes_triggers(
        root,
        &event(read, "/state/bots/b1/bot.json")
    ));
}

#[test]
fn a_time_that_comes_while_a_message_goes_out_still_waits() {
    let (_root, bots, id) = store_with_time("09:00", utc(6, 1, 0, 0), false);
    let bot = bots.load(&id).unwrap();
    let mut wake = Wake::default();
    let see = |wake: &mut Wake, now| {
        wake.take_events(&bot, |trigger, from, _| {
            let look = ClockLook {
                trigger,
                bot: &bot,
                chat_dir: "/home/me".as_ref(),
                runs: &[],
                last_wake: None,
                now,
                offset_of: &none,
            };
            look.came(from)
        });
    };
    see(&mut wake, utc(6, 1, 9, 0));
    let sent = wake.due(&bot, utc(6, 1, 9, 0), "one");
    wake.start_sending(Sending {
        at: utc(6, 1, 9, 0),
        pane_id: "%1".to_string(),
        facts: Default::default(),
        maybe_typed: true,
        triggers: sent,
    });
    see(&mut wake, utc(6, 2, 9, 0));
    wake.delivered("one", None);

    let waiting = wake.due(&bot, utc(6, 2, 9, 1), "two");
    let lines: Vec<_> = waiting.iter().map(Carried::line).collect();
    assert_eq!(lines, ["trigger t1: its time came, 2026-06-02 09:00"]);
}
