use std::sync::OnceLock;

use regex::Regex;

use crate::dialog;
use crate::multiplexer::{AgentPane, AgentStatus, Multiplexer};
use crate::turn_end::input_box;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    Dialog,
    UnsentText,
    UnreadableBox,
}

pub fn check_free(mux: &dyn Multiplexer, agent: &AgentPane) -> Result<(), Blocked> {
    if is_blocked(agent) || dialog::read(mux, agent).is_some() {
        return Err(Blocked::Dialog);
    }
    check_input_box(mux.capture_pane(&agent.pane_id, 0).as_deref())
}

pub fn is_blocked(agent: &AgentPane) -> bool {
    agent.status == Some(AgentStatus::Waiting) && agent.waiting_reason.is_none()
}

fn check_input_box(screen: Option<&str>) -> Result<(), Blocked> {
    let typed = screen.and_then(|screen| input_box(&without_dim_text(screen)));
    match typed.as_deref().map(str::trim) {
        Some("") => Ok(()),
        Some(_) => Err(Blocked::UnsentText),
        None => Err(Blocked::UnreadableBox),
    }
}

/// The harness draws untyped placeholders and suggestions faint, with the cursor over the first letter in inverse video.
fn without_dim_text(screen: &str) -> String {
    static CURSOR: OnceLock<Regex> = OnceLock::new();
    let cursor = CURSOR.get_or_init(|| {
        Regex::new(r"\x1b\[7m[^\x1b\n](?P<after>(?:\x1b\[(?:0|27)?m)*\x1b\[(?:0;)?2m)")
            .expect("static cursor regex is valid")
    });
    static SGR: OnceLock<Regex> = OnceLock::new();
    let sgr = SGR.get_or_init(|| {
        Regex::new(r"\x1b\[([0-9;:]*)m").expect("static SGR sequence regex is valid")
    });
    let screen = cursor.replace_all(screen, "$after");
    let mut kept = String::with_capacity(screen.len());
    let mut dim = false;
    let mut from = 0;
    let mut keep = |text: &str, dim: bool| {
        kept.extend(text.chars().filter(|c| !dim || *c == '\n'));
    };
    for found in sgr.captures_iter(&screen) {
        let Some(whole) = found.get(0) else {
            continue;
        };
        keep(&screen[from..whole.start()], dim);
        dim = dim_after(dim, &found[1]);
        from = whole.end();
    }
    keep(&screen[from..], dim);
    kept
}

fn dim_after(dim: bool, params: &str) -> bool {
    let mut params = params.split(';');
    let mut dim = dim;
    // lint-allow(unbounded-loop): each pass takes a parameter of one escape sequence
    while let Some(param) = params.next() {
        match param {
            "" | "0" | "22" => dim = false,
            "2" => dim = true,
            // An extended colour: its own numbers are not attributes.
            "38" | "48" | "58" => {
                let skipped = if params.next() == Some("2") { 3 } else { 1 };
                params.by_ref().take(skipped).for_each(drop);
            }
            _ => {}
        }
    }
    dim
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::tests::CLAUDE_DIALOG;
    use crate::workflow::create::tests::TestMux;

    #[test]
    fn an_open_dialog_blocks_an_agent_whose_status_says_done() {
        let agent: AgentPane = serde_json::from_value(serde_json::json!({
            "session": "s", "window_name": "w", "pane_id": "%1", "path": "/repo",
            "agent_kind": "claude", "status": "done",
        }))
        .unwrap();
        let mux = TestMux::default();
        *mux.screen.lock().unwrap() = Some(CLAUDE_DIALOG.to_string());

        assert_eq!(check_free(&mux, &agent), Err(Blocked::Dialog));
    }

    const RULE: &str = "\x1b[38;5;244m────────────────────\x1b[39m";

    fn screen(prompt: &str) -> String {
        format!("reply\n{RULE}\n{prompt}\n{RULE}\n  ? for shortcuts")
    }

    #[test]
    fn an_empty_box_takes_a_message() {
        for prompt in [
            "❯\u{a0}",
            "❯ \x1b[7m \x1b[0m",
            "❯ \x1b[7mT\x1b[0;2mry \"fix the tests\"\x1b[0m",
            "❯ \x1b[7mT\x1b[0m\x1b[2mry \"fix the tests\"\x1b[22m",
            "\x1b[38;5;2m❯\x1b[39m \x1b[2mPress up to edit queued messages\x1b[0m",
        ] {
            assert!(check_input_box(Some(&screen(prompt))).is_ok(), "{prompt:?}");
        }
    }

    #[test]
    fn half_typed_text_refuses_the_message() {
        for prompt in [
            "❯ Merge the",
            "❯ Merge the\x1b[7m \x1b[0m",
            "❯ \x1b[7mM\x1b[0merge",
            "❯ \x1b[38;5;2mgreen\x1b[39m",
            "❯ \x1b[38;2;2;2;2mtrue colour\x1b[39m",
            "❯ one\x1b[2m suggested\x1b[0m",
            "❯\n  second line",
            "❯ [Pasted text #1 +12 lines]",
        ] {
            assert_eq!(
                check_input_box(Some(&screen(prompt))),
                Err(Blocked::UnsentText),
                "{prompt:?}"
            );
        }
    }

    #[test]
    fn a_screen_without_an_input_box_refuses_the_message() {
        for screen in [None, Some("Do you trust this folder?\n❯ 1. Yes")] {
            assert_eq!(check_input_box(screen), Err(Blocked::UnreadableBox));
        }
    }
}
