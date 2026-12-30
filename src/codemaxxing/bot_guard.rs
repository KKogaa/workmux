use std::borrow::Cow;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use serde_json::Value;

use super::shell_text::{self, Part};
use super::{HOOK_ALLOW_JSON, HookAnswer, deny, deny_answer, refusal_reason_for_tool};
use crate::agent_setup::claude;
use crate::bot_rules::{self, Asked, Limits, Rule, RuleAnswer, Verdict};
use crate::bot_start::{self, Caller};
use crate::bot_store::{Bot, BotStore, main_repo_root};
use crate::cli::{is_unprompted_note, is_unprompted_start};
use crate::command::bot_loop::log_allowed;
use crate::command::set_window_status::HookInput;
use crate::config::{self, DenyRule};
use crate::multiplexer::{create_backend, detect_backend};
use crate::state::StateStore;
use crate::util::{expand_tilde, normalize_path};

const APPROVABLE_INPUT: [&str; 4] = ["command", "description", "timeout", "run_in_background"];
const READERS: [&str; 11] = [
    "cat", "diff", "grep", "head", "jq", "less", "ls", "rg", "stat", "tail", "wc",
];

static CHANGES_SETTINGS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"workmux[\s'"\\]+(?:bot[\s'"\\]+(?:create|edit|remove|start|pause|resume|stop|memory|rule[\s'"\\]+(?:add|edit|remove)|trigger[\s'"\\]+(?:add|pause|resume|remove|new-secret))\b|codemaxxing\b[^;&|\n]*[\s'"](?:on|off)\b)|@workmux_bot"#,
    )
});
static MEMORY_VERB: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"workmux[\s'"\\]+bot[\s'"\\]+memory\b"#));
static STARTS_WORK: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"workmux[\s'"\\]+(?:add|orchestrator)\b"#));
static STARTS_ORCHESTRATOR: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"workmux[\s'"\\]+orchestrator\b"#));
static DELETES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r#"(?:^|[^\w.-])(?:rm|rmdir|unlink|shred)(?:['"\s]|$)"#,
        r"|\bfind\b[^;&|\n]*\s-delete\b",
        r"|\bgit\b[^;&|\n]*\s(?:clean\b|worktree\s+remove\b|stash\s+(?:drop|clear)\b|reset\b[^;&|\n]*--hard\b)",
        r"|\bgit\b[^;&|\n]*\sbranch\b[^;&|\n]*\s(?:-[a-zA-Z]*[dD]|--delete\b)",
        r"|\bgit\b[^;&|\n]*\stag\b[^;&|\n]*\s(?:-d|--delete)\b",
        r"|\bgit\b[^;&|\n]*\spush\b[^;&|\n]*\s(?:(?:-d|--delete)\b|:\S)",
        r"|\bworkmux\s+(?:(?:remove|rm|merge|close)\b|orchestrator\s+kill\b)",
        r"|(?i:\bgh\b[^;&|\n]*\sdelete\b)",
        r"|\btmux\b[^;&|\n]*\skill-",
    ))
});
static DELETING_TOOL: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^mcp__.*(?:delete|remove)"));

/// The text names a command that deletes something. A text without one may still delete.
pub(crate) fn deletes(text: &str) -> bool {
    DELETES.is_match(text)
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("the guard's patterns are valid")
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Guard {
    Pass,
    Deny(String),
    Ask(Cow<'static, str>),
    Approve,
}

impl Guard {
    pub(crate) fn answer(
        self,
        permission_request: bool,
        codemaxxing: Option<HookAnswer>,
    ) -> Option<HookAnswer> {
        let refused = codemaxxing
            .as_ref()
            .is_some_and(|answer| answer.denial.is_some());
        match self {
            Self::Deny(message) => Some(deny_answer(permission_request, message)),
            _ if refused => codemaxxing,
            Self::Pass => codemaxxing,
            Self::Ask(reason) => (!permission_request).then(|| ask_answer(&reason)),
            Self::Approve => Some(HookAnswer {
                json: HOOK_ALLOW_JSON.to_string(),
                denial: None,
            }),
        }
    }
}

fn ask_answer(reason: &str) -> HookAnswer {
    HookAnswer {
        json: serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "ask",
                "permissionDecisionReason": reason,
            },
        })
        .to_string(),
        denial: None,
    }
}

