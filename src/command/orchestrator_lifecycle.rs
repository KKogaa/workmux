//! Ending an orchestrator: kill, the idle state and the prune of idle ones.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};

use crate::command::orchestrator::{RunningOrchestrator, is_orchestrator_window, named_window};
use crate::multiplexer::{AgentPane, AgentStatus, LivePaneInfo, Multiplexer, WindowTarget};
use crate::state::{AgentState, PaneKey, StateStore};

/// An orchestrator whose turn ended.
pub fn is_idle(agent: &AgentPane, base: &str) -> bool {
    agent.remote.is_none()
        && agent.status == Some(AgentStatus::Done)
        && is_orchestrator_window(&agent.window_name, base)
}

/// The orchestrator `name` refers to, or the only running one without a name.
pub fn resolve_kill_target<'a>(
    running: &'a [RunningOrchestrator],
    base: &str,
    name: Option<&str>,
) -> Result<&'a RunningOrchestrator> {
    let names = running
        .iter()
        .map(|o| o.window_name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let Some(name) = name else {
        return match running {
            [only] => Ok(only),
            [] => bail!("No orchestrator is running"),
            _ => bail!("Several orchestrators are running, name one of: {names}"),
        };
    };
    let by_window = |window: &str| running.iter().find(|o| o.window_name == window);
    if let Some(target) = by_window(name) {
        return Ok(target);
    }
    let window = named_window(base, name)?;
    by_window(&window).ok_or_else(|| match names.as_str() {
        "" => anyhow!("No orchestrator is running"),
        _ => anyhow!("No orchestrator named {name:?}, running: {names}"),
    })
}

fn window_of(info: &LivePaneInfo) -> (Option<&String>, Option<&String>) {
    (
        info.session.as_ref(),
        info.window_id.as_ref().or(info.window.as_ref()),
    )
}

/// Close the orchestrator window of `pane_id` and drop its agents. Workers keep
/// running. Returns the window name.
pub fn kill(mux: &dyn Multiplexer, store: &StateStore, pane_id: &str) -> Result<String> {
    let live_panes = mux.get_all_live_pane_info()?;
    let info = live_panes
        .get(pane_id)
        .with_context(|| format!("Orchestrator pane {pane_id} is gone"))?;
    let window_name = info.window.clone().unwrap_or_default();
    let target = WindowTarget {
        full_name: window_name.clone(),
        parent_session: info.session.clone(),
        window_id: info.window_id.clone(),
    };

    let backend = mux.name();
    let instance = mux.instance_id();
    let in_window = |key: &PaneKey| {
        key.backend == backend
            && key.instance == instance
            && live_panes
                .get(&key.pane_id)
                .is_some_and(|pane| window_of(pane) == window_of(info))
    };
    let agents: Vec<AgentState> = store
        .list_all_agents()?
        .into_iter()
        .filter(|agent| in_window(&agent.pane_key))
        .collect();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    for agent in &agents {
        crate::costs::record_run_end_at_best_effort(
            store.base_path(),
            &agent.workdir,
            now,
            agent.status.map(AgentStatus::name),
        );
    }

    mux.kill_window_target(&target)
        .with_context(|| format!("Failed to close window {window_name}"))?;
    for agent in &agents {
        store.delete_agent(&agent.pane_key)?;
    }
    Ok(window_name)
}

fn is_busy(agent: &AgentPane) -> bool {
    matches!(
        agent.status,
        Some(AgentStatus::Working | AgentStatus::Waiting)
    )
}

fn shares_window(a: &AgentPane, b: &AgentPane) -> bool {
    a.session == b.session && a.window_name == b.window_name && a.window_id == b.window_id
}

/// Seconds the orchestrator of `agent` has been idle, or `None` while something
/// keeps it: a busy agent in its window or among its workers, or the user.
fn idle_secs(
    agent: &AgentPane,
    agents: &[AgentPane],
    ids: &HashMap<String, String>,
    now: u64,
    active_pane: Option<&str>,
) -> Option<u64> {
    let own: Vec<&AgentPane> = agents
        .iter()
        .filter(|other| shares_window(agent, other))
        .collect();
    let kept = own.iter().any(|a| {
        is_busy(a) || a.status == Some(AgentStatus::Check) || active_pane == Some(&a.pane_id)
    });
    let id = ids.get(&agent.window_id);
    let workers: Vec<&AgentPane> = agents
        .iter()
        .filter(|other| other.parent.as_ref().map(|parent| &parent.id) == id && id.is_some())
        .collect();
    if kept || workers.iter().any(|a| is_busy(a)) {
        return None;
    }
    let since = own
        .iter()
        .chain(&workers)
        .filter_map(|a| a.status_ts)
        .fold(agent.status_ts?, u64::max);
    Some(now.saturating_sub(since))
}

