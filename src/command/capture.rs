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

pub(crate) fn capture_output_joined(
    mux: &dyn Multiplexer,
    name: &str,
    lines: u16,
) -> Result<String> {
    capture_with(mux, name, lines, true)
}

pub(crate) fn capture_pane_output_joined(
    mux: &dyn Multiplexer,
    pane_id: &str,
    lines: u16,
) -> Result<String> {
    Ok(trim_to_last(&read_pane(mux, pane_id, lines, true)?, lines))
}

fn capture_with(mux: &dyn Multiplexer, name: &str, lines: u16, joined: bool) -> Result<String> {
    let output = match workflow::resolve_agent_target(name, mux)? {
        AgentTarget::Remote { record, pane } => {
            let config = crate::config::Config::load(None).unwrap_or_default();
            crate::remote::agents::capture(&config, &record, pane, lines)?
        }
        AgentTarget::Local(agent) => read_pane(mux, &agent.pane_id, lines, joined)?,
    };

    Ok(trim_to_last(&output, lines))
}

fn read_pane(mux: &dyn Multiplexer, pane_id: &str, lines: u16, joined: bool) -> Result<String> {
    let captured = if joined {
        mux.capture_pane_joined(pane_id, lines)
    } else {
        mux.capture_pane(pane_id, lines)
    };
    captured.ok_or_else(|| anyhow!("Failed to capture pane output"))
}

fn trim_to_last(output: &str, lines: u16) -> String {
    let stripped = strip_ansi_codes(output);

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
    trimmed[start..]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect()
}
