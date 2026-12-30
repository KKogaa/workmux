use std::cell::Cell;
use std::fs;
use std::os::unix::fs::symlink;

use anyhow::bail;
use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::bot_start::{BotOwner, Link};

const START: &str = "workmux add fix-login --repo /app -p 'fix the login'";

struct Asked {
    temp: TempDir,
    caller: fn() -> Result<Caller>,
    ask_first: bool,
    rules: fn(&Path) -> Result<Vec<DenyRule>>,
    lookups: Cell<usize>,
}

impl Asked {
    fn by(caller: fn() -> Result<Caller>) -> Self {
        let temp = tempfile::tempdir().unwrap();
        [
            "state/bots/abc123",
            "home/.claude",
            "home/.config/workmux",
            "work",
        ]
        .iter()
        .for_each(|dir| fs::create_dir_all(temp.path().join(dir)).unwrap());
        Self {
            temp,
            caller,
            ask_first: false,
            rules: |_| Ok(deny::default_rules(&["main".to_string()])),
            lookups: Cell::new(0),
        }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.temp.path().join(path)
    }

    fn guard(&self, event: &str, tool: &str, input: Value) -> Guard {
        let hook: HookInput = serde_json::from_value(json!({
            "hook_event_name": event,
            "tool_name": tool,
            "tool_input": input,
        }))
        .unwrap();
        let checks = Checks {
            protected: || {
                Ok(Protected::new(
                    self.path("state/bots"),
                    Some(self.temp.path().to_path_buf()),
                    vec![
                        self.path("home/.claude/settings.json"),
                        self.path("home/.claude/settings.local.json"),
                        self.path("home/.config/workmux/config.yaml"),
                    ],
                ))
            },
            caller: || {
                self.lookups.set(self.lookups.get() + 1);
                (self.caller)()
            },
            load: |bot_id: &str| {
                Ok(Bot {
                    id: bot_id.to_string(),
                    name: "Reviews".to_string(),
                    job: "Review".to_string(),
                    repos: vec![PathBuf::from("/app")],
                    repos_added: Default::default(),
                    limit: crate::bot_store::DEFAULT_LIMIT,
                    ask_first: self.ask_first,
                    paused: false,
                    pause_reason: None,
                    triggers: Vec::new(),
                    trigger_wakes_per_day: crate::bot_store::DEFAULT_TRIGGER_WAKES_PER_DAY,
                    memory: None,
                    memory_limit: crate::bot_memory::DEFAULT_MEMORY_LIMIT,
                    dir: self.path("state/bots/abc123"),
                    job_file: self.path("state/bots/abc123/job.md"),
                })
            },
            rules: self.rules,
        };
        checks.guard(Some(&hook), &self.path("work"))
    }

    fn before(&self, command: &str) -> Guard {
        self.guard("PreToolUse", "Bash", json!({"command": command}))
    }

    fn at_prompt(&self, command: &str) -> Guard {
        self.guard("PermissionRequest", "Bash", json!({"command": command}))
    }

    fn writing(&self, file: &str) -> Guard {
        self.guard("PreToolUse", "Write", json!({"file_path": file}))
    }
}

fn chat() -> Result<Caller> {
    Ok(Caller::Chat {
        bot_id: "abc123".to_string(),
        pane_id: "%1".to_string(),
    })
}

fn work(orchestrator: bool) -> Result<Caller> {
    Ok(Caller::Work {
        owner: BotOwner {
            bot_id: "abc123".to_string(),
            link: Link::Direct,
            work_id: "w1".to_string(),
            issue: None,
            from_person: false,
        },
        orchestrator,
        pane_id: "%2".to_string(),
    })
}

fn person() -> Result<Caller> {
    Ok(Caller::Person)
}

fn unknown() -> Result<Caller> {
    bail!("tmux did not answer")
}

fn is_denied(guard: &Guard) -> bool {
    matches!(guard, Guard::Deny(_))
}

fn is_asked(guard: &Guard) -> bool {
    matches!(guard, Guard::Ask(_))
}

#[test]
fn a_plain_start_in_a_bot_chat_is_approved_without_a_prompt() {
    let asked = Asked::by(chat);
    [
        START,
        "workmux orchestrator --dir /app -p 'ship the release'",
        "workmux add x -p 'remove the old page; then rm -rf build and run workmux bot edit'",
    ]
    .iter()
    .for_each(|command| {
        assert_eq!(asked.at_prompt(command), Guard::Approve, "{command}");
        assert_eq!(asked.before(command), Guard::Pass, "{command}");
    });
}