pub(crate) fn guard(hook: Option<&HookInput>, cwd: &Path) -> Guard {
    let checks = Checks {
        protected: Protected::current,
        caller: || bot_start::caller(create_backend(detect_backend()).as_ref()),
        load: |bot_id: &str| BotStore::new(&crate::xdg::state_dir()?).load(bot_id),
        rules: deny::rules_for,
        bot_rules: || BotStore::new(&crate::xdg::state_dir()?).all_rules(),
        log: |bot: &Bot, reason: String| log_allowed(&bot.dir, reason),
    };
    checks.guard(hook, cwd)
}

#[derive(Default)]
struct SomeRule {
    asks: bool,
    allows: bool,
}

struct Checks<P, C, L, R, B, W> {
    protected: P,
    caller: C,
    load: L,
    rules: R,
    bot_rules: B,
    log: W,
}

impl<P, C, L, R, B, W> Checks<P, C, L, R, B, W>
where
    P: Fn() -> Result<Protected>,
    C: Fn() -> Result<Caller>,
    L: Fn(&str) -> Result<Bot>,
    R: Fn(&Path) -> Result<Vec<DenyRule>>,
    B: Fn() -> Result<Vec<Rule>>,
    W: Fn(&Bot, String) -> Result<()>,
{
    fn guard(&self, hook: Option<&HookInput>, cwd: &Path) -> Guard {
        let Some(hook) = hook else {
            return Guard::Pass;
        };
        let Some((tool, input)) = hook.tool_call() else {
            return Guard::Pass;
        };
        let asked = Asked { tool, input, cwd };
        let command = asked.command().unwrap_or_default();
        let plain_command = shell_text::one_workmux_command(command);
        let plain_start = plain_command
            .as_ref()
            .is_some_and(|words| is_unprompted_start(words));
        let plain_note = plain_command
            .as_ref()
            .is_some_and(|words| is_unprompted_note(words));
        let changes_settings =
            !plain_start && !plain_note && self.changes_settings(tool, input, command, cwd);
        let starts = plain_start
            || (!plain_note && (STARTS_WORK.is_match(command) || has_a_plain_start(command)));
        let deletes = !plain_start
            && !plain_note
            && (DELETES.is_match(command) || DELETING_TOOL.is_match(tool));
        let at_prompt = is_permission_request(hook);
        let some_rule = if command.is_empty() && !at_prompt {
            SomeRule::default()
        } else {
            self.any_rule_answers(&asked, at_prompt)
        };
        let is_special = changes_settings || starts || deletes || plain_note;
        if !(is_special || some_rule.asks || some_rule.allows) {
            return Guard::Pass;
        }

        let caller = match (self.caller)() {
            Ok(Caller::Person) => return Guard::Pass,
            Ok(caller) => caller,
            Err(error) if changes_settings => return Guard::Deny(format!("workmux: {error:#}")),
            Err(error) if some_rule.asks => {
                tracing::warn!(%error, "could not tell which bot is asking");
                return Guard::Ask(
                    "workmux can't tell whether a bot with ask-first rules runs this.".into(),
                );
            }
            Err(error) => {
                tracing::warn!(%error, "could not tell whether a bot is asking");
                return Guard::Pass;
            }
        };
        if changes_settings {
            return Guard::Deny(deny_message(command));
        }
        if starts && self.asks_before(&caller, command) {
            return Guard::Ask("This bot asks before it starts work.".into());
        }
        if some_rule.asks
            && let Caller::Chat { bot_id, .. } = &caller
            && let Some(reason) = self.rule_reason(bot_id, &asked)
        {
            return Guard::Ask(reason);
        }
        let in_chat = matches!(caller, Caller::Chat { .. });
        if deletes && in_chat {
            return Guard::Ask("A bot asks before it deletes anything.".into());
        }
        let approved = (plain_start || plain_note)
            && in_chat
            && at_prompt
            && tool == "Bash"
            && has_only_approvable_input(input)
            && refusal_reason_for_tool(tool, input, cwd, || (self.rules)(cwd)).is_none();
        let approved = approved
            || (some_rule.allows
                && matches!(&caller, Caller::Chat { bot_id, .. } if self.allows_and_logs(bot_id, &asked)));
        if approved {
            Guard::Approve
        } else {
            Guard::Pass
        }
    }

    fn changes_settings(&self, tool: &str, input: &Value, command: &str, cwd: &Path) -> bool {
        let edited = edited_file(tool, input);
        if command.is_empty() && edited.is_none() {
            return false;
        }
        let protected = match (self.protected)() {
            Ok(protected) => protected,
            Err(error) => {
                tracing::warn!(%error, "could not find the files a bot may not change");
                return true;
            }
        };
        CHANGES_SETTINGS.is_match(command)
            || protected.is_named_in(command)
            || protected.is_reached_by(command, cwd)
            || edited.is_some_and(|file| protected.covers(cwd, file))
    }

    fn any_rule_answers(&self, asked: &Asked, at_prompt: bool) -> SomeRule {
        let (ask_first, allow): (Vec<Rule>, Vec<Rule>) = match (self.bot_rules)() {
            Ok(rules) => rules
                .into_iter()
                .partition(|rule| rule.answer == RuleAnswer::AskFirst),
            Err(error) => {
                tracing::warn!(%error, "could not read the rules of every bot");
                return SomeRule {
                    asks: asked.command().is_some(),
                    allows: false,
                };
            }
        };
        let allows = at_prompt
            && !allow.is_empty()
            && matches!(self.judge(asked, &allow), Verdict::Allowed(_));
        SomeRule {
            asks: asks(asked, &ask_first).is_some(),
            allows,
        }
    }

    fn judge<'r>(&self, asked: &Asked, rules: &'r [Rule]) -> Verdict<'r> {
        let limits = Limits {
            project: &|| main_repo_root(asked.cwd).ok(),
            is_refused: &|| {
                let rules = || (self.rules)(asked.cwd);
                refusal_reason_for_tool(asked.tool, asked.input, asked.cwd, rules).is_some()
            },
        };
        bot_rules::judge(asked, rules, &limits)
    }

    fn allows_and_logs(&self, bot_id: &str, asked: &Asked) -> bool {
        let logged = (self.load)(bot_id).and_then(|bot| {
            let Verdict::Allowed(rule) = self.judge(asked, &bot.rules) else {
                return Ok(false);
            };
            let reason = format!("Allowed by rule {}: {}", rule.id, rule.covers);
            (self.log)(&bot, reason).map(|()| true)
        });
        logged.unwrap_or_else(|error| {
            tracing::warn!(%error, bot_id, "could not use the bot's allow rules");
            false
        })
    }

    fn rule_reason(&self, bot_id: &str, asked: &Asked) -> Option<Cow<'static, str>> {
        let rules = match (self.load)(bot_id) {
            Ok(bot) => bot.rules,
            Err(error) => {
                tracing::warn!(%error, bot_id, "could not read the bot's rules");
                return Some("workmux can't read this bot's rules, so it asks.".into());
            }
        };
        match asks(asked, &rules)? {
            Verdict::AskFirst(rule) => {
                Some(format!("Your rule for this bot asks first: {}", rule.covers).into())
            }
            _ => Some(
                "This bot has ask-first rules, and workmux can't tell everything this command runs. \
                 A variable, a pattern, a nested command or a program that runs others always asks."
                    .into(),
            ),
        }
    }

    fn asks_before(&self, caller: &Caller, command: &str) -> bool {
        let Some(bot_id) = caller.bot_id() else {
            return false;
        };
        let adds_own_worker = matches!(
            caller,
            Caller::Work {
                orchestrator: true,
                ..
            }
        ) && !STARTS_ORCHESTRATOR.is_match(command);
        !adds_own_worker && (self.load)(bot_id).map_or(true, |bot| bot.ask_first)
    }
}

