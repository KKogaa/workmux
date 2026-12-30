use super::*;
use crate::test_support::init_repo;

pub(crate) fn rule(text: &str, place: Place) -> Rule {
    Rule {
        id: text.replace(' ', "-"),
        answer: RuleAnswer::AskFirst,
        covers: Covers::starts_with(text).unwrap(),
        place,
        added_at: 5,
        added_by: AddedBy::Person,
    }
}

pub(crate) fn allow_rule(text: &str, place: Place) -> Rule {
    Rule {
        answer: RuleAnswer::AlwaysAllow,
        ..rule(text, place)
    }
}

fn merge_rule() -> Vec<Rule> {
    vec![rule("gh pr merge", Place::Everywhere)]
}

fn asks_about<'r>(
    command: &str,
    rules: &'r [Rule],
    project: impl Fn() -> Option<PathBuf>,
) -> Option<Verdict<'r>> {
    let asked = Asked {
        tool: "Bash",
        input: &json!({"command": command}),
        cwd: Path::new("/"),
    };
    asks(&asked, rules, &project)
}

fn everywhere<'r>(command: &str, rules: &'r [Rule]) -> Option<Verdict<'r>> {
    asks_about(command, rules, || panic!("no rule is limited to a project"))
}

#[test]
fn a_command_that_starts_with_the_words_asks_alone_or_inside_a_longer_one() {
    let rules = merge_rule();
    let asks = Some(Verdict::AskFirst(&rules[0]));
    [
        "gh pr merge",
        "gh pr merge 1 --squash",
        "cd x && gh pr merge 1",
        "git status; gh pr merge 1",
        "git status\ngh pr merge 1",
        "yes | gh pr merge 1",
        "gh pr merge 1 | tee log",
        "gh pr merge 1 > /dev/null 2>&1",
        "X=1 gh pr merge 1",
        "GH_TOKEN+=1 gh pr merge 1",
        "/usr/bin/gh pr merge 1",
        "GH pr merge 1",
        "gh 'pr' \"merge\" 1",
        "gh -R o/r pr merge 1",
        "gh pr --repo=o/r merge 1",
        "gh pr -R o/r --web merge 1",
        "echo \"$(gh pr merge 1)\"",
        "gh pr merge \"$NUMBER\"",
    ]
    .iter()
    .for_each(|command| assert_eq!(everywhere(command, &rules), asks, "{command}"));
}

#[test]
fn a_command_that_only_mentions_the_words_does_not_ask() {
    [
        "gh pr list --search merge",
        "gh pr mergex",
        "gh pr view 1 merge",
        "gh prs merge",
        "git commit -m 'gh pr merge'",
        "echo gh pr merge",
        "workmux add x -p 'then run gh pr merge'",
        "cat <<'EOF'\ngh pr merge\nEOF",
        "git log --oneline | head -5",
        "ls ~/projects",
        "find . -maxdepth 1 -name x",
        "fd --extension rs",
    ]
    .iter()
    .for_each(|command| {
        assert_eq!(everywhere(command, &merge_rule()), None, "{command}");
    });
}

#[test]
fn a_command_that_cannot_be_taken_apart_asks_when_there_are_rules() {
    [
        "$X pr merge",
        "gh pr $X",
        "echo $HOME",
        "echo `id`",
        "echo $(id)",
        "ls *.rs",
        "(gh pr merge 1)",
        "sleep 1 &",
        "echo 'open",
        "echo a\rb",
        "cat <<EOF\n$(id)\nEOF",
        "bash -c 'gh pr merge 1'",
        "sudo gh pr merge 1",
        "/usr/bin/env gh pr merge 1",
        "eval 'gh pr merge 1'",
        "if true; then gh pr merge 1; fi",
        "xargs gh pr merge",
        "timeout 5 gh pr merge 1",
        "python3.11 merge.py",
        "tmux send-keys -t x 'gh pr merge' Enter",
        "claude -p 'merge it'",
        "find . -name x -exec gh pr merge {} +",
        "fd x -x gh pr merge",
        "fd x --exec-batch gh",
    ]
    .iter()
    .for_each(|command| {
        assert_eq!(
            everywhere(command, &merge_rule()),
            Some(Verdict::AskUnreadable),
            "{command}"
        );
        assert_eq!(everywhere(command, &[]), None, "{command}");
        let allow = [allow_rule("gh pr merge", Place::Everywhere)];
        assert_eq!(everywhere(command, &allow), None, "{command}");
    });
}

#[test]
fn the_programs_that_run_others_are_named_as_the_shell_names_them() {
    RUNS_OTHERS.iter().for_each(|program| {
        assert!(runs_others(program), "{program}");
        assert!(runs_others(&format!("/usr/bin/{program}")), "{program}");
    });
}

#[test]
fn a_command_that_another_program_runs_asks() {
    let rules = vec![rule("gh pr merge", Place::Everywhere)];
    let judged = |command: &str| asks_about(command, &rules, || None);
    ["bash", "dash", "fish", "ksh", "sh", "zsh", "/bin/zsh"]
        .iter()
        .for_each(|shell| {
            let command = format!("{shell} -c 'gh pr merge 1'");
            assert_eq!(judged(&command), Some(Verdict::AskUnreadable), "{shell}");
        });
    [
        "workmux run x -- gh pr merge 1",
        "uv run gh pr merge 1",
        "npm exec -- gh pr merge 1",
        "direnv exec . gh pr merge 1",
        "git submodule foreach 'gh pr merge 1'",
        "git rebase -x 'gh pr merge 1' main",
        "git rebase --exec 'gh pr merge 1' main",
        "git rebase --exec='gh pr merge 1' main",
        "git rebase --exe='gh pr merge 1' main",
        "git rebase -x'gh pr merge 1' main",
        "git rebase -ix 'gh pr merge 1' main",
    ]
    .iter()
    .for_each(|command| {
        assert_eq!(judged(command), Some(Verdict::AskUnreadable), "{command}");
    });
    ["workmux status", "uv sync", "npm test", "git rebase main"]
        .iter()
        .for_each(|command| assert_eq!(judged(command), None, "{command}"));
}

