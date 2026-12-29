use std::cmp::Reverse;

use anyhow::Result;
use tracing::debug;

use crate::multiplexer::{AgentStatus, create_backend, detect_backend};
use crate::state::{AgentState, LastDoneCycleState, PaneKey, StateStore};

pub fn run() -> Result<()> {
    let mux = create_backend(detect_backend());
    let store = StateStore::new()?;

    let agents = store.list_all_agents()?;

    let backend_name = mux.name();
    let instance_id = mux.instance_id();
    let mut done_agents: Vec<_> = agents
        .into_iter()
        .filter(|a| {
            matches!(
                a.status,
                Some(AgentStatus::Done) | Some(AgentStatus::Waiting) | Some(AgentStatus::Check)
            ) && a.pane_key.backend == backend_name
                && a.pane_key.instance == instance_id
        })
        .collect();

    debug!(count = done_agents.len(), "finished/actionable agents");

    if done_agents.is_empty() {
        println!("No completed, waiting, or check agents found");
        return Ok(());
    }

    sort_by_recency(&mut done_agents);

    let head_ts = done_agents[0].status_ts;

    let current_pane = mux.active_pane_id();
    debug!(current_pane = ?current_pane, "active pane");

    let current_key = current_pane.map(|id| PaneKey {
        backend: backend_name.to_string(),
        instance: instance_id.clone(),
        pane_id: id,
    });

    let saved_cycle = store.load_settings().ok().and_then(|s| s.last_done_cycle);
    let is_cycling = is_cycle_active(current_key.as_ref(), saved_cycle.as_ref(), head_ts);
    debug!(is_cycling, saved_target = ?saved_cycle.as_ref().map(|s| &s.target.pane_id), "cycle state");

    let current_idx = current_key
        .as_ref()
        .and_then(|key| done_agents.iter().position(|a| a.pane_key == *key));

    let target_idx = pick_target(current_idx, done_agents.len(), is_cycling);
    debug!(current_idx = ?current_idx, target_idx, "target selection");

    for i in 0..done_agents.len() {
        let idx = (target_idx + i) % done_agents.len();
        let agent = &done_agents[idx];
        let pane_id = &agent.pane_key.pane_id;
        let window_hint = agent.window_name.as_deref();

        debug!(
            pane_id,
            status = ?agent.status,
            status_ts = ?agent.status_ts,
            "trying agent"
        );

        if let Err(e) = mux.switch_to_pane(pane_id, window_hint) {
            debug!(pane_id, error = %e, "pane dead, trying next");
        } else {
            save_cycle_state(&store, &agent.pane_key, head_ts);
            return Ok(());
        }
    }

    println!("No active completed, waiting, or check agents found");
    Ok(())
}

fn is_cycle_active(
    current_key: Option<&PaneKey>,
    saved: Option<&LastDoneCycleState>,
    head_ts: Option<u64>,
) -> bool {
    match (current_key, saved) {
        (Some(key), Some(state)) => state.target == *key && state.head_ts == head_ts,
        _ => false,
    }
}

fn pick_target(current_idx: Option<usize>, len: usize, is_cycling: bool) -> usize {
    if is_cycling && let Some(idx) = current_idx {
        return (idx + 1) % len;
    }
    0
}

fn sort_by_recency(agents: &mut [AgentState]) {
    agents.sort_by_key(|a| {
        (
            Reverse(a.status_ts),
            Reverse(a.updated_ts),
            Reverse(a.pane_key.pane_id.clone()),
        )
    });
}

