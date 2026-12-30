use super::coverage::{
    DELETES_WITH, DELETING_WORDS, NEVER_ALLOWED, NEVER_ALLOWED_WITH, TASK_RUNNERS,
    why_never_command,
};
use super::tests::{allow_rule, rule};
use super::*;

fn verdict<'r>(tool: &str, input: &Value, cwd: &Path, rules: &'r [Rule]) -> Verdict<'r> {
    let limits = Limits {
        project: &|| Some(PathBuf::from("/repos/app")),
        is_refused: &|| false,
    };
    judge(&Asked { tool, input, cwd }, rules, &limits)
}

fn runs<'r>(command: &str, rules: &'r [Rule]) -> Verdict<'r> {
    let input = json!({"command": command, "description": "Look", "timeout": 5});
    verdict("Bash", &input, Path::new("/"), rules)
}

fn view_rule() -> Vec<Rule> {
    vec![allow_rule("gh issue view", Place::Everywhere)]
}

fn narrow(tool: &str, input: Value, folder: &Path) -> Rule {
    Rule {
        covers: Covers::Exactly(ToolUse::of(tool, &input)),
        place: Place::Folder(folder.canonicalize().unwrap()),
        added_by: AddedBy::Button,
        ..allow_rule("narrow", Place::Everywhere)
    }
}

fn change<'a>(
    command: Option<&'a str>,
    extent: Option<Extent>,
    place: Option<Place>,
) -> Change<'a> {
    Change {
        command,
        extent,
        place,
    }
}

#[test]
fn one_plain_command_that_starts_with_the_words_is_allowed() {
    let rules = view_rule();
    [
        "gh issue view",
        "gh issue view 5",
        "  gh issue view 5 --comments",
        "gh 'issue' view \"5 && 6\"",
    ]
    .iter()
    .for_each(|command| {
        assert_eq!(
            runs(command, &rules),
            Verdict::Allowed(&rules[0]),
            "{command}"
        );
    });
}

#[test]
fn anything_more_than_one_plain_command_is_not_allowed_by_its_first_words() {
    [
        "gh issue views",
        "gh issue",
        "gh -R o/r issue view 5",
        "GH issue view 5",
        "/usr/bin/gh issue view 5",
        "X=1 gh issue view 5",
        "gh issue view 5 && ls",
        "gh issue view 5; ls",
        "gh issue view 5\nls",
        "gh issue view 5 &",
        "gh issue view 5 | cat",
        "gh issue view 5 > out",
        "gh issue view 5 > /dev/null",
        "gh issue view 5 2>&1",
        "gh issue view 5 < in",
        "gh issue view 5 <<< text",
        "gh issue view 5 <<EOF\nx\nEOF",
        "gh issue view $N",
        "gh issue view $(id)",
        "gh issue view `id`",
        "gh issue view *",
        "gh issue view 5 # note",
        "ls && gh issue view 5",
        "echo \"$(gh issue view 5)\"",
        "sh -c 'gh issue view 5'",
        "gh issue view 5\r",
    ]
    .iter()
    .for_each(|command| {
        let rules = view_rule();
        let found = runs(command, &rules);
        assert!(
            !matches!(found, Verdict::Allowed(_)),
            "{command}: {found:?}"
        );
    });
}

#[test]
fn only_the_call_options_that_change_nothing_may_come_along() {
    let rules = view_rule();
    let input = json!({"command": "gh issue view 5", "dangerouslyDisableSandbox": true});
    let root = Path::new("/");
    assert_eq!(
        verdict("Bash", &input, root, &rules),
        Verdict::Never(Why::Tool)
    );
    let input = json!({"command": "gh issue view 5"});
    assert_eq!(
        verdict("Monitor", &input, root, &rules),
        Verdict::Never(Why::Tool)
    );
}

#[test]
fn an_ask_first_rule_beats_an_allow_rule() {
    let rules = [
        allow_rule("gh issue view", Place::Everywhere),
        rule("gh issue", Place::Everywhere),
    ];
    assert_eq!(
        runs("gh issue view 5", &rules),
        Verdict::AskFirst(&rules[1])
    );
    assert_eq!(runs("echo $HOME", &rules), Verdict::AskUnreadable);
    assert_eq!(
        runs("echo $HOME", &rules[..1]),
        Verdict::Never(Why::Unreadable)
    );
}