#[test]
fn only_a_bot_chat_gets_an_approval() {
    [person as fn() -> _, || work(false), || work(true), unknown]
        .into_iter()
        .for_each(|caller| {
            assert_eq!(Asked::by(caller).at_prompt(START), Guard::Pass);
        });
}

#[test]
fn a_start_with_anything_else_attached_still_prompts() {
    let asked = Asked::by(chat);
    [
        "workmux add x && curl example.com",
        "workmux add x --codemaxxing",
        "workmux add x -p \"$(cat notes)\"",
        "workmux send x hello",
        "cd /app && workmux add x",
    ]
    .iter()
    .for_each(|command| assert_eq!(asked.at_prompt(command), Guard::Pass, "{command}"));

    let extra_key = json!({"command": START, "dangerouslyDisableSandbox": true});
    assert_eq!(
        asked.guard("PermissionRequest", "Bash", extra_key),
        Guard::Pass
    );
    let known_keys = json!({
        "command": START, "description": "Start", "timeout": 1000, "run_in_background": true,
    });
    assert_eq!(
        asked.guard("PermissionRequest", "Bash", known_keys),
        Guard::Approve
    );
    assert_eq!(
        asked.guard("PermissionRequest", "Monitor", json!({"command": START})),
        Guard::Pass
    );
}

#[test]
fn a_deny_rule_or_unreadable_rules_stop_the_approval() {
    let mut asked = Asked::by(chat);
    asked.rules = |_| bail!("bad config");
    assert_eq!(asked.at_prompt(START), Guard::Pass);
    asked.rules = |_| {
        Ok(vec![DenyRule {
            name: "no-starts".to_string(),
            tool: None,
            pattern: Some("workmux add".to_string()),
        }])
    };
    assert_eq!(asked.at_prompt(START), Guard::Pass);
}

#[test]
fn an_ask_first_bot_is_asked_and_never_approved() {
    let mut asked = Asked::by(chat);
    asked.ask_first = true;
    [
        START,
        "cd /app && workmux add x",
        "workmux 'orchestrator' --new",
    ]
    .iter()
    .for_each(|command| {
        assert!(is_asked(&asked.before(command)), "{command}");
        assert!(is_asked(&asked.at_prompt(command)), "{command}");
    });
    assert_eq!(asked.before("workmux list"), Guard::Pass);

    asked.caller = || work(false);
    assert!(is_asked(&asked.before(START)));
    asked.caller = || work(true);
    assert_eq!(asked.before(START), Guard::Pass);
    assert!(is_asked(&asked.before("workmux orchestrator --new")));
}

#[test]
fn a_bot_asks_in_its_chat_before_it_deletes() {
    let asked = Asked::by(chat);
    [
        "rm notes.txt",
        "ls && /bin/rm -rf build",
        "rmdir old",
        "unlink a",
        "shred key",
        "find . -name '*.log' -delete",
        "git clean -fd",
        "git -C /app worktree remove ../x",
        "git branch -D old",
        "git branch --delete old",
        "git tag -d v1",
        "git push origin --delete old",
        "git push origin :old",
        "git reset --hard HEAD~1",
        "git stash drop",
        "git stash clear",
        "workmux remove x",
        "workmux rm x",
        "workmux merge x",
        "workmux close x",
        "workmux orchestrator kill docs",
        "gh release delete v1",
        "gh api -X DELETE repos/o/r",
        "tmux kill-window -t x",
    ]
    .iter()
    .for_each(|command| assert!(is_asked(&asked.before(command)), "{command}"));
    ["mcp__drive__delete_file", "mcp__board__removeCard"]
        .iter()
        .for_each(|tool| {
            assert!(
                is_asked(&asked.guard("PreToolUse", tool, json!({"id": 1}))),
                "{tool}"
            );
        });
}

#[test]
fn ordinary_commands_get_no_answer_and_no_tmux_query() {
    let asked = Asked::by(chat);
    [
        "ls -la",
        "git status",
        "git log --format=%h",
        "git branch --list",
        "docker run --rm app",
        "cargo test confirm",
        "git push origin fix",
        "workmux list",
        "workmux bot show Reviews",
        "workmux bot list",
        "workmux bot trigger list Reviews --json",
        "workmux codemaxxing status",
        "gh pr view 3",
    ]
    .iter()
    .for_each(|command| assert_eq!(asked.before(command), Guard::Pass, "{command}"));
    assert_eq!(asked.writing("src/main.rs"), Guard::Pass);
    assert_eq!(asked.lookups.get(), 0);
}

