use super::*;

const SERVER: &str = "boot";

fn work(id: &str, state: Option<AgentStatus>, since: u64) -> BotWork {
    BotWork {
        id: id.to_string(),
        kind: Kind::Worker,
        window: format!("window-{id}"),
        pane_id: format!("%{id}"),
        dir: "/repo".into(),
        state,
        since: state.map(|_| since),
        runs: true,
        through_orchestrator: false,
        issue: None,
    }
}

fn exited(id: &str, state: Option<AgentStatus>, since: u64) -> BotWork {
    BotWork {
        runs: false,
        ..work(id, state, since)
    }
}

fn see(wake: &mut Wake, works: &[BotWork]) {
    see_at(wake, works, SERVER, 1_000);
}

fn see_at(wake: &mut Wake, works: &[BotWork], server: &str, now: u64) {
    wake.observe(&View { works, server, now });
}

fn whats(wake: &Wake) -> Vec<What> {
    wake.news().values().map(|outcome| outcome.what).collect()
}

fn facts(wake: &Wake, mark: &str) -> Facts {
    wake.news()
        .into_iter()
        .map(|(id, outcome)| {
            let mark = mark.to_string();
            (id, Fact { outcome, mark })
        })
        .collect()
}

fn tell(wake: &mut Wake, mark: &str) {
    wake.start_sending(1_000, "%chat", facts(wake, mark));
    wake.delivered();
}

fn message(wake: &Wake) -> String {
    wake.message(&facts(wake, ""))
}

#[test]
fn each_change_of_work_becomes_its_own_news() {
    use AgentStatus::{Check, Done, Waiting, Working};
    for (seen, expected) in [
        (work("1", Some(Done), 5), Some(What::Finished)),
        (work("1", Some(Waiting), 5), Some(What::NeedsAnswer)),
        (work("1", Some(Check), 5), Some(What::AtLimit)),
        (work("1", Some(Working), 5), None),
        (work("1", None, 0), None),
        (exited("1", Some(Working), 5), Some(What::Exited)),
        (exited("1", Some(Waiting), 5), Some(What::Exited)),
        (exited("1", None, 0), Some(What::Exited)),
        (exited("1", Some(Done), 5), Some(What::Finished)),
    ] {
        let mut wake = Wake::default();
        see(&mut wake, std::slice::from_ref(&seen));
        assert_eq!(whats(&wake).first().copied(), expected, "{seen:?}");
    }
}

#[test]
fn the_same_outcome_is_told_once_and_a_new_turn_is_news_again() {
    let mut wake = Wake::default();
    let done = [work("1", Some(AgentStatus::Done), 5)];
    see(&mut wake, &done);
    tell(&mut wake, "");
    see(&mut wake, &done);
    assert!(wake.news().is_empty());

    see(&mut wake, &[work("1", Some(AgentStatus::Working), 6)]);
    assert!(wake.news().is_empty());
    see(&mut wake, &[work("1", Some(AgentStatus::Done), 7)]);
    assert_eq!(whats(&wake), [What::Finished]);
}

#[test]
fn an_agent_that_exits_after_it_finished_did_not_fail() {
    let mut wake = Wake::default();
    see(&mut wake, &[work("1", Some(AgentStatus::Done), 5)]);
    tell(&mut wake, "");
    see(&mut wake, &[exited("1", Some(AgentStatus::Done), 5)]);
    see(&mut wake, &[exited("1", None, 0)]);
    assert!(wake.news().is_empty());
}

#[test]
fn several_changes_become_the_latest_state_of_each_work() {
    let mut wake = Wake::default();
    see(&mut wake, &[work("1", Some(AgentStatus::Waiting), 5)]);
    see(
        &mut wake,
        &[
            work("1", Some(AgentStatus::Done), 6),
            work("2", Some(AgentStatus::Waiting), 6),
        ],
    );
    assert_eq!(whats(&wake), [What::Finished, What::NeedsAnswer]);
}

#[test]
fn work_that_changes_during_a_send_stays_news() {
    let mut wake = Wake::default();
    see(&mut wake, &[work("1", Some(AgentStatus::Waiting), 5)]);
    wake.start_sending(1_000, "%chat", facts(&wake, ""));
    see(&mut wake, &[work("1", Some(AgentStatus::Done), 6)]);
    wake.delivered();
    assert_eq!(whats(&wake), [What::Finished]);
}

#[test]
fn a_closed_window_is_told_once_and_then_forgotten() {
    let mut wake = Wake::default();
    see(&mut wake, &[work("1", Some(AgentStatus::Working), 5)]);
    see(&mut wake, &[]);
    assert_eq!(whats(&wake), [What::Closed]);
    tell(&mut wake, "");
    assert!(!wake.has_work());
}

#[test]
fn a_new_tmux_server_gives_work_time_to_come_back() {
    let other = "other-boot";
    let mut wake = Wake::default();
    see(&mut wake, &[work("1", Some(AgentStatus::Waiting), 5)]);

    see_at(&mut wake, &[], other, 2_000);
    assert_eq!(whats(&wake), [What::NeedsAnswer]);
    see_at(&mut wake, &[], other, 2_000 + RESTORE_GRACE_SECS - 1);
    assert_eq!(whats(&wake), [What::NeedsAnswer]);

    let mut late = wake.clone();
    see_at(&mut late, &[], other, 2_000 + RESTORE_GRACE_SECS);
    assert_eq!(whats(&late), [What::Closed]);

    see_at(&mut wake, &[work("1", None, 0)], other, 2_100);
    assert_eq!(whats(&wake), [What::NeedsAnswer]);
    tell(&mut wake, "");
    see_at(&mut wake, &[work("1", None, 0)], other, 2_200);
    assert!(wake.news().is_empty());
}