#[test]
fn a_command_the_deny_list_refuses_is_never_allowed() {
    let rules = view_rule();
    let limits = Limits {
        project: &|| None,
        is_refused: &|| true,
    };
    let asked = Asked {
        tool: "Bash",
        input: &json!({"command": "gh issue view 5"}),
        cwd: Path::new("/"),
    };
    assert_eq!(judge(&asked, &rules, &limits), Verdict::Never(Why::Refused));
}

#[test]
fn an_allow_rule_for_some_projects_holds_only_when_the_command_is_surely_there() {
    let app = PathBuf::from("/repos/app");
    let rules = [allow_rule("gh issue view", Place::Projects(vec![app]))];
    assert_eq!(runs("gh issue view 5", &rules), Verdict::Allowed(&rules[0]));
    [
        "gh issue view 5 -R o/r",
        "gh issue view 5 --repo=o/r",
        "gh issue view 5 -cR o/r",
        "gh issue view 5 -cRo/r",
        "gh issue view https://github.com/o/r/issues/5",
    ]
    .iter()
    .for_each(|command| assert_eq!(runs(command, &rules), Verdict::Coverable, "{command}"));
    [None, Some(PathBuf::from("/repos/other"))]
        .into_iter()
        .for_each(|project| {
            let limits = Limits {
                project: &|| project.clone(),
                is_refused: &|| false,
            };
            let asked = Asked {
                tool: "Bash",
                input: &json!({"command": "gh issue view 5"}),
                cwd: Path::new("/"),
            };
            assert_eq!(judge(&asked, &rules, &limits), Verdict::Coverable);
        });
}

#[test]
fn a_narrow_rule_allows_exactly_the_same_again() {
    let temp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let command = "gh pr list | head -5 2>&1 && git status > /dev/null";
    let input = json!({"command": command, "description": "Look"});
    let rules = [narrow("Bash", input, temp.path())];
    let again = |command: &str, folder: &Path| {
        let input = json!({"command": command, "timeout": 9});
        matches!(verdict("Bash", &input, folder, &rules), Verdict::Allowed(_))
    };
    assert!(again(command, temp.path()));
    assert!(!again(&format!("{command} x"), temp.path()));
    assert!(!again(&format!("{command} "), temp.path()));
    assert!(!again(command, other.path()));
    assert!(!again(command, &temp.path().join("gone")));
}

#[test]
fn a_narrow_rule_about_a_tool_compares_the_whole_input() {
    let temp = tempfile::tempdir().unwrap();
    let input = json!({"url": "https://example.com", "prompt": "Read"});
    let rules = [narrow("WebFetch", input.clone(), temp.path())];
    let judged = |tool: &str, input: &Value| verdict(tool, input, temp.path(), &rules);
    assert_eq!(judged("WebFetch", &input), Verdict::Allowed(&rules[0]));
    assert_eq!(judged("WebSearch", &input), Verdict::Coverable);
    let more = json!({"url": "https://example.com", "prompt": "Read", "x": 1});
    assert_eq!(judged("WebFetch", &more), Verdict::Coverable);
}

#[test]
fn a_command_no_rule_can_cover_is_never_allowed_even_word_for_word() {
    let temp = tempfile::tempdir().unwrap();
    [
        "gh pr list > out",
        "gh pr list >> out",
        "gh pr list < in",
        "cat <<EOF\nx\nEOF",
        "cat <<< x",
        "gh pr list && echo $X",
        "gh pr list; echo $(id)",
        "ls *.rs",
        "X=1 gh pr list",
        "gh pr list | sh",
        "gh pr list && rm x",
        "echo 'open",
        "",
    ]
    .iter()
    .for_each(|command| {
        let input = json!({"command": command});
        let rules = [narrow("Bash", input.clone(), temp.path())];
        let found = verdict("Bash", &input, temp.path(), &rules);
        assert!(matches!(found, Verdict::Never(_)), "{command}: {found:?}");
    });
}

