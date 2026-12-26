use regex::Regex;
use std::sync::OnceLock;
use tracing::warn;

use crate::config::TurnEndConfig;

pub fn compile(patterns: &[String]) -> Vec<Regex> {
    patterns
        .iter()
        .filter_map(|pattern| match Regex::new(pattern) {
            Ok(regex) => Some(regex),
            Err(error) => {
                warn!(%pattern, %error, "ignoring invalid turn-end pattern");
                None
            }
        })
        .collect()
}

pub fn decide_turn_end(
    patterns: &[String],
    config: &TurnEndConfig,
    hook_message: Option<&str>,
    capture: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let regexes = compile(patterns);
    if regexes.is_empty() {
        return None;
    }
    match hook_message.filter(|message| !message.trim().is_empty()) {
        Some(message) => find_reason(message, &regexes, config),
        None => find_reason(&strip_input_box(&capture()?), &regexes, config),
    }
}

pub fn decide_limit(
    patterns: &[String],
    config: &TurnEndConfig,
    hook_message: Option<&str>,
    capture: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let prose = hook_message
        .filter(|message| !message.trim().is_empty())
        .map(|message| {
            let lines: Vec<String> = prose_lines(message).into_iter().map(|l| l.text).collect();
            lines.join("\n")
        });
    match prose {
        Some(prose) => find_reason(&prose, &compile(patterns), config),
        None => decide_turn_end(patterns, config, None, capture),
    }
}

pub fn asks_human(message: &str, config: &TurnEndConfig) -> Option<String> {
    let lines = prose_lines(message);
    let closing = lines.last().filter(|line| ends_in_question(&line.prose));
    closing
        .or_else(|| {
            lines
                .iter()
                .rev()
                .take(config.scan_lines())
                .find(|line| permission_question().is_match(&line.prose))
        })
        .map(|line| truncate(&line.text, config.max_reason_chars()))
}

struct ProseLine {
    text: String,
    prose: String,
}

fn prose_lines(message: &str) -> Vec<ProseLine> {
    static INLINE_CODE: OnceLock<Regex> = OnceLock::new();
    let inline_code = INLINE_CODE
        .get_or_init(|| Regex::new("`[^`]*`").expect("static inline code regex is valid"));
    let mut fence: Option<&str> = None;
    let mut lines = Vec::new();
    for line in message.lines() {
        let text = clean_line(&strip_ansi(line));
        let marker = ["```", "~~~"].into_iter().find(|m| text.starts_with(m));
        match (fence, marker) {
            (None, Some(opened)) => fence = Some(opened),
            (Some(open), Some(closed)) if open == closed => fence = None,
            (None, None) if !text.is_empty() => lines.push(ProseLine {
                prose: inline_code.replace_all(&text, "code").into_owned(),
                text,
            }),
            _ => {}
        }
    }
    lines
}

fn ends_in_question(line: &str) -> bool {
    line.trim_end_matches(['*', '_', ')', '"', '\'', '”', ' '])
        .ends_with('?')
}

