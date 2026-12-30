use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::agent_identity::AgentKind;
use crate::codemaxxing::shell_text::{self, Part};
use crate::shell::shell_quote;

// lint-allow(hardcoded-limit): the agreed cap on the ask-first rules of one bot
pub const MAX_ASK_FIRST_RULES: usize = 20;
// lint-allow(hardcoded-limit): the agreed cap on the text of one rule
pub const MAX_RULE_CHARS: usize = 1000;

const RUNS_OTHERS: [&str; 74] = [
    "-",
    "ash",
    "at",
    "awk",
    "bash",
    "batch",
    "bun",
    "bunx",
    "busybox",
    "chroot",
    "crontab",
    "csh",
    "dash",
    "deno",
    "doas",
    "docker",
    "entr",
    "env",
    "fish",
    "flock",
    "gawk",
    "ionice",
    "kitty",
    "ksh",
    "lua",
    "mawk",
    "nice",
    "nocorrect",
    "node",
    "noglob",
    "nohup",
    "npx",
    "nu",
    "osascript",
    "parallel",
    "perl",
    "php",
    "pipx",
    "pkexec",
    "podman",
    "powershell",
    "prlimit",
    "pwsh",
    "python",
    "repeat",
    "ruby",
    "runuser",
    "screen",
    "script",
    "sed",
    "setarch",
    "setpriv",
    "setsid",
    "sh",
    "ssh",
    "stdbuf",
    "strace",
    "su",
    "sudo",
    "systemd-run",
    "taskset",
    "tcsh",
    "timeout",
    "tmux",
    "unshare",
    "uvx",
    "watch",
    "wezterm",
    "wtype",
    "xargs",
    "xdotool",
    "ydotool",
    "zellij",
    "zsh",
];
const RUNS_OTHERS_WITH: [(&str, &str); 15] = [
    ("direnv", "exec"),
    ("git", "--exec"),
    ("git", "-x"),
    ("git", "bisect"),
    ("git", "foreach"),
    ("mise", "exec"),
    ("mise", "x"),
    ("npm", "exec"),
    ("npm", "x"),
    ("pnpm", "dlx"),
    ("pnpm", "exec"),
    ("uv", "run"),
    ("workmux", "run"),
    ("yarn", "dlx"),
    ("yarn", "exec"),
];
const OTHER_FOLDER_OPTIONS: [&str; 7] = [
    "--repo",
    "--dir",
    "--git-dir",
    "--work-tree",
    "--cwd",
    "--manifest-path",
    "--prefix",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub answer: RuleAnswer,
    pub covers: Covers,
    pub place: Place,
    pub added_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAnswer {
    AskFirst,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Covers {
    StartsWith(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Everywhere,
    /// Main worktree roots, with links resolved.
    Projects(Vec<PathBuf>),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The text of the rule that matches.
    AskFirst(String),
    AskUnreadable,
    Pass,
}

impl Covers {
    pub fn starts_with(text: &str) -> Result<Self> {
        let text = text.trim();
        ensure!(
            !text.is_empty(),
            "The rule is empty. Give the first words of a command, such as \"gh pr merge\"."
        );
        let parts = shell_text::parts(text);
        let words = match parts.as_deref() {
            Some([part]) if part.is_only_words() => part.words.clone(),
            _ => bail!(
                "A rule is the first words of one command, such as \"gh pr merge\", without \
                 variables, patterns, redirects or a second command."
            ),
        };
        let first = words.first().map_or("", String::as_str);
        ensure!(
            !first.starts_with('-') && !is_assignment(first),
            "A rule starts with the name of a program, such as \"gh pr merge\"; '{first}' isn't one."
        );
        let covers = Self::StartsWith(words);
        let length = covers.to_string().chars().count();
        ensure!(
            length <= MAX_RULE_CHARS,
            "The rule has {length} characters, and a rule can have {MAX_RULE_CHARS} at most."
        );
        Ok(covers)
    }

    fn matches(&self, part: &Part) -> bool {
        let Self::StartsWith(rule) = self;
        let words = &part.words[assignments(part)..];
        let (Some((wanted, rest)), Some((program, words))) =
            (rule.split_first(), words.split_first())
        else {
            return false;
        };
        file_name(program).eq_ignore_ascii_case(file_name(wanted)) && follows(rest, words)
    }
}

impl std::fmt::Display for Covers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::StartsWith(words) = self;
        let words: Vec<String> = words.iter().map(|word| shell_quote(word)).collect();
        f.write_str(&words.join(" "))
    }
}

impl Place {
    fn may_hold(&self, elsewhere: bool, project: &impl Fn() -> Option<PathBuf>) -> bool {
        match self {
            Self::Everywhere => true,
            Self::Projects(projects) => {
                elsewhere || project().is_none_or(|project| projects.contains(&project))
            }
        }
    }
}

pub fn judge(command: &str, rules: &[Rule], project: impl Fn() -> Option<PathBuf>) -> Verdict {
    if rules.is_empty() {
        return Verdict::Pass;
    }
    let taken_apart = shell_text::parts(command);
    let parts = taken_apart.as_deref().unwrap_or_default();
    let moves = parts.iter().any(changes_folder);
    let matching = rules.iter().find(|rule| {
        parts.iter().any(|part| {
            rule.covers.matches(part)
                && rule
                    .place
                    .may_hold(moves || names_another_folder(part), &project)
        })
    });
    if let Some(rule) = matching {
        return Verdict::AskFirst(rule.covers.to_string());
    }
    if taken_apart.is_none() || !parts.iter().all(is_readable) {
        return Verdict::AskUnreadable;
    }
    Verdict::Pass
}

/// The rule's words come in this order, with only options and their values between them.
fn follows(rule: &[String], words: &[String]) -> bool {
    let start = BTreeSet::from([(0, false)]);
    let (_, found) = words
        .iter()
        .fold((start, rule.is_empty()), |(at, found), word| {
            let next: BTreeSet<(usize, bool)> = at
                .into_iter()
                .flat_map(|(matched, after_option)| {
                    let same = rule.get(matched) == Some(word);
                    let is_option = word.starts_with('-');
                    [
                        same.then_some((matched + 1, false)),
                        is_option.then_some((matched, true)),
                        (after_option && !is_option).then_some((matched, false)),
                    ]
                })
                .flatten()
                .collect();
            let found = found || next.iter().any(|(matched, _)| *matched == rule.len());
            (next, found)
        });
    found
}

fn is_readable(part: &Part) -> bool {
    let words = &part.words[assignments(part)..];
    let Some((program, words)) = words.split_first() else {
        return part.is_fixed;
    };
    let runs_words = match file_name(program) {
        "find" => words
            .iter()
            .any(|word| word.starts_with("-exec") || word.starts_with("-ok")),
        "fd" | "fdfind" => words
            .iter()
            .any(|word| word.starts_with("--exec") || is_fd_exec(word)),
        name => RUNS_OTHERS_WITH
            .iter()
            .any(|(runner, with)| name == *runner && words.iter().any(|word| word == with)),
    };
    part.is_fixed && !is_runner(program) && !runs_words
}

pub(crate) fn runs_shell_text(part: &Part) -> bool {
    part.words
        .get(assignments(part))
        .is_some_and(|program| is_runner(program))
}

fn is_runner(program: &str) -> bool {
    shell_text::is_shell_word(program) || runs_others(program)
}

fn is_fd_exec(word: &str) -> bool {
    !word.starts_with("--") && word.starts_with('-') && word.contains(['x', 'X'])
}

fn runs_others(program: &str) -> bool {
    let name = file_name(program).to_ascii_lowercase();
    let unversioned = name.trim_end_matches(|ch: char| ch.is_ascii_digit() || ch == '.');
    AgentKind::from_str(&name).is_some() || RUNS_OTHERS.contains(&unversioned)
}

fn changes_folder(part: &Part) -> bool {
    part.words
        .get(assignments(part))
        .is_some_and(|program| matches!(program.as_str(), "cd" | "pushd" | "popd"))
}

fn names_another_folder(part: &Part) -> bool {
    let (assigned, words) = part.words.split_at(assignments(part));
    assigned
        .iter()
        .any(|word| word.starts_with("GIT_") || word.starts_with("GH_"))
        || words.iter().any(|word| {
            let option = word.split_once('=').map_or(word.as_str(), |(name, _)| name);
            word.starts_with("-C")
                || word.starts_with("-R")
                || word.contains("://")
                || OTHER_FOLDER_OPTIONS.contains(&option)
        })
}

fn assignments(part: &Part) -> usize {
    part.words
        .iter()
        .take_while(|word| is_assignment(word))
        .count()
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let name = name.strip_suffix('+').unwrap_or(name);
        !name.is_empty()
            && !name.starts_with(|ch: char| ch.is_ascii_digit())
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '[' | ']'))
    })
}

fn file_name(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

pub fn add(rules: &mut Vec<Rule>, rule: Rule) -> Result<()> {
    ensure!(
        rules.len() < MAX_ASK_FIRST_RULES,
        "The bot has {MAX_ASK_FIRST_RULES} ask-first rules, the most a bot can have. Remove or edit one first."
    );
    rules.push(rule);
    Ok(())
}

pub fn edit(
    rules: &mut [Rule],
    id: &str,
    covers: Option<Covers>,
    place: Option<Place>,
) -> Result<Rule> {
    let rule = rules
        .iter_mut()
        .find(|rule| rule.id == id)
        .with_context(|| no_rule(id))?;
    if let Some(covers) = covers {
        rule.covers = covers;
    }
    if let Some(place) = place {
        rule.place = place;
    }
    Ok(rule.clone())
}

pub fn remove(rules: &mut Vec<Rule>, id: &str) -> Result<Rule> {
    let at = rules
        .iter()
        .position(|rule| rule.id == id)
        .with_context(|| no_rule(id))?;
    Ok(rules.remove(at))
}

fn no_rule(id: &str) -> String {
    format!("The bot has no rule with the id '{id}'")
}

#[cfg(test)]
#[path = "bot_rules_tests.rs"]
pub(crate) mod tests;
