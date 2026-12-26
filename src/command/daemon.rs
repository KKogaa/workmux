use anyhow::{Result, bail};

use crate::command::sidebar::{self, BrokerSocketState, DaemonStatus};
use crate::config::{Config, EventsDaemonMode};

pub fn on() -> Result<()> {
    let config = Config::load(None)?;
    if !config.events.broker {
        bail!("Event broker is disabled (events.broker: false)");
    }
    sidebar::daemon_on()
}

pub fn off() -> Result<()> {
    let stopped = sidebar::daemon_off()?;
    if stopped {
        println!("Event daemon stopped.");
    } else {
        println!("Event daemon is not running.");
    }
    Ok(())
}

pub fn status() -> Result<()> {
    let status = sidebar::daemon_status()?;
    print!("{}", format_status(&status));
    Ok(())
}

pub fn ensure_if_configured(config: &Config) {
    if !config.events.broker || config.events.daemon != EventsDaemonMode::Always {
        return;
    }
    if let Err(error) = sidebar::ensure_events_daemon_best_effort() {
        tracing::warn!(%error, "failed to auto-start event daemon; continuing with polling fallback");
    }
}

fn format_status(status: &DaemonStatus) -> String {
    let pid_line = match (status.pid, status.pid_alive) {
        (Some(pid), true) => format!("pid: {pid} (running)"),
        (Some(pid), false) => format!("pid: {pid} (dead)"),
        (None, _) => "pid: none".to_string(),
    };
    let broker_state = match status.broker_state {
        BrokerSocketState::Listening => "listening",
        BrokerSocketState::Stale => "stale",
        BrokerSocketState::Missing => "missing",
    };
    let hooks_line = match &status.hooks {
        Some(hooks) if hooks.missing.is_empty() => {
            format!("hooks: {}/{}", hooks.installed, hooks.total)
        }
        Some(hooks) => format!(
            "hooks: {}/{} (missing: {})",
            hooks.installed,
            hooks.total,
            hooks.missing.join(", ")
        ),
        None => "hooks: n/a".to_string(),
    };
    let sidebar_line = if status.sidebar_active {
        "sidebar: active"
    } else {
        "sidebar: off"
    };
    format!(
        "{pid_line}\nbroker: {} ({broker_state})\n{hooks_line}\n{sidebar_line}\n",
        status.broker_socket.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn events_daemon_mode_defaults_to_always_and_parses_values() {
        assert_eq!(Config::default().events.daemon, EventsDaemonMode::Always);

        let always: Config = serde_yaml::from_str("events:\n  daemon: always").unwrap();
        assert_eq!(always.events.daemon, EventsDaemonMode::Always);

        let manual: Config = serde_yaml::from_str("events:\n  daemon: manual").unwrap();
        assert_eq!(manual.events.daemon, EventsDaemonMode::Manual);

        assert!(serde_yaml::from_str::<Config>("events:\n  daemon: invalid").is_err());
    }

    #[test]
    fn format_status_covers_running_and_non_tmux_hooks() {
        let status = DaemonStatus {
            pid: Some(4242),
            pid_alive: true,
            broker_socket: PathBuf::from("/tmp/workmux-events-0123456789abcdef.sock"),
            broker_state: BrokerSocketState::Listening,
            hooks: None,
            sidebar_active: false,
        };
        let rendered = format_status(&status);
        assert!(rendered.contains("pid: 4242 (running)"));
        assert!(rendered.contains("broker: /tmp/workmux-events-0123456789abcdef.sock (listening)"));
        assert!(rendered.contains("hooks: n/a"));
        assert!(rendered.contains("sidebar: off"));
    }
}
