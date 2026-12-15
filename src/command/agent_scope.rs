//! Hides agents outside workmux-created windows when `track_agents: workmux-only`.

use std::collections::HashSet;

use crate::config::Config;
use crate::multiplexer::{AgentPane, Multiplexer};

/// Drop agents whose window workmux did not create. No-op unless the config
/// asks for `workmux-only` and the backend tracks window ownership.
pub fn retain_workmux_agents(config: &Config, mux: &dyn Multiplexer, agents: &mut Vec<AgentPane>) {
    if !config.workmux_only_agents() || !mux.supports_window_ownership() {
        return;
    }
    let Ok(records) = mux.window_ownership_records() else {
        return;
    };
    let owned: HashSet<String> = records
        .into_iter()
        .filter(|record| record.token.as_deref().is_some_and(|t| !t.is_empty()))
        .map(|record| record.window_id)
        .collect();
    retain_in_windows(agents, &owned);
}

fn retain_in_windows(agents: &mut Vec<AgentPane>, owned_windows: &HashSet<String>) {
    agents.retain(|agent| owned_windows.contains(&agent.window_id));
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::config::AgentScope;

    fn agent(pane_id: &str, window_id: &str) -> AgentPane {
        AgentPane {
            parent: None,
            waiting_reason: None,
            label: None,
            codemaxxing: false,
            session: "main".to_string(),
            window_name: format!("wm-{pane_id}"),
            pane_id: pane_id.to_string(),
            window_id: window_id.to_string(),
            window_index: None,
            path: PathBuf::from("/code"),
            pane_title: None,
            status: None,
            status_ts: None,
            activity_ts: None,
            updated_ts: None,
            window_cmd: None,
            agent_command: None,
            agent_kind: None,
            prompt: None,
            remote: None,
        }
    }

    #[test]
    fn keeps_only_agents_in_owned_windows() {
        let mut agents = vec![agent("%1", "@1"), agent("%2", "@2"), agent("%3", "")];
        let owned = HashSet::from(["@1".to_string()]);

        retain_in_windows(&mut agents, &owned);

        let ids: Vec<_> = agents.iter().map(|a| a.pane_id.as_str()).collect();
        assert_eq!(ids, ["%1"]);
    }

    #[test]
    fn default_config_tracks_every_agent() {
        assert!(!Config::default().workmux_only_agents());
        assert!(
            !serde_yaml::from_str::<Config>("agent: claude")
                .unwrap()
                .workmux_only_agents()
        );
    }

    #[test]
    fn workmux_only_parses_from_config() {
        let config: Config = serde_yaml::from_str("track_agents: workmux-only").unwrap();
        assert_eq!(config.track_agents, Some(AgentScope::WorkmuxOnly));
        assert!(config.workmux_only_agents());
        let config: Config = serde_yaml::from_str("track_agents: all").unwrap();
        assert!(!config.workmux_only_agents());
    }
}