fn asks<'r>(asked: &Asked, rules: &'r [Rule]) -> Option<Verdict<'r>> {
    bot_rules::asks(asked, rules, &|| main_repo_root(asked.cwd).ok())
}

fn has_a_plain_start(command: &str) -> bool {
    shell_text::parts(command).is_some_and(|parts| {
        parts.iter().any(|part| {
            let is_workmux = part
                .words
                .first()
                .is_some_and(|program| program.eq_ignore_ascii_case("workmux"));
            is_workmux && is_unprompted_start(&part.words)
        })
    })
}

fn deny_message(command: &str) -> String {
    if MEMORY_VERB.is_match(command) {
        return "workmux: only a person can edit, undo or change a bot's memory. \
                To save a note to your own memory, run one plain command with no `$` or backticks: \
                `workmux bot memory <id> --add \"<one line>\"`."
            .to_string();
    }
    "workmux: only a person can change a bot, its files or its permissions. Read a bot with `workmux bot show`, and ask the person to make changes in their own terminal."
        .to_string()
}

pub(crate) fn is_permission_request(hook: &HookInput) -> bool {
    hook.event() == Some("PermissionRequest")
}

fn edited_file<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    let key = match tool {
        "Write" | "Edit" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        _ => return None,
    };
    input.get(key)?.as_str()
}

