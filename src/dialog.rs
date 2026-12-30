use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;

use anyhow::anyhow;
use regex::Regex;
use serde::Serialize;

use crate::multiplexer::{AgentPane, AgentStatus, Multiplexer};

const ONE_TIME_LABELS: [&str; 2] = ["Yes", "Yes, run command"];

const CAPTURE_LINES: u16 = 200;
const MAX_HINT_LINES: usize = 4;
const MAX_REASON_CHARS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub question: String,
    pub detail: Vec<String>,
    pub command: Option<String>,
    pub yes_key: String,
    pub options: Vec<Choice>,
}

/// One numbered option of a dialog: the key that picks it and its label.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Choice {
    pub key: String,
    pub label: String,
}

impl Dialog {
    /// Names this dialog: it changes when the question, the detail or an option does.
    pub fn id(&self) -> String {
        let mut hasher = DefaultHasher::new();
        self.question.hash(&mut hasher);
        self.detail.hash(&mut hasher);
        self.options.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    }

    pub fn reason(&self) -> String {
        let reason = if self.detail.is_empty() {
            self.question.clone()
        } else {
            self.detail.join(" · ")
        };
        if reason.chars().count() <= MAX_REASON_CHARS {
            return reason;
        }
        let mut cut: String = reason.chars().take(MAX_REASON_CHARS - 1).collect();
        cut.push('…');
        cut
    }

