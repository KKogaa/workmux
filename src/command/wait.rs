use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::config::Config;
use crate::events::{
    AgentStatusPayload, EventEnvelope, PaneLifecyclePayload, Subscription, SubscriptionItem, Topic,
    subscribe,
};
use crate::git;
use crate::multiplexer::{AgentPane, AgentStatus, create_backend, detect_backend};
use crate::remote::{self, cache::WorkspaceRecord, node::observe::ObservedAgent};
use crate::state::sent::TurnFence;
use crate::state::{PaneKey, StateStore};
use crate::util;
use crate::workflow;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const EXIT_UNEXPECTED: i32 = 3;
const EXIT_ASKED: i32 = 4;

pub(super) enum Wakeup {
    Event,
    Timeout,
    Fallback,
}

pub(super) fn subscription_cutoff() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0).unwrap_or(now) - time::Duration::seconds(1)
}

pub(super) fn is_fresh(event: &EventEnvelope, min_ts: OffsetDateTime) -> bool {
    let Ok(ts) = OffsetDateTime::parse(&event.ts, &Rfc3339) else {
        return true;
    };
    ts >= min_ts
}

pub(super) fn wait_for_wakeup(
    sub: &mut Option<Subscription>,
    timeout: Duration,
    is_relevant: impl Fn(&EventEnvelope) -> bool,
) -> Wakeup {
    let Some(subscription) = sub.as_mut() else {
        thread::sleep(timeout);
        return Wakeup::Timeout;
    };
    let deadline = Instant::now() + timeout;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Wakeup::Timeout;
        };
        if remaining.is_zero() {
            return Wakeup::Timeout;
        }
        match subscription.recv_timeout(remaining) {
            SubscriptionItem::Event(event) => {
                if is_relevant(&event) {
                    return Wakeup::Event;
                }
            }
            SubscriptionItem::ResyncRequired { .. } | SubscriptionItem::Disconnected => {
                *sub = None;
                return Wakeup::Fallback;
            }
            SubscriptionItem::Timeout => return Wakeup::Timeout,
        }
    }
}

fn path_in_worktrees(workdir: &str, worktrees: &[std::path::PathBuf]) -> bool {
    if workdir.is_empty() {
        return false;
    }
    let workdir_canon = util::canon_or_self(Path::new(workdir));
    worktrees
        .iter()
        .any(|wt| workdir_canon == *wt || workdir_canon.starts_with(wt))
}