pub(crate) fn has_only_approvable_input(input: &Value) -> bool {
    input.as_object().is_some_and(|input| {
        input
            .keys()
            .all(|key| APPROVABLE_INPUT.contains(&key.as_str()))
    })
}

struct Protected {
    bots: PathBuf,
    home: Option<PathBuf>,
    real_bots: PathBuf,
    real_files: Vec<PathBuf>,
    names: Vec<OsString>,
}

impl Protected {
    fn current() -> Result<Self> {
        let state = crate::xdg::state_dir()?;
        let files = claude::settings_files()
            .into_iter()
            .chain(config::global_config_candidates())
            .chain([StateStore::codemaxxing_file(&state)])
            .collect();
        Ok(Self::new(
            BotStore::new(&state).root().to_path_buf(),
            home::home_dir(),
            files,
        ))
    }

    fn new(bots: PathBuf, home: Option<PathBuf>, files: Vec<PathBuf>) -> Self {
        let names = files
            .iter()
            .chain([&bots])
            .filter_map(|path| path.file_name())
            .map(OsString::from)
            .collect();
        let real_files = files
            .into_iter()
            .map(|path| real_path(&path).unwrap_or(path))
            .collect();
        Self {
            real_bots: real_path(&bots).unwrap_or_else(|| bots.clone()),
            bots,
            home,
            real_files,
            names,
        }
    }

    fn is_named_in(&self, command: &str) -> bool {
        let in_home = self
            .home
            .as_ref()
            .and_then(|home| self.bots.strip_prefix(home).ok())
            .map(|rest| rest.display().to_string());
        command.contains(&*self.bots.to_string_lossy())
            || in_home.is_some_and(|rest| {
                ["~", "$HOME", "${HOME}"]
                    .iter()
                    .any(|home| command.contains(&format!("{home}/{rest}")))
            })
    }

    /// A command that reaches a protected file by a path that isn't written out in full.
    fn is_reached_by(&self, command: &str, cwd: &Path) -> bool {
        let is_edge = |ch: char| ch.is_whitespace() || "'\"`;|&()<>=,".contains(ch);
        let names_bots = command
            .split(is_edge)
            .filter(|text| text.contains('/'))
            .any(|text| self.is_in_bots(&self.shell_path(cwd, text)));
        names_bots
            || match shell_text::parts(command) {
                Some(parts) => {
                    self.is_changed_by(&parts, cwd)
                        || (parts.iter().any(bot_rules::runs_shell_text)
                            && self.is_changed_by(&shell_text::rough_parts(command), cwd))
                }
                None => self.is_changed_by(&shell_text::rough_parts(command), cwd),
            }
    }

    fn is_changed_by(&self, parts: &[Part], cwd: &Path) -> bool {
        let start = (cwd.to_path_buf(), false);
        let (_, found) = parts.iter().fold(start, |(folder, found), part| {
            let found =
                found || self.changes(part, cwd) || (folder != cwd && self.changes(part, &folder));
            (self.folder_after(part, folder), found)
        });
        found
    }

