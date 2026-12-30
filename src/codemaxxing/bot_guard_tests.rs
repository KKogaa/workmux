use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::symlink;

use anyhow::{bail, ensure};
use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::bot_rules::Place;
use crate::bot_rules::tests::{allow_rule, rule};
use crate::bot_start::{BotOwner, Link};

const START: &str = "workmux add fix-login --repo /app -p 'fix the login'";

struct Asked {
    temp: TempDir,
    caller: fn() -> Result<Caller>,
    ask_first: bool,
    rules: fn(&Path) -> Result<Vec<DenyRule>>,
    bot_rules: RefCell<Vec<Rule>>,
    rules_unreadable: bool,
    lookups: Cell<usize>,
    log: RefCell<Vec<String>>,
    log_fails: bool,
    folder: &'static str,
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
            bot_rules: RefCell::default(),
            rules_unreadable: false,
            lookups: Cell::new(0),
            log: RefCell::default(),
            log_fails: false,
            folder: "work",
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
                ensure!(!self.rules_unreadable, "damaged");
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
                    rules: self.bot_rules.borrow().clone(),
                    trigger_wakes_per_day: crate::bot_store::DEFAULT_TRIGGER_WAKES_PER_DAY,
                    memory: None,
                    memory_limit: crate::bot_memory::DEFAULT_MEMORY_LIMIT,
                    dir: self.path("state/bots/abc123"),
                    job_file: self.path("state/bots/abc123/job.md"),
                })
            },
            rules: self.rules,
            bot_rules: || {
                ensure!(!self.rules_unreadable, "damaged");
                Ok(self.bot_rules.borrow().clone())
            },
            log: |bot: &Bot, reason: String| {
                ensure!(!self.log_fails, "disk is full");
                self.log.borrow_mut().push(format!("{}: {reason}", bot.id));
                Ok(())
            },
            tmux: || Tmux {
                server: PathBuf::from("/tmp/tmux-1000/default"),
                free_panes: Default::default(),
            },
        };
        checks.guard(Some(&hook), &self.path(self.folder))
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
fn a_bot_and_its_work_may_not_press_the_persons_buttons() {
    [chat as fn() -> _, || work(false), || work(true), unknown]
        .into_iter()
        .for_each(|caller| {
            let asked = Asked::by(caller);
            let message = |command: &str| match asked.before(command) {
                Guard::Deny(message) => message,
                other => panic!("{command}: {other:?}"),
            };
            let told = |command: &str, words: &str| {
                asked.at_prompt(command) == asked.before(command)
                    && (caller().is_err() || message(command).contains(words))
            };
            assert!(told("tmux send-keys -t %1 a", "workmux send"));
            assert!(told("workmux web --detach", "workmux web status"));
            assert_eq!(asked.before("tmux -L my-test send-keys a"), Guard::Pass);
            assert_eq!(asked.before("workmux web stop"), Guard::Pass);
        });
    let person = Asked::by(person);
    assert_eq!(person.before("tmux send-keys -t %1 a"), Guard::Pass);
    assert_eq!(person.before("workmux web"), Guard::Pass);
}

#[test]
fn a_bot_may_not_read_the_link_of_the_web_panel() {
    let asked = Asked::by(chat);
    fs::write(asked.path("state/web.json"), "{}").unwrap();
    let full = format!("cat {}", asked.path("state/web.json").display());
    [
        full.as_str(),
        "cat ../state/web.json",
        "jq -r .token ~/state/web.json",
        "jq -r .token < ../state/web.json",
        "cd ../state && cat web.json",
        "cat \"$XDG_STATE_HOME/web.json\"",
        "cat ../state/*.json",
        "grep -r token ../state",
        "grep -r token ..",
        "cd ../state && grep -r token",
        "cd ../state && grep -nR -A 3 token",
        "cd ../state && rg token",
        "cd ../state && find -name '*.json' -exec cat {} +",
        "bash -c 'cd ../state && rg token'",
        "python3 -c \"open('$HOME/state/web.json')\"",
        "echo '{}' > ../state/web.json",
        "bash -c 'cat ../state/web.json'",
    ]
    .iter()
    .for_each(|command| assert!(is_denied(&asked.before(command)), "{command}"));
    let tool = |tool: &str, input: Value| is_denied(&asked.guard("PreToolUse", tool, input));
    assert!(tool("Read", json!({"file_path": "../state/web.json"})));
    assert!(tool("Write", json!({"file_path": "../state/web.json"})));
    assert!(tool(
        "Grep",
        json!({"pattern": "token", "path": "../state"})
    ));

    fs::write(asked.path("work/web.json"), "{}").unwrap();
    fs::write(asked.path("state/log.txt"), "").unwrap();
    [
        "cat web.json",
        "ls ../state",
        "cat ../state/log.txt",
        "rg web.json",
        "grep -r token .",
        "cd ../state && rg token log.txt",
        "cd ../state && grep token log.txt",
        "find .. -name '*.md'",
    ]
    .iter()
    .for_each(|command| assert_eq!(asked.before(command), Guard::Pass, "{command}"));
    assert!(!tool("Read", json!({"file_path": "web.json"})));
    assert!(!tool("Grep", json!({"pattern": "token"})));
}

