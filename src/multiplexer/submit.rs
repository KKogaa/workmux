//! Submitting a typed prompt: an agent's TUI can swallow the Enter that
//! arrives while it is still taking in the text, leaving it in the input box.

use std::time::Duration;

use anyhow::Result;

use crate::agent_error::{AgentError, AgentErrorKind};
use crate::turn_end::input_box;

/// Pause between typing or pasting a prompt and the Enter that submits it.
pub const SUBMIT_DELAY: Duration = Duration::from_millis(200);
/// How long the TUI gets to redraw before the input box is checked.
const REDRAW_DELAY: Duration = Duration::from_millis(300);
const ENTER_RETRIES: usize = 2;
/// How much of the prompt's last line must show at the end of the input box.
const TAIL_CHARS: usize = 40;

/// Press Enter until the input box no longer holds `content`. A screen
/// without a recognizable box gets one Enter: a retry could answer a dialog.
pub fn enter_until_submitted(
    content: &str,
    mut press_enter: impl FnMut() -> Result<()>,
    mut screen: impl FnMut() -> Option<String>,
    wait: impl Fn(Duration),
) -> Result<()> {
    for _ in 0..=ENTER_RETRIES {
        press_enter()?;
        wait(REDRAW_DELAY);
        if !screen().is_some_and(|screen| holds_unsubmitted(&screen, content)) {
            return Ok(());
        }
    }
    Err(AgentError::error(
        AgentErrorKind::Unsubmitted,
        "the prompt is still in the agent's input box after retrying Enter; \
         check the pane before sending again",
    ))
}

/// Whether the input box on `screen` still ends with `content`, or with the
/// placeholder a TUI shows for a long paste.
fn holds_unsubmitted(screen: &str, content: &str) -> bool {
    let Some(typed) = input_box(screen) else {
        return false;
    };
    // Wrapping adds line breaks and indentation, so compare without spaces.
    let typed = without_spaces(&typed);
    if typed.contains("[Pastedtext#") {
        return true;
    }
    let last_line = content
        .lines()
        .rev()
        .map(without_spaces)
        .find(|l| !l.is_empty());
    last_line.is_some_and(|line| {
        let skipped = line.chars().count().saturating_sub(TAIL_CHARS);
        typed.ends_with(&line.chars().skip(skipped).collect::<String>())
    })
}

fn without_spaces(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const RULE: &str = "────────────────────────";

    fn screen(typed: &str) -> String {
        format!("❯ earlier prompt\n⏺ reply\n{RULE}\n❯ {typed}\n{RULE}\n  ⏵⏵ auto mode on")
    }

    #[test]
    fn text_left_in_the_box_is_unsubmitted() {
        let typed = screen("run cleanup with --kill");
        assert!(holds_unsubmitted(&typed, "run cleanup with --kill"));
        assert!(holds_unsubmitted(
            &typed,
            "Then:\n\nrun cleanup with --kill\n"
        ));
    }

    #[test]
    fn a_wrapped_line_and_a_paste_placeholder_are_unsubmitted() {
        let long = "please run the cleanup and then report every worker that you kept";
        let wrapped =
            screen("please run the cleanup and then report every\n  worker that you kept");
        assert!(holds_unsubmitted(&wrapped, long));
        assert!(holds_unsubmitted(
            &screen("[Pasted text #1 +9 lines]"),
            long
        ));
    }

    #[test]
    fn an_emptied_box_is_submitted_even_with_the_prompt_echoed_above() {
        for typed in ["", "Try \"how does config.rs work?\""] {
            let screen = format!("❯ earlier prompt\n{}", screen(typed));
            assert!(!holds_unsubmitted(&screen, "earlier prompt"), "{typed}");
        }
    }

    #[test]
    fn a_screen_without_an_input_box_is_never_retried() {
        let dialog = format!("{RULE}\n Do you want to proceed?\n ❯ 1. Yes");
        assert!(!holds_unsubmitted(&dialog, "Yes"));
        assert!(!holds_unsubmitted("$ echo hi", "echo hi"));
    }

    /// Run a submit against a TUI that swallows the first `swallowed` Enters,
    /// returning how many were pressed and whether it succeeded.
    fn enters_pressed(swallowed: usize) -> (usize, bool) {
        let pressed = Cell::new(0);
        let result = enter_until_submitted(
            "go",
            || {
                pressed.set(pressed.get() + 1);
                Ok(())
            },
            || Some(screen(if pressed.get() > swallowed { "" } else { "go" })),
            |_| {},
        );
        (pressed.get(), result.is_ok())
    }

    #[test]
    fn enter_is_retried_only_while_the_text_stays() {
        assert_eq!(enters_pressed(0), (1, true));
        assert_eq!(enters_pressed(1), (2, true));
        assert_eq!(enters_pressed(9), (1 + ENTER_RETRIES, false));
    }
}
