use super::*;
use crate::test_support::init_repo;

pub(crate) fn rule(text: &str, place: Place) -> Rule {
    Rule {
        id: text.replace(' ', "-"),
        answer: RuleAnswer::AskFirst,
        covers: Covers::starts_with(text).unwrap(),
        place,
        added_at: 5,
    }
}

fn merge_rule() -> Vec<Rule> {
    vec![rule("gh pr merge", Place::Everywhere)]
}

fn everywhere(command: &str, rules: &[Rule]) -> Verdict {
    judge(command, rules, || panic!("no rule is limited to a project"))
}

#[test]
fn a_command_that_starts_with_the_words_asks_alone_or_inside_a_longer_one() {
    let asks = Verdict::AskFirst("gh pr merge".to_string());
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
    .for_each(|command| assert_eq!(everywhere(command, &merge_rule()), asks, "{command}"));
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
        assert_eq!(
            everywhere(command, &merge_rule()),
            Verdict::Pass,
            "{command}"
        );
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
            Verdict::AskUnreadable,
            "{command}"
        );
        assert_eq!(everywhere(command, &[]), Verdict::Pass, "{command}");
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
    let judged = |command: &str| judge(command, &rules, || None);
    ["bash", "dash", "fish", "ksh", "sh", "zsh", "/bin/zsh"]
        .iter()
        .for_each(|shell| {
            let command = format!("{shell} -c 'gh pr merge 1'");
            assert_eq!(judged(&command), Verdict::AskUnreadable, "{shell}");
        });
    [
        "workmux run x -- gh pr merge 1",
        "uv run gh pr merge 1",
        "npm exec -- gh pr merge 1",
        "direnv exec . gh pr merge 1",
        "git submodule foreach 'gh pr merge 1'",
        "git rebase -x 'gh pr merge 1' main",
    ]
    .iter()
    .for_each(|command| assert_eq!(judged(command), Verdict::AskUnreadable, "{command}"));
    ["workmux status", "uv sync", "npm test", "git rebase main"]
        .iter()
        .for_each(|command| assert_eq!(judged(command), Verdict::Pass, "{command}"));
}

#[test]
fn a_rule_for_some_projects_holds_only_there() {
    let app = PathBuf::from("/repos/app");
    let rules = vec![rule("gh pr merge", Place::Projects(vec![app.clone()]))];
    let judged_in = |command: &str, project: Option<&str>| {
        judge(command, &rules, || project.map(PathBuf::from)) != Verdict::Pass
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
    assert_ne!(judge("gh pr merge 1", &rules, inside), Verdict::Pass);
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
    assert!(Covers::starts_with(&text(1000)).is_ok());
    let error = Covers::starts_with(&text(1001)).unwrap_err();
    assert!(error.to_string().contains("1000 at most"), "{error}");
}

#[test]
fn a_bot_has_at_most_twenty_ask_first_rules() {
    let mut rules: Vec<Rule> = (1..MAX_ASK_FIRST_RULES)
        .map(|n| rule(&format!("tool{n}"), Place::Everywhere))
        .collect();
    add(&mut rules, rule("gh", Place::Everywhere)).unwrap();
    assert_eq!(rules.len(), 20);
    let error = add(&mut rules, rule("git", Place::Everywhere)).unwrap_err();
    assert!(error.to_string().contains("20 ask-first rules"), "{error}");
    assert_eq!(rules.len(), 20);
}

#[test]
fn a_changed_rule_keeps_its_id_and_date() {
    let mut rules = merge_rule();
    let covers = Covers::starts_with("gh pr close").unwrap();
    let changed = edit(&mut rules, "gh-pr-merge", Some(covers.clone()), None).unwrap();
    assert_eq!(
        changed,
        Rule {
            covers,
            ..merge_rule().remove(0)
        }
    );
    assert!(edit(&mut rules, "nope", None, Some(Place::Everywhere)).is_err());
    assert!(remove(&mut rules, "nope").is_err());
    assert_eq!(remove(&mut rules, "gh-pr-merge").unwrap(), changed);
    assert_eq!(rules, []);
}
