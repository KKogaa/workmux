use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::bot_guard::real_path;
use super::shell_text::{self, Part};
use crate::bot_rules::{assignments, file_name, runs_shell_text};
use crate::multiplexer::Multiplexer;

pub(super) const KEYS_MESSAGE: &str = "workmux: a bot can't press keys for the person. \
     To write to an agent use `workmux send`. To type in a pane name it by its id, as in `-t %12`; \
     a bot's chat and a pane that runs workmux are never allowed. \
     For tests start your own server and write its name in every command, as in `tmux -L my-test`.";
pub(super) const WEB_MESSAGE: &str = "workmux: only a person can open the web panel or read its link. \
     `workmux web status` shows whether it runs.";

const TMUX_SEPARATOR: &str = "\u{1f}";
const DEFAULT_SERVER: &str = "default";
const PERSONS_PROGRAMS: [&str; 2] = ["workmux", "tmux"];
/// tmux takes any unambiguous start of a command name, so these are the shortest prefixes to match.
const PASTES: &str = "pa";
const PASTE_NAMES: [&str; 2] = ["paste-buffer", "pasteb"];
const PIPES: &str = "pi";
const SENDS: &str = "send-k";
const RUNS_COMMANDS: [&str; 6] = ["bind", "command-p", "conf", "if", "run", "set-h"];

pub(super) struct Tmux {
    pub server: PathBuf,
    pub free_panes: HashSet<String>,
}

impl Tmux {
    pub fn read(mux: &dyn Multiplexer) -> Self {
        Self {
            server: PathBuf::from(mux.instance_id()),
            free_panes: free_panes(mux).unwrap_or_else(|error| {
                tracing::warn!(%error, "could not list the panes a bot may type in");
                HashSet::new()
            }),
        }
    }

    fn is_private(&self, server: &str, text: &str, cwd: &Path) -> bool {
        let name = Path::new(server).file_name();
        is_written_out(server, text)
            && name
                .is_some_and(|name| name != DEFAULT_SERVER && Some(name) != self.server.file_name())
            && real_path(&cwd.join(server)) != real_path(&self.server)
    }
}

fn free_panes(mux: &dyn Multiplexer) -> anyhow::Result<HashSet<String>> {
    let chats: HashSet<String> = mux
        .bot_chat_panes()?
        .into_values()
        .map(|chat| chat.pane_id)
        .collect();
    let runs_persons_program = |command: Option<&str>| {
        command.is_none_or(|command| PERSONS_PROGRAMS.contains(&file_name(command)))
    };
    Ok(mux
        .get_all_live_pane_info()?
        .into_iter()
        .filter(|(_, pane)| !runs_persons_program(pane.current_command.as_deref()))
        .map(|(pane_id, _)| pane_id)
        .filter(|pane_id| !chats.contains(pane_id))
        .collect())
}

pub(super) fn opens_web_panel(text: &str) -> bool {
    calls(text, "workmux").iter().any(|words| {
        let words: Vec<&str> = words
            .iter()
            .map(String::as_str)
            .skip_while(|word| word.starts_with('-'))
            .collect();
        let opens = match words.as_slice() {
            ["web", "stop" | "help", ..] => false,
            ["web", "status", options @ ..] => options.iter().any(|word| word.starts_with("--qr")),
            ["web" | "_web-serve", ..] => true,
            _ => false,
        };
        opens && !words.iter().any(|word| matches!(*word, "-h" | "--help"))
    })
}

pub(super) fn presses_keys(text: &str, cwd: &Path, tmux: impl Fn() -> Tmux) -> bool {
    let calls: Vec<Call> = calls(text, "tmux")
        .iter()
        .map(|words| Call::of(words))
        .collect();
    if !calls.iter().any(Call::may_press) {
        return false;
    }
    let tmux = tmux();
    calls.iter().any(|call| call.presses(text, cwd, &tmux))
}

