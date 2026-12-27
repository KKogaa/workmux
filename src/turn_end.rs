use regex::Regex;
use std::borrow::Cow;
use std::sync::OnceLock;
use tracing::warn;

use crate::config::TurnEndConfig;

const TAB_WIDTH: usize = 4;
const INDENTED_CODE_COLS: usize = 4;
const MIN_FENCE_LEN: usize = 3;
// lint-allow(hardcoded-limit): CommonMark ATX headings allow 1-6 leading '#' characters
const MAX_ATX_HASHES: usize = 6;
// lint-allow(hardcoded-limit): CommonMark ordered list markers allow 1-9 digits
const MAX_ORDERED_LIST_DIGITS: usize = 9;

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
    let source = match hook_message.filter(|message| !message.trim().is_empty()) {
        Some(message) => Cow::Borrowed(message),
        None => Cow::Owned(strip_input_box(&capture()?)),
    };
    let markers = config.message_markers();
    question_prose_lines(&source, &markers)
        .into_iter()
        .rev()
        .take(config.scan_lines())
        .find(|line| regexes.iter().any(|regex| regex.is_match(&line.prose)))
        .map(|line| truncate(&line.text, config.max_reason_chars()))
}

pub fn decide_limit(
    patterns: &[String],
    config: &TurnEndConfig,
    hook_message: Option<&str>,
    capture: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let regexes = compile(patterns);
    if regexes.is_empty() {
        return None;
    }
    let source = match hook_message.filter(|message| !message.trim().is_empty()) {
        Some(message) => Cow::Owned(fenced_prose_lines(message).join("\n")),
        None => Cow::Owned(strip_input_box(&capture()?)),
    };
    find_reason(&source, &regexes, config)
}

pub fn asks_human(message: &str, config: &TurnEndConfig) -> Option<String> {
    let lines = question_prose_lines(message, &config.message_markers());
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

fn fenced_prose_lines(message: &str) -> Vec<String> {
    let mut fence: Option<&str> = None;
    let mut lines = Vec::new();
    for line in message.lines() {
        let text = clean_line(&strip_ansi(line));
        let marker = ["```", "~~~"].into_iter().find(|m| text.starts_with(m));
        match (fence, marker) {
            (None, Some(opened)) => fence = Some(opened),
            (Some(open), Some(closed)) if open == closed => fence = None,
            (None, None) if !text.is_empty() => lines.push(text),
            _ => {}
        }
    }
    lines
}

#[derive(Default)]
struct ProseScanState {
    fence: Option<(char, usize)>,
    list_content_col: Option<usize>,
    paragraph_start: Option<usize>,
    lines: Vec<ProseLine>,
}

fn question_prose_lines(message: &str, message_markers: &[String]) -> Vec<ProseLine> {
    let mut state = ProseScanState::default();
    for raw_line in message.lines() {
        scan_question_line(&mut state, raw_line, message_markers);
    }
    state.lines
}

fn scan_question_line(state: &mut ProseScanState, raw_line: &str, message_markers: &[String]) {
    let raw = strip_ansi(raw_line);
    let (indent_cols, rest) = leading_indent(&raw);
    let text = clean_line(&raw);
    if text.is_empty() {
        state.paragraph_start = None;
        return;
    }

    let code_indent = INDENTED_CODE_COLS + state.list_content_col.unwrap_or(0);
    if let Some((open_ch, open_len)) = state.fence {
        if indent_cols < code_indent && is_closing_fence(rest, open_ch, open_len) {
            state.fence = None;
        }
        return;
    }

    let content = if indent_cols == 0 {
        strip_leading_marker(rest, message_markers)
    } else {
        rest
    };

    let marker_width = list_marker_width(content);
    if marker_width.is_none() && indent_cols >= code_indent {
        state.paragraph_start = None;
        return;
    }

    if let Some((ch, len, after)) = fence_marker(content)
        && (ch == '~' || !after.contains('`'))
    {
        state.fence = Some((ch, len));
        state.paragraph_start = None;
        return;
    }

    if is_atx_heading(content) || is_blockquote(content) {
        state.paragraph_start = None;
        if indent_cols < state.list_content_col.unwrap_or(0) {
            state.list_content_col = None;
        }
        return;
    }

    if indent_cols < code_indent
        && let Some(start) = state.paragraph_start
        && is_setext_underline(content)
    {
        state.lines.truncate(start);
        state.paragraph_start = None;
        return;
    }

    let line_text = strip_message_marker(text, message_markers);
    match marker_width {
        Some(width) => {
            state.list_content_col = Some(indent_cols + width);
            state.paragraph_start = None;
        }
        None => {
            if indent_cols < state.list_content_col.unwrap_or(0) {
                state.list_content_col = None;
            }
            if state.paragraph_start.is_none() {
                state.paragraph_start = Some(state.lines.len());
            }
        }
    }

    state.lines.push(ProseLine {
        prose: replace_inline_code(&line_text),
        text: line_text,
    });
}

fn leading_indent(line: &str) -> (usize, &str) {
    let mut cols = 0;
    let mut offset = 0;
    for ch in line.chars() {
        match ch {
            ' ' => {
                cols += 1;
                offset += 1;
            }
            '\t' => {
                cols += TAB_WIDTH - (cols % TAB_WIDTH);
                offset += 1;
            }
            _ => break,
        }
    }
    (cols, &line[offset..])
}

fn strip_leading_marker<'a>(s: &'a str, markers: &[String]) -> &'a str {
    markers
        .iter()
        .find_map(|marker| s.strip_prefix(marker))
        .map_or(s, str::trim_start)
}

