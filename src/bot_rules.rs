use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent_identity::AgentKind;
use crate::codemaxxing::shell_text::{self, Part};
use crate::shell::shell_quote;

mod coverage;

pub use coverage::Why;

// lint-allow(hardcoded-limit): the agreed cap on the ask-first rules of one bot, and on its allow rules
pub const MAX_RULES_PER_ANSWER: usize = 20;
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
    #[serde(default)]
    pub added_by: AddedBy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAnswer {
    AskFirst,
    AlwaysAllow,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddedBy {
    #[default]
    Person,
    Button,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Covers {
    StartsWith(Vec<String>),
    Exactly(ToolUse),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Extent {
    /// Every command that starts with the words
    StartsWith,
    /// The one command, word for word
    Exactly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolUse {
    tool: String,
    input: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Everywhere,
    /// Main worktree roots, with links resolved.
    Projects(Vec<PathBuf>),
    Folder(PathBuf),
}

#[derive(Clone, Copy)]
pub struct Asked<'a> {
    pub tool: &'a str,
    pub input: &'a Value,
    pub cwd: &'a Path,
}

impl<'a> Asked<'a> {
    pub fn command(&self) -> Option<&'a str> {
        matches!(self.tool, "Bash" | "Monitor").then(|| self.input.get("command")?.as_str())?
    }
}

pub struct Limits<'a> {
    pub project: &'a dyn Fn() -> Option<PathBuf>,
    pub is_refused: &'a dyn Fn() -> bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict<'r> {
    AskFirst(&'r Rule),
    AskUnreadable,
    Allowed(&'r Rule),
    Coverable,
    Never(Why),
}

impl ToolUse {
    pub fn of(tool: &str, input: &Value) -> Self {
        let input = match input.get("command") {
            Some(command) if tool == "Bash" => json!({"command": command}),
            _ => input.clone(),
        };
        Self {
            tool: tool.to_string(),
            input,
        }
    }

    fn command(&self) -> Option<&str> {
        self.input
            .get("command")
            .filter(|_| self.tool == "Bash")?
            .as_str()
    }
}

impl Covers {
    pub fn is_command(&self) -> bool {
        !matches!(self, Self::Exactly(saved) if saved.command().is_none())
    }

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
        Ok(Self::StartsWith(words))
    }

    fn edited(&self, command: Option<&str>, extent: Option<Extent>) -> Result<Self> {
        match (self, extent) {
            (Self::StartsWith(_), Some(Extent::Exactly)) => bail!(
                "Only a rule saved from a chat's question can hold for one exact command; this \
                 one has no folder to hold in."
            ),
            (Self::StartsWith(_), _) => command.map_or_else(|| Ok(self.clone()), Self::starts_with),
            (Self::Exactly(saved), Some(Extent::StartsWith)) => {
                let saved = saved
                    .command()
                    .context("Only a rule about a command can hold for its first words.")?;
                Self::starts_with(command.unwrap_or(saved))
            }
            (Self::Exactly(saved), _) => {
                let Some(command) = command else {
                    return Ok(self.clone());
                };
                ensure!(
                    saved.command().is_some(),
                    "This rule isn't about a command, so it can't get a new one."
                );
                Ok(Self::Exactly(ToolUse::of(
                    "Bash",
                    &json!({"command": command}),
                )))
            }
        }
    }

    fn asks_before(&self, part: &Part) -> bool {
        let Self::StartsWith(rule) = self else {
            return false;
        };
        let words = &part.words[assignments(part)..];
        let (Some((wanted, rest)), Some((program, words))) =
            (rule.split_first(), words.split_first())
        else {
            return false;
        };
        file_name(program).eq_ignore_ascii_case(file_name(wanted)) && follows(rest, words)
    }

    fn allows(&self, asked: &Asked) -> bool {
        match self {
            Self::StartsWith(rule) => {
                let words = asked.command().and_then(shell_text::one_command);
                rule.first()
                    .is_some_and(|program| !coverage::is_task_runner(program))
                    && words.is_some_and(|words| words.starts_with(rule))
            }
            Self::Exactly(saved) => *saved == ToolUse::of(asked.tool, asked.input),
        }
    }

    fn parts(&self) -> Vec<Part> {
        match self {
            Self::StartsWith(_) => shell_text::parts(&self.to_string()),
            Self::Exactly(saved) => saved.command().and_then(shell_text::parts),
        }
        .unwrap_or_default()
    }

    fn why_never(&self) -> Option<Why> {
        match self {
            Self::StartsWith(words) => coverage::why_never_first_words(words),
            Self::Exactly(saved) => coverage::why_never(&saved.tool, &saved.input),
        }
    }
}

impl std::fmt::Display for Covers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StartsWith(words) => {
                let words: Vec<String> = words.iter().map(|word| shell_quote(word)).collect();
                f.write_str(&words.join(" "))
            }
            Self::Exactly(saved) => match saved.command() {
                Some(command) => f.write_str(command),
                None => write!(f, "{} {}", saved.tool, saved.input),
            },
        }
    }
}

