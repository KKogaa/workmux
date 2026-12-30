use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::{file_name, is_assignment, names, runs_other_words, runs_others, unversioned};
use crate::cli::{may_be_covered, may_be_covered_with_more_words};
use crate::codemaxxing::bot_guard::{deletes, has_only_approvable_input};
use crate::codemaxxing::shell_text::{self, Part};

const READING_TOOLS: [&str; 5] = ["Glob", "Grep", "Read", "WebFetch", "WebSearch"];

pub(super) const NEVER_ALLOWED: [&str; 121] = [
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
    "conda",
    "cp",
    "cua-driver",
    "curl",
    "dbus-run-session",
    "dbus-send",
    "dd",
    "docker-compose",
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
    "ipython",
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
    "luajit",
    "man",
    "mapfile",
    "more",
    "mosh",
    "mv",
    "mysql",
    "nano",
    "nawk",
    "nc",
    "ncat",
    "nerdctl",
    "netcat",
    "niri",
    "nix",
    "nix-shell",
    "nodejs",
    "nodemon",
    "nsenter",
    "nvim",
    "open",
    "patch",
    "perf",
    "psql",
    "pyenv",
    "r",
    "racket",
    "rbenv",
    "readarray",
    "rlwrap",
    "rscript",
    "rsync",
    "run0",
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
pub(super) const NEVER_ALLOWED_WITH: [(&str, &str); 57] = [
    ("find", "-delete"),
    ("find", "-fls"),
    ("find", "-fprint"),
    ("gh", "--clone"),
    ("gh", "alias"),
    ("gh", "api"),
    ("gh", "auth"),
    ("gh", "clone"),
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
    ("git", "--output-directory"),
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
    ("git", "init"),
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
    ("yq", "--in-place"),
    ("yq", "--inplace"),
    ("yq", "--split-exp"),
    ("yq", "--split-exp-file"),
    ("yq", "-i"),
    ("yq", "-s"),
];
pub(super) const TASK_RUNNERS: [&str; 29] = [
    "ant", "bazel", "brew", "bundle", "cargo", "cmake", "composer", "dotnet", "gem", "gmake", "go",
    "gradle", "just", "make", "mise", "mix", "mvn", "ninja", "nox", "npm", "pip", "pnpm", "poetry",
    "rake", "task", "tox", "turbo", "uv", "yarn",
];
pub(super) const DELETING_WORDS: [&str; 15] = [
    "clean",
    "drop",
    "mirror",
    "prune",
    "rimraf",
    "rm",
    "rmdir",
    "shred",
    "trash",
    "trash-put",
    "truncate",
    "uninstall",
    "unlink",
    "wipe",
    "zap",
];

pub(super) const DELETES_WITH: [(&str, &str); 7] = [
    ("gh", "--clobber"),
    ("git", "--delete"),
    ("git", "--hard"),
    ("git", "--mirror"),
    ("git", "--prune"),
    ("git", "-D"),
    ("git", "-d"),
];
const PRUNING_COMMANDS: [&str; 3] = ["fetch", "pull", "remote"];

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
        takes_pipe: false,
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
    if deletes(&part.words.join(" "))
        || part.words.iter().any(|word| names_a_delete(word))
        || has_one_of(&DELETES_WITH, &name, words).is_some()
        || (name == "git" && deletes_a_git_ref(words))
        || (name == "gh" && deletes_a_pr_branch(words))
    {
        return Some(Why::Deletes);
    }
    let runs_any = program.contains('/')
        || shell_text::is_shell_word(program)
        || runs_others(program)
        || [name.as_str(), unversioned(&name)]
            .iter()
            .any(|name| NEVER_ALLOWED.contains(name));
    if runs_any {
        return Some(Why::RunsOthers(program.clone()));
    }
    if runs_other_words(&name, words) {
        return Some(Why::RunsOthers(part.words.join(" ")));
    }
    if let Some(with) = has_one_of(&NEVER_ALLOWED_WITH, &name, words) {
        return Some(Why::RunsOthers(format!("{program} {with}")));
    }
    (name == "workmux" && !workmux_may(&part.words)).then_some(Why::Workmux)
}

fn has_one_of(
    list: &[(&str, &'static str)],
    program: &str,
    words: &[String],
) -> Option<&'static str> {
    list.iter()
        .find(|(name, with)| program == *name && words.iter().any(|word| names(word, with)))
        .map(|(_, with)| *with)
}

fn deletes_a_pr_branch(words: &[String]) -> bool {
    let has = |wanted: &str| words.iter().any(|word| names(word, wanted));
    has("-d") && (has("merge") || has("close"))
}

fn deletes_a_git_ref(words: &[String]) -> bool {
    let has = |wanted: &str| words.iter().any(|word| names(word, wanted));
    let empties_a_ref = words
        .iter()
        .any(|word| word.trim_start_matches('+').starts_with(':'));
    (has("push") && empties_a_ref) || (has("-p") && PRUNING_COMMANDS.into_iter().any(has))
}

fn names_a_delete(word: &str) -> bool {
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    DELETING_WORDS.contains(&name.as_str()) || NAMES_A_DELETE.is_match(word)
}