/// One agent per orchestrator window that has been idle for `prune_after_secs`.
/// `ids` maps window ids to orchestrator ids.
pub fn prune_candidates<'a>(
    agents: &'a [AgentPane],
    ids: &HashMap<String, String>,
    base: &str,
    now: u64,
    prune_after_secs: u64,
    active_pane: Option<&str>,
) -> Vec<&'a AgentPane> {
    let mut windows = HashSet::new();
    agents
        .iter()
        .filter(|agent| is_idle(agent, base))
        .filter(|agent| {
            idle_secs(agent, agents, ids, now, active_pane)
                .is_some_and(|secs| secs >= prune_after_secs)
        })
        .filter(|agent| windows.insert((&agent.session, &agent.window_name, &agent.window_id)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::multiplexer::OrchestratorRef;
    use crate::workflow::create::tests::TestMux;

    const BASE: &str = "orchestrator";

    fn running(names: &[&str]) -> Vec<RunningOrchestrator> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| RunningOrchestrator {
                pane_id: format!("%{i}"),
                window_name: name.to_string(),
                dir: PathBuf::from("/repo"),
            })
            .collect()
    }

    fn resolve(names: &[&str], name: Option<&str>) -> Result<String, String> {
        resolve_kill_target(&running(names), BASE, name)
            .map(|o| o.window_name.clone())
            .map_err(|e| e.to_string())
    }

    #[test]
    fn kill_target_without_a_name_needs_exactly_one() {
        assert_eq!(resolve(&[BASE], None), Ok(BASE.to_string()));
        assert_eq!(resolve(&[], None), Err("No orchestrator is running".into()));
        let several = resolve(&[BASE, "orchestrator-2"], None).unwrap_err();
        assert!(
            several.contains("orchestrator, orchestrator-2"),
            "{several}"
        );
    }

    #[test]
    fn kill_target_takes_a_window_name_or_a_given_name() {
        let names = [BASE, "orchestrator-2", "orchestrator-api"];
        for (name, window) in [
            ("orchestrator", BASE),
            ("orchestrator-2", "orchestrator-2"),
            ("api", "orchestrator-api"),
            ("2", "orchestrator-2"),
        ] {
            assert_eq!(resolve(&names, Some(name)), Ok(window.to_string()));
        }
        let unknown = resolve(&names, Some("docs")).unwrap_err();
        assert!(unknown.contains("orchestrator-api"), "{unknown}");
        assert_eq!(
            resolve(&[], Some("docs")),
            Err("No orchestrator is running".into())
        );
    }

    fn live(window: &str, window_id: &str) -> LivePaneInfo {
        LivePaneInfo {
            pid: Some(1),
            current_command: Some("claude".into()),
            working_dir: PathBuf::from("/repo"),
            title: None,
            session: Some("main".into()),
            window: Some(window.into()),
            session_id: None,
            window_id: Some(window_id.into()),
            window_index: None,
        }
    }

    fn state(pane_id: &str, workdir: &str) -> AgentState {
        AgentState {
            orchestrator: None,
            pane_key: PaneKey {
                backend: "tmux".into(),
                instance: "test".into(),
                pane_id: pane_id.into(),
            },
            workdir: PathBuf::from(workdir),
            status: Some(AgentStatus::Done),
            status_ts: Some(1),
            activity_ts: None,
            pane_title: None,
            pane_pid: 1,
            command: "claude".into(),
            updated_ts: 1,
            window_name: None,
            session_name: None,
            boot_id: None,
            agent_kind: None,
            label: None,
            parent: None,
            codemaxxing: false,
            waiting_reason: None,
            prompt: None,
            remote: None,
            agent_session_id: None,
            status_token: None,
        }
    }

    #[test]
    fn kill_closes_the_window_records_the_run_and_spares_workers() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let ledger = crate::costs::RunLedger::at(dir.path().to_path_buf());
        ledger
            .record_start(crate::costs::RunStartInput {
                id: None,
                worktree_path: dir.path().to_path_buf(),
                project: "p".into(),
                repo: None,
                branch: "main".into(),
                handle: Some("orchestrator".into()),
                label: None,
                agent_command: None,
                overrides: Default::default(),
                started_at: 1,
            })
            .unwrap();
        let workdir = dir.path().to_str().unwrap();
        store.upsert_agent(&state("%1", workdir)).unwrap();
        store.upsert_agent(&state("%2", "/worker")).unwrap();
        let mux = TestMux::default();
        mux.live_panes.lock().unwrap().extend([
            ("%1".to_string(), live(BASE, "@1")),
            ("%2".to_string(), live("wm-feat", "@2")),
        ]);

        assert_eq!(kill(&mux, &store, "%1").unwrap(), BASE);

        let killed = mux.killed_windows.lock().unwrap().clone();
        assert_eq!(killed.len(), 1);
        assert_eq!(killed[0].window_id.as_deref(), Some("@1"));
        let left: Vec<String> = store
            .list_all_agents()
            .unwrap()
            .into_iter()
            .map(|a| a.pane_key.pane_id)
            .collect();
        assert_eq!(left, ["%2"]);
        let runs = ledger.load().unwrap();
        assert!(runs[0].ended_at.is_some(), "{runs:?}");
        assert_eq!(mux.focus_calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn kill_of_a_vanished_pane_fails() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();

        assert!(kill(&mux, &store, "%9").is_err());
        assert!(mux.killed_windows.lock().unwrap().is_empty());
    }

    fn agent(
        pane_id: &str,
        window: &str,
        status: Option<AgentStatus>,
        status_ts: Option<u64>,
    ) -> AgentPane {
        AgentPane {
            session: "main".into(),
            window_name: window.into(),
            pane_id: pane_id.into(),
            window_id: format!("@{window}"),
            window_index: None,
            path: PathBuf::from("/repo"),
            pane_title: None,
            status,
            status_ts,
            activity_ts: None,
            updated_ts: None,
            window_cmd: None,
            agent_command: None,
            agent_kind: None,
            label: None,
            parent: None,
            codemaxxing: false,
            waiting_reason: None,
            prompt: None,
            remote: None,
        }
    }

    fn worker(status: AgentStatus, status_ts: u64) -> AgentPane {
        let mut worker = agent("%w", "wm-feat", Some(status), Some(status_ts));
        worker.parent = Some(OrchestratorRef {
            id: "orch-1".into(),
            name: BASE.into(),
        });
        worker
    }

    #[test]
    fn only_a_done_local_orchestrator_is_idle() {
        use AgentStatus::{Check, Done, Waiting, Working};
        for (window, status, idle) in [
            (BASE, Some(Done), true),
            ("orchestrator-2", Some(Done), true),
            ("orchestrator-api", Some(Done), true),
            (BASE, Some(Working), false),
            (BASE, Some(Waiting), false),
            (BASE, Some(Check), false),
            (BASE, None, false),
            ("orchestratorx", Some(Done), false),
            ("wm-feat", Some(Done), false),
        ] {
            let agent = agent("%1", window, status, Some(1));
            assert_eq!(is_idle(&agent, BASE), idle, "{window} {status:?}");
        }
        let mut remote = agent("%1", BASE, Some(Done), Some(1));
        remote.remote = Some(crate::multiplexer::RemoteAgent {
            at: crate::multiplexer::RemoteRef {
                remote: "box".into(),
                ws_id: "ws".into(),
                ex_id: "ex".into(),
                pane: 0,
            },
            handle: "h".into(),
            project_root: PathBuf::from("/p"),
            host: "box".into(),
            attached: true,
            connected: true,
            last_seen: None,
            git: None,
            ended: None,
        });
        assert!(!is_idle(&remote, BASE));
    }

    fn pruned(agents: &[AgentPane], active_pane: Option<&str>) -> Vec<String> {
        let ids = HashMap::from([("@orchestrator".to_string(), "orch-1".to_string())]);
        prune_candidates(agents, &ids, BASE, 10_000, 3600, active_pane)
            .into_iter()
            .map(|a| a.pane_id.clone())
            .collect()
    }

    fn orch(status: Option<AgentStatus>, status_ts: Option<u64>) -> AgentPane {
        agent("%1", BASE, status, status_ts)
    }

    #[test]
    fn prune_takes_an_orchestrator_idle_for_the_full_age() {
        use AgentStatus::{Check, Done, Waiting, Working};
        assert_eq!(pruned(&[orch(Some(Done), Some(6400))], None), ["%1"]);
        assert_eq!(pruned(&[orch(Some(Done), Some(1))], None), ["%1"]);
        for kept in [
            orch(Some(Done), Some(6401)),
            orch(Some(Done), None),
            orch(Some(Working), Some(1)),
            orch(Some(Waiting), Some(1)),
            orch(Some(Check), Some(1)),
            orch(None, Some(1)),
        ] {
            assert!(pruned(std::slice::from_ref(&kept), None).is_empty());
        }
    }

    #[test]
    fn prune_spares_the_active_pane_and_busy_workers() {
        use AgentStatus::{Done, Waiting, Working};
        let idle = || orch(Some(Done), Some(1));
        assert!(pruned(&[idle()], Some("%1")).is_empty());
        assert!(pruned(&[idle(), worker(Working, 1)], None).is_empty());
        assert!(pruned(&[idle(), worker(Waiting, 1)], None).is_empty());
        assert_eq!(pruned(&[idle(), worker(Done, 1)], None), ["%1"]);
    }

    #[test]
    fn prune_counts_idle_time_from_the_latest_worker_change() {
        let agents = [
            orch(Some(AgentStatus::Done), Some(1)),
            worker(AgentStatus::Done, 9000),
        ];
        assert!(pruned(&agents, None).is_empty());
    }

    #[test]
    fn prune_treats_the_panes_of_one_window_as_one_orchestrator() {
        use AgentStatus::{Done, Working};
        let idle = || orch(Some(Done), Some(1));
        let mate = |status| agent("%2", BASE, Some(status), Some(1));
        assert!(pruned(&[idle(), mate(Working)], None).is_empty());
        assert!(pruned(&[idle(), mate(Done)], Some("%2")).is_empty());
        assert_eq!(pruned(&[idle(), mate(Done)], None), ["%1"]);
    }
}
