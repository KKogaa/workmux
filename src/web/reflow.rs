//! Joins the lines an agent's harness wrapped itself at the desktop width, so a
//! phone re-wraps the paragraph at its own width instead of showing ragged lines.

use unicode_width::UnicodeWidthStr;

const MARKERS: [&str; 11] = [
    "✦ ", "- ", "* ", "+ ", "• ", "● ", "⏺ ", "◦ ", "▪ ", "⎿ ", "· ",
];
const PROMPTS: [&str; 6] = ["> ", "$ ", "% ", ">>> ", "❯", "›"];
const DIFF_STARTS: [&str; 4] = ["@@", "diff ", "+++", "---"];
/// A wrapped line is at least this share (in fifths) of the widest line.
const FULL_FIFTHS: usize = 4;
const MIN_WRAPPED_WIDTH: usize = 30;

enum Kind {
    Text(usize),
    Item(usize),
    Fixed,
}

pub(super) fn join_wrapped(text: &str) -> String {
    let widest = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !is_framed(l.trim_start()) && l.trim().contains(' '))
        .map(|l| l.width())
        .max()
        .unwrap_or(0);
    let mut out: Vec<String> = Vec::new();
    let mut open: Option<usize> = None;
    let mut last_width = 0;
    let mut fenced = false;
    for raw in text.lines() {
        let line = raw.trim_end();
        let kind = classify(line, fenced);
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        }
        let joins = matches!(kind, Kind::Text(indent) if open == Some(indent))
            && was_wrapped(last_width, widest, line);
        if joins && let Some(prev) = out.last_mut() {
            prev.push(' ');
            prev.push_str(line.trim_start());
            last_width = line.width();
            continue;
        }
        open = match kind {
            Kind::Text(indent) | Kind::Item(indent) => Some(indent),
            Kind::Fixed => None,
        };
        last_width = line.width();
        out.push(raw.to_string());
    }
    out.iter().map(|l| format!("{l}\n")).collect()
}

fn was_wrapped(prev_width: usize, widest: usize, next: &str) -> bool {
    let word = next.split_whitespace().next().map_or(0, |w| w.width());
    prev_width >= MIN_WRAPPED_WIDTH
        && prev_width * 5 >= widest * FULL_FIFTHS
        && prev_width + 1 + word > widest
}

fn classify(line: &str, fenced: bool) -> Kind {
    let trimmed = line.trim_start();
    let indent = line.chars().count() - trimmed.chars().count();
    if fenced || trimmed.is_empty() || trimmed.starts_with("```") || is_fixed(trimmed) {
        return Kind::Fixed;
    }
    match marker_width(trimmed) {
        Some(width) => Kind::Item(indent + width),
        None => Kind::Text(indent),
    }
}

fn marker_width(trimmed: &str) -> Option<usize> {
    let bullet = MARKERS.iter().find(|m| trimmed.starts_with(**m));
    if let Some(m) = bullet {
        return Some(m.chars().count() + leading_spaces(&trimmed[m.len()..]));
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    let rest = &trimmed[digits..];
    let numbered = digits > 0 && (rest.starts_with(". ") || rest.starts_with(") "));
    numbered.then(|| digits + 2 + leading_spaces(&rest[2..]))
}

fn leading_spaces(s: &str) -> usize {
    s.len() - s.trim_start().len()
}

fn is_fixed(trimmed: &str) -> bool {
    let first = trimmed.chars().next().unwrap_or(' ');
    let last = trimmed.chars().last().unwrap_or(' ');
    is_box(first)
        || is_box(last)
        || DIFF_STARTS.iter().any(|d| trimmed.starts_with(d))
        || PROMPTS.iter().any(|p| trimmed.starts_with(p))
        || is_numbered_diff(trimmed)
        || trimmed.contains("  ")
}

fn is_framed(trimmed: &str) -> bool {
    trimmed.chars().next().is_some_and(is_box) || trimmed.chars().last().is_some_and(is_box)
}

fn is_box(c: char) -> bool {
    ('\u{2500}'..='\u{259f}').contains(&c)
}

fn is_numbered_diff(trimmed: &str) -> bool {
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    let rest = trimmed[digits..].trim_start();
    digits > 0
        && trimmed[digits..].starts_with(' ')
        && (rest.starts_with('+') || rest.starts_with('-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: &str = include_str!("testdata/claude_code.txt");
    const GEMINI: &str = include_str!("testdata/gemini_cli.txt");
    const SHELL: &str = include_str!("testdata/plain_shell.txt");

    #[test]
    fn joins_a_claude_paragraph_and_its_bullet_continuation() {
        let out = join_wrapped(CLAUDE);
        assert!(out.contains("The retry loop kept every attempt in memory, so a long outage grew the process until the supervisor killed it; the fix bounds the buffer.\n"));
        assert!(out.contains("● Updated the buffer to drop the oldest attempt once the limit is reached, and added a test that proves the cap holds under a long outage.\n"));
    }

    #[test]
    fn keeps_claude_lists_diffs_boxes_and_prompts_apart() {
        let out = join_wrapped(CLAUDE);
        for kept in [
            "  - src/retry.rs: bound the attempt buffer\n",
            "  - src/queue.rs: drop the oldest attempt first\n",
            "  12 -    attempts.push(attempt);\n",
            "  12 +    attempts.push_bounded(attempt);\n",
            "╭──────────────────────────────────────────────╮\n",
            "> run the tests\n",
        ] {
            assert!(out.contains(kept), "missing {kept:?} in {out}");
        }
    }

    #[test]
    fn joins_gemini_prose_but_not_its_framed_lines() {
        let out = join_wrapped(GEMINI);
        assert!(out.contains("✦ I will read the configuration first, then trace where the web panel asks tmux for the pane so I can see why words are cut in the middle.\n"));
        assert!(out.contains("│ > Type your message or @path/to/file"));
        assert!(out.contains(" 1. Read src/web/agents.rs\n 2. Read src/multiplexer/tmux.rs\n"));
    }

    #[test]
    fn leaves_a_live_claude_code_capture_untouched() {
        let live = include_str!("testdata/claude_code_live.txt");
        assert_eq!(join_wrapped(live), live);
    }

    #[test]
    fn a_long_unbreakable_line_does_not_stop_paragraphs_joining() {
        let url = "x".repeat(200);
        let first = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda";
        let text = format!("{first}\ncontinued words\n{url}\n");
        assert_eq!(
            join_wrapped(&text),
            format!("{first} continued words\n{url}\n")
        );
    }

    #[test]
    fn leaves_plain_shell_output_untouched() {
        assert_eq!(join_wrapped(SHELL), SHELL);
    }

    #[test]
    fn leaves_short_lines_and_blank_runs_alone() {
        let text = "alpha\nbeta\n\n\ngamma\n";
        assert_eq!(join_wrapped(text), text);
    }

    #[test]
    fn never_joins_inside_a_code_fence() {
        let long = "x".repeat(70);
        let text = format!("```\n{long}\nmore words here\n```\n");
        assert_eq!(join_wrapped(&text), text);
    }
}