fn permission_question() -> &'static Regex {
    static PERMISSION: OnceLock<Regex> = OnceLock::new();
    PERMISSION.get_or_init(|| {
        Regex::new(
            r"(?ix)
            (?: ^ (?:[-*+>\#]+\s+ | \d+[.)]\s+)? | [.!:]\s+ ) [*_]*
            (?: may\ i | can\ i | shall\ i | should\ i
              | do\ you\ (?:approve|accept|confirm|want) | would\ you\ like
              | want\ me\ to | ok(?:ay)?\ to )
            \b [^?]* \?",
        )
        .expect("static permission question regex is valid")
    })
}

pub fn find_reason(text: &str, regexes: &[Regex], config: &TurnEndConfig) -> Option<String> {
    let message_markers = config.message_markers();
    text.lines()
        .map(|line| clean_line(&strip_ansi(line)))
        .filter(|line| !line.is_empty())
        .rev()
        .take(config.scan_lines())
        .map(|line| strip_message_marker(line, &message_markers))
        .find(|line| regexes.iter().any(|regex| regex.is_match(line)))
        .map(|line| truncate(&line, config.max_reason_chars()))
}

fn clean_line(line: &str) -> String {
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    let line = line.trim();
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_message_marker(line: String, markers: &[String]) -> String {
    let line = markers
        .iter()
        .find_map(|marker| line.strip_prefix(marker))
        .unwrap_or(&line);
    line.trim_start().to_string()
}

fn strip_ansi(text: &str) -> String {
    static OSC_SEQUENCE: OnceLock<Regex> = OnceLock::new();
    let osc_sequence = OSC_SEQUENCE.get_or_init(|| {
        Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)")
            .expect("static OSC sequence regex is valid")
    });
    let without_osc = osc_sequence.replace_all(text, "");
    console::strip_ansi_codes(&without_osc).into_owned()
}

fn truncate(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_string();
    }
    let mut cut: String = line.chars().take(max_chars - 1).collect();
    cut.push('…');
    cut
}

pub fn input_box(capture: &str) -> Option<String> {
    let capture = strip_ansi(capture);
    let lines: Vec<&str> = capture.lines().collect();
    let body = &lines[input_box_top(&lines)? + 1..];
    let end = body.iter().position(|line| is_rule(line))?;
    let text = body[..end].join("\n");
    Some(
        text.trim_start()
            .trim_start_matches(PROMPT_MARKERS)
            .to_string(),
    )
}

fn input_box_top(lines: &[&str]) -> Option<usize> {
    (0..lines.len())
        .rev()
        .find(|&i| is_rule(lines[i]) && next_is_prompt(&lines[i + 1..]))
}

pub fn strip_input_box(capture: &str) -> String {
    let capture = strip_ansi(capture);
    let lines: Vec<&str> = capture.lines().collect();
    let cut = input_box_top(&lines)
        .or_else(|| opencode_box_start(&lines))
        .unwrap_or(lines.len());
    lines[..cut].join("\n")
}

const PROMPT_MARKERS: [char; 3] = ['❯', '>', '›'];

fn opencode_box_start(lines: &[&str]) -> Option<usize> {
    let rule_index = (0..lines.len())
        .rev()
        .find(|&i| lines[i].trim().starts_with("╹▀▀▀"))?;
    lines[..rule_index]
        .iter()
        .position(|line| line.trim().starts_with('┃'))
}

fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.chars().count() >= 3 && line.chars().all(|c| matches!(c, '─' | '━' | '═' | '-'))
}