impl Place {
    fn may_hold(&self, elsewhere: bool, project: &dyn Fn() -> Option<PathBuf>) -> bool {
        match self {
            Self::Everywhere | Self::Folder(_) => true,
            Self::Projects(projects) => {
                elsewhere || project().is_none_or(|project| projects.contains(&project))
            }
        }
    }

    fn surely_holds(
        &self,
        parts: &[Part],
        cwd: &Path,
        project: &dyn Fn() -> Option<PathBuf>,
    ) -> bool {
        match self {
            Self::Everywhere => true,
            Self::Projects(projects) => {
                !parts.iter().any(acts_elsewhere)
                    && project().is_some_and(|project| projects.contains(&project))
            }
            Self::Folder(folder) => cwd.canonicalize().is_ok_and(|cwd| cwd == *folder),
        }
    }
}

impl Rule {
    pub fn check(&self, repos: &[PathBuf]) -> Result<()> {
        let length = self.covers.to_string().chars().count();
        ensure!(
            length <= MAX_RULE_CHARS,
            "The rule has {length} characters, and a rule can have {MAX_RULE_CHARS} at most."
        );
        let is_exact = matches!(self.covers, Covers::Exactly(_));
        ensure!(
            is_exact || !matches!(self.place, Place::Folder(_)),
            "A rule about the first words of a command can't hold in one folder. Say where it \
             holds with --project or --all."
        );
        if self.answer == RuleAnswer::AskFirst {
            return Ok(());
        }
        if let Some(why) = self.covers.why_never() {
            bail!("{why}");
        }
        let Place::Projects(projects) = &self.place else {
            return Ok(());
        };
        if let Some(other) = projects.iter().find(|project| !repos.contains(project)) {
            bail!(
                "{} isn't one of the bot's repositories. An allow rule holds only in those.",
                other.display()
            );
        }
        ensure!(
            !self.covers.parts().iter().any(acts_elsewhere),
            "This command names the folder or repository it acts on, so a rule for some \
             repositories would never allow it."
        );
        Ok(())
    }
}

pub fn judge<'r>(asked: &Asked, rules: &'r [Rule], limits: &Limits) -> Verdict<'r> {
    if let Some(asks) = asks(asked, rules, limits.project) {
        return asks;
    }
    if let Some(why) = coverage::why_never(asked.tool, asked.input) {
        return Verdict::Never(why);
    }
    if (limits.is_refused)() {
        return Verdict::Never(Why::Refused);
    }
    let parts = asked
        .command()
        .and_then(shell_text::parts)
        .unwrap_or_default();
    rules
        .iter()
        .filter(|rule| rule.answer == RuleAnswer::AlwaysAllow && rule.covers.allows(asked))
        .find(|rule| rule.place.surely_holds(&parts, asked.cwd, limits.project))
        .map_or(Verdict::Coverable, Verdict::Allowed)
}

pub fn asks<'r>(
    asked: &Asked,
    rules: &'r [Rule],
    project: &dyn Fn() -> Option<PathBuf>,
) -> Option<Verdict<'r>> {
    let command = asked.command()?;
    let mut rules = rules
        .iter()
        .filter(|rule| rule.answer == RuleAnswer::AskFirst)
        .peekable();
    rules.peek()?;
    let taken_apart = shell_text::parts(command);
    let parts = taken_apart.as_deref().unwrap_or_default();
    let moves = parts.iter().any(changes_folder);
    let matching = rules.find(|rule| {
        parts.iter().any(|part| {
            rule.covers.asks_before(part)
                && rule
                    .place
                    .may_hold(moves || names_another_folder(part), project)
        })
    });
    if let Some(rule) = matching {
        return Some(Verdict::AskFirst(rule));
    }
    (taken_apart.is_none() || !parts.iter().all(is_readable)).then_some(Verdict::AskUnreadable)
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
    part.is_fixed && !runs_shell_text(part)
}