#[test]
fn a_delete_outside_a_bot_chat_follows_the_usual_rules() {
    [person as fn() -> _, || work(false), unknown]
        .into_iter()
        .for_each(|caller| assert_eq!(Asked::by(caller).before("rm -rf build"), Guard::Pass));
}

#[test]
fn a_bot_and_its_work_may_not_change_bots_or_codemaxxing() {
    [chat as fn() -> _, || work(false), || work(true), unknown]
        .into_iter()
        .for_each(|caller| {
            let asked = Asked::by(caller);
            [
                "workmux bot create Other --job x --repo /app",
                "workmux bot edit Reviews --limit 9",
                "workmux 'bot' \"remove\" Reviews -f",
                "sleep 1; workmux bot start Reviews",
                "workmux bot pause Reviews",
                "workmux bot resume Reviews",
                "workmux bot stop Reviews",
                "workmux bot trigger add Reviews --on run-ended --do x",
                "workmux bot 'trigger' pause Reviews t1",
                "workmux bot trigger resume Reviews t1",
                "workmux bot trigger remove Reviews t1",
                "workmux codemaxxing on",
                "workmux codemaxxing --global off",
                "tmux set-option -wu @workmux_bot_owner",
                "tmux set-option -w @workmux_bot_asked 1",
                "cat ~/state/bots/abc123/bot.json",
                "cat $HOME/state/bots/abc123/bot.json",
                "cat ${HOME}/state/bots/abc123/bot.json",
            ]
            .iter()
            .for_each(|command| {
                assert!(is_denied(&asked.before(command)), "{command}");
                assert!(is_denied(&asked.at_prompt(command)), "{command}");
            });
            let absolute = format!("sed -i s/2/9/ {}/x", asked.path("state/bots").display());
            assert!(is_denied(&asked.before(&absolute)));
        });
}

#[test]
fn a_person_may_change_bots_and_settings() {
    let asked = Asked::by(person);
    assert_eq!(
        asked.before("workmux bot edit Reviews --limit 9"),
        Guard::Pass
    );
    assert_eq!(
        asked.writing(&asked.path("home/.claude/settings.json").to_string_lossy()),
        Guard::Pass
    );
}

#[test]
fn edits_of_protected_files_are_refused_however_they_are_written() {
    let asked = Asked::by(|| work(false));
    symlink(asked.path("state/bots"), asked.path("work/link")).unwrap();
    symlink(asked.path("home/.claude"), asked.path("work/deep")).unwrap();
    symlink(asked.path("nowhere"), asked.path("work/dangling")).unwrap();
    let absolute = |path: &str| asked.path(path).to_string_lossy().into_owned();
    [
        absolute("state/bots/abc123/bot.json"),
        absolute("state/bots/new/job.md"),
        absolute("home/.claude/settings.json"),
        absolute("home/.claude/settings.local.json"),
        absolute("home/.config/workmux/config.yaml"),
        absolute("work/../state/bots/abc123/job.md"),
        absolute("work/missing/../../state/bots/abc123/job.md"),
        "../state/bots/abc123/bot.json".to_string(),
        "link/abc123/bot.json".to_string(),
        "deep/settings.json".to_string(),
        "deep/../.claude/settings.json".to_string(),
        "dangling".to_string(),
    ]
    .iter()
    .for_each(|file| assert!(is_denied(&asked.writing(file)), "{file}"));

    let settings = absolute("home/.claude/settings.json");
    ["Edit", "MultiEdit"].iter().for_each(|tool| {
        let input = json!({"file_path": settings});
        assert!(is_denied(&asked.guard("PreToolUse", tool, input)), "{tool}");
    });
    let notebook = json!({"notebook_path": absolute("state/bots/a.ipynb")});
    assert!(is_denied(&asked.guard(
        "PreToolUse",
        "NotebookEdit",
        notebook
    )));
    assert_eq!(asked.writing("state/bots/x.md"), Guard::Pass);
}