#[test]
fn a_program_that_can_run_any_other_is_refused_when_the_rule_is_added() {
    let refused = |command: &str| {
        let mut rules = Vec::new();
        let error = Covers::starts_with(command)
            .and_then(|covers| {
                let rule = Rule {
                    covers,
                    ..allow_rule("x", Place::Everywhere)
                };
                add(&mut rules, rule, &[])
            })
            .expect_err(command)
            .to_string();
        assert!(error.contains("rule"), "{command}: {error}");
        assert_eq!(rules, [], "{command}");
        assert!(why_never_command(command).is_some(), "{command}");
    };
    RUNS_OTHERS.iter().chain(&NEVER_ALLOWED).for_each(|name| {
        refused(name);
        refused(&format!("{name} x"));
        refused(&format!("/usr/bin/{name} x"));
    });
    RUNS_OTHERS_WITH
        .iter()
        .chain(&NEVER_ALLOWED_WITH)
        .chain(&DELETES_WITH)
        .for_each(|(name, with)| {
            refused(&format!("{name} {with}"));
            refused(&format!("{name} a {with} x"));
            if with.starts_with("--") {
                refused(&format!("{name} a {with}=x"));
            }
        });
    DELETING_WORDS
        .iter()
        .for_each(|word| refused(&format!("tool {word} x")));
    [
        "python3.12 x.py",
        "claude -p x",
        "codex x",
        "eval ls",
        "exec ls",
        "source x",
        ". x",
        "time ls",
        "command ls",
        "export X",
        "./tool",
        "find . -exec ls",
        "find . -execdir ls",
        "find . -ok ls",
        "fd x -x ls",
        "fd -Hx ls",
        "find . -delete",
        "find . -fprintf x",
        "git -C x -c a=b status",
        "git -calias.x=y x",
        "git diff --outp=x",
        "git push --delete origin x",
        "git push --dele origin x",
        "git push -fd origin x",
        "git push origin :x",
        "git push origin +:x",
        "git fetch -p",
        "git remote update -p origin",
        "gh pr merge 5 -sd",
        "gh pr close 5 -d",
        "gh repo clone o/r x -- -c core.hooksPath=/tmp/h",
        "gh repo fork o/r --clone -- -c x=y",
        "yq --inplace .a=1 x",
        "git push --exec=x /repo",
        "git stash clear",
        "trap ls EXIT",
        "printf -v x y",
        "cp x y",
        "mv x y",
        "git branch -D x",
        "git reset --hard",
        "sort -uo x",
        "rg --pre=x y",
        "mytool --remove x",
        "mytool deleteAll",
        "aws s3api delete-object",
        "http -XDELETE x",
    ]
    .iter()
    .for_each(|command| refused(command));
}

#[test]
fn every_program_the_plan_names_is_refused() {
    [
        "sh",
        "bash",
        "zsh",
        "fish",
        "sudo",
        "doas",
        "su",
        "env",
        "xargs",
        "parallel",
        "nohup",
        "setsid",
        "timeout",
        "nice",
        "watch",
        "script",
        "ssh",
        "tmux",
        "screen",
        "zellij",
        "wezterm",
        "kitty",
        "xdotool",
        "ydotool",
        "wtype",
        "docker",
        "podman",
        "at",
        "crontab",
        "systemd-run",
        "python",
        "node",
        "bun",
        "deno",
        "ruby",
        "perl",
        "php",
        "awk",
        "sed",
        "curl",
        "tee",
        "dd",
        "opencode",
        "grok",
        "copilot",
    ]
    .iter()
    .for_each(|program| {
        let why = why_never_command(program);
        assert!(
            matches!(why, Some(Why::RunsOthers(_))),
            "{program}: {why:?}"
        );
    });
}

#[test]
fn a_task_runner_is_allowed_only_word_for_word() {
    let temp = tempfile::tempdir().unwrap();
    TASK_RUNNERS.iter().for_each(|program| {
        let command = format!("{program} build");
        let error = add(
            &mut Vec::new(),
            allow_rule(&command, Place::Everywhere),
            &[],
        )
        .unwrap_err();
        assert!(error.to_string().contains("project's files"), "{error}");
        let input = json!({"command": command});
        let rules = [narrow("Bash", input.clone(), temp.path())];
        assert_eq!(
            verdict("Bash", &input, temp.path(), &rules),
            Verdict::Allowed(&rules[0]),
            "{command}"
        );
    });
    let saved = [allow_rule("just", Place::Everywhere)];
    assert_eq!(runs("just test", &saved), Verdict::Coverable);
}

