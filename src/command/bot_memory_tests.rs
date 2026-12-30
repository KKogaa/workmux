use std::collections::HashMap;
use std::fs;
use std::num::NonZeroUsize;

use anyhow::bail;

use super::*;
use crate::bot_start::{BotOwner, Link};
use crate::bot_store::Changes;
use crate::command::bot::tests::{store_with_bot, write_foreman};
use crate::command::bots::Windows;
use crate::command::foreman_store::State;
use crate::test_support::init_repo;
use crate::workflow::create::tests::TestMux;

fn args(bot: &str) -> MemoryArgs {
    MemoryArgs {
        bot: bot.to_string(),
        print: false,
        log: false,
        add: None,
        undo: false,
    }
}

fn chat_caller(bot_id: &str) -> Result<Caller> {
    Ok(Caller::Chat {
        bot_id: bot_id.to_string(),
        pane_id: "%1".to_string(),
    })
}

fn work_caller(bot_id: &str) -> Result<Caller> {
    Ok(Caller::Work {
        owner: BotOwner {
            bot_id: bot_id.to_string(),
            link: Link::Direct,
            work_id: "w1".to_string(),
            issue: None,
            from_person: false,
        },
        orchestrator: false,
        pane_id: "%2".to_string(),
    })
}

#[test]
fn foreman_is_refused_for_memory_commands() {
    let (temp, store, _bot) = store_with_bot();
    let repo = temp.path().join("alpha");
    fs::create_dir(&repo).unwrap();
    init_repo(&repo);
    write_foreman(temp.path(), &repo, "loop-alpha", State::Stopped);
    let foremen =
        crate::command::bots::foremen(temp.path(), &Windows::fake(Some(HashMap::new()), |_| None))
            .unwrap()
            .bots;
    let mux = TestMux::default();

    let error = execute(
        &mux,
        &store,
        foremen,
        args("alpha"),
        || Ok(Caller::Person),
        |_| Ok(()),
        1,
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("foreman bot"), "{error}");
    assert!(error.contains("no memory"), "{error}");
}

#[test]
fn caller_rules_govern_add_undo_edit_print_and_log() {
    let (_temp, store, bot) = store_with_bot();
    let mux = TestMux::default();
    let add = |text: &str| MemoryArgs {
        add: Some(text.to_string()),
        ..args(&bot.name)
    };
    let undo = || MemoryArgs {
        undo: true,
        ..args(&bot.name)
    };
    let print = || MemoryArgs {
        print: true,
        ..args(&bot.name)
    };
    let log = || MemoryArgs {
        log: true,
        ..args(&bot.name)
    };

    let own = execute(
        &mux,
        &store,
        Vec::new(),
        add("from bot"),
        || chat_caller(&bot.id),
        |_| Ok(()),
        1_700_000_000,
    )
    .unwrap();
    assert!(own.contains("Saved note: - from bot"), "{own}");

    let other_bot = execute(
        &mux,
        &store,
        Vec::new(),
        add("intruder"),
        || chat_caller("other-bot"),
        |_| Ok(()),
        2,
    );
    assert!(other_bot.unwrap_err().to_string().contains("own memory"));

    let worker = execute(
        &mux,
        &store,
        Vec::new(),
        add("from worker"),
        || work_caller(&bot.id),
        |_| Ok(()),
        3,
    );
    assert!(
        worker
            .unwrap_err()
            .to_string()
            .contains("Work started by a bot")
    );

    let unknown = execute(
        &mux,
        &store,
        Vec::new(),
        add("from unknown"),
        || bail!("no tmux"),
        |_| Ok(()),
        4,
    );
    assert!(unknown.unwrap_err().to_string().contains("no tmux"));

    for blocked in [args(&bot.name), undo()] {
        let error = execute(
            &mux,
            &store,
            Vec::new(),
            blocked,
            || chat_caller(&bot.id),
            |_| Ok(()),
            5,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("Only a person"), "{error}");
    }

    let printed = execute(
        &mux,
        &store,
        Vec::new(),
        print(),
        || work_caller(&bot.id),
        |_| Ok(()),
        6,
    )
    .unwrap();
    assert_eq!(printed, "- from bot\n");

    let logged = execute(
        &mux,
        &store,
        Vec::new(),
        log(),
        || work_caller(&bot.id),
        |_| Ok(()),
        7,
    )
    .unwrap();
    assert!(
        logged.contains("bot") && logged.contains("- from bot"),
        "{logged}"
    );

    let undone = execute(
        &mux,
        &store,
        Vec::new(),
        undo(),
        || Ok(Caller::Person),
        |_| Ok(()),
        8,
    )
    .unwrap();
    assert!(undone.contains("Undid note: - from bot"), "{undone}");

    let logged_after = execute(
        &mux,
        &store,
        Vec::new(),
        log(),
        || Ok(Caller::Person),
        |_| Ok(()),
        9,
    )
    .unwrap();
    assert!(logged_after.contains("(undone)"), "{logged_after}");
}

#[test]
fn add_warns_when_crossing_limit_and_describe_formats_counts() {
    let (_temp, store, bot) = store_with_bot();
    let mux = TestMux::default();
    store
        .edit(
            &bot.id,
            Changes {
                memory_limit: NonZeroUsize::new(10),
                ..Changes::default()
            },
        )
        .unwrap();
    fs::write(bot.dir.join(MEMORY_FILE), "123456").unwrap();

    let out = execute(
        &mux,
        &store,
        Vec::new(),
        MemoryArgs {
            add: Some("abcd".to_string()),
            ..args(&bot.name)
        },
        || chat_caller(&bot.id),
        |_| Ok(()),
        10,
    )
    .unwrap();
    assert!(out.contains("over its limit"), "{out}");

    assert_eq!(format_count(0), "0");
    assert_eq!(format_count(999), "999");
    assert_eq!(format_count(1_240), "1,240");
    assert_eq!(format_count(8_000), "8,000");

    let loaded = store.load(&bot.id).unwrap();
    let line = describe_line(&loaded).unwrap();
    assert!(line.starts_with("Memory: "), "{line}");
    assert!(line.contains("of 10 characters, "), "{line}");
    assert!(line.contains("memory.md"), "{line}");
}