fn fence_marker(s: &str) -> Option<(char, usize, &str)> {
    let ch = s.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let len = s.bytes().take_while(|&b| b == ch as u8).count();
    (len >= MIN_FENCE_LEN).then(|| (ch, len, &s[len..]))
}

fn is_closing_fence(s: &str, open_ch: char, open_len: usize) -> bool {
    let len = s.bytes().take_while(|&b| b == open_ch as u8).count();
    len >= open_len && s[len..].trim().is_empty()
}

fn is_atx_heading(s: &str) -> bool {
    let hashes = s.bytes().take_while(|&b| b == b'#').count();
    if !(1..=MAX_ATX_HASHES).contains(&hashes) {
        return false;
    }
    matches!(s.as_bytes().get(hashes), None | Some(b' ' | b'\t'))
}

fn is_setext_underline(s: &str) -> bool {
    let trimmed = s.trim_end();
    !trimmed.is_empty()
        && (trimmed.bytes().all(|b| b == b'=') || trimmed.bytes().all(|b| b == b'-'))
}

fn is_blockquote(s: &str) -> bool {
    s.starts_with('>')
}

fn list_marker_width(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if matches!(bytes.first(), Some(b'-' | b'*' | b'+'))
        && matches!(bytes.get(1), Some(b' ' | b'\t'))
    {
        return Some(2);
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if (1..=MAX_ORDERED_LIST_DIGITS).contains(&digits)
        && matches!(bytes.get(digits), Some(b'.' | b')'))
        && matches!(bytes.get(digits + 1), Some(b' ' | b'\t'))
    {
        return Some(digits + 2);
    }
    None
}

fn replace_inline_code(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    // lint-allow(unbounded-loop): advances pos monotonically by at least one byte per iteration
    while let Some(rel) = text[pos..].find('`') {
        let start = pos + rel;
        out.push_str(&text[pos..start]);
        let tick_len = bytes[start..].iter().take_while(|&&b| b == b'`').count();
        let after_open = start + tick_len;
        match find_closing_ticks(bytes, after_open, tick_len) {
            Some(end) => {
                out.push_str("code");
                pos = end;
            }
            None => {
                out.push_str(&text[start..after_open]);
                pos = after_open;
            }
        }
    }
    out.push_str(&text[pos..]);
    out
}

fn find_closing_ticks(bytes: &[u8], from: usize, target_len: usize) -> Option<usize> {
    let mut idx = from;
    // lint-allow(unbounded-loop): advances idx strictly forward by at least one byte per iteration
    while idx < bytes.len() {
        if bytes[idx] != b'`' {
            idx += 1;
            continue;
        }
        let run = bytes[idx..].iter().take_while(|&&b| b == b'`').count();
        if run == target_len {
            return Some(idx + run);
        }
        idx += run;
    }
    None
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

    #[test]
    fn pr_227_report_with_question_mark_pattern_stays_done() {
        let patterns = vec![r"\?\s*$".to_string()];
        let report = "\
Final report:

# Review of PR #227: spec for the Graph tab

## Verdict

**Ready to merge** at `15eea3c4`.

## Does it do what it says?

Yes. It specifies Flow and leaves the terminal Graph as it is.

## Assumptions

- I treated the mock as the approved look.

I posted nothing to GitHub, changed no files and left the board as it was.";

        assert_eq!(decide(&patterns, Some(report), || None), None);
        assert_eq!(asked(report), None);
    }

    #[test]
    fn markdown_non_prose_is_never_a_question_in_either_path() {
        let patterns = vec![r"\?\s*$".to_string(), r"\(y/n\)".to_string()];
        let cases = [
            "## Does it do what it says?\nYes.",
            "# May I push?\nDone.",
            "Does it do what it says?\n-----------------------\nYes.",
            "Should I proceed?\n===\nNo.",
            "> Would you like to continue?\nDone.",
            "Quote:\n> ⏸ Approval needed: ship it?\nDone.",
            "```\nDo you want to continue? (y/n)\n```\nDone.",
            "~~~\nShall I push?\n~~~\nDone.",
            "Example:\n\n    May I push? (y/n)\n    Shall I continue?\n",
            "Tab code:\n\n\tDo you approve?\n",
            "The flag is `--why?`",
            "Check ``ready?``",
            "Run `echo \"May I push?\"`",
            "The prompt shows `(y/n)`",
            "Done.\n- Outer item\n        indented code?\n",
            "1. Item\n    Subheading?\n    ---\n",
        ];

        for message in cases {
            assert_eq!(
                decide(&patterns, Some(message), || None),
                None,
                "pattern path matched: {message}"
            );
            assert_eq!(asked(message), None, "asks_human matched: {message}");
        }
    }

    #[test]
    fn indented_code_starting_with_fence_chars_does_not_swallow_following_question() {
        let patterns = vec![r"\?\s*$".to_string()];
        let message = "Example:\n\n    ```\n    echo hi\n\nShould I proceed?";

        assert_eq!(
            decide(&patterns, Some(message), || None).as_deref(),
            Some("Should I proceed?")
        );
        assert_eq!(asked(message).as_deref(), Some("Should I proceed?"));
    }

    #[test]
    fn nested_list_items_and_real_questions_still_wait() {
        let patterns = vec![r"\?\s*$".to_string(), r"\(y/n\)".to_string()];
        let cases = [
            "All checks pass.\n\nWhich of the two should I keep?\n\n",
            "Do you approve this plan? I'll start implementing once you answer.",
            "- Parent item\n    - Shall I push the branch?",
            "1. Parent item\n\t- Can I merge PR #3?",
            "Continue? (y/n)",
            "May I push `fix/x` and open a PR?",
        ];

        for message in cases {
            assert!(
                decide(&patterns, Some(message), || None).is_some() || asked(message).is_some(),
                "expected waiting for: {message}"
            );
        }

        assert_eq!(
            decide(
                &marker(),
                Some("Plan below.\n\n⏸ Approval needed: ship it?"),
                || None
            )
            .as_deref(),
            Some("⏸ Approval needed: ship it?")
        );
        assert!(asked("- Parent item\n    - Shall I push the branch?").is_some());
        assert!(asked("1. Parent item\n\t- Can I merge PR #3?").is_some());
    }
}