    fn folder_after(&self, part: &Part, folder: PathBuf) -> PathBuf {
        match part.words.split_first() {
            Some((cd, [])) if cd == "cd" => self.home.clone().unwrap_or(folder),
            Some((cd, words)) if matches!(cd.as_str(), "cd" | "pushd") => words
                .iter()
                .find(|word| !word.starts_with('-'))
                .map_or(folder.clone(), |to| self.shell_path(&folder, to)),
            _ => folder,
        }
    }

    fn changes(&self, part: &Part, folder: &Path) -> bool {
        let mut commands = part
            .words
            .iter()
            .filter(|word| !shell_text::is_shell_word(word));
        let only_reads = commands.next().is_some_and(|program| {
            Path::new(program)
                .file_name()
                .is_some_and(|name| READERS.iter().any(|reader| name == *reader))
        });
        let named: Vec<PathBuf> = part
            .words
            .iter()
            .flat_map(|word| [Some(word.as_str()), word.split_once('=').map(|(_, to)| to)])
            .flatten()
            .map(|text| self.shell_path(folder, text))
            .collect();
        let real: Vec<PathBuf> = named.iter().filter_map(|path| real_path(path)).collect();
        let written = part
            .writes
            .iter()
            .map(|text| self.shell_path(folder, text))
            .any(|path| self.is_in_bots(&path) || self.is_setting(&path));
        written
            || real.iter().any(|path| path.starts_with(&self.real_bots))
            || (!only_reads
                && (real.iter().any(|path| self.is_real_setting(path))
                    || self.is_copied_over(&named)))
    }

    /// `cp other/settings.json ~/.claude` names the folder, not the file it replaces.
    fn is_copied_over(&self, named: &[PathBuf]) -> bool {
        let names: Vec<&OsString> = self
            .names
            .iter()
            .filter(|name| {
                named
                    .iter()
                    .any(|path| path.file_name() == Some(name.as_os_str()))
            })
            .collect();
        !names.is_empty()
            && named.iter().filter(|path| path.is_dir()).any(|folder| {
                names.iter().any(|name| {
                    let target = folder.join(name);
                    self.is_in_bots(&target) || self.is_setting(&target)
                })
            })
    }

    fn shell_path(&self, folder: &Path, text: &str) -> PathBuf {
        let in_home = ["~", "$HOME", "${HOME}"]
            .iter()
            .filter_map(|home| text.strip_prefix(home))
            .find(|rest| rest.is_empty() || rest.starts_with('/'));
        let path = match (in_home, &self.home) {
            (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
            _ => folder.join(text),
        };
        normalize_path(&path)
    }

    fn is_in_bots(&self, path: &Path) -> bool {
        real_path(path).is_some_and(|real| real.starts_with(&self.real_bots))
    }

    fn is_setting(&self, path: &Path) -> bool {
        real_path(path).is_some_and(|real| self.is_real_setting(&real))
    }

    fn is_real_setting(&self, real: &Path) -> bool {
        self.real_files.iter().any(|file| real.starts_with(file))
    }

    fn covers(&self, cwd: &Path, file: &str) -> bool {
        let target = cwd.join(expand_tilde(file));
        self.covers_real(&normalize_path(&target)) || self.covers_real(&target)
    }

    fn covers_real(&self, target: &Path) -> bool {
        real_path(target)
            .is_none_or(|real| real.starts_with(&self.real_bots) || self.is_real_setting(&real))
    }
}

fn real_path(path: &Path) -> Option<PathBuf> {
    let leads_nowhere = path.is_symlink() && !path.exists();
    if leads_nowhere {
        return None;
    }
    path.ancestors().find_map(|parent| {
        let real = parent.canonicalize().ok()?;
        let rest = path.strip_prefix(parent).ok()?;
        Some(normalize_path(&real.join(rest)))
    })
}

#[cfg(test)]
#[path = "bot_guard_tests.rs"]
mod tests;
