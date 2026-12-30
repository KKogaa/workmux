use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::{file_name, is_assignment, names, runs_other_words, runs_others, unversioned};
use crate::cli::{may_be_covered, may_be_covered_with_more_words};
use crate::codemaxxing::bot_guard::{deletes, has_only_approvable_input};
use crate::codemaxxing::shell_text::{self, Part};

const READING_TOOLS: [&str; 5] = ["Glob", "Grep", "Read", "WebFetch", "WebSearch"];

pub(super) const NEVER_ALLOWED: [&str; 111] = [
    "alacritty",
    "ansible",
    "ansible-playbook",
    "autoload",
    "bind",
    "bwrap",
    "caffeinate",
    "chrt",
    "clojure",
    "compgen",
    "cp",
    "cua-driver",
    "curl",
    "dbus-run-session",
    "dbus-send",
    "dd",
    "dotool",
    "dtach",
    "ed",
    "electron",
    "elixir",
    "emacs",
    "emulate",
    "enable",
    "erl",
    "ex",
    "expect",
    "fakeroot",
    "faketime",
    "fc",
    "firejail",
    "flatpak",
    "foot",
    "fzf",
    "gdb",
    "gdbus",
    "ghci",
    "ghostty",
    "groovy",
    "guile",
    "hash",
    "hyperfine",
    "hyprctl",
    "i3-msg",
    "iex",
    "install",
    "irb",
    "java",
    "jshell",
    "julia",
    "konsole",
    "launchctl",
    "less",
    "let",
    "lldb",
    "ln",
    "ltrace",
    "man",
    "mapfile",
    "more",
    "mosh",
    "mv",
    "mysql",
    "nano",
    "nc",
    "ncat",
    "netcat",
    "niri",
    "nix",
    "nix-shell",
    "nodemon",
    "nsenter",
    "nvim",
    "open",
    "patch",
    "perf",
    "psql",
    "r",
    "racket",
    "readarray",
    "rlwrap",
    "rscript",
    "rsync",
    "runcon",
    "scp",
    "sftp",
    "socat",
    "sqlite",
    "ssh-agent",
    "start-stop-daemon",
    "swaymsg",
    "systemctl",
    "tar",
    "tclsh",
    "tee",
    "telnet",
    "ts-node",
    "tsx",
    "unbuffer",
    "valgrind",
    "vi",
    "view",
    "vim",
    "vimdiff",
    "watchexec",
    "wget",
    "xdg-open",
    "xterm",
    "zargs",
    "zip",
    "zmodload",
];
pub(super) const NEVER_ALLOWED_WITH: [(&str, &str); 48] = [
    ("find", "-delete"),
    ("find", "-fls"),
    ("find", "-fprint"),
    ("gh", "alias"),
    ("gh", "api"),
    ("gh", "auth"),
    ("gh", "codespace"),
    ("gh", "config"),
    ("gh", "copilot"),
    ("gh", "cs"),
    ("gh", "ext"),
    ("gh", "extension"),
    ("gh", "extensions"),
    ("git", "--config-env"),
    ("git", "--exec-path"),
    ("git", "--ext-diff"),
    ("git", "--open-files-in-pager"),
    ("git", "--output"),
    ("git", "--receive-pack"),
    ("git", "--upload-pack"),
    ("git", "-O"),
    ("git", "-c"),
    ("git", "-o"),
    ("git", "citool"),
    ("git", "clone"),
    ("git", "config"),
    ("git", "credential"),
    ("git", "daemon"),
    ("git", "difftool"),
    ("git", "filter-branch"),
    ("git", "gui"),
    ("git", "hook"),
    ("git", "instaweb"),
    ("git", "mergetool"),
    ("git", "send-email"),
    ("kubectl", "debug"),
    ("kubectl", "edit"),
    ("kubectl", "exec"),
    ("kubectl", "run"),
    ("printf", "-v"),
    ("rg", "--hostname-bin"),
    ("rg", "--pre"),
    ("sort", "--compress-program"),
    ("sort", "--output"),
    ("sort", "-o"),
    ("split", "--filter"),
    ("test", "-v"),
    ("yq", "-i"),
];
pub(super) const TASK_RUNNERS: [&str; 29] = [
    "ant", "bazel", "brew", "bundle", "cargo", "cmake", "composer", "dotnet", "gem", "gmake", "go",
    "gradle", "just", "make", "mise", "mix", "mvn", "ninja", "nox", "npm", "pip", "pnpm", "poetry",
    "rake", "task", "tox", "turbo", "uv", "yarn",
];
pub(super) const DELETING_WORDS: [&str; 12] = [
    "clean",
    "drop",
    "mirror",
    "prune",
    "rm",
    "rmdir",
    "shred",
    "truncate",
    "uninstall",
    "unlink",
    "wipe",
    "zap",
];

const DELETING_GIT_OPTIONS: [&str; 6] = ["-D", "-d", "--delete", "--hard", "--mirror", "--prune"];