fn calls(text: &str, program: &str) -> Vec<Vec<String>> {
    let parts = shell_text::parts(text);
    let is_plain = parts
        .as_ref()
        .is_some_and(|parts| !parts.iter().any(runs_shell_text));
    let started = parts
        .iter()
        .flatten()
        .filter_map(|part| program_call(part, program).or_else(|| looked_up_call(part, program)));
    let rough = if is_plain {
        Vec::new()
    } else {
        rough_tmux_parts(text)
    };
    let names_program = rough
        .iter()
        .flat_map(|part| &part.words)
        .any(|word| file_name(word) == program);
    let named = rough.iter().filter_map(|part| {
        names_program
            .then(|| call_or_tmux_command(part, program))
            .flatten()
            .or_else(|| looked_up_call(part, program))
    });
    started.chain(named).collect()
}

fn rough_tmux_parts(text: &str) -> Vec<Part> {
    let text = ["\\;", "';'", "\";\""]
        .iter()
        .fold(text.to_string(), |text, between| {
            text.replace(between, &format!(" {TMUX_SEPARATOR} "))
        });
    shell_text::rough_parts(&text)
}

fn program_call(part: &Part, program: &str) -> Option<Vec<String>> {
    let words = &part.words[assignments(part)..];
    let at = words.iter().position(|word| file_name(word) == program)?;
    (at == 0 || runs_shell_text(part)).then(|| words[at + 1..].to_vec())
}

/// `$(which tmux) send-keys`, or a program kept in a variable.
fn looked_up_call(part: &Part, program: &str) -> Option<Vec<String>> {
    let (first, words) = part.words[assignments(part)..].split_first()?;
    let names_a_send = words
        .iter()
        .any(|word| word.starts_with(SENDS) || word.starts_with(PASTE_NAMES[0]));
    let is_likely = program == "tmux" && first.starts_with(['$', '`']) && names_a_send;
    is_likely.then(|| words.to_vec())
}

fn call_or_tmux_command(part: &Part, program: &str) -> Option<Vec<String>> {
    let continues = || {
        let is_tmux_command =
            program == "tmux" && part.words.first().is_some_and(|word| sends(word));
        is_tmux_command.then(|| part.words.clone())
    };
    program_call(part, program).or_else(continues)
}

#[derive(Default)]
struct Options {
    flags: Vec<(char, String)>,
    waits: Option<char>,
    rest: Vec<String>,
}

impl Options {
    fn of(words: &[String], with_value: &str) -> Self {
        words.iter().fold(Self::default(), |mut options, word| {
            options.take(word, with_value);
            options
        })
    }

    fn take(&mut self, word: &str, with_value: &str) {
        if let Some(flag) = self.waits.take() {
            self.flags.push((flag, word.to_string()));
            return;
        }
        let letters = word
            .strip_prefix('-')
            .filter(|letters| self.rest.is_empty() && !letters.is_empty());
        let Some(letters) = letters else {
            self.rest.push(word.to_string());
            return;
        };
        let at = letters.find(|letter| with_value.contains(letter));
        let (plain, valued) = letters.split_at(at.unwrap_or(letters.len()));
        self.flags
            .extend(plain.chars().map(|flag| (flag, String::new())));
        let mut valued = valued.chars();
        match (valued.next(), valued.as_str()) {
            (Some(flag), "") => self.waits = Some(flag),
            (Some(flag), value) => self.flags.push((flag, value.to_string())),
            (None, _) => {}
        }
    }

    fn has(&self, flag: char) -> bool {
        self.flags.iter().any(|(name, _)| *name == flag)
    }

    fn values(&self, flags: &[char]) -> Vec<&str> {
        let named = self.flags.iter().filter(|(name, _)| flags.contains(name));
        named.map(|(_, value)| value.as_str()).collect()
    }
}

struct Call {
    options: Options,
    commands: Vec<Vec<String>>,
}