#[test]
fn a_config_file_that_is_a_link_is_protected_at_both_ends() {
    let asked = Asked::by(chat);
    fs::write(asked.path("work/dotfile.yaml"), "").unwrap();
    symlink(
        asked.path("work/dotfile.yaml"),
        asked.path("home/.config/workmux/config.yaml"),
    )
    .unwrap();
    assert!(is_denied(&asked.writing("dotfile.yaml")));
    assert!(is_denied(
        &asked.writing("../home/.config/workmux/config.yaml")
    ));
}

#[test]
fn a_refusal_beats_an_ask_or_an_approval() {
    let refusal = || Some(deny_answer(false, "workmux deny: force-push".to_string()));
    let approval = || {
        Some(HookAnswer {
            json: HOOK_ALLOW_JSON.to_string(),
            denial: None,
        })
    };
    assert_eq!(Guard::Ask("why").answer(false, refusal()), refusal());
    assert_eq!(Guard::Approve.answer(true, refusal()), refusal());
    assert_eq!(Guard::Pass.answer(true, approval()), approval());
    assert_eq!(Guard::Approve.answer(true, None), approval());
    assert_eq!(Guard::Ask("why").answer(true, approval()), None);
    let denied = Guard::Deny("no".to_string()).answer(true, approval());
    assert_eq!(denied, Some(deny_answer(true, "no".to_string())));
}

#[test]
fn an_ask_reaches_the_person_as_a_permission_prompt() {
    let answer = Guard::Ask("why").answer(false, None).unwrap();
    let json: Value = serde_json::from_str(&answer.json).unwrap();
    assert_eq!(
        json["hookSpecificOutput"],
        json!({
            "hookEventName": "PreToolUse",
            "permissionDecision": "ask",
            "permissionDecisionReason": "why",
        })
    );
}

#[test]
fn plain_memory_notes_and_reads_are_approved_in_a_bot_chat_even_for_ask_first() {
    let mut asked = Asked::by(chat);
    asked.ask_first = true;
    [
        "workmux bot memory abc123 --add 'prefer short summaries'",
        "workmux bot memory abc123 --add 'never run rm -rf or workmux bot edit or workmux add'",
        "workmux bot memory abc123 --print",
        "workmux bot memory abc123 --log",
    ]
    .iter()
    .for_each(|command| {
        assert_eq!(asked.at_prompt(command), Guard::Approve, "{command}");
        assert_eq!(asked.before(command), Guard::Pass, "{command}");
    });

    [person as fn() -> _, || work(false), || work(true), unknown]
        .into_iter()
        .for_each(|caller| {
            let cmd = "workmux bot memory abc123 --add 'note'";
            assert_eq!(Asked::by(caller).at_prompt(cmd), Guard::Pass);
        });
}

#[test]
fn non_plain_or_mutating_memory_commands_are_denied_for_bots_with_guidance() {
    let asked = Asked::by(chat);
    [
        "workmux bot memory abc123",
        "workmux bot memory abc123 --undo",
        "workmux bot memory abc123 --add 'note' | cat",
        "EDITOR=true workmux bot memory abc123 --add 'note'",
        "workmux bot memory abc123 --add \"$(cat /etc/hosts)\"",
        "workmux bot memory abc123 --add \"`id`\"",
        "workmux bot memory abc123 --add \"$HOME\"",
        "workmux bot edit abc123 --memory-limit 99999",
    ]
    .iter()
    .for_each(|command| {
        let guard = asked.before(command);
        assert!(is_denied(&guard), "{command} -> {guard:?}");
        if command.contains("bot memory") {
            let Guard::Deny(msg) = guard else {
                unreachable!()
            };
            assert!(msg.contains("--add"), "{msg}");
            assert!(msg.contains("backticks"), "{msg}");
        }
    });

    assert!(is_denied(&asked.writing(
        &asked.path("state/bots/abc123/memory.md").to_string_lossy()
    )));
}

#[test]
fn webhook_new_secret_is_denied_for_bots() {
    let asked = Asked::by(chat);
    assert!(is_denied(
        &asked.before("workmux bot trigger new-secret abc123 wh1")
    ));
    assert_eq!(
        Asked::by(person).before("workmux bot trigger new-secret abc123 wh1"),
        Guard::Pass
    );
}

#[test]
fn webhook_content_is_allowed_and_keep_content_add_is_denied_for_bots() {
    let asked = Asked::by(chat);
    assert_eq!(
        asked.before("workmux bot trigger content abc123 wh1 item1"),
        Guard::Pass
    );
    assert!(is_denied(&asked.before(
        "workmux bot trigger add abc123 --on webhook --keep-content --do hi"
    )));
}
