use super::*;
use crate::multiplexer::LivePaneInfo;
use crate::workflow::create::tests::TestMux;
use std::sync::atomic::Ordering;

fn owner(link: Link) -> BotOwner {
    BotOwner {
        bot_id: "abc123".to_string(),
        link,
        work_id: "w1".to_string(),
    }
}

#[test]
fn an_owner_mark_reads_back_and_a_malformed_one_does_not() {
    [Link::Direct, Link::Orchestrator]
        .map(owner)
        .into_iter()
        .for_each(|owner| assert_eq!(BotOwner::decode(&owner.encode()), Some(owner)));

    [
        "",
        "abc123",
        "abc123:direct",
        "abc123:direct:",
        ":direct:w1",
        "abc123:other:w1",
        "../x:direct:w1",
        "abc123:direct:w1:more",
    ]
    .into_iter()
    .for_each(|value| assert_eq!(BotOwner::decode(value), None, "{value}"));
}

#[test]
fn one_unreadable_mark_makes_the_whole_answer_unknown() {
    let mux = TestMux::default();
    mux.set_window_bot_owner("%1", &owner(Link::Direct))
        .unwrap();
    assert_eq!(owned_panes(&mux).unwrap().len(), 1);

    mux.bot_owners
        .lock()
        .unwrap()
        .insert("%2".to_string(), "garbage".to_string());

    assert!(owned_panes(&mux).is_err());
}

fn at(mux: &TestMux, process_pane: Option<&str>, variable: Option<&str>) {
    *mux.current_pane.lock().unwrap() = variable.map(str::to_string);
    *mux.live_panes.lock().unwrap() = process_pane
        .map(|pane_id| (pane_id.to_string(), this_process_pane()))
        .into_iter()
        .collect();
}

fn this_process_pane() -> LivePaneInfo {
    LivePaneInfo {
        pid: Some(std::process::id()),
        ..live_pane("claude")
    }
}

fn live_pane(command: &str) -> LivePaneInfo {
    LivePaneInfo {
        pid: None,
        current_command: Some(command.to_string()),
        working_dir: "/repo".into(),
        title: None,
        session: None,
        window: None,
        session_id: None,
        window_id: None,
        window_index: None,
    }
}

fn mux_with_two_bots() -> TestMux {
    let mux = TestMux::default();
    mux.set_pane_bot_chat("%chat", "abc123", None).unwrap();
    mux.set_window_bot_owner("%worker", &owner(Link::Orchestrator))
        .unwrap();
    mux.set_window_bot_owner("%orch", &owner(Link::Direct))
        .unwrap();
    mux.set_window_orchestrator_id("%orch", "orch-1").unwrap();
    mux.set_pane_bot_chat("%other", "def456", None).unwrap();
    mux
}

#[test]
fn the_caller_is_found_by_process_or_by_variable() {
    let mux = mux_with_two_bots();
    let chat = Caller::Chat {
        bot_id: "abc123".to_string(),
        pane_id: "%chat".to_string(),
    };
    let work = |pane_id: &str, link, orchestrator| Caller::Work {
        owner: owner(link),
        orchestrator,
        pane_id: pane_id.to_string(),
    };
    [
        (None, None, Caller::Person),
        (Some("%mine"), Some("%mine"), Caller::Person),
        (Some("%chat"), None, chat.clone()),
        (None, Some("%chat"), chat.clone()),
        (Some("%chat"), Some("%mine"), chat.clone()),
        (Some("%chat"), Some("%orch"), chat),
        (
            Some("%worker"),
            Some("%worker"),
            work("%worker", Link::Orchestrator, false),
        ),
        (Some("%orch"), None, work("%orch", Link::Direct, true)),
    ]
    .into_iter()
    .for_each(|(process, variable, expected)| {
        at(&mux, process, variable);
        assert_eq!(caller(&mux).unwrap(), expected, "{process:?} {variable:?}");
    });
}

#[test]
fn an_unclear_caller_is_refused() {
    let mux = mux_with_two_bots();
    at(&mux, Some("%chat"), Some("%other"));
    assert!(caller(&mux).is_err());

    let mark = |value: &str| {
        let mut marks = mux.bot_owners.lock().unwrap();
        marks.insert("%worker".to_string(), value.to_string());
    };
    mark("garbage");
    at(&mux, Some("%worker"), None);
    assert!(caller(&mux).is_err());
    at(&mux, None, None);
    assert_eq!(caller(&mux).unwrap(), Caller::Person);

    mux.fail_bot_query.store(true, Ordering::SeqCst);
    assert!(caller(&mux).is_err());
}

#[test]
fn only_a_person_passes_where_bots_are_refused() {
    let mux = mux_with_two_bots();
    ["%chat", "%worker", "%orch"]
        .into_iter()
        .for_each(|pane_id| {
            at(&mux, Some(pane_id), None);
            assert_eq!(
                refuse_bots(&mux, "change bots").unwrap_err().to_string(),
                "Only a person can change bots. Ask them to run this in their own terminal."
            );
        });

    at(&mux, None, None);
    refuse_bots(&mux, "change bots").unwrap();
}