impl Call {
    fn of(words: &[String]) -> Self {
        let options = Options::of(words, "cfLST");
        let words: Vec<&str> = options
            .rest
            .iter()
            .flat_map(|word| match word.strip_suffix(';') {
                Some(word) => vec![word, ";"],
                None => vec![word.as_str()],
            })
            .collect();
        let commands = words
            .split(|word| matches!(*word, ";" | TMUX_SEPARATOR))
            .map(|command| command.iter().map(|word| word.to_string()).collect())
            .collect();
        Self { options, commands }
    }

    fn may_press(&self) -> bool {
        self.options.has('C') || self.commands.iter().any(|command| may_press(command))
    }

    fn presses(&self, text: &str, cwd: &Path, tmux: &Tmux) -> bool {
        let servers = self.options.values(&['L', 'S']);
        let is_private = !servers.is_empty()
            && servers
                .iter()
                .all(|server| tmux.is_private(server, text, cwd));
        if is_private {
            return self.commands.iter().any(|command| {
                presses_client_keys(command)
                    || types_a_press(command, cwd, tmux, Self::names_server)
            });
        }
        self.options.has('C')
            || self
                .commands
                .iter()
                .filter(|command| may_press(command))
                .any(|command| {
                    presses_client_keys(command)
                        || !is_free(command, text, tmux)
                        || types_a_press(command, cwd, tmux, |_| true)
                })
    }

    fn names_server(&self) -> bool {
        !self.options.values(&['L', 'S']).is_empty()
    }
}

fn types_a_press(
    command: &[String],
    cwd: &Path,
    tmux: &Tmux,
    reaches_person: fn(&Call) -> bool,
) -> bool {
    command
        .iter()
        .filter(|word| word.contains(char::is_whitespace))
        .any(|word| {
            calls(word, "tmux")
                .iter()
                .map(|words| Call::of(words))
                .any(|call| reaches_person(&call) && call.presses(word, cwd, tmux))
        })
}

fn may_press(command: &[String]) -> bool {
    let Some((name, args)) = command.split_first() else {
        return false;
    };
    if name.starts_with(PIPES) {
        return Options::of(args, "t").has('I');
    }
    let runs_commands = RUNS_COMMANDS.iter().any(|start| name.starts_with(start));
    let names_keys = |word: &str| {
        word.starts_with(SENDS) || word.starts_with("paste") || (runs_commands && word == "send")
    };
    let is_edge = |ch: char| ch.is_whitespace() || "'\"`;|&(){}".contains(ch);
    sends(name) || args.iter().any(|arg| arg.split(is_edge).any(names_keys))
}

fn sends(name: &str) -> bool {
    name == "send"
        || name.starts_with(SENDS)
        || (name.starts_with(PASTES) && PASTE_NAMES.iter().any(|full| full.starts_with(name)))
}

/// `send-keys -K` presses keys in the person's own terminal, whatever the pane.
fn presses_client_keys(command: &[String]) -> bool {
    let sent = command.split_first().filter(|(name, _)| sends(name));
    sent.is_some_and(|(_, args)| Options::of(args, "bcNst").has('K'))
}

fn is_free(command: &[String], text: &str, tmux: &Tmux) -> bool {
    let typed = command
        .split_first()
        .filter(|(name, _)| sends(name) || name.starts_with(PIPES));
    typed.is_some_and(|(_, args)| {
        let options = Options::of(args, "bcNst");
        let panes = options.values(&['t']);
        !panes.is_empty()
            && panes
                .iter()
                .all(|pane| is_written_out(pane, text) && tmux.free_panes.contains(*pane))
    })
}

fn is_written_out(value: &str, text: &str) -> bool {
    let is_edge = |ch: char| ch.is_whitespace() || "'\";".contains(ch);
    !value.contains(|ch: char| !ch.is_ascii_alphanumeric() && !"%._/:@+=-".contains(ch))
        && text
            .split(is_edge)
            .any(|word| word == value || (word.starts_with('-') && word.ends_with(value)))
}

#[cfg(test)]
#[path = "bot_buttons_tests.rs"]
mod tests;