#[test]
fn a_search_is_judged_by_the_folder_it_runs_in() {
    let mut asked = Asked::by(chat);
    asked.folder = "";
    fs::write(asked.path("state/web.json"), "{}").unwrap();
    fs::create_dir_all(asked.path("work/src")).unwrap();
    [
        "cd work && rg TODO",
        "cd ~/work && rg TODO src",
        "cd work && grep -rn TODO .",
        "cd ~/work && find . -name '*.rs' -exec wc -l {} +",
        "cd \"$REPO\" && rg TODO",
        "gh pr list | rg fix",
        "bash -c 'gh pr list | rg fix'",
        "rg fix < work/notes.md",
        "git ls-files | xargs grep -rn TODO",
        "rg TODO work",
        "for dir in a b; do rg TODO ~/code/$dir; done",
        "rg / work",
        "grep -rn '$HOME' work",
        "rg -e '~/' work",
        "rg --regexp '~/' work",
        "rg -e'~/' work",
        "rg --files",
        "rg TODO work/*",
        "which rg",
        "command -v rg",
        "git commit -m 'fix grep -r'",
    ]
    .iter()
    .for_each(|command| assert_eq!(asked.before(command), Guard::Pass, "{command}"));
    [
        "rg token",
        "rg token ~",
        "timeout 5 rg token",
        "grep -r token",
        "echo x | grep -r token",
        "grep -r --regexp=token state",
        "grep -re token state",
        "rg token *",
        "grep -r token ~/st*",
        "grep -r token ~/st*/",
        "cd work && rg token ..",
        "cd work && cd ../state && rg token | head",
        "find state -name '*.json' -exec cat {} +",
        "find -L state -exec cat {} +",
        "false || rg token",
        "bash -c 'false || rg token'",
    ]
    .iter()
    .for_each(|command| assert!(is_denied(&asked.before(command)), "{command}"));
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
    assert_eq!(Guard::Ask("why".into()).answer(false, refusal()), refusal());
    assert_eq!(Guard::Approve.answer(true, refusal()), refusal());
    assert_eq!(Guard::Pass.answer(true, approval()), approval());
    assert_eq!(Guard::Approve.answer(true, None), approval());
    assert_eq!(Guard::Ask("why".into()).answer(true, approval()), None);
    let denied = Guard::Deny("no".to_string()).answer(true, approval());
    assert_eq!(denied, Some(deny_answer(true, "no".to_string())));
}