pub(crate) fn runs_shell_text(part: &Part) -> bool {
    part.words[assignments(part)..]
        .split_first()
        .is_some_and(|(program, words)| {
            shell_text::is_shell_word(program)
                || runs_others(program)
                || runs_other_words(file_name(program), words)
        })
}

fn runs_other_words(program: &str, words: &[String]) -> bool {
    match program {
        "find" => words
            .iter()
            .any(|word| word.starts_with("-exec") || word.starts_with("-ok")),
        "fd" | "fdfind" => words
            .iter()
            .any(|word| word.starts_with("--exec") || is_fd_exec(word)),
        name => RUNS_OTHERS_WITH
            .iter()
            .any(|(runner, with)| name == *runner && words.iter().any(|word| names(word, with))),
    }
}

pub(crate) fn names(word: &str, wanted: &str) -> bool {
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    let letter = wanted
        .strip_prefix('-')
        .filter(|letter| letter.chars().count() == 1);
    match letter {
        Some(letter) => !word.starts_with("--") && word.starts_with('-') && word.contains(letter),
        None if wanted.starts_with("--") => name.len() > 2 && wanted.starts_with(name),
        None if wanted.starts_with('-') => word.starts_with(wanted),
        None => word == wanted,
    }
}

fn is_fd_exec(word: &str) -> bool {
    !word.starts_with("--") && word.starts_with('-') && word.contains(['x', 'X'])
}

fn runs_others(program: &str) -> bool {
    let name = file_name(program).to_ascii_lowercase();
    AgentKind::from_str(&name).is_some() || RUNS_OTHERS.contains(&unversioned(&name))
}

fn unversioned(name: &str) -> &str {
    name.trim_end_matches(|ch: char| ch.is_ascii_digit() || ch == '.')
}

fn acts_elsewhere(part: &Part) -> bool {
    changes_folder(part) || names_another_folder(part)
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
            names(word, "-C")
                || names(word, "-R")
                || word.contains("://")
                || OTHER_FOLDER_OPTIONS.contains(&option)
        })
}

pub(crate) fn assignments(part: &Part) -> usize {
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

pub(crate) fn file_name(program: &str) -> &str {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
}

pub fn add(rules: &mut Vec<Rule>, rule: Rule, repos: &[PathBuf]) -> Result<()> {
    rule.check(repos)?;
    ensure!(
        count(rules, rule.answer) < MAX_RULES_PER_ANSWER,
        "The bot has {MAX_RULES_PER_ANSWER} {} rules, the most a bot can have. Remove or edit one first.",
        match rule.answer {
            RuleAnswer::AskFirst => "ask-first",
            RuleAnswer::AlwaysAllow => "allow",
        }
    );
    rules.push(rule);
    Ok(())
}

pub fn count(rules: &[Rule], answer: RuleAnswer) -> usize {
    rules.iter().filter(|rule| rule.answer == answer).count()
}

pub fn add_in_place_of_oldest(
    rules: &mut Vec<Rule>,
    rule: Rule,
    repos: &[PathBuf],
) -> Result<Option<Rule>> {
    rule.check(repos)?;
    let is_full = count(rules, rule.answer) >= MAX_RULES_PER_ANSWER;
    let oldest = rules
        .iter()
        .enumerate()
        .filter(|(_, saved)| is_full && saved.answer == rule.answer)
        .min_by_key(|(_, saved)| saved.added_at)
        .map(|(at, _)| at);
    let replaced = oldest.map(|at| rules.remove(at));
    rules.push(rule);
    Ok(replaced)
}

#[derive(Debug, Default)]
pub struct Change<'a> {
    pub command: Option<&'a str>,
    pub extent: Option<Extent>,
    pub place: Option<Place>,
}

pub fn edit(rules: &mut [Rule], id: &str, change: Change, repos: &[PathBuf]) -> Result<Rule> {
    let rule = rules
        .iter_mut()
        .find(|rule| rule.id == id)
        .with_context(|| no_rule(id))?;
    let edited = Rule {
        covers: rule.covers.edited(change.command, change.extent)?,
        place: change.place.unwrap_or_else(|| rule.place.clone()),
        ..rule.clone()
    };
    edited.check(repos)?;
    *rule = edited.clone();
    Ok(edited)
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
mod allow_tests;
#[cfg(test)]
#[path = "bot_rules_tests.rs"]
pub(crate) mod tests;
