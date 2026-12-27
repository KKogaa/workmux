use std::path::Path;
use std::sync::OnceLock;

use anyhow::Result;
use regex::Regex;
use serde::Serialize;

use super::agents::AgentCard;
use crate::agent_error::{AgentError, AgentErrorKind};
use crate::command::chat::{self, CHAT_SESSION, CHAT_WINDOW};
use crate::config::Config;
use crate::multiplexer::{AgentPane, Multiplexer};
use crate::state::StateStore;
use crate::turn_end::input_box;

const UNSENT: &str = "Not sent. The dashboard has unsent text in this chat. \
                      Send or clear it there, then try again.";
const UNREADABLE: &str = "Not sent. Could not read the chat's input box. \
                          Send it from the dashboard instead.";

#[derive(Serialize, Clone, Default)]
pub struct ChatStatus {
    pub supported: bool,
    pub harness: String,
    pub chat: Option<AgentCard>,
}

#[derive(Serialize, Clone)]
pub struct ChatStarted {
    pub pane_id: String,
    pub not_resumed: Option<&'static str>,
}

pub fn running_agent(
    mux: &dyn Multiplexer,
    store: &StateStore,
    config: &Config,
    home: &Path,
) -> Result<Option<(AgentPane, Option<String>)>> {
    let Some(running) = chat::running(mux, store)? else {
        return Ok(None);
    };
    let state = running.state.as_ref();
    let agent = AgentPane {
        name: None,
        session: CHAT_SESSION.to_string(),
        window_name: CHAT_WINDOW.to_string(),
        pane_id: running.pane_id,
        window_id: String::new(),
        window_index: None,
        path: state.map_or_else(|| home.to_path_buf(), |s| s.workdir.clone()),
        pane_title: state.and_then(|s| s.pane_title.clone()),
        status: state.and_then(|s| s.status),
        status_ts: state.and_then(|s| s.status_ts),
        activity_ts: state.and_then(|s| s.activity_ts()),
        updated_ts: state.map(|s| s.updated_ts),
        window_cmd: None,
        agent_command: state.map(|s| s.command.clone()),
        agent_kind: state
            .and_then(|s| s.agent_kind.clone())
            .or_else(|| Some(config.chat.harness().to_string())),
        label: None,
        parent: None,
        codemaxxing: false,
        waiting_reason: state.and_then(|s| s.waiting_reason.clone()),
        prompt: None,
        remote: None,
    };
    Ok(Some((agent, running.session_id)))
}

pub fn check_input_box(screen: Option<&str>) -> Result<()> {
    let typed = screen.and_then(|screen| input_box(&without_dim_text(screen)));
    let refusal = match typed.as_deref().map(str::trim) {
        Some("") => return Ok(()),
        Some(_) => UNSENT,
        None => UNREADABLE,
    };
    Err(AgentError::error(AgentErrorKind::Waiting, refusal))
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

    const RULE: &str = "\x1b[38;5;244m────────────────────\x1b[39m";

    fn screen(prompt: &str) -> String {
        format!("reply\n{RULE}\n{prompt}\n{RULE}\n  ? for shortcuts")
    }

    fn refusal(prompt: &str) -> String {
        check_input_box(Some(&screen(prompt)))
            .unwrap_err()
            .to_string()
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
            assert_eq!(refusal(prompt), UNSENT, "{prompt:?}");
        }
    }

    #[test]
    fn a_screen_without_an_input_box_refuses_the_message() {
        for screen in [None, Some("Do you trust this folder?\n❯ 1. Yes")] {
            let error = check_input_box(screen).unwrap_err().to_string();

            assert_eq!(error, UNREADABLE);
        }
    }
}