static NAMES_A_DELETE: LazyLock<Regex> = LazyLock::new(|| pattern("delete|remove|destroy|purge"));
static ACTING_TOOL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        "delete|remove|destroy|purge|drop|run|exec|eval|shell|terminal|script|key|type|click|press|computer|browser|chrome|playwright",
    )
});

fn pattern(source: &str) -> Regex {
    Regex::new(&format!("(?i){source}")).expect("the patterns are valid")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Deletes,
    RunsOthers(String),
    RunsTasks(String),
    Workmux,
    Redirects,
    Unreadable,
    Tool,
    Refused,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Deletes => {
                f.write_str("No rule can allow a command that deletes, so it asks every time.")
            }
            Self::RunsOthers(command) => write!(
                f,
                "No rule can allow `{command}`: it can run any program, write any file or press \
                 keys for a person."
            ),
            Self::RunsTasks(program) => write!(
                f,
                "No rule can allow every `{program}` command that starts with these words: it runs \
                 what a project's files say."
            ),
            Self::Workmux => f.write_str(
                "A rule can allow only the workmux commands that read or start work, such as \
                 \"workmux list\". The others can type into an agent, run programs or change workmux.",
            ),
            Self::Redirects => {
                f.write_str("No rule can allow a command that reads or writes a file with a redirect.")
            }
            Self::Unreadable => f.write_str(
                "No rule can allow a command with a variable, a pattern, an assignment or a \
                 nested command.",
            ),
            Self::Tool => f.write_str("No rule can allow this tool."),
            Self::Refused => f.write_str("The deny list refuses this."),
        }
    }
}

pub(super) fn why_never(tool: &str, input: &Value) -> Option<Why> {
    if tool == "Bash" {
        let command = input.get("command").and_then(Value::as_str);
        return match command {
            Some(command) if has_only_approvable_input(input) => why_never_command(command),
            _ => Some(Why::Tool),
        };
    }
    if READING_TOOLS.contains(&tool) {
        return None;
    }
    if !tool.starts_with("mcp__") || ACTING_TOOL.is_match(tool) {
        return Some(Why::Tool);
    }
    let text = input.to_string();
    (NAMES_A_DELETE.is_match(&text) || deletes(&text)).then_some(Why::Deletes)
}

pub(super) fn why_never_command(command: &str) -> Option<Why> {
    let parts = shell_text::parts(command).unwrap_or_default();
    if parts.is_empty() {
        return Some(Why::Unreadable);
    }
    if deletes(command) {
        return Some(Why::Deletes);
    }
    parts
        .iter()
        .find_map(|part| why_never_part(part, may_be_covered))
}

pub(super) fn why_never_first_words(words: &[String]) -> Option<Why> {
    let part = Part {
        words: words.to_vec(),
        reads: Vec::new(),
        writes: Vec::new(),
        has_here_text: false,
        is_fixed: true,
    };
    why_never_part(&part, may_be_covered_with_more_words).or_else(|| {
        let program = words.first()?;
        is_task_runner(program).then(|| Why::RunsTasks(program.clone()))
    })
}

pub(super) fn is_task_runner(program: &str) -> bool {
    let name = file_name(program).to_ascii_lowercase();
    TASK_RUNNERS.contains(&unversioned(&name))
}

fn why_never_part(part: &Part, workmux_may: fn(&[String]) -> bool) -> Option<Why> {
    let Some((program, words)) = part.words.split_first() else {
        return Some(Why::Unreadable);
    };
    if !part.is_fixed || is_assignment(program) {
        return Some(Why::Unreadable);
    }
    let mut files = part.reads.iter().chain(&part.writes);
    if part.has_here_text || files.any(|file| file != "/dev/null") {
        return Some(Why::Redirects);
    }
    let name = program.to_ascii_lowercase();
    let deletes_in_git = || {
        let mut options = DELETING_GIT_OPTIONS.iter();
        name == "git" && options.any(|option| words.iter().any(|word| names(word, option)))
    };
    if deletes(&part.words.join(" "))
        || part.words.iter().any(|word| names_a_delete(word))
        || deletes_in_git()
    {
        return Some(Why::Deletes);
    }
    let runs_any = program.contains('/')
        || shell_text::is_shell_word(program)
        || runs_others(program)
        || NEVER_ALLOWED.contains(&unversioned(&name));
    if runs_any {
        return Some(Why::RunsOthers(program.clone()));
    }
    if runs_other_words(&name, words) {
        return Some(Why::RunsOthers(part.words.join(" ")));
    }
    let with = NEVER_ALLOWED_WITH
        .iter()
        .find(|(runner, with)| name == *runner && words.iter().any(|word| names(word, with)));
    if let Some((_, with)) = with {
        return Some(Why::RunsOthers(format!("{program} {with}")));
    }
    (name == "workmux" && !workmux_may(&part.words)).then_some(Why::Workmux)
}

fn names_a_delete(word: &str) -> bool {
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    DELETING_WORDS.contains(&name.as_str()) || NAMES_A_DELETE.is_match(word)
}