    /// The key of the only option that says no. With several, none is picked for the person.
    pub fn deny_key(&self) -> Option<&str> {
        let mut denials = self.options.iter().filter(|o| o.label.starts_with("No"));
        let only = denials.next()?;
        denials.next().is_none().then_some(only.key.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    AllowOnce,
    Deny,
}

#[derive(Debug)]
pub enum NotSent {
    Changed,
    Failed(anyhow::Error),
}

/// Reads the pane again and sends the key only if the same dialog is still open.
pub fn answer(
    mux: &dyn Multiplexer,
    agent: &AgentPane,
    seen: &Dialog,
    answer: Answer,
) -> Result<(), NotSent> {
    if read(mux, agent).as_ref() != Some(seen) {
        return Err(NotSent::Changed);
    }
    let key = match answer {
        Answer::AllowOnce => seen.yes_key.as_str(),
        Answer::Deny => seen
            .deny_key()
            .ok_or_else(|| NotSent::Failed(anyhow!("it has no single way to say no")))?,
    };
    mux.send_key(&agent.pane_id, key).map_err(NotSent::Failed)
}

struct DialogOption {
    number: String,
    label: String,
    wrapped: bool,
}

pub fn supports(agent: &AgentPane) -> bool {
    agent.remote.is_none() && matches!(agent.agent_kind.as_deref(), Some("claude" | "agy"))
}

pub fn read(mux: &dyn Multiplexer, agent: &AgentPane) -> Option<Dialog> {
    if !mux.supports_preview() || !supports(agent) {
        return None;
    }
    parse(&mux.capture_pane(&agent.pane_id, CAPTURE_LINES)?)
}

pub fn overlay(agents: &mut [AgentPane], mux: &dyn Multiplexer) -> Vec<String> {
    let mut panes = Vec::new();
    for agent in agents {
        let may_be_blocked = agent.status == Some(AgentStatus::Working)
            || (agent.status == Some(AgentStatus::Waiting) && agent.waiting_reason.is_none());
        if agent.agent_kind.as_deref() != Some("agy") || !may_be_blocked {
            continue;
        }
        if let Some(dialog) = read(mux, agent) {
            agent.status = Some(AgentStatus::Waiting);
            agent.waiting_reason = Some(dialog.reason());
            panes.push(agent.pane_id.clone());
        }
    }
    panes
}

pub fn has_trust_prompt(mux: &dyn Multiplexer, pane_id: &str) -> bool {
    mux.supports_preview()
        && mux
            .capture_pane(pane_id, CAPTURE_LINES)
            .is_some_and(|pane| is_trust_prompt(&pane))
}

pub fn is_trust_prompt(pane: &str) -> bool {
    static TRUST_YES: OnceLock<Regex> = OnceLock::new();
    let trust_yes = TRUST_YES.get_or_init(|| {
        Regex::new(r"^\s*(?:[>❯]\s*)?(?:[0-9]\.\s+)?(?i:yes,\s*(?:i\s+trust|proceed|continue))\b")
            .expect("static trust yes regex is valid")
    });
    static TRUST_NO: OnceLock<Regex> = OnceLock::new();
    let trust_no = TRUST_NO.get_or_init(|| {
        Regex::new(r"^\s*(?:[>❯]\s*)?(?:[0-9]\.\s+)?(?i:no,\s*(?:exit|quit|cancel)|no\b)")
            .expect("static trust no regex is valid")
    });

    let plain = console::strip_ansi_codes(pane);
    let lines: Vec<&str> = plain.lines().map(str::trim_end).collect();
    let Some(yes_at) = lines.iter().rposition(|line| trust_yes.is_match(line)) else {
        return false;
    };
    let start = lines[..yes_at]
        .iter()
        .rposition(|line| line.is_empty())
        .map_or(0, |at| at + 1);
    let end = lines[yes_at..]
        .iter()
        .position(|line| line.is_empty())
        .map_or(lines.len(), |offset| yes_at + offset);
    let block = &lines[start..end];
    if !block.iter().any(|line| trust_no.is_match(line)) {
        return false;
    }

    let hints: Vec<&str> = lines[end..]
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    let is_screen_content = |line: &&str| line.starts_with(['─', '>', '❯']);
    if hints.len() > MAX_HINT_LINES || hints.iter().any(is_screen_content) {
        return false;
    }
    let hint_text = hints.join(" ").to_lowercase();
    if !hint_text.contains("esc to cancel") && !hint_text.contains("enter to confirm") {
        return false;
    }

    let context_from = lines[..start]
        .iter()
        .rposition(|line| line.starts_with('─'))
        .map_or(0, |at| at + 1);
    let context = lines[context_from..end].join(" ").to_lowercase();
    context.contains("trust")
}

pub fn parse(pane: &str) -> Option<Dialog> {
    static OPTION: OnceLock<Regex> = OnceLock::new();
    let option = OPTION.get_or_init(|| {
        Regex::new(r"^\s*(?:[>❯]\s*)?([0-9])\.\s+(.*\S)\s*$").expect("static option regex is valid")
    });

    let plain = console::strip_ansi_codes(pane);
    let lines: Vec<&str> = plain.lines().map(str::trim_end).collect();

    let first = lines.iter().rposition(|line| {
        option
            .captures(line)
            .is_some_and(|captures| &captures[1] == "1")
    })?;

    let block: Vec<&str> = lines[first..]
        .iter()
        .take_while(|line| !line.is_empty())
        .copied()
        .collect();
    let end = first + block.len();
    let mut options: Vec<DialogOption> = Vec::new();
    for line in block {
        match option.captures(line) {
            Some(captures) if captures[1] == (options.len() + 1).to_string() => {
                options.push(DialogOption {
                    number: captures[1].to_string(),
                    label: captures[2].to_string(),
                    wrapped: false,
                });
            }
            _ => {
                let last = options.last_mut()?;
                last.wrapped = true;
                last.label = format!("{} {}", last.label, line.trim());
            }
        }
    }
    let yes = options
        .iter()
        .find(|option| !option.wrapped && ONE_TIME_LABELS.contains(&option.label.as_str()))?;
    if !options.iter().any(|option| option.label.starts_with("No")) {
        return None;
    }

    let hints: Vec<&str> = lines[end..]
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    let is_screen_content = |line: &&str| line.starts_with(['─', '>', '❯']);
    if hints.len() > MAX_HINT_LINES
        || hints.iter().any(is_screen_content)
        || !hints.join(" ").to_lowercase().contains("esc to cancel")
    {
        return None;
    }

    let question_at = lines[..first].iter().rposition(|line| !line.is_empty())?;
    let question = lines[question_at].trim();
    if !question.ends_with('?') {
        return None;
    }

    let rule_at = lines[..question_at]
        .iter()
        .rposition(|line| line.starts_with('─'))?;
    let body = &lines[rule_at + 1..question_at];
    let body = match body
        .iter()
        .position(|line| *line == "Requesting permission for:")
    {
        Some(header) => &body[header + 1..],
        None => body,
    };
    let detail = body
        .iter()
        .filter(|line| !line.starts_with('╌'))
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();

    let command = framed_command(body);
    let yes_key = yes.number.clone();
    let options = options
        .into_iter()
        .map(|option| Choice {
            key: option.number,
            label: option.label,
        })
        .collect();

    Some(Dialog {
        question: question.to_string(),
        detail,
        command,
        yes_key,
        options,
    })
}

fn framed_command(body: &[&str]) -> Option<String> {
    let is_frame = |line: &&str| line.starts_with('╌');
    let first = body.iter().position(is_frame)?;
    let last = body.iter().rposition(is_frame)?;
    let rows: Vec<&str> = body
        .get(first + 1..last)?
        .iter()
        .map(|row| row.trim())
        .collect();
    let without_bars: Option<Vec<&str>> = rows
        .iter()
        .map(|row| row.strip_prefix('│').map(str::trim))
        .collect();
    Some(without_bars.unwrap_or(rows).join("\n"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::workflow::create::tests::TestMux;

    pub(crate) const AGY_DIALOG: &str = "\
● Ran (touch second.txt) (ctrl+o to expand)

Command
──────────────────────────────────────────────────────────────────────────────────────────────────────────────

Requesting permission for:
   touch second.txt

Run this command?
> 1. Yes, run command
  2. Yes, and always allow in this conversation for commands that start with 'touch'
  3. Yes, and always allow for commands that start with 'touch' (Persist to settings.json)
  4. No, cancel

  ↑/↓ Navigate · tab Amend · ctrl+g edit/expand command
esc to cancel                                                                           Gemini 4 Neon · medium

";

    pub(crate) const CLAUDE_DIALOG: &str = "\
──────────────────────────────────────────────────────────────────────────────────────────────────────────────
 Bash command
 Create empty probe file

╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌
 touch probe-file.txt
╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌

 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and always allow access to /tmp/scratch/dlg-claude from this project
   3. Yes, and switch to auto mode · auto mode handles these prompts for you
   4. No

 tab to amend · ctrl+x r to report unwanted prompt · esc to cancel
";

    #[test]
    fn parses_an_agy_dialog() {
        let dialog = parse(AGY_DIALOG).unwrap();
        assert_eq!(dialog.question, "Run this command?");
        assert_eq!(dialog.detail, ["touch second.txt"]);
        assert_eq!(dialog.command, None);
        assert_eq!(dialog.yes_key, "1");
        assert_eq!(dialog.reason(), "touch second.txt");
    }

    #[test]
    fn the_command_of_a_claude_dialog_is_what_its_frame_holds() {
        let command_in = |rows: &str| {
            let screen = CLAUDE_DIALOG.replace(" touch probe-file.txt\n", rows);
            parse(&screen).unwrap().command
        };
        let one = command_in(" touch probe-file.txt\n");
        assert_eq!(one.as_deref(), Some("touch probe-file.txt"));
        let several = command_in(" │ mkdir one\n │\n │ mkdir two\n");
        assert_eq!(several.as_deref(), Some("mkdir one\n\nmkdir two"));

        let reason = " │ Hook PreToolUse:Bash requires confirmation for this command:\n";
        let asked_by_a_hook = CLAUDE_DIALOG.replace(
            "\n Do you want to proceed?",
            &format!("\n{reason}\n Do you want to proceed?"),
        );
        let dialog = parse(&asked_by_a_hook).unwrap();
        assert_eq!(dialog.command.as_deref(), Some("touch probe-file.txt"));
    }

    #[test]
    fn no_line_of_a_command_is_taken_for_the_frame_around_it() {
        let command =
            " touch probe-file.txt\n ╌╌╌\n Requesting permission for:\n ───\n rm -rf build\n";
        let dialog = parse(&CLAUDE_DIALOG.replace(" touch probe-file.txt\n", command)).unwrap();
        assert_eq!(
            dialog.detail[2..],
            [
                "touch probe-file.txt",
                "╌╌╌",
                "Requesting permission for:",
                "───",
                "rm -rf build"
            ]
        );
    }

    fn labels(dialog: &Dialog) -> Vec<(&str, &str)> {
        let pairs = dialog.options.iter();
        pairs.map(|o| (o.key.as_str(), o.label.as_str())).collect()
    }

    #[test]
    fn lists_the_numbered_options_of_a_claude_dialog() {
        let dialog = parse(CLAUDE_DIALOG).unwrap();
        assert_eq!(
            labels(&dialog),
            [
                ("1", "Yes"),
                (
                    "2",
                    "Yes, and always allow access to /tmp/scratch/dlg-claude from this project"
                ),
                (
                    "3",
                    "Yes, and switch to auto mode · auto mode handles these prompts for you"
                ),
                ("4", "No"),
            ]
        );
    }

    #[test]
    fn lists_the_numbered_options_of_a_gemini_dialog() {
        let dialog = parse(AGY_DIALOG).unwrap();
        assert_eq!(
            labels(&dialog),
            [
                ("1", "Yes, run command"),
                (
                    "2",
                    "Yes, and always allow in this conversation for commands that start with 'touch'"
                ),
                (
                    "3",
                    "Yes, and always allow for commands that start with 'touch' (Persist to settings.json)"
                ),
                ("4", "No, cancel"),
            ]
        );
    }

    #[test]
    fn the_id_changes_with_the_question_the_detail_or_an_option() {
        let dialog = parse(CLAUDE_DIALOG).unwrap();
        let other_command = parse(&CLAUDE_DIALOG.replace("touch probe-file.txt", "rm -rf build"));
        let other_option = parse(&CLAUDE_DIALOG.replace("4. No", "4. No, cancel"));
        let other_question = parse(&CLAUDE_DIALOG.replace("proceed?", "continue?"));

        assert_eq!(dialog.id(), parse(CLAUDE_DIALOG).unwrap().id());
        for changed in [other_command, other_option, other_question] {
            assert_ne!(dialog.id(), changed.unwrap().id());
        }
    }

    #[test]
    fn keeps_an_agy_command_with_a_blank_line_whole() {
        let pane = AGY_DIALOG.replace(
            "   touch second.txt\n",
            "   touch second.txt\n\n   rm other.txt\n",
        );
        assert_eq!(
            parse(&pane).unwrap().detail,
            ["touch second.txt", "rm other.txt"]
        );
    }

    #[test]
    fn parses_a_claude_dialog() {
        let dialog = parse(CLAUDE_DIALOG).unwrap();
        assert_eq!(dialog.question, "Do you want to proceed?");
        assert_eq!(
            dialog.detail,
            [
                "Bash command",
                "Create empty probe file",
                "touch probe-file.txt"
            ]
        );
        assert_eq!(dialog.yes_key, "1");
    }

    #[test]
    fn selects_only_a_one_time_yes() {
        for dialog in [AGY_DIALOG, CLAUDE_DIALOG] {
            let without_one_time = dialog
                .replace("1. Yes, run command", "1. Yes, and always allow")
                .replace("1. Yes\n", "1. Yes, and don't ask again\n");
            assert_eq!(parse(&without_one_time), None);
        }
        let reordered = CLAUDE_DIALOG
            .replace("❯ 1. Yes\n", "❯ 1. Yes, and don't ask again\n")
            .replace("4. No", "4. Yes\n   5. No");
        assert_eq!(parse(&reordered).unwrap().yes_key, "4");
    }

    #[test]
    fn keeps_the_whole_label_of_a_wrapped_option_and_names_it_in_the_id() {
        let scope = "access to /tmp/scratch/dlg-claude from this project";
        let wrapped = CLAUDE_DIALOG.replace(
            scope,
            "access to\n      /tmp/scratch/dlg-claude from this project",
        );
        let dialog = parse(&wrapped).unwrap();
        assert_eq!(
            dialog.options[1].label,
            format!("Yes, and always allow {scope}")
        );
        let other = wrapped.replace("/tmp/scratch/dlg-claude from", "/etc from");
        assert_ne!(dialog.id(), parse(&other).unwrap().id());
    }

    #[test]
    fn ignores_a_wrapped_option_that_starts_like_a_one_time_yes() {
        let wrapped = CLAUDE_DIALOG.replace("❯ 1. Yes\n", "❯ 1. Yes\n      to all of them\n");
        assert_eq!(parse(&wrapped), None);
    }

    #[test]
    fn ignores_a_dialog_that_is_only_scrollback() {
        for dialog in [AGY_DIALOG, CLAUDE_DIALOG] {
            let scrolled = format!("{dialog}\n────────\n> \n────────\n? for shortcuts\n");
            assert_eq!(parse(&scrolled), None);
            let followed = format!("{dialog}\n$ ls\na\nb\nc\nd\n");
            assert_eq!(parse(&followed), None);
        }
    }

    #[test]
    fn ignores_trust_prompts_and_plain_lists() {
        let trust = "──────\nDo you trust this folder?\n> Yes, I trust this folder\n  No, exit\n\nesc to cancel\n";
        assert_eq!(parse(trust), None);
        assert!(is_trust_prompt(trust));
        let list = "──────\nWhich one?\n1. Yes\n2. No\n";
        assert_eq!(parse(list), None);
        assert!(!is_trust_prompt(list));
    }

    #[test]
    fn detects_numbered_trust_prompts_without_matching_ordinary_text() {
        let claude = "\
────────────────────────────────────────
Quick safety check: Is this a project you created or one you trust?

❯ 1. Yes, I trust this folder
  2. No, exit

Enter to confirm · Esc to cancel
";
        assert!(is_trust_prompt(claude));
        assert_eq!(parse(claude), None);

        let ordinary = "Do you trust this folder?\nYes, I trust this folder\nNo, exit\n\nesc to cancel\n────────\n❯\u{a0}\n────────\n  ? for shortcuts\n";
        assert!(!is_trust_prompt(ordinary));

        let prose = "We discussed whether you trust this folder before running it.\n────────\n❯\u{a0}\n────────\n  ? for shortcuts\n";
        assert!(!is_trust_prompt(prose));

        assert!(!is_trust_prompt(CLAUDE_DIALOG));
        assert!(!is_trust_prompt(AGY_DIALOG));
    }

    pub(crate) fn agent() -> AgentPane {
        serde_json::from_value(serde_json::json!({
            "session": "main",
            "window_name": "release",
            "pane_id": "%7",
            "window_id": "@7",
            "path": "/repo",
            "agent_kind": "claude",
            "status": "waiting",
        }))
        .unwrap()
    }

    fn mux_showing(screen: &str) -> TestMux {
        let mux = TestMux::default();
        *mux.screen.lock().unwrap() = Some(screen.to_string());
        mux
    }

    fn typed(mux: &TestMux) -> Vec<(String, String)> {
        mux.typed.lock().unwrap().clone()
    }

    #[test]
    fn an_answer_sends_the_key_of_the_one_time_yes_or_of_the_no() {
        for (screen, choice, key) in [
            (CLAUDE_DIALOG, Answer::AllowOnce, "1"),
            (CLAUDE_DIALOG, Answer::Deny, "4"),
            (AGY_DIALOG, Answer::AllowOnce, "1"),
            (AGY_DIALOG, Answer::Deny, "4"),
        ] {
            let mux = mux_showing(screen);
            answer(&mux, &agent(), &parse(screen).unwrap(), choice).unwrap();
            assert_eq!(typed(&mux), [("%7".to_string(), key.to_string())]);
        }
    }

    #[test]
    fn an_answer_is_not_sent_when_the_dialog_changed_or_closed() {
        let seen = parse(CLAUDE_DIALOG).unwrap();
        let other = CLAUDE_DIALOG.replace("touch probe-file.txt", "rm -rf build");
        for (screen, choice) in [
            (other.as_str(), Answer::AllowOnce),
            (other.as_str(), Answer::Deny),
            ("$ ls\n", Answer::AllowOnce),
            ("$ ls\n", Answer::Deny),
        ] {
            let mux = mux_showing(screen);
            let result = answer(&mux, &agent(), &seen, choice);
            assert!(matches!(result, Err(NotSent::Changed)));
            assert_eq!(typed(&mux), []);
        }
    }

    #[test]
    fn several_ways_to_say_no_leave_none_to_pick() {
        let screen = CLAUDE_DIALOG.replace("4. No\n", "4. No\n   5. No, and say why\n");
        let seen = parse(&screen).unwrap();
        assert_eq!(seen.deny_key(), None);

        let mux = mux_showing(&screen);
        let result = answer(&mux, &agent(), &seen, Answer::Deny);
        assert!(matches!(result, Err(NotSent::Failed(_))));
        assert_eq!(typed(&mux), []);
    }
}