fn save_cycle_state(store: &StateStore, target: &PaneKey, head_ts: Option<u64>) {
    if let Ok(mut settings) = store.load_settings() {
        settings.last_done_cycle = Some(LastDoneCycleState {
            target: target.clone(),
            head_ts,
        });
        let _ = store.save_settings(&settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn make_agent(
        pane_id: &str,
        status: AgentStatus,
        status_ts: u64,
        updated_ts: u64,
    ) -> AgentState {
        AgentState {
            name: None,
            orchestrator: None,
            parent: None,
            bot: None,
            waiting_reason: None,
            label: None,
            codemaxxing: false,
            pane_key: PaneKey {
                backend: "tmux".to_string(),
                instance: "default".to_string(),
                pane_id: pane_id.to_string(),
            },
            workdir: PathBuf::from("/tmp"),
            status: Some(status),
            status_ts: Some(status_ts),
            activity_ts: Some(status_ts),
            pane_title: None,
            pane_pid: 1000,
            command: "node".to_string(),
            updated_ts,
            window_name: Some("wm-test".to_string()),
            session_name: Some("main".to_string()),
            boot_id: None,
            agent_kind: None,
            agent_session_id: None,
            prompt: None,
            turn_from: None,
            remote: None,
            status_token: None,
        }
    }

    fn make_key(pane_id: &str) -> PaneKey {
        PaneKey {
            backend: "tmux".to_string(),
            instance: "default".to_string(),
            pane_id: pane_id.to_string(),
        }
    }

    fn make_cycle_state(pane_id: &str, head_ts: u64) -> LastDoneCycleState {
        LastDoneCycleState {
            target: make_key(pane_id),
            head_ts: Some(head_ts),
        }
    }

    #[test]
    fn test_sort_by_recency_orders_most_recent_first() {
        let mut agents = vec![
            make_agent("%1", AgentStatus::Done, 100, 100),
            make_agent("%2", AgentStatus::Done, 300, 300),
            make_agent("%3", AgentStatus::Done, 200, 200),
        ];
        sort_by_recency(&mut agents);
        assert_eq!(agents[0].pane_key.pane_id, "%2");
        assert_eq!(agents[1].pane_key.pane_id, "%3");
        assert_eq!(agents[2].pane_key.pane_id, "%1");
    }

    #[test]
    fn test_sort_uses_updated_ts_as_tiebreaker() {
        let mut agents = vec![
            make_agent("%1", AgentStatus::Done, 100, 200),
            make_agent("%2", AgentStatus::Done, 100, 300),
        ];
        sort_by_recency(&mut agents);
        assert_eq!(agents[0].pane_key.pane_id, "%2");
        assert_eq!(agents[1].pane_key.pane_id, "%1");
    }

    #[test]
    fn test_sort_none_status_ts_goes_last() {
        let mut agents = vec![
            AgentState {
                status_ts: None,
                ..make_agent("%1", AgentStatus::Done, 0, 100)
            },
            make_agent("%2", AgentStatus::Done, 50, 50),
        ];
        sort_by_recency(&mut agents);
        assert_eq!(agents[0].pane_key.pane_id, "%2");
        assert_eq!(agents[1].pane_key.pane_id, "%1");
    }

    #[test]
    fn test_sort_mixed_done_and_waiting() {
        let mut agents = vec![
            make_agent("%1", AgentStatus::Done, 100, 100),
            make_agent("%2", AgentStatus::Waiting, 200, 200),
            make_agent("%3", AgentStatus::Done, 300, 300),
        ];
        sort_by_recency(&mut agents);
        assert_eq!(agents[0].pane_key.pane_id, "%3");
        assert_eq!(agents[1].pane_key.pane_id, "%2");
        assert_eq!(agents[2].pane_key.pane_id, "%1");
    }

    #[test]
    fn test_not_cycling_without_saved_state() {
        let key = make_key("%1");
        assert!(!is_cycle_active(Some(&key), None, Some(300)));
    }

    #[test]
    fn test_not_cycling_when_on_different_pane() {
        let current = make_key("%2");
        let saved = make_cycle_state("%1", 300);
        assert!(!is_cycle_active(Some(&current), Some(&saved), Some(300)));
    }

    #[test]
    fn test_cycling_when_on_saved_target_and_head_unchanged() {
        let current = make_key("%1");
        let saved = make_cycle_state("%1", 300);
        assert!(is_cycle_active(Some(&current), Some(&saved), Some(300)));
    }

    #[test]
    fn test_not_cycling_when_head_changed() {
        let current = make_key("%1");
        let saved = make_cycle_state("%1", 300);
        assert!(!is_cycle_active(Some(&current), Some(&saved), Some(400)));
    }

    #[test]
    fn test_not_cycling_without_current_pane() {
        let saved = make_cycle_state("%1", 300);
        assert!(!is_cycle_active(None, Some(&saved), Some(300)));
    }

    #[test]
    fn test_fresh_invocation_goes_to_most_recent() {
        assert_eq!(pick_target(None, 3, false), 0);
        assert_eq!(pick_target(Some(1), 3, false), 0);
        assert_eq!(pick_target(Some(2), 3, false), 0);
    }

    #[test]
    fn test_fresh_on_most_recent_still_goes_to_most_recent() {
        assert_eq!(pick_target(Some(0), 3, false), 0);
    }

    #[test]
    fn test_cycling_advances_to_next() {
        assert_eq!(pick_target(Some(0), 3, true), 1);
        assert_eq!(pick_target(Some(1), 3, true), 2);
    }

    #[test]
    fn test_cycling_wraps_around() {
        assert_eq!(pick_target(Some(2), 3, true), 0);
    }

    #[test]
    fn test_cycling_single_agent() {
        assert_eq!(pick_target(Some(0), 1, true), 0);
    }

    #[test]
    fn test_cycling_without_current_idx_resets() {
        assert_eq!(pick_target(None, 3, true), 0);
    }
}
