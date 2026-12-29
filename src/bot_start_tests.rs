use super::*;
use crate::workflow::create::tests::TestMux;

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
