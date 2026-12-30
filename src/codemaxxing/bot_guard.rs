use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use serde_json::Value;

use super::{HOOK_ALLOW_JSON, HookAnswer, deny, deny_answer, refusal_reason_for_tool, shell_text};
use crate::agent_setup::claude;
use crate::bot_start::{self, Caller};
use crate::bot_store::{Bot, BotStore};
use crate::cli::{is_unprompted_note, is_unprompted_start};
use crate::command::set_window_status::HookInput;
use crate::config::{self, DenyRule};
use crate::multiplexer::{create_backend, detect_backend};
use crate::state::StateStore;
use crate::util::{expand_tilde, normalize_path};

const APPROVABLE_INPUT: [&str; 4] = ["command", "description", "timeout", "run_in_background"];

static CHANGES_SETTINGS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"workmux[\s'"\\]+(?:bot[\s'"\\]+(?:create|edit|remove|start|pause|resume|stop|memory|trigger[\s'"\\]+(?:add|pause|resume|remove|new-secret))\b|codemaxxing\b[^;&|\n]*[\s'"](?:on|off)\b)|@workmux_bot"#,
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
    Ask(&'static str),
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
            Self::Ask(reason) => (!permission_request).then(|| ask_answer(reason)),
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
    };
    checks.guard(hook, cwd)
}

struct Checks<P, C, L, R> {
    protected: P,
    caller: C,
    load: L,
    rules: R,
}

impl<P, C, L, R> Checks<P, C, L, R>
where
    P: Fn() -> Result<Protected>,
    C: Fn() -> Result<Caller>,
    L: Fn(&str) -> Result<Bot>,
    R: Fn(&Path) -> Result<Vec<DenyRule>>,
{
    fn guard(&self, hook: Option<&HookInput>, cwd: &Path) -> Guard {
        let Some(hook) = hook else {
            return Guard::Pass;
        };
        let Some((tool, input)) = hook.tool_call() else {
            return Guard::Pass;
        };
        let command = shell_command(tool, input).unwrap_or_default();
        let plain_command = shell_text::single_command(command);
        let plain_start = plain_command
            .as_ref()
            .is_some_and(|words| is_unprompted_start(words));
        let plain_note = plain_command
            .as_ref()
            .is_some_and(|words| is_unprompted_note(words));
        let changes_settings =
            !plain_start && !plain_note && self.changes_settings(tool, input, command, cwd);
        let starts = plain_start || (!plain_note && STARTS_WORK.is_match(command));
        let deletes = !plain_start
            && !plain_note
            && (DELETES.is_match(command) || DELETING_TOOL.is_match(tool));
        if !(changes_settings || starts || deletes || plain_note) {
            return Guard::Pass;
        }

        let caller = match (self.caller)() {
            Ok(Caller::Person) => return Guard::Pass,
            Ok(caller) => caller,
            Err(error) if changes_settings => return Guard::Deny(format!("workmux: {error:#}")),
            Err(error) => {
                tracing::warn!(%error, "could not tell whether a bot is asking");
                return Guard::Pass;
            }
        };
        if changes_settings {
            return Guard::Deny(deny_message(command));
        }
        if starts && self.asks_before(&caller, command) {
            return Guard::Ask("This bot asks before it starts work.");
        }
        let in_chat = matches!(caller, Caller::Chat { .. });
        if deletes && in_chat {
            return Guard::Ask("A bot asks before it deletes anything.");
        }
        let approved = (plain_start || plain_note)
            && in_chat
            && is_permission_request(hook)
            && tool == "Bash"
            && has_only_approvable_input(input)
            && refusal_reason_for_tool(tool, input, cwd, || (self.rules)(cwd)).is_none();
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
            || edited.is_some_and(|file| protected.covers(cwd, file))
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

fn shell_command<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    matches!(tool, "Bash" | "Monitor").then(|| input.get("command")?.as_str())?
}

fn edited_file<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    let key = match tool {
        "Write" | "Edit" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        _ => return None,
    };
    input.get(key)?.as_str()
}

fn has_only_approvable_input(input: &Value) -> bool {
    input.as_object().is_some_and(|input| {
        input
            .keys()
            .all(|key| APPROVABLE_INPUT.contains(&key.as_str()))
    })
}

struct Protected {
    bots: PathBuf,
    home: Option<PathBuf>,
    real_paths: Vec<PathBuf>,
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
        let real_paths = files
            .into_iter()
            .chain([bots.clone()])
            .map(|path| real_path(&path).unwrap_or(path))
            .collect();
        Self {
            bots,
            home,
            real_paths,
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

    fn covers(&self, cwd: &Path, file: &str) -> bool {
        let target = cwd.join(expand_tilde(file));
        self.covers_real(&normalize_path(&target)) || self.covers_real(&target)
    }

    fn covers_real(&self, target: &Path) -> bool {
        real_path(target).is_none_or(|real| {
            self.real_paths
                .iter()
                .any(|protected| real.starts_with(protected))
        })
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