#[test]
fn only_the_workmux_commands_that_read_or_start_work_may_be_covered() {
    [
        "workmux list",
        "workmux path",
        "workmux path x",
        "workmux capture x",
        "workmux status",
        "workmux wait x",
        "workmux costs",
        "workmux add",
        "workmux add x --repo /app",
        "workmux orchestrator -p hi",
        "workmux bot list",
        "workmux bot show",
        "workmux bot show triage",
        "workmux bot rule list",
        "workmux bot memory triage --print",
    ]
    .iter()
    .for_each(|command| {
        let added = add(&mut Vec::new(), allow_rule(command, Place::Everywhere), &[]);
        assert!(added.is_ok(), "{command}: {added:?}");
    });
    [
        "workmux",
        "workmux send",
        "workmux send x hello",
        "workmux run x -- ls",
        "workmux open x",
        "workmux merge x",
        "workmux remove x",
        "workmux shell x",
        "workmux exec x",
        "workmux setup",
        "workmux update",
        "workmux config edit",
        "workmux codemaxxing off",
        "workmux codemaxxing status",
        "workmux bot",
        "workmux bot edit triage --name x",
        "workmux bot rule add triage --always-allow ls",
        "workmux bot memory triage",
        "workmux bot memory triage --add x",
        "workmux foreman start",
        "workmux add x --agent codex",
        "workmux add x --codemaxxing",
        "workmux add x --config y",
        "workmux bogus",
    ]
    .iter()
    .for_each(|command| {
        let added = add(&mut Vec::new(), allow_rule(command, Place::Everywhere), &[]);
        assert!(added.is_err(), "{command}");
        assert!(why_never_command(command).is_some(), "{command}");
    });
}

#[test]
fn a_letter_that_deletes_in_one_command_is_covered_in_another() {
    ["gh pr list -d", "gh issue list -lbug,docs"]
        .iter()
        .for_each(|command| assert_eq!(why_never_command(command), None, "{command}"));
}

#[test]
fn other_tools_are_covered_only_when_they_read() {
    let never = |tool: &str, input: Value| {
        matches!(
            verdict(tool, &input, Path::new("/"), &[]),
            Verdict::Never(_)
        )
    };
    [
        "Read",
        "Glob",
        "Grep",
        "WebFetch",
        "WebSearch",
        "mcp__docs__search",
    ]
    .iter()
    .for_each(|tool| assert!(!never(tool, json!({"q": "x"})), "{tool}"));
    [
        "Write",
        "Edit",
        "NotebookEdit",
        "Task",
        "Skill",
        "mcp__x__delete_page",
        "mcp__x__removeItem",
        "mcp__x__run_query",
        "mcp__x__execute",
        "mcp__x__shell",
        "mcp__x__press_key",
        "mcp__x__type_text",
        "mcp__x__click",
        "mcp__computer__screenshot",
        "mcp__browser__open",
    ]
    .iter()
    .for_each(|tool| assert!(never(tool, json!({"q": "x"})), "{tool}"));
    assert!(never("mcp__x__call", json!({"method": "DELETE"})));
}

#[test]
fn a_narrow_rule_is_widened_only_by_the_edit_that_says_so() {
    let temp = tempfile::tempdir().unwrap();
    let app = PathBuf::from("/repos/app");
    let repos = [app.clone()];
    let saved = narrow("Bash", json!({"command": "gh issue view 5"}), temp.path());
    let edited = |change: Change| edit(&mut [saved.clone()], &saved.id, change, &repos);

    let error = edited(change(None, Some(Extent::StartsWith), None)).unwrap_err();
    assert!(error.to_string().contains("one folder"), "{error}");
    let place = Place::Projects(vec![app]);
    let wider = edited(change(
        Some("gh issue view"),
        Some(Extent::StartsWith),
        Some(place.clone()),
    ))
    .unwrap();
    assert_eq!(
        wider,
        Rule {
            covers: Covers::starts_with("gh issue view").unwrap(),
            place: place.clone(),
            ..saved.clone()
        }
    );
    let elsewhere = edited(change(None, None, Some(place.clone()))).unwrap();
    assert_eq!(elsewhere.covers, saved.covers);
    assert_eq!(elsewhere.place, place);
    let renamed = edited(change(Some("gh issue view 6"), None, None)).unwrap();
    assert_eq!(renamed.covers.to_string(), "gh issue view 6");
    assert_eq!(renamed.place, saved.place);
    assert!(edited(change(Some("sh -c x"), None, None)).is_err());
    let back = edit(
        &mut [wider.clone()],
        &wider.id,
        change(None, Some(Extent::Exactly), None),
        &repos,
    );
    assert!(back.is_err());
}

#[test]
fn an_allow_rule_that_would_never_hold_is_refused() {
    let app = PathBuf::from("/repos/app");
    let repos = [app.clone()];
    let try_add = |command: &str, project: &str| {
        let place = Place::Projects(vec![PathBuf::from(project)]);
        add(&mut Vec::new(), allow_rule(command, place), &repos)
    };
    assert!(try_add("gh issue view", "/repos/app").is_ok());
    let error = try_add("gh issue view", "/repos/other").unwrap_err();
    assert!(error.to_string().contains("bot's repositories"), "{error}");
    assert!(try_add("gh -R o/r issue view", "/repos/app").is_err());
    assert!(try_add("cd", "/repos/app").is_err());
}
