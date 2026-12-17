use anyhow::{Result, anyhow};
use console::strip_ansi_codes;

use crate::multiplexer::{Multiplexer, create_backend, detect_backend};
use crate::workflow::{self, AgentTarget};

pub fn run(name: &str, lines: u16) -> Result<()> {
    let mux = create_backend(detect_backend());
    print!("{}", capture_output(mux.as_ref(), name, lines)?);
    Ok(())
}

pub(crate) fn capture_output(mux: &dyn Multiplexer, name: &str, lines: u16) -> Result<String> {
    capture_with(mux, name, lines, false)
}

/// Like `capture_output`, with the lines the terminal wrapped joined back together.
pub(crate) fn capture_output_joined(
    mux: &dyn Multiplexer,
    name: &str,
    lines: u16,
) -> Result<String> {
    capture_with(mux, name, lines, true)
}

fn capture_with(mux: &dyn Multiplexer, name: &str, lines: u16, joined: bool) -> Result<String> {
    let output = match workflow::resolve_agent_target(name, mux)? {
        AgentTarget::Remote { record, pane } => {
            let config = crate::config::Config::load(None).unwrap_or_default();
            crate::remote::agents::capture(&config, &record, pane, lines)?
        }
        AgentTarget::Local(agent) => {
            let captured = if joined {
                mux.capture_pane_joined(&agent.pane_id, lines)
            } else {
                mux.capture_pane(&agent.pane_id, lines)
            };
            captured.ok_or_else(|| anyhow!("Failed to capture pane output"))?
        }
    };

    // Strip ANSI escape codes
    let stripped = strip_ansi_codes(&output);

    // Trim trailing blank lines and limit to requested line count.
    // tmux capture-pane may return more lines than requested (it captures
    // from -N to the bottom of the visible pane area).
    let trimmed: Vec<&str> = stripped
        .lines()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .skip_while(|l| l.trim().is_empty())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let start = trimmed.len().saturating_sub(lines as usize);
    Ok(trimmed[start..]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect())
}