fn event_matches_wait(
    event: &EventEnvelope,
    instance: &str,
    watched_panes: &HashSet<String>,
    canon_worktrees: &[std::path::PathBuf],
    min_ts: OffsetDateTime,
) -> bool {
    if !is_fresh(event, min_ts) {
        return false;
    }
    match event.topic {
        Topic::AgentStatus => {
            let Ok(payload) = serde_json::from_value::<AgentStatusPayload>(event.payload.clone())
            else {
                return true;
            };
            payload.pane_key.instance == instance
                && (watched_panes.contains(&payload.pane_key.pane_id)
                    || path_in_worktrees(&payload.workdir, canon_worktrees))
        }
        Topic::PaneLifecycle => {
            let Ok(payload) = serde_json::from_value::<PaneLifecyclePayload>(event.payload.clone())
            else {
                return true;
            };
            payload
                .pane_id
                .as_deref()
                .is_none_or(|id| watched_panes.contains(id))
        }
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LocalOutcome {
    Pending,
    Reached,
    Merged,
    Asked(String),
    Exited,
}

fn evaluate_local_outcome(
    matching: &[&AgentPane],
    seen_before: bool,
    worktree_exists: bool,
    target: AgentStatus,
    sent: Option<(&str, TurnFence)>,
    now: u64,
) -> LocalOutcome {
    if matching.is_empty() {
        if !seen_before {
            return LocalOutcome::Pending;
        }
        return if worktree_exists {
            LocalOutcome::Exited
        } else {
            LocalOutcome::Merged
        };
    }

    let fence = sent
        .as_ref()
        .map(|(_, fence)| fence)
        .filter(|fence| !fence.lapsed(now));
    let counted: Vec<_> = matching
        .iter()
        .filter(|a| sent.as_ref().is_none_or(|(pane, _)| a.pane_id == *pane))
        .filter(|a| fence.is_none_or(|fence| fence.admits(a.status, a.status_ts)))
        .collect();
    let has_target = counted.iter().any(|a| a.status == Some(target));
    if !has_target
        && let Some(question) = counted
            .iter()
            .find_map(|a| blocking_question(target, a.status, a.waiting_reason.as_deref()))
    {
        return LocalOutcome::Asked(question.to_string());
    }
    if has_target {
        LocalOutcome::Reached
    } else {
        LocalOutcome::Pending
    }
}

/// Resolve a worktree name to its path, trying local git first then global agents.
///
/// Local resolution is preferred because it works even before an agent starts
/// (the worktree directory exists from `workmux add`). Global resolution requires
/// a running agent.
fn resolve_worktree_path(
    name: &str,
    mux: &dyn crate::multiplexer::Multiplexer,
) -> Result<std::path::PathBuf> {
    // Try local git resolution first (supports waiting for unstarted agents)
    if git::is_git_repo().unwrap_or(false) {
        match git::find_worktree(name) {
            Ok((path, _branch)) => return Ok(path),
            Err(e) if e.downcast_ref::<git::WorktreeNotFound>().is_some() => {}
            Err(e) => return Err(e),
        }
    }

    // Fall back to global agent resolution
    let (path, _agents) = workflow::resolve_worktree_agents(name, mux)?;
    Ok(path)
}

pub fn parse_status(s: &str) -> Result<AgentStatus> {
    match s {
        "working" => Ok(AgentStatus::Working),
        "waiting" => Ok(AgentStatus::Waiting),
        "check" => Ok(AgentStatus::Check),
        "done" => Ok(AgentStatus::Done),
        _ => Err(anyhow!(
            "Invalid status '{}'. Must be: working, waiting, check, done",
            s
        )),
    }
}

pub fn run(
    worktree_names: &[String],
    target_status: &str,
    timeout_secs: Option<u64>,
    any: bool,
) -> Result<()> {
    let target = parse_status(target_status)?;
    let mux = create_backend(detect_backend());
    let start = Instant::now();

    // Remote workspaces are watched through their node; the rest resolve
    // to paths upfront (local git first, then global agents).
    let mut remote_targets: Vec<(String, WorkspaceRecord)> = Vec::new();
    let mut worktree_paths = Vec::new();
    for name in worktree_names {
        match remote::agents::find_target(name) {
            Some(record) => remote_targets.push((name.clone(), record)),
            None => worktree_paths.push((name.clone(), resolve_worktree_path(name, mux.as_ref())?)),
        }
    }
    let config = if remote_targets.is_empty() {
        Config::default()
    } else {
        Config::load(None).unwrap_or_default()
    };
    let mut remotes: Vec<String> = remote_targets
        .iter()
        .map(|(_, record)| record.remote.clone())
        .collect();
    remotes.sort();
    remotes.dedup();
    remote::observe::spawn(&config, &remotes);

    let mut reached: HashSet<String> = HashSet::new();
    let mut seen_agent: HashSet<String> = HashSet::new();
    let store = StateStore::new()?;
    let instance = mux.instance_id();
    let pane_key = |pane_id: &str| PaneKey {
        backend: mux.name().to_string(),
        instance: instance.clone(),
        pane_id: pane_id.to_string(),
    };

    let mut sub = if worktree_paths.is_empty() {
        None
    } else {
        subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &HashMap::new(),
        )
        .ok()
    };
    let min_ts = subscription_cutoff();
    let canon_worktrees: Vec<std::path::PathBuf> = worktree_paths
        .iter()
        .map(|(_, p)| util::canon_or_self(p))
        .collect();
    let mut watched_panes: HashSet<String> = HashSet::new();

    loop {
        // Check timeout
        if let Some(timeout) = timeout_secs
            && start.elapsed() > Duration::from_secs(timeout)
        {
            let remaining: Vec<_> = worktree_names
                .iter()
                .filter(|n| !reached.contains(n.as_str()))
                .collect();
            eprintln!(
                "Timeout waiting for: {}",
                remaining
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            std::process::exit(1);
        }

        for (name, record) in &remote_targets {
            if reached.contains(name) {
                continue;
            }
            match remote_progress(record, target) {
                RemoteProgress::Asked(question) => exit_on_question(name, &question),
                RemoteProgress::Unknown => {}
                RemoteProgress::Running => {
                    seen_agent.insert(name.clone());
                }
                RemoteProgress::Reached => {
                    seen_agent.insert(name.clone());
                    let elapsed = util::format_elapsed_duration(start.elapsed());
                    eprintln!("{}: {} ({})", name, target_status, elapsed);
                    reached.insert(name.clone());
                    if any {
                        return Ok(());
                    }
                }
                RemoteProgress::Removed => {
                    let elapsed = util::format_elapsed_duration(start.elapsed());
                    eprintln!("{}: removed ({})", name, elapsed);
                    reached.insert(name.clone());
                    if any {
                        return Ok(());
                    }
                }
                RemoteProgress::Gone if seen_agent.contains(name) => {
                    eprintln!("{}: agent exited unexpectedly", name);
                    std::process::exit(EXIT_UNEXPECTED);
                }
                RemoteProgress::Gone => {}
            }
        }
        if reached.len() == worktree_names.len() {
            return Ok(());
        }
        if worktree_paths.is_empty() {
            thread::sleep(POLL_INTERVAL);
            continue;
        }

        let agent_panes = store.load_reconciled_agents(mux.as_ref())?;
        let now = remote::cache::now();
        watched_panes.clear();

        for (name, wt_path) in &worktree_paths {
            if reached.contains(name) {
                continue;
            }

            let worktree_paths =
                if wt_path.exists() && git::get_repo_root_if_present_in(Some(wt_path))?.is_some() {
                    git::list_worktrees_with_main_in(Some(wt_path))?.canonical_paths()
                } else {
                    vec![util::canon_or_self(wt_path)]
                };
            let matching =
                workflow::match_agents_to_worktree(&agent_panes, wt_path, &worktree_paths);
            let seen_before = seen_agent.contains(name);
            if !matching.is_empty() {
                seen_agent.insert(name.clone());
                for agent in &matching {
                    watched_panes.insert(agent.pane_id.clone());
                }
            }
            let sent = matching
                .iter()
                .filter_map(|a| {
                    let fence = store.sent_turn(&pane_key(&a.pane_id))?;
                    Some((a.pane_id.as_str(), fence))
                })
                .max_by_key(|(_, fence)| fence.sent_at);

            let outcome =
                evaluate_local_outcome(&matching, seen_before, wt_path.exists(), target, sent, now);
            match outcome {
                LocalOutcome::Pending => {}
                LocalOutcome::Asked(question) => exit_on_question(name, &question),
                LocalOutcome::Reached => {
                    let elapsed = util::format_elapsed_duration(start.elapsed());
                    eprintln!("{}: {} ({})", name, target_status, elapsed);
                    reached.insert(name.clone());
                    if any {
                        return Ok(());
                    }
                }
                LocalOutcome::Merged => {
                    let elapsed = util::format_elapsed_duration(start.elapsed());
                    eprintln!("{}: merged ({})", name, elapsed);
                    reached.insert(name.clone());
                    if any {
                        return Ok(());
                    }
                }
                LocalOutcome::Exited => {
                    eprintln!("{}: agent exited unexpectedly", name);
                    std::process::exit(EXIT_UNEXPECTED);
                }
            }
        }

        if reached.len() == worktree_names.len() {
            return Ok(());
        }

        let wait_dur = timeout_secs
            .map(|secs| Duration::from_secs(secs).saturating_sub(start.elapsed()))
            .map(|rem| rem.min(POLL_INTERVAL))
            .unwrap_or(POLL_INTERVAL);
        wait_for_wakeup(&mut sub, wait_dur, |event| {
            event_matches_wait(event, &instance, &watched_panes, &canon_worktrees, min_ts)
        });
    }
}

/// The question that keeps an agent from reaching `done` until someone
/// answers it.
fn blocking_question(
    target: AgentStatus,
    status: Option<AgentStatus>,
    reason: Option<&str>,
) -> Option<&str> {
    reason.filter(|_| target == AgentStatus::Done && status == Some(AgentStatus::Waiting))
}

fn exit_on_question(name: &str, question: &str) -> ! {
    eprintln!("{name}: waiting for an answer: {question}");
    std::process::exit(EXIT_ASKED);
}

/// Where a remote workspace's agents stand, from the latest observation.
enum RemoteProgress {
    /// The remote is not observed right now; keep waiting.
    Unknown,
    Running,
    Reached,
    /// An agent's turn ended on this question.
    Asked(String),
    /// No agent runs in the workspace.
    Gone,
    /// The workspace was removed.
    Removed,
}

fn remote_progress(record: &WorkspaceRecord, target: AgentStatus) -> RemoteProgress {
    let current = remote::cache::all()
        .into_iter()
        .find(|r| r.remote == record.remote && r.ws_id == record.ws_id && !r.cleanup_pending());
    let Some(current) = current else {
        return RemoteProgress::Removed;
    };
    let Some(execution) = &current.execution else {
        return RemoteProgress::Gone;
    };
    let Some(observation) = remote::observe::load_connected(&current.remote) else {
        return RemoteProgress::Unknown;
    };
    let Some(workspace) = observation.execution(&current.ws_id, &execution.ex_id) else {
        return RemoteProgress::Unknown;
    };
    // After a send, only the agent sent to counts, and until the fence
    // lapses only the turn the send started.
    let sent = remote::cache::sent_turn(&current.remote, &current.ws_id)
        .filter(|turn| turn.ex_id == execution.ex_id);
    let fence = sent
        .as_ref()
        .filter(|turn| !turn.lapsed(remote::cache::now()));
    let agents: Vec<_> = workspace
        .panes
        .iter()
        .filter(|pane| sent.as_ref().is_none_or(|turn| turn.pane == pane.index))
        .filter_map(|pane| pane.agent.as_ref())
        .collect();
    let counted = |agent: &&&ObservedAgent| fence.is_none_or(|turn| turn.admits(agent));
    let question = agents
        .iter()
        .filter(counted)
        .find_map(|agent| blocking_question(target, agent.status, agent.detail.as_deref()));
    if agents
        .iter()
        .filter(counted)
        .any(|agent| agent.status == Some(target))
    {
        RemoteProgress::Reached
    } else if let Some(question) = question {
        RemoteProgress::Asked(question.to_string())
    } else if agents.is_empty() {
        RemoteProgress::Gone
    } else {
        RemoteProgress::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{DEFAULT_MAX_LOG_BYTES, EventBroker, socket_path};
    use crate::state::PaneKey;
    use serde_json::json;

    fn unique_instance_id(label: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("workmux-wait-test-{label}-{}-{nanos}", std::process::id())
    }

    fn status_event(instance: &str, pane_id: &str, workdir: &str, status: &str) -> EventEnvelope {
        let payload = AgentStatusPayload {
            pane_key: PaneKey {
                backend: "tmux".into(),
                instance: instance.into(),
                pane_id: pane_id.into(),
            },
            status: status.into(),
            previous: None,
            token: "tok".into(),
            workdir: workdir.into(),
            agent_kind: Some("claude".into()),
            label: None,
            waiting_reason: None,
        };
        EventEnvelope::new(
            Topic::AgentStatus,
            "status-changed",
            None,
            serde_json::to_value(payload).unwrap(),
        )
    }

    fn lifecycle_event(pane_id: Option<&str>) -> EventEnvelope {
        let payload = PaneLifecyclePayload {
            pane_id: pane_id.map(str::to_string),
            pane_pid: None,
            window_id: None,
            session: None,
            command: None,
            exit_status: Some(0),
            signal: None,
            reason: Some("exited".into()),
        };
        EventEnvelope::new(
            Topic::PaneLifecycle,
            "pane-exited",
            None,
            serde_json::to_value(payload).unwrap(),
        )
    }

    fn agent_pane(
        pane_id: &str,
        status: AgentStatus,
        status_ts: u64,
        waiting_reason: Option<&str>,
    ) -> AgentPane {
        serde_json::from_value(json!({
            "session": "s",
            "window_name": "w",
            "pane_id": pane_id,
            "path": "/repo/wt",
            "status": status,
            "status_ts": status_ts,
            "waiting_reason": waiting_reason,
        }))
        .unwrap()
    }

    fn outcome_exit_code(outcome: &LocalOutcome) -> Option<i32> {
        match outcome {
            LocalOutcome::Asked(_) => Some(EXIT_ASKED),
            LocalOutcome::Exited => Some(EXIT_UNEXPECTED),
            LocalOutcome::Pending | LocalOutcome::Reached | LocalOutcome::Merged => None,
        }
    }

    #[test]
    fn only_a_question_blocks_a_wait_for_done() {
        let waiting = Some(AgentStatus::Waiting);
        let ask = Some("May I push?");
        assert_eq!(blocking_question(AgentStatus::Done, waiting, ask), ask);
        assert_eq!(blocking_question(AgentStatus::Done, waiting, None), None);
        assert_eq!(blocking_question(AgentStatus::Waiting, waiting, ask), None);
        let working = Some(AgentStatus::Working);
        assert_eq!(blocking_question(AgentStatus::Done, working, ask), None);
    }

    #[test]
    fn check_is_a_distinct_wait_target() {
        assert_eq!(parse_status("check").unwrap(), AgentStatus::Check);
        assert_ne!(parse_status("done").unwrap(), AgentStatus::Check);
    }

    #[test]
    fn wakes_immediately_on_matching_agent_status_event() {
        let dir = tempfile::tempdir().unwrap();
        let instance = unique_instance_id("status");
        let sock = socket_path(&instance);
        let broker = EventBroker::bind(&sock, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();
        let mut since = HashMap::new();
        since.insert(Topic::AgentStatus, 1);
        let mut sub = subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &since,
        )
        .ok();
        let min_ts = subscription_cutoff();
        let watched = HashSet::new();
        let worktrees = vec![util::canon_or_self(Path::new("/repo/wt"))];

        let event = status_event(&instance, "%42", "/repo/wt/sub", "done");
        let start = Instant::now();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            broker.publish(event);
            broker
        });

        let wakeup = wait_for_wakeup(&mut sub, Duration::from_secs(3), |ev| {
            event_matches_wait(ev, &instance, &watched, &worktrees, min_ts)
        });
        let elapsed = start.elapsed();
        let _broker = sender.join().unwrap();

        assert!(matches!(wakeup, Wakeup::Event));
        assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
    }

    #[test]
    fn wakes_immediately_on_matching_pane_lifecycle_event() {
        let dir = tempfile::tempdir().unwrap();
        let instance = unique_instance_id("lifecycle");
        let sock = socket_path(&instance);
        let broker = EventBroker::bind(&sock, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();
        let mut since = HashMap::new();
        since.insert(Topic::AgentStatus, 1);
        let mut sub = subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &since,
        )
        .ok();
        let min_ts = subscription_cutoff();
        let watched = HashSet::from(["%99".to_string()]);
        let worktrees = vec![util::canon_or_self(Path::new("/repo/wt"))];

        let event = lifecycle_event(Some("%99"));
        let start = Instant::now();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            broker.publish(event);
            broker
        });

        let wakeup = wait_for_wakeup(&mut sub, Duration::from_secs(3), |ev| {
            event_matches_wait(ev, &instance, &watched, &worktrees, min_ts)
        });
        let elapsed = start.elapsed();
        let _broker = sender.join().unwrap();

        assert!(matches!(wakeup, Wakeup::Event));
        assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
    }

    #[test]
    fn ignores_unrelated_and_stale_events() {
        let dir = tempfile::tempdir().unwrap();
        let instance = unique_instance_id("ignore");
        let sock = socket_path(&instance);
        let broker = EventBroker::bind(&sock, dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();
        let mut since = HashMap::new();
        since.insert(Topic::AgentStatus, 1);
        let mut sub = subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &since,
        )
        .ok();
        let min_ts = subscription_cutoff();
        let watched = HashSet::from(["%1".to_string()]);
        let worktrees = vec![util::canon_or_self(Path::new("/repo/wt"))];

        let mut stale = status_event(&instance, "%1", "/repo/wt", "done");
        stale.ts = "2020-01-01T00:00:00Z".into();
        broker.publish(stale);
        broker.publish(status_event(&instance, "%2", "/other/wt", "done"));
        broker.publish(lifecycle_event(Some("%2")));

        let wakeup = wait_for_wakeup(&mut sub, Duration::from_millis(80), |ev| {
            event_matches_wait(ev, &instance, &watched, &worktrees, min_ts)
        });
        assert!(matches!(wakeup, Wakeup::Timeout));
        assert!(sub.is_some());
    }

    #[test]
    fn falls_back_on_resync_required_disconnect_and_unreachable_broker() {
        let dir = tempfile::tempdir().unwrap();
        let instance = unique_instance_id("resync");
        let sock = socket_path(&instance);
        let broker = EventBroker::bind(&sock, dir.path(), 350).unwrap();
        for seq in 0..10 {
            broker.publish(status_event(
                &instance,
                "%1",
                "/repo/wt",
                &format!("s{seq}"),
            ));
        }

        let mut since = HashMap::new();
        since.insert(Topic::AgentStatus, 1);
        let mut sub = subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &since,
        )
        .ok();
        let wakeup = wait_for_wakeup(&mut sub, Duration::from_millis(500), |_| true);
        assert!(matches!(wakeup, Wakeup::Fallback));
        assert!(sub.is_none());
        drop(broker);

        let dc_dir = tempfile::tempdir().unwrap();
        let dc_instance = unique_instance_id("disconnect");
        let dc_sock = socket_path(&dc_instance);
        let dc_broker = EventBroker::bind(&dc_sock, dc_dir.path(), DEFAULT_MAX_LOG_BYTES).unwrap();
        let mut dc_sub = subscribe(
            &dc_instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &HashMap::new(),
        )
        .ok();
        drop(dc_broker);
        let dc_wakeup = wait_for_wakeup(&mut dc_sub, Duration::from_millis(1500), |_| true);
        assert!(matches!(dc_wakeup, Wakeup::Fallback));
        assert!(dc_sub.is_none());

        let unreachable = unique_instance_id("missing");
        let mut no_sub = subscribe(
            &unreachable,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &HashMap::new(),
        )
        .ok();
        assert!(no_sub.is_none());
        let no_wakeup = wait_for_wakeup(&mut no_sub, Duration::from_millis(20), |_| true);
        assert!(matches!(no_wakeup, Wakeup::Timeout));
    }

    #[test]
    fn evaluate_local_outcome_preserves_exit_codes_and_fence() {
        let asked_pane = agent_pane("%1", AgentStatus::Waiting, 10, Some("Continue?"));
        let asked = evaluate_local_outcome(&[&asked_pane], true, true, AgentStatus::Done, None, 10);
        assert_eq!(asked, LocalOutcome::Asked("Continue?".into()));
        assert_eq!(outcome_exit_code(&asked), Some(EXIT_ASKED));
        assert_eq!(EXIT_ASKED, 4);

        let exited = evaluate_local_outcome(&[], true, true, AgentStatus::Done, None, 10);
        assert_eq!(exited, LocalOutcome::Exited);
        assert_eq!(outcome_exit_code(&exited), Some(3));

        let merged = evaluate_local_outcome(&[], true, false, AgentStatus::Done, None, 10);
        assert_eq!(merged, LocalOutcome::Merged);
        assert_eq!(outcome_exit_code(&merged), None);

        let stale_done = agent_pane("%1", AgentStatus::Done, 5, None);
        let fence = TurnFence {
            status: Some(AgentStatus::Done),
            status_ts: Some(5),
            sent_at: 10,
        };
        let blocked = evaluate_local_outcome(
            &[&stale_done],
            true,
            true,
            AgentStatus::Done,
            Some(("%1", fence.clone())),
            11,
        );
        assert_eq!(blocked, LocalOutcome::Pending);

        let fresh_done = agent_pane("%1", AgentStatus::Done, 12, None);
        let reached = evaluate_local_outcome(
            &[&fresh_done],
            true,
            true,
            AgentStatus::Done,
            Some(("%1", fence)),
            12,
        );
        assert_eq!(reached, LocalOutcome::Reached);
    }
}