#[test]
fn an_ask_reaches_the_person_as_a_permission_prompt() {
    let answer = Guard::Ask("why".into()).answer(false, None).unwrap();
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

fn with_rule(caller: fn() -> Result<Caller>, text: &str) -> Asked {
    let asked = Asked::by(caller);
    asked
        .bot_rules
        .borrow_mut()
        .push(rule(text, Place::Everywhere));
    asked
}

#[test]
fn a_rule_asks_in_the_bot_chat_and_names_itself() {
    let asked = with_rule(chat, "gh pr merge");
    let Guard::Ask(reason) = asked.before("git status && gh pr merge 1") else {
        panic!("the rule matches");
    };
    assert!(reason.contains("gh pr merge"), "{reason}");
    assert!(is_asked(&asked.guard(
        "PreToolUse",
        "Monitor",
        json!({"command": "gh pr merge 1"})
    )));
    assert!(is_asked(&asked.before("gh pr $VERB")));
    assert_eq!(asked.before("gh pr list"), Guard::Pass);
}

#[test]
fn a_rule_leaves_people_and_the_agents_a_bot_started_alone() {
    [person as fn() -> _, || work(false), || work(true)]
        .into_iter()
        .for_each(|caller| {
            let asked = with_rule(caller, "gh pr merge");
            assert_eq!(asked.before("gh pr merge 1"), Guard::Pass);
            assert_eq!(asked.before("echo $HOME"), Guard::Pass);
        });
}

#[test]
fn a_rule_beats_the_start_and_the_note_a_bot_may_do_unasked() {
    [
        ("workmux add", START),
        (
            "workmux bot memory",
            "workmux bot memory abc123 --add 'note'",
        ),
    ]
    .iter()
    .for_each(|(text, command)| {
        assert_eq!(Asked::by(chat).at_prompt(command), Guard::Approve);
        let asked = with_rule(chat, text);
        assert!(is_asked(&asked.before(command)), "{command}");
        let at_prompt = asked.at_prompt(command);
        assert!(is_asked(&at_prompt), "{command}");
        let codemaxxing = HookAnswer {
            json: HOOK_ALLOW_JSON.to_string(),
            denial: None,
        };
        assert_eq!(at_prompt.answer(true, Some(codemaxxing)), None);
    });
}

#[test]
fn a_rule_saved_while_the_chat_is_open_holds_for_the_next_command() {
    let asked = with_rule(chat, "gh pr close");
    assert_eq!(asked.before("gh pr merge 1"), Guard::Pass);
    *asked.bot_rules.borrow_mut() = vec![rule("gh pr merge", Place::Everywhere)];
    assert!(is_asked(&asked.before("gh pr merge 1")));
}

#[test]
fn doubt_about_the_rules_or_the_caller_asks() {
    let unknown_caller = with_rule(unknown, "gh pr merge");
    assert!(is_asked(&unknown_caller.before("gh pr merge 1")));
    assert_eq!(unknown_caller.before("gh pr list"), Guard::Pass);

    let mut damaged = Asked::by(chat);
    damaged.rules_unreadable = true;
    assert!(is_asked(&damaged.before("gh pr list")));
    let mut damaged = Asked::by(person);
    damaged.rules_unreadable = true;
    assert_eq!(damaged.before("gh pr list"), Guard::Pass);
}

#[test]
fn only_a_person_may_change_rules() {
    let changes = [
        "workmux bot rule add abc123 --ask-first 'gh pr merge'",
        "workmux bot rule edit abc123 r1 --all",
        "workmux bot rule remove abc123 r1",
        "workmux 'bot' \"rule\" remove abc123 r1",
        "cd x && workmux bot rule remove other r1",
    ];
    [chat as fn() -> _, || work(false), || work(true), unknown]
        .into_iter()
        .for_each(|caller| {
            let asked = Asked::by(caller);
            changes
                .iter()
                .for_each(|command| assert!(is_denied(&asked.before(command)), "{command}"));
        });
    assert_eq!(
        Asked::by(chat).before("workmux bot rule list abc123"),
        Guard::Pass
    );
}

#[test]
fn a_shell_write_to_a_protected_file_is_refused_however_the_path_is_written() {
    let asked = Asked::by(chat);
    [
        "home/.claude/settings.json",
        "home/.config/workmux/config.yaml",
        "state/bots/abc123/bot.json",
    ]
    .iter()
    .for_each(|file| fs::write(asked.path(file), "{}").unwrap());
    let written = asked.path("state/bots/abc123/bot.json");
    [
        format!("echo x > {}", written.display()),
        "echo x > ../state/bots/abc123/bot.json".to_string(),
        "echo x >> ~/state/bots/abc123/bot.json".to_string(),
        "echo x > \"$HOME/state/bots/abc123/bot.json\"".to_string(),
        "echo x > ${HOME}/state/../state/bots/abc123/bot.json".to_string(),
        "cd ../state && echo x > bots/abc123/bot.json".to_string(),
        "cd .. && cd state/bots && echo x > abc123/bot.json".to_string(),
        "cp new.json ../state/bots/abc123/bot.json".to_string(),
        "dd if=new.json of=../state/bots/abc123/bot.json".to_string(),
        "python3 -c \"open('../state/bots/abc123/bot.json', 'w')\"".to_string(),
        "(cp new.json ../state/bots/abc123/bot.json)".to_string(),
        "sed -i s/a/b/ ../home/.claude/settings.json".to_string(),
        "echo '{}' > ~/home/.claude/settings.json".to_string(),
        "cat new.json > ../home/.claude/settings.local.json".to_string(),
        "cp other/settings.json ../home/.claude".to_string(),
        "cd ../home/.config/workmux && cp /tmp/config.yaml .".to_string(),
        "tee ../home/.config/workmux/config.yaml".to_string(),
        "(cd ../state && echo x > bots/abc123/bot.json)".to_string(),
        "cd ../state && echo x > bots/abc123/bot.json &".to_string(),
        "# note\ncd ../state && echo x > bots/abc123/bot.json".to_string(),
        "cd -- ../state && echo x > bots/abc123/bot.json".to_string(),
        "cd -P ../state && echo x > bots/abc123/bot.json".to_string(),
        "sh -c 'cd ../state && echo x > bots/abc123/bot.json'".to_string(),
        "bash <<'EOF'\ncd ../state\necho x > bots/abc123/bot.json\nEOF".to_string(),
        "if true; then cd ../state; echo x >bots/abc123/bot.json; fi".to_string(),
        "(echo x > ../home/.claude/settings.json)".to_string(),
        "(cd ../home/.claude && cp /tmp/new settings.json) &".to_string(),
        "echo x > ../state/bots/abc123/bot.json # cd".to_string(),
        "cd ../state && echo x > bots/abc123/bot.json # then cd back".to_string(),
        "cd ../state && workmux run x -- sh -c 'echo x > bots/abc123/bot.json'".to_string(),
        "cd ../state && find . -exec sh -c 'echo x > bots/abc123/bot.json' ';'".to_string(),
        "workmux run x -- sh -c 'cd ../state && echo x > bots/abc123/bot.json'".to_string(),
    ]
    .iter()
    .for_each(|command| assert!(is_denied(&asked.before(command)), "{command}"));
}

#[test]
fn reading_settings_and_writing_other_files_goes_on_as_before() {
    let asked = Asked::by(chat);
    fs::write(asked.path("home/.claude/settings.json"), "{}").unwrap();
    [
        "cat ../home/.claude/settings.json",
        "jq .hooks ~/home/.claude/settings.json > hooks.json",
        "ls ../home/.claude",
        "echo x > settings.json",
        "cp ../state/log.txt .",
        "git commit -m 'Save rules in state/bots and .claude/settings.json'",
        "cargo test --bin workmux and/or",
        "(cat ../home/.claude/settings.json)",
        "for i in 1 2; do cat ../home/.claude/settings.json; done",
        "(cd ../home && ls .claude) &",
        "git commit -m \"$(cat <<'EOF'\nfix: keep it\n\nIt's in ../home/.claude/settings.json (see there).\nEOF\n)\"",
    ]
    .iter()
    .for_each(|command| assert_eq!(asked.before(command), Guard::Pass, "{command}"));
}

fn with_allow_rule(caller: fn() -> Result<Caller>, text: &str) -> Asked {
    let asked = Asked::by(caller);
    let rule = allow_rule(text, Place::Everywhere);
    asked.bot_rules.borrow_mut().push(rule);
    asked
}

#[test]
fn an_allow_rule_answers_the_prompt_and_the_log_names_it() {
    let asked = with_allow_rule(chat, "gh issue view");
    assert_eq!(asked.before("gh issue view 5"), Guard::Pass);
    assert_eq!(*asked.log.borrow(), Vec::<String>::new());
    assert_eq!(asked.at_prompt("gh issue view 5"), Guard::Approve);
    assert_eq!(
        *asked.log.borrow(),
        ["abc123: Allowed by rule gh-issue-view: gh issue view"]
    );
    [
        "gh issue list",
        "gh issue view 5 | cat",
        "gh issue view 5 > out",
        "gh issue view $N",
        "gh issue view 5 && ls",
    ]
    .iter()
    .for_each(|command| assert_eq!(asked.at_prompt(command), Guard::Pass, "{command}"));
    assert_eq!(asked.log.borrow().len(), 1);
}

#[test]
fn an_allow_rule_holds_only_in_the_bots_own_chat() {
    [person as fn() -> _, || work(false), || work(true), unknown]
        .into_iter()
        .for_each(|caller| {
            let asked = with_allow_rule(caller, "gh issue view");
            assert_eq!(asked.at_prompt("gh issue view 5"), Guard::Pass);
            assert_eq!(*asked.log.borrow(), Vec::<String>::new());
        });
}

#[test]
fn an_approval_that_cannot_be_logged_or_judged_is_no_approval() {
    let mut asked = with_allow_rule(chat, "gh issue view");
    asked.log_fails = true;
    assert_eq!(asked.at_prompt("gh issue view 5"), Guard::Pass);
    asked.log_fails = false;
    asked.rules = |_| bail!("bad config");
    assert_eq!(asked.at_prompt("gh issue view 5"), Guard::Pass);
    asked.rules = |_| Ok(Vec::new());
    asked.rules_unreadable = true;
    assert_ne!(asked.at_prompt("gh issue view 5"), Guard::Approve);
}

#[test]
fn an_allow_rule_never_beats_an_ask_or_a_refusal() {
    let asked = with_allow_rule(chat, "gh issue view");
    asked
        .bot_rules
        .borrow_mut()
        .push(rule("gh issue", Place::Everywhere));
    assert!(is_asked(&asked.before("gh issue view 5")));
    assert!(is_asked(&asked.at_prompt("gh issue view 5")));

    [
        ("rm", "rm x"),
        ("gh", "gh issue delete 5"),
        ("git", "git branch -D x"),
    ]
    .iter()
    .for_each(|(text, command)| {
        let asked = with_allow_rule(chat, text);
        assert!(is_asked(&asked.at_prompt(command)), "{command}");
    });
    [
        ("workmux", "workmux bot rule add abc123 --always-allow ls"),
        ("workmux", "workmux codemaxxing off"),
        ("cp", "cp x ../state/bots/abc123/bot.json"),
    ]
    .iter()
    .for_each(|(text, command)| {
        let asked = with_allow_rule(chat, text);
        assert!(is_denied(&asked.at_prompt(command)), "{command}");
    });
    let mut refused = with_allow_rule(chat, "gh pr merge");
    refused.rules = |_| {
        Ok(vec![DenyRule {
            name: "no-merge".to_string(),
            tool: None,
            pattern: Some("gh pr merge".to_string()),
        }])
    };
    assert_eq!(refused.at_prompt("gh pr merge 1"), Guard::Pass);
    assert_eq!(*refused.log.borrow(), Vec::<String>::new());
}

#[test]
fn an_ask_first_bot_asks_before_a_start_that_a_rule_allows() {
    let mut asked = with_allow_rule(chat, "workmux add");
    asked.ask_first = true;
    [
        START,
        "work\"mux\" add x -b -p hi",
        "'workmux' add x -b -p hi",
        "work\\mux add x -b -p hi",
    ]
    .iter()
    .for_each(|command| {
        assert!(is_asked(&asked.before(command)), "{command}");
        assert!(is_asked(&asked.at_prompt(command)), "{command}");
    });
}

#[test]
fn an_ask_first_bot_adds_files_and_packages_without_a_question() {
    [chat, || work(false)].into_iter().for_each(|caller| {
        let mut asked = Asked::by(caller);
        asked.ask_first = true;
        ["git add src/main.rs", "cargo add serde"]
            .iter()
            .for_each(|command| {
                assert_eq!(asked.before(command), Guard::Pass, "{command}");
                assert_eq!(asked.at_prompt(command), Guard::Pass, "{command}");
            });
    });
}

#[test]
fn an_allow_rule_changes_nothing_for_other_commands() {
    let asked = with_allow_rule(chat, "gh issue view");
    ["echo $HOME", "ls *.rs", "bash -c ls", "cargo test"]
        .iter()
        .for_each(|command| {
            assert_eq!(asked.before(command), Guard::Pass, "{command}");
            assert_eq!(asked.at_prompt(command), Guard::Pass, "{command}");
        });
    assert_eq!(asked.lookups.get(), 0);
}