#[test]
fn a_rule_for_some_projects_holds_only_there() {
    let app = PathBuf::from("/repos/app");
    let rules = vec![rule("gh pr merge", Place::Projects(vec![app.clone()]))];
    let judged_in = |command: &str, project: Option<&str>| {
        asks_about(command, &rules, || project.map(PathBuf::from)).is_some()
    };

    assert!(judged_in("gh pr merge 1", Some("/repos/app")));
    assert!(!judged_in("gh pr merge 1", Some("/repos/other")));
    assert!(!judged_in("gh pr list", Some("/repos/app")));
    assert!(judged_in("gh pr merge 1", None));
    [
        "cd /repos/app && gh pr merge 1",
        "gh pr merge 1 -R o/app",
        "gh --repo o/app pr merge 1",
        "gh pr merge 1 --prefix /repos/app",
        "gh pr merge 1 --manifest-path=/repos/app/Cargo.toml",
        "gh --repo=o/app pr merge 1",
        "GH_REPO=o/app gh pr merge 1",
        "gh pr merge https://github.com/o/app/pull/1",
    ]
    .iter()
    .for_each(|command| assert!(judged_in(command, Some("/repos/other")), "{command}"));
}

#[test]
fn a_worktree_belongs_to_the_project_of_its_main_worktree() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    std::fs::create_dir_all(app.join("src")).unwrap();
    init_repo(&app);
    let root = crate::bot_store::main_repo_root(&app).unwrap();
    let rules = vec![rule("gh pr merge", Place::Projects(vec![root]))];
    let inside = || crate::bot_store::main_repo_root(&app.join("src")).ok();
    assert!(asks_about("gh pr merge 1", &rules, inside).is_some());
}

#[test]
fn a_rule_is_the_first_words_of_one_plain_command() {
    assert_eq!(
        Covers::starts_with("  gh pr 'merge now' ")
            .unwrap()
            .to_string(),
        "gh pr 'merge now'"
    );
    [
        "",
        "  ",
        "gh pr merge && ls",
        "gh pr merge\nls",
        "gh pr merge > log",
        "gh pr $X",
        "gh pr *",
        "$(gh) pr",
        "gh 'pr",
        "--force",
        "X=1 gh",
    ]
    .iter()
    .for_each(|text| assert!(Covers::starts_with(text).is_err(), "{text}"));
}

#[test]
fn a_rule_has_at_most_a_thousand_characters() {
    let text = |chars: usize| format!("gh {}", "x".repeat(chars - 3));
    [rule, allow_rule].iter().for_each(|made| {
        let mut rules = Vec::new();
        add(&mut rules, made(&text(1000), Place::Everywhere), &[]).unwrap();
        let error = add(&mut rules, made(&text(1001), Place::Everywhere), &[]).unwrap_err();
        assert!(error.to_string().contains("1000 at most"), "{error}");
        assert_eq!(rules.len(), 1);
    });
}

#[test]
fn a_bot_has_at_most_twenty_rules_of_each_kind() {
    let mut rules = Vec::new();
    [
        (rule as fn(&str, Place) -> Rule, "ask-first"),
        (allow_rule, "allow"),
    ]
    .iter()
    .for_each(|(made, kind)| {
        (0..20).for_each(|n| {
            let rule = made(&format!("tool{n}"), Place::Everywhere);
            add(&mut rules, rule, &[]).unwrap();
        });
        let before = rules.clone();
        let error = add(&mut rules, made("gh", Place::Everywhere), &[]).unwrap_err();
        assert!(
            error.to_string().contains(&format!("20 {kind} rules")),
            "{error}"
        );
        assert_eq!(rules, before);
    });
}

#[test]
fn a_changed_rule_keeps_its_id_and_date() {
    let mut rules = merge_rule();
    let command = Change {
        command: Some("gh pr close"),
        ..Change::default()
    };
    let changed = edit(&mut rules, "gh-pr-merge", command, &[]).unwrap();
    assert_eq!(
        changed,
        Rule {
            covers: Covers::starts_with("gh pr close").unwrap(),
            ..merge_rule().remove(0)
        }
    );
    let everywhere = Change {
        place: Some(Place::Everywhere),
        ..Change::default()
    };
    assert!(edit(&mut rules, "nope", everywhere, &[]).is_err());
    assert!(remove(&mut rules, "nope").is_err());
    assert_eq!(remove(&mut rules, "gh-pr-merge").unwrap(), changed);
    assert_eq!(rules, []);
}

#[test]
fn a_rule_saved_before_it_said_who_added_it_is_a_persons() {
    let mut saved = serde_json::to_value(rule("gh pr merge", Place::Everywhere)).unwrap();
    saved.as_object_mut().unwrap().remove("added_by");
    let read: Rule = serde_json::from_value(saved).unwrap();
    assert_eq!(read, rule("gh pr merge", Place::Everywhere));
}