fn next_is_prompt(rest: &[&str]) -> bool {
    rest.iter()
        .map(|line| line.trim())
        .find(|line| !line.is_empty())
        .is_some_and(|line| line.starts_with(PROMPT_MARKERS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LimitsConfig;

    fn decide(
        patterns: &[String],
        hook_message: Option<&str>,
        capture: impl FnOnce() -> Option<String>,
    ) -> Option<String> {
        decide_turn_end(patterns, &TurnEndConfig::default(), hook_message, capture)
    }

    fn marker() -> Vec<String> {
        vec!["^⏸ Approval needed:".to_string()]
    }

    #[test]
    fn no_patterns_never_captures() {
        let reason = decide(&[], Some("⏸ Approval needed: ok?"), || {
            panic!("must not capture")
        });
        assert_eq!(reason, None);
    }

    fn asked(message: &str) -> Option<String> {
        asks_human(message, &TurnEndConfig::default())
    }

    #[test]
    fn a_message_ending_in_a_question_asks_the_human() {
        assert_eq!(
            asked("All checks pass.\n\nWhich of the two should I keep?\n\n").as_deref(),
            Some("Which of the two should I keep?")
        );
        assert_eq!(
            asked("**May I push `fix/x` and open a PR?**").as_deref(),
            Some("**May I push `fix/x` and open a PR?**")
        );
    }

    #[test]
    fn a_permission_question_followed_by_more_text_asks_the_human() {
        for message in [
            "Do you approve this plan? I'll start implementing once you answer.",
            "Ready.\n\nWant me to push `fix/x`? A yes also covers later pushes.",
            "1. Scope is small. May I push the branch?\n\nNothing deploys on push.",
            "- Can I merge PR #3?\n- It deletes the branch.",
        ] {
            assert!(asked(message).is_some(), "{message}");
        }
    }

    #[test]
    fn a_final_report_does_not_ask_the_human() {
        for message in [
            "Done: https://github.com/o/r/pull/3\nReview: Ready to merge.",
            "Why did it stall? The Enter was swallowed.\n\nFixed and tested.",
            "Fixed. The \"May I push?\" line is now detected.",
            "Run it with:\n```sh\necho ready?\n```",
            "Run it with:\n~~~\nDo you want to continue?\n~~~\nThat is all.",
            "The flag is `--why?`",
            "",
        ] {
            assert_eq!(asked(message), None, "{message}");
        }
    }

    #[test]
    fn invalid_patterns_are_skipped() {
        let patterns = vec!["(".to_string(), "^ok$".to_string()];
        assert_eq!(compile(&patterns).len(), 1);
        assert_eq!(decide(&["(".to_string()], Some("x"), || None), None);
    }

    #[test]
    fn hook_message_marker_matches() {
        let message = "Plan below.\n\n⏸ Approval needed:   ship it?\n";
        let reason = decide(&marker(), Some(message), || None);
        assert_eq!(reason.as_deref(), Some("⏸ Approval needed: ship it?"));
    }

    #[test]
    fn plain_message_stays_done() {
        assert_eq!(decide(&marker(), Some("All done."), || None), None);
    }

    #[test]
    fn marker_far_above_the_end_is_ignored() {
        let mut message = String::from("⏸ Approval needed: old?\n");
        for i in 0..20 {
            message.push_str(&format!("line {i}\n"));
        }
        assert_eq!(decide(&marker(), Some(&message), || None), None);
    }

    #[test]
    fn free_form_pattern_matches() {
        let patterns = vec!["(?i)shall I proceed\\?$".to_string()];
        let reason = decide(&patterns, Some("Done.\nShall I proceed?"), || None);
        assert_eq!(reason.as_deref(), Some("Shall I proceed?"));
    }

    #[test]
    fn osc_sequences_do_not_break_approval_matching() {
        let patterns = vec![r"\?\s*$".to_string()];
        let message = "\x1b]0;title\x07Shall I proceed?\x1b]0;\x07";
        assert_eq!(
            decide(&patterns, Some(message), || None),
            Some("Shall I proceed?".to_string())
        );
    }

    #[test]
    fn blank_hook_message_falls_back_to_capture() {
        let capture = "⏺ ⏸ Approval needed: test?\n\n────────\n❯ \n────────\n  ? for shortcuts\n";
        let reason = decide(&marker(), Some("  "), || Some(capture.to_string()));
        assert_eq!(reason.as_deref(), Some("⏸ Approval needed: test?"));
    }

    #[test]
    fn opencode_capture_matches_colored_question_before_input_box() {
        let question = "\x1b[38;2;238;238;238mbranch, ... after re-review?\x1b[38;2;255;255;255m";
        let capture = format!(
            "{question}\n\n▣  Build · GLM-5.4 · 6m 15s\n\
             ┃ Type a message\n┃\n┃\n┃\n┃\n┃\n┃\n┃\n┃\n┃\n┃\n\
             ╹▀▀▀▀▀▀▀▀▀▀▀\n~/repo/path\n"
        );
        let patterns = vec![r"\?\s*$".to_string()];

        assert_eq!(
            decide(&patterns, None, || Some(capture)),
            Some("branch, ... after re-review?".to_string())
        );
    }

    #[test]
    fn capture_failure_is_done() {
        assert_eq!(decide(&marker(), None, || None), None);
    }

    #[test]
    fn input_box_text_is_not_scanned() {
        let capture = "answer\n────────\n❯ ⏸ Approval needed: typed by human\n────────\n  footer";
        assert_eq!(strip_input_box(capture), "answer");
        assert_eq!(decide(&marker(), None, || Some(capture.to_string())), None);
    }

    #[test]
    fn rules_without_a_prompt_are_kept() {
        let capture = "a\n────────\nb";
        assert_eq!(strip_input_box(capture), capture);
    }

    #[test]
    fn long_reason_is_truncated() {
        let message = format!("⏸ Approval needed: {}", "x".repeat(400));
        let reason = decide(&marker(), Some(&message), || None).unwrap();
        assert_eq!(
            reason.chars().count(),
            TurnEndConfig::default().max_reason_chars()
        );
        assert!(reason.ends_with('…'));
    }

    #[test]
    fn built_in_limit_patterns_match_common_harness_messages() {
        let patterns = LimitsConfig::default().patterns();
        let messages = [
            "Usage limit reached for 5 hour. Your limit will reset at 2026-12-13 12:30:27",
            "Rate limit reached for requests",
            "You've hit your limit · resets at 3pm",
            "You've reached your usage limit · resets at 3pm",
            "HTTP 429: Too many requests",
            "You have exceeded your current quota",
            "Quota exhausted",
            "Quota is exhausted",
            "Quota reached. Please upgrade your subscription to increase your limits.",
            "RESOURCE_EXHAUSTED (code 429): Individual quota reached.",
            "You have exceeded your premium request allowance",
            "RESOURCE_EXHAUSTED: quota reached",
        ];

        for message in messages {
            assert_eq!(
                decide(&patterns, Some(message), || None).as_deref(),
                Some(message),
                "did not recognize: {message}"
            );
        }

        assert_eq!(
            decide(&patterns, Some("Task finished successfully."), || None),
            None
        );
    }

    #[test]
    fn built_in_limit_patterns_ignore_prose_and_quoted_mentions() {
        let patterns = LimitsConfig::default().patterns();
        let messages = [
            r#"The menu sets the pool only from "third-party" followed by "quota" or "usage limit"."#,
            r#"quota" or "usage limit"."#,
            "Fixed: a worker that only mentions a quota limit is no longer marked.",
            r#""You've hit your limit" is now matched only as a harness message."#,
            "`Rate limit exceeded` errors are retried.",
            "> Quota exceeded",
            "- Too many requests: covered by a test.",
            "Rate limit exceeded handling was added to the client.",
            "HTTP 429 responses are now retried.",
            "The API can answer RESOURCE_EXHAUSTED when busy.",
            "Out of usage data, the panel shows a dash.",
        ];

        for message in messages {
            assert_eq!(
                decide(&patterns, Some(message), || None),
                None,
                "false positive: {message}"
            );
        }
    }

    #[test]
    fn built_in_limit_patterns_match_harness_decorations() {
        let patterns = LimitsConfig::default().patterns();
        let lines = [
            "⎿  You've hit your limit · resets 3pm",
            "■ You've hit your usage limit. Upgrade to Pro or try again later.",
            "You're out of extra usage · resets 3am",
            "You exceeded your current quota, please check your plan and billing details.",
            "API Error: 429 {\"error\":{\"message\":\"Too many requests\"}}",
            "stream error: exceeded retry limit, last status: 429 Too Many Requests",
            "Quota exceeded for quota metric 'requests' and limit 'per minute'",
            "429 Too Many Requests",
            r#"■ exceeded retry limit, last status: 429 Too Many Requests"#,
            r#"■ unexpected status 429 Too Many Requests: {"error":{}}"#,
            r#"Request failed: 429 Too Many Requests"#,
            r#"AI_APICallError: Too Many Requests"#,
            r#"APIError: Rate limit exceeded"#,
            r#"You have exhausted your capacity on this model. Your quota will reset after 8h."#,
            r#"⚡ You have reached your daily gemini-2.5-pro quota limit."#,
            r#"ℹ You have reached your daily quota limit."#,
            r#"⚠ Model quota limit exceeded."#,
            r#"⚠ Baseline model quota reached"#,
            r#"402 You have exceeded your monthly quota."#,
        ];

        for line in lines {
            let capture = format!("{line}\n────────\n❯ \n────────");
            assert!(
                decide(&patterns, None, || Some(capture)).is_some(),
                "did not recognize: {line}"
            );
        }
    }

    #[test]
    fn limit_messages_in_a_fenced_block_are_ignored() {
        let patterns = LimitsConfig::default().patterns();
        let message = "The harness prints:\n```\nQuota exceeded\n```\nThat is now handled.";
        let config = TurnEndConfig::default();
        assert_eq!(
            decide_limit(&patterns, &config, Some(message), || None),
            None
        );
    }

    #[test]
    fn turn_end_config_controls_scan_markers_and_detail_length() {
        let config = TurnEndConfig {
            scan_lines: Some(1),
            max_reason_chars: Some(8),
            message_markers: Some(vec!["⚠".to_string()]),
        };
        let patterns = vec!["^limit".to_string()];

        assert_eq!(
            decide_turn_end(
                &patterns,
                &config,
                Some("old match\n⚠ limit reached"),
                || None
            )
            .as_deref(),
            Some("limit r…")
        );
    }
}
