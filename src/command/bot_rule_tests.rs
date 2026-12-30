use std::collections::HashMap;
use std::fs;

use clap::Parser;

use super::*;
use crate::command::bot::tests::{store_with_bot, write_foreman};
use crate::command::bots::{Windows, foremen};
use crate::command::foreman_store::State;
use crate::multiplexer::LivePaneInfo;
use crate::workflow::create::tests::TestMux;

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    action: RuleAction,
}

fn parse(args: &[&str]) -> std::result::Result<RuleAction, clap::Error> {
    Cli::try_parse_from(["rule"].iter().chain(args)).map(|cli| cli.action)
}

fn add_rule(store: &BotStore, extra: &[&str]) -> Result<Rule> {
    match parse(&[&["add", "triage", "--ask-first"], extra].concat()) {
        Ok(RuleAction::Add(args)) => add(store, Vec::new(), &args, 1_000).map(|(_, rule)| rule),
        other => panic!("{other:?}"),
    }
}

fn edit_rule(store: &BotStore, id: &str, extra: &[&str]) -> Result<Rule> {
    match parse(&[&["edit", "triage", id], extra].concat()) {
        Ok(RuleAction::Edit(args)) => edit(store, Vec::new(), &args).map(|(_, rule)| rule),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_rule_is_saved_listed_changed_and_removed() {
    let (_temp, store, bot) = store_with_bot();
    let saved = || store.load(&bot.id).unwrap().rules;
    let listed = |json| list(&store, Vec::new(), None, json).unwrap();
    assert_eq!(listed(false), "No rules.\n");
    assert_eq!(listed(true), "[]\n");

    let rule = add_rule(&store, &["gh pr merge"]).unwrap();
    assert_eq!(saved(), std::slice::from_ref(&rule));
    let text = listed(false);
    assert!(text.starts_with("triage ("), "{text}");
    assert!(
        text.contains("asks before `gh pr merge`, everywhere, added "),
        "{text}"
    );
    let rows: serde_json::Value = serde_json::from_str(&listed(true)).unwrap();
    assert_eq!(
        rows[0],
        serde_json::json!({
            "bot": "triage", "bot_id": bot.id, "id": rule.id, "answer": "ask_first",
            "covers": {"starts_with": ["gh", "pr", "merge"]}, "place": "everywhere",
            "added_at": 1_000,
        })
    );

    let project = bot.repos[0].to_str().unwrap();
    let changed = edit_rule(
        &store,
        &rule.id,
        &["--command", "gh pr close", "--project", project],
    )
    .unwrap();
    assert_eq!(
        (changed.id.as_str(), changed.added_at),
        (rule.id.as_str(), 1_000)
    );
    assert_eq!(changed.place, Place::Projects(bot.repos.clone()));
    assert_eq!(saved(), [changed]);
    let everywhere = edit_rule(&store, &rule.id, &["--all"]).unwrap();
    assert_eq!(everywhere.place, Place::Everywhere);
    assert_eq!(everywhere.covers.to_string(), "gh pr close");

    store
        .change_rules(&bot.id, |rules| bot_rules::remove(rules, &rule.id))
        .unwrap();
    assert_eq!(saved(), []);
}

#[test]
fn a_refused_rule_leaves_the_saved_ones_as_they_were() {
    let (temp, store, bot) = store_with_bot();
    let first = add_rule(&store, &["gh pr merge"]).unwrap();
    (1..bot_rules::MAX_ASK_FIRST_RULES).for_each(|n| {
        add_rule(&store, &[&format!("tool{n}")]).unwrap();
    });
    let record = || fs::read(bot.dir.join("bot.json")).unwrap();
    let before = record();
    let long = "x".repeat(bot_rules::MAX_RULE_CHARS + 1);
    let not_a_repo = temp.path().join("nowhere");
    let not_a_repo = not_a_repo.to_str().unwrap();

    assert!(add_rule(&store, &["git push"]).is_err());
    assert!(edit_rule(&store, &first.id, &["--command", &long]).is_err());
    assert!(edit_rule(&store, &first.id, &["--command", "a && b"]).is_err());
    assert!(edit_rule(&store, &first.id, &["--project", not_a_repo]).is_err());
    assert!(edit_rule(&store, "nope", &["--all"]).is_err());
    assert_eq!(record(), before);
}

#[test]
fn an_edit_needs_a_change_and_one_place() {
    assert!(parse(&["edit", "triage", "r1"]).is_err());
    assert!(parse(&["edit", "triage", "r1", "--all", "--project", "x"]).is_err());
    assert!(parse(&["add", "triage"]).is_err());
}

#[test]
fn a_foreman_has_no_rules() {
    let (temp, store, bot) = store_with_bot();
    write_foreman(temp.path(), &bot.repos[0], "loop-1", State::Stopped);
    let found = foremen(temp.path(), &Windows::fake(Some(HashMap::new()), |_| None))
        .unwrap()
        .bots;
    let name = found[0].name.clone();
    let error = chat_bot(&store, found, &name).unwrap_err();
    assert!(error.to_string().contains("is a foreman"), "{error}");
}

#[test]
fn a_chat_where_nothing_asks_says_why() {
    assert_eq!(reason(Some("claude"), || true), None);
    [
        (Some("claude"), "hook isn't installed"),
        (Some("codex"), "runs Codex"),
        (None, "can't tell"),
    ]
    .into_iter()
    .for_each(|(agent, why)| {
        let reason = reason(agent, || false).unwrap();
        assert!(reason.starts_with("Not enforced"), "{reason}");
        assert!(reason.contains(why), "{reason}");
    });
}

#[test]
fn the_running_agent_counts_before_the_configured_one() {
    let mux = TestMux::default();
    let running = ChatStatus::Running {
        pane_id: "%1".to_string(),
        old: Vec::new(),
    };
    let pane = |command: &str| LivePaneInfo {
        pid: None,
        current_command: Some(command.to_string()),
        working_dir: "/repo".into(),
        title: None,
        session: None,
        window: None,
        session_id: None,
        window_id: None,
        window_index: None,
    };
    let configured = |harness: &str| {
        let mut config = Config::default();
        config.chat.harness = Some(harness.to_string());
        config
    };
    let agent = |chat: &ChatStatus, harness| chat_agent(&mux, chat, || Ok(configured(harness)));

    ["claude", "codex"].iter().for_each(|command| {
        let mut panes = mux.live_panes.lock().unwrap();
        panes.insert("%1".to_string(), pane(command));
        drop(panes);
        assert_eq!(agent(&running, "agy").unwrap().as_deref(), Some(*command));
    });
    ["claude", "agy"].iter().for_each(|harness| {
        let found = agent(&ChatStatus::NotRunning, *harness).unwrap();
        assert_eq!(found.as_deref(), Some(*harness));
    });
}

#[test]
fn only_a_bot_with_rules_shows_them() {
    let (_temp, store, bot) = store_with_bot();
    assert_eq!(section(&bot, Some("Not enforced.")), "");
    let rule = add_rule(&store, &["gh pr merge"]).unwrap();
    let bot = store.load(&bot.id).unwrap();
    let text = section(&bot, Some("Not enforced."));
    assert!(
        text.starts_with(&format!("\nRules:\n- {}: asks before", rule.id)),
        "{text}"
    );
    assert!(text.ends_with("\nNot enforced.\n"), "{text}");
}