#[test]
fn work_that_opens_again_is_no_longer_closed() {
    let mut wake = Wake::default();
    see(&mut wake, &[work("1", None, 0)]);
    see(&mut wake, &[]);
    see(&mut wake, &[work("1", None, 0)]);
    assert!(wake.news().is_empty());
}

#[test]
fn an_orchestrators_own_workers_are_not_the_bots_news() {
    let mut wake = Wake::default();
    let indirect = BotWork {
        through_orchestrator: true,
        ..work("1", Some(AgentStatus::Done), 5)
    };
    see(&mut wake, &[indirect]);
    assert!(!wake.has_work());
}

#[test]
fn the_message_says_which_work_and_what_happened() {
    let mut wake = Wake::default();
    let with_issue = BotWork {
        window: "fix-login".to_string(),
        issue: Some("acme/app#42".parse().unwrap()),
        ..work("1", Some(AgentStatus::Done), 5)
    };
    let orchestrator = BotWork {
        window: "billing".to_string(),
        kind: Kind::Orchestrator,
        ..work("2", Some(AgentStatus::Waiting), 5)
    };
    see(&mut wake, &[with_issue, orchestrator]);
    assert_eq!(
        message(&wake),
        "workmux update, sent by workmux and not by a person:\n\
         - fix-login (worker, acme/app#42 https://github.com/acme/app/issues/42) finished its turn\n\
         - billing (orchestrator) needs an answer\n\
         Look at each one and go on with what you were asked to do."
    );
}

#[test]
fn a_window_name_cannot_add_lines_or_words_to_the_message() {
    let mut wake = Wake::default();
    let hostile = BotWork {
        window: format!("a\n- $(rm) `b`{}", "x".repeat(100)),
        ..work("1", Some(AgentStatus::Done), 5)
    };
    see(&mut wake, &[hostile]);
    let message = message(&wake);
    let line = message.lines().nth(1).unwrap();
    assert_eq!(message.lines().count(), 3);
    let name = line.strip_prefix("- ").unwrap().split(' ').next().unwrap();
    assert!(name.starts_with("a-----rm---b-x"), "{name}");
    assert_eq!(name.chars().count(), MAX_NAME_CHARS);
}

fn finish_again(wake: &mut Wake, turn: u64) {
    see(wake, &[work("1", Some(AgentStatus::Working), turn * 2)]);
    see(wake, &[work("1", Some(AgentStatus::Done), turn * 2 + 1)]);
}

fn finish_and_tell(wake: &mut Wake, turn: u64, mark: &str) {
    finish_again(wake, turn);
    assert_eq!(wake.stuck(&facts(wake, mark)), None, "turn {turn}");
    tell(wake, mark);
}

fn at_the_limit() -> Wake {
    let mut wake = Wake::default();
    (0..u64::from(WAKE_LIMIT)).for_each(|turn| finish_and_tell(&mut wake, turn, "same"));
    finish_again(&mut wake, 50);
    wake
}

#[test]
fn the_same_wake_without_progress_reaches_a_limit() {
    let wake = at_the_limit();
    assert_eq!(
        wake.stuck(&facts(&wake, "same")).unwrap(),
        "window-1 finished 5 times in a row and nothing changed in its folder"
    );
    assert_eq!(wake.stuck(&facts(&wake, "changed")), None);
}

#[test]
fn progress_or_a_resume_starts_the_count_again() {
    let mut progress = at_the_limit();
    tell(&mut progress, "changed");
    finish_and_tell(&mut progress, 60, "same");
    finish_and_tell(&mut progress, 61, "same");

    let mut resumed = at_the_limit();
    resumed.note_paused(true);
    assert!(resumed.stuck(&facts(&resumed, "same")).is_some());
    resumed.note_paused(false);
    assert_eq!(resumed.stuck(&facts(&resumed, "same")), None);
    assert_eq!(whats(&resumed), [What::Finished]);
}

#[test]
fn saved_news_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(Wake::load(dir.path()).unwrap(), Wake::default());

    let mut wake = Wake::default();
    see(&mut wake, &[work("1", Some(AgentStatus::Done), 5)]);
    wake.start_sending(1_000, "%chat", facts(&wake, "mark"));
    wake.save(dir.path()).unwrap();
    assert_eq!(Wake::load(dir.path()).unwrap(), wake);

    fs::write(dir.path().join(WAKE_FILE), "{").unwrap();
    assert!(Wake::load(dir.path()).is_err());
}

#[test]
fn news_that_was_not_delivered_stays() {
    let mut wake = Wake::default();
    see(&mut wake, &[work("1", Some(AgentStatus::Done), 5)]);
    wake.start_sending(1_000, "%chat", facts(&wake, ""));
    wake.not_delivered();
    assert!(wake.sending().is_none());
    assert_eq!(whats(&wake), [What::Finished]);
}

#[test]
fn a_wake_saved_without_the_new_key_loads_and_does_not_gain_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(WAKE_FILE);
    let saved = r#"{"v":1,"works":{},"sending":null,"was_paused":true}"#;
    fs::write(&path, saved).unwrap();

    let wake = Wake::load(dir.path()).unwrap();
    assert!(!wake.last_update_asked());
    assert_eq!(serde_json::to_string(&wake).unwrap(), saved);
}
