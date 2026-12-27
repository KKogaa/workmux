use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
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
use crate::remote::{self, cache::WorkspaceRecord, node::observe::ObservedPane};
use crate::state::sent::TurnFence;
use crate::state::{PaneKey, StateStore};
use crate::util;
use crate::workflow::{self, NamedAgents};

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
    agent: Option<&AgentPane>,
    worktree_exists: bool,
    target: AgentStatus,
    sent: Option<TurnFence>,
    now: u64,
) -> LocalOutcome {
    let Some(agent) = agent else {
        return if worktree_exists {
            LocalOutcome::Exited
        } else {
            LocalOutcome::Merged
        };
    };
    let held_back = sent
        .filter(|fence| !fence.lapsed(now))
        .is_some_and(|fence| !fence.admits(agent.status, agent.status_ts));
    if held_back {
        return LocalOutcome::Pending;
    }
    if agent.status == Some(target) {
        return LocalOutcome::Reached;
    }
    blocking_question(target, agent.status, agent.waiting_reason.as_deref())
        .map_or(LocalOutcome::Pending, |question| {
            LocalOutcome::Asked(question.to_string())
        })
}

struct LocalWait {
    name: String,
    path: PathBuf,
    pane_id: Option<String>,
}

impl LocalWait {
    fn resolve(name: &str, agents: &[AgentPane]) -> Result<Self> {
        if let Some((path, agent)) = workflow::resolve_exact_agent(name, agents)? {
            return Ok(Self {
                name: name.to_string(),
                path,
                pane_id: Some(agent.pane_id),
            });
        }
        let (path, matching) = workflow::resolve_target_agents_from_snapshot(name, agents)?;
        let pane_id = match matching.as_slice() {
            [only] => Some(only.pane_id.clone()),
            _ => None,
        };
        Ok(Self {
            name: name.to_string(),
            path,
            pane_id,
        })
    }

    fn agents_in_worktree<'a>(&self, agents: &'a [AgentPane]) -> Result<Vec<&'a AgentPane>> {
        let in_git =
            self.path.exists() && git::get_repo_root_if_present_in(Some(&self.path))?.is_some();
        let worktrees = if in_git {
            git::list_worktrees_with_main_in(Some(&self.path))?.canonical_paths()
        } else {
            vec![util::canon_or_self(&self.path)]
        };
        Ok(workflow::match_agents_to_worktree(
            agents, &self.path, &worktrees,
        ))
    }

    fn fix_agent(
        &mut self,
        matching: &[&AgentPane],
        sent_turn: impl Fn(&str) -> Option<TurnFence>,
    ) -> Result<()> {
        let addressed = match matching {
            [] => return Ok(()),
            [only] => Some(*only),
            several => last_sent(several, sent_turn),
        };
        let agent =
            addressed.ok_or_else(|| workflow::ambiguous(&self.name, matching.iter().copied()))?;
        self.pane_id = Some(agent.pane_id.clone());
        Ok(())
    }

    fn outcome(
        &self,
        agents: &[AgentPane],
        sent_turn: impl Fn(&str) -> Option<TurnFence>,
        target: AgentStatus,
        now: u64,
    ) -> LocalOutcome {
        let Some(pane_id) = &self.pane_id else {
            return LocalOutcome::Pending;
        };
        let agent = agents.iter().find(|agent| agent.pane_id == *pane_id);
        evaluate_local_outcome(agent, self.path.exists(), target, sent_turn(pane_id), now)
    }
}

fn last_sent<'a>(
    agents: &[&'a AgentPane],
    sent_turn: impl Fn(&str) -> Option<TurnFence>,
) -> Option<&'a AgentPane> {
    let sent: Vec<(&AgentPane, u64)> = agents
        .iter()
        .filter_map(|agent| Some((*agent, sent_turn(&agent.pane_id)?.sent_at)))
        .collect();
    let newest = sent.iter().map(|(_, sent_at)| *sent_at).max()?;
    let mut latest = sent.iter().filter(|(_, sent_at)| *sent_at == newest);
    let (agent, _) = latest.next()?;
    latest.next().is_none().then_some(*agent)
}

struct RemoteWait {
    name: String,
    record: WorkspaceRecord,
    pane: Option<usize>,
    seen_agent: bool,
}

fn resolve_waits(
    names: &[String],
    mux: &dyn crate::multiplexer::Multiplexer,
) -> Result<(Vec<RemoteWait>, Vec<LocalWait>)> {
    let workspaces: Vec<_> = names
        .iter()
        .map(|name| (name, remote::agents::find_target(name)))
        .collect();
    let (mut remotes, mut locals) = (Vec::new(), Vec::new());
    let agents = if workspaces.iter().all(|(_, record)| record.is_some()) {
        NamedAgents::default()
    } else {
        workflow::load_named_agents(mux)?
    };
    for (name, workspace) in workspaces {
        let addressed = workspace.map(|record| (record, None)).or_else(|| {
            remote::agents::find_pane(name, &agents.attached)
                .map(|(record, pane)| (record, Some(pane)))
        });
        match addressed {
            Some((record, pane)) => remotes.push(RemoteWait {
                name: name.clone(),
                record,
                pane,
                seen_agent: false,
            }),
            None => locals.push(LocalWait::resolve(name, &agents.local)?),
        }
    }
    Ok((remotes, locals))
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

    let (mut remote_waits, mut local_waits) = resolve_waits(worktree_names, mux.as_ref())?;
    let config = if remote_waits.is_empty() {
        Config::default()
    } else {
        Config::load(None).unwrap_or_default()
    };
    let mut remotes: Vec<String> = remote_waits
        .iter()
        .map(|wait| wait.record.remote.clone())
        .collect();
    remotes.sort();
    remotes.dedup();
    remote::observe::spawn(&config, &remotes);

    let mut progress = Progress {
        target,
        target_status,
        any,
        start,
        reached: HashSet::new(),
    };
    let store = StateStore::new()?;
    let instance = mux.instance_id();
    let sent_turn = |pane_id: &str| {
        store.sent_turn(&PaneKey {
            backend: mux.name().to_string(),
            instance: instance.clone(),
            pane_id: pane_id.to_string(),
        })
    };

    let mut sub = if local_waits.is_empty() {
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
    let canon_worktrees: Vec<std::path::PathBuf> = local_waits
        .iter()
        .map(|wait| util::canon_or_self(&wait.path))
        .collect();
    loop {
        if let Some(timeout) = timeout_secs
            && start.elapsed() > Duration::from_secs(timeout)
        {
            let remaining: Vec<_> = worktree_names
                .iter()
                .filter(|n| !progress.reached.contains(n.as_str()))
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

        check_remote_waits(&mut remote_waits, &mut progress)?;
        if progress.is_complete(worktree_names.len()) {
            return Ok(());
        }
        if local_waits.is_empty() {
            thread::sleep(POLL_INTERVAL);
            continue;
        }

        let agent_panes = store.load_reconciled_agents(mux.as_ref())?;
        check_local_waits(&mut local_waits, &agent_panes, sent_turn, &mut progress)?;
        if progress.is_complete(worktree_names.len()) {
            return Ok(());
        }

        let watched_panes: HashSet<String> = local_waits
            .iter()
            .filter(|wait| !progress.reached.contains(&wait.name))
            .filter_map(|wait| wait.pane_id.clone())
            .collect();
        let wait_dur = timeout_secs
            .map(|secs| Duration::from_secs(secs).saturating_sub(start.elapsed()))
            .map(|rem| rem.min(POLL_INTERVAL))
            .unwrap_or(POLL_INTERVAL);
        wait_for_wakeup(&mut sub, wait_dur, |event| {
            event_matches_wait(event, &instance, &watched_panes, &canon_worktrees, min_ts)
        });
    }
}

struct Progress<'a> {
    target: AgentStatus,
    target_status: &'a str,
    any: bool,
    start: Instant,
    reached: HashSet<String>,
}

impl Progress<'_> {
    fn any_reached(&self) -> bool {
        self.any && !self.reached.is_empty()
    }

    fn is_settled(&self, name: &str) -> bool {
        self.any_reached() || self.reached.contains(name)
    }

    fn is_complete(&self, total: usize) -> bool {
        self.any_reached() || self.reached.len() == total
    }

    fn finish(&mut self, name: &str, how: &str) {
        let elapsed = util::format_elapsed_duration(self.start.elapsed());
        eprintln!("{name}: {how} ({elapsed})");
        self.reached.insert(name.to_string());
    }
}

fn check_remote_waits(waits: &mut [RemoteWait], progress: &mut Progress) -> Result<()> {
    for wait in waits {
        if progress.is_settled(&wait.name) {
            continue;
        }
        match remote_progress(wait, progress.target)? {
            RemoteProgress::Asked(question) => exit_on_question(&wait.name, &question),
            RemoteProgress::Unknown => {}
            RemoteProgress::Running => wait.seen_agent = true,
            RemoteProgress::Reached => progress.finish(&wait.name, progress.target_status),
            RemoteProgress::Removed => progress.finish(&wait.name, "removed"),
            RemoteProgress::Gone if wait.seen_agent => exit_on_lost_agent(&wait.name),
            RemoteProgress::Gone => {}
        }
    }
    Ok(())
}

fn check_local_waits(
    waits: &mut [LocalWait],
    agents: &[AgentPane],
    sent_turn: impl Fn(&str) -> Option<TurnFence> + Copy,
    progress: &mut Progress,
) -> Result<()> {
    let now = remote::cache::now();
    for wait in waits {
        if progress.is_settled(&wait.name) {
            continue;
        }
        if wait.pane_id.is_none() {
            let matching = wait.agents_in_worktree(agents)?;
            wait.fix_agent(&matching, sent_turn)?;
        }
        match wait.outcome(agents, sent_turn, progress.target, now) {
            LocalOutcome::Pending => {}
            LocalOutcome::Asked(question) => exit_on_question(&wait.name, &question),
            LocalOutcome::Reached => progress.finish(&wait.name, progress.target_status),
            LocalOutcome::Merged => progress.finish(&wait.name, "merged"),
            LocalOutcome::Exited => exit_on_lost_agent(&wait.name),
        }
    }
    Ok(())
}

fn exit_on_lost_agent(name: &str) -> ! {
    eprintln!("{name}: agent exited unexpectedly");
    std::process::exit(EXIT_UNEXPECTED);
}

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

enum RemoteProgress {
    Unknown,
    Running,
    Reached,
    Asked(String),
    Gone,
    Removed,
}

fn only_pane(name: &str, ws_id: &str, panes: &[ObservedPane]) -> Result<Option<usize>> {
    let agents: Vec<usize> = panes
        .iter()
        .filter(|pane| pane.agent.is_some())
        .map(|pane| pane.index)
        .collect();
    if agents.len() > 1 {
        let addresses: Vec<String> = agents
            .iter()
            .map(|pane| remote::agents::detached_pane_id(ws_id, *pane))
            .collect();
        return Err(workflow::ambiguous_among(name, &addresses));
    }
    Ok(agents.first().copied())
}

fn remote_progress(wait: &mut RemoteWait, target: AgentStatus) -> Result<RemoteProgress> {
    let record = &wait.record;
    let current = remote::cache::all()
        .into_iter()
        .find(|r| r.remote == record.remote && r.ws_id == record.ws_id && !r.cleanup_pending());
    let Some(current) = current else {
        return Ok(RemoteProgress::Removed);
    };
    let Some(execution) = &current.execution else {
        return Ok(RemoteProgress::Gone);
    };
    let Some(observation) = remote::observe::load_connected(&current.remote) else {
        return Ok(RemoteProgress::Unknown);
    };
    let Some(workspace) = observation.execution(&current.ws_id, &execution.ex_id) else {
        return Ok(RemoteProgress::Unknown);
    };
    let sent = remote::cache::sent_turn(&current.remote, &current.ws_id)
        .filter(|turn| turn.ex_id == execution.ex_id);
    wait.pane = match wait.pane.or(sent.as_ref().map(|turn| turn.pane)) {
        Some(pane) => Some(pane),
        None => only_pane(&wait.name, &current.ws_id, &workspace.panes)?,
    };
    let agent = workspace
        .panes
        .iter()
        .find(|pane| Some(pane.index) == wait.pane)
        .and_then(|pane| pane.agent.as_ref());
    let Some(agent) = agent else {
        return Ok(RemoteProgress::Gone);
    };
    let held_back = sent
        .filter(|turn| Some(turn.pane) == wait.pane && !turn.lapsed(remote::cache::now()))
        .is_some_and(|turn| !turn.admits(agent));
    if held_back {
        return Ok(RemoteProgress::Running);
    }
    if agent.status == Some(target) {
        return Ok(RemoteProgress::Reached);
    }
    Ok(
        blocking_question(target, agent.status, agent.detail.as_deref())
            .map_or(RemoteProgress::Running, |question| {
                RemoteProgress::Asked(question.to_string())
            }),
    )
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
        let asked = evaluate_local_outcome(Some(&asked_pane), true, AgentStatus::Done, None, 10);
        assert_eq!(asked, LocalOutcome::Asked("Continue?".into()));
        assert_eq!(outcome_exit_code(&asked), Some(EXIT_ASKED));
        assert_eq!(EXIT_ASKED, 4);

        let exited = evaluate_local_outcome(None, true, AgentStatus::Done, None, 10);
        assert_eq!(exited, LocalOutcome::Exited);
        assert_eq!(outcome_exit_code(&exited), Some(3));

        let merged = evaluate_local_outcome(None, false, AgentStatus::Done, None, 10);
        assert_eq!(merged, LocalOutcome::Merged);
        assert_eq!(outcome_exit_code(&merged), None);

        let stale_done = agent_pane("%1", AgentStatus::Done, 5, None);
        let fence = TurnFence {
            status: Some(AgentStatus::Done),
            status_ts: Some(5),
            sent_at: 10,
        };
        let blocked = evaluate_local_outcome(
            Some(&stale_done),
            true,
            AgentStatus::Done,
            Some(fence.clone()),
            11,
        );
        assert_eq!(blocked, LocalOutcome::Pending);

        let fresh_done = agent_pane("%1", AgentStatus::Done, 12, None);
        let reached =
            evaluate_local_outcome(Some(&fresh_done), true, AgentStatus::Done, Some(fence), 12);
        assert_eq!(reached, LocalOutcome::Reached);
    }

    fn local_wait(path: &Path, pane_id: Option<&str>) -> LocalWait {
        LocalWait {
            name: "shop:feat-x".into(),
            path: path.to_path_buf(),
            pane_id: pane_id.map(str::to_string),
        }
    }

    fn sent_at(sent_at: u64) -> TurnFence {
        TurnFence {
            status: None,
            status_ts: None,
            sent_at,
        }
    }

    fn never_sent(_: &str) -> Option<TurnFence> {
        None
    }

    fn is_ambiguous(error: &anyhow::Error) -> bool {
        crate::agent_error::kind_of(error)
            == Some(crate::agent_error::AgentErrorKind::AmbiguousTarget)
    }

    #[test]
    fn a_wait_on_a_worktree_waits_for_its_first_agent() {
        let dir = tempfile::tempdir().unwrap();
        let mut wait = local_wait(dir.path(), None);
        wait.fix_agent(&[], never_sent).unwrap();
        assert_eq!(
            wait.outcome(&[], never_sent, AgentStatus::Done, 10),
            LocalOutcome::Pending
        );

        let agent = agent_pane("%1", AgentStatus::Done, 5, None);
        wait.fix_agent(&[&agent], never_sent).unwrap();
        assert_eq!(
            wait.outcome(&[agent], never_sent, AgentStatus::Done, 10),
            LocalOutcome::Reached
        );
    }

    #[test]
    fn a_wait_never_picks_one_of_several_agents_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let first = agent_pane("%1", AgentStatus::Working, 5, None);
        let second = agent_pane("%2", AgentStatus::Done, 5, None);
        let mut wait = local_wait(dir.path(), None);

        let error = wait.fix_agent(&[&first, &second], never_sent).unwrap_err();
        assert!(is_ambiguous(&error), "{error}");
        let same_second = |_: &str| Some(sent_at(7));
        let error = wait.fix_agent(&[&first, &second], same_second).unwrap_err();
        assert!(is_ambiguous(&error), "{error}");
        assert_eq!(wait.pane_id, None);

        let sent = |pane: &str| Some(sent_at(if pane == "%1" { 9 } else { 7 }));
        wait.fix_agent(&[&first, &second], sent).unwrap();
        assert_eq!(wait.pane_id.as_deref(), Some("%1"));
    }

    #[test]
    fn another_agent_neither_satisfies_nor_ends_a_wait() {
        let dir = tempfile::tempdir().unwrap();
        let wait = local_wait(dir.path(), Some("%1"));
        let outcome =
            |agents: &[AgentPane]| wait.outcome(agents, never_sent, AgentStatus::Done, 10);
        let working = agent_pane("%1", AgentStatus::Working, 5, None);
        let other = agent_pane("%2", AgentStatus::Done, 6, None);

        assert_eq!(outcome(&[working, other.clone()]), LocalOutcome::Pending);
        assert_eq!(outcome(&[other]), LocalOutcome::Exited);
    }

    #[test]
    fn a_wait_resolves_a_name_or_pane_to_one_agent() {
        let dir = tempfile::tempdir().unwrap();
        let named = |pane_id: &str, name: &str| AgentPane {
            name: Some(name.to_string()),
            path: dir.path().join("shop"),
            ..agent_pane(pane_id, AgentStatus::Working, 5, None)
        };
        let agents = [
            named("%1", "shop:orchestrator-ui"),
            named("%2", "shop:orchestrator-deps"),
        ];
        for target in ["shop:orchestrator-deps", "orchestrator-deps", "%2"] {
            let wait = LocalWait::resolve(target, &agents).unwrap();
            assert_eq!(wait.pane_id.as_deref(), Some("%2"), "{target}");
        }
        let shared = LocalWait::resolve("shop", &agents).unwrap();
        assert_eq!(shared.pane_id, None);
    }

    #[test]
    fn a_remote_workspace_with_several_agents_is_ambiguous() {
        let pane = |index: usize| ObservedPane {
            index,
            alive: true,
            agent: Some(Default::default()),
        };
        let several = [pane(0), pane(2)];
        assert_eq!(only_pane("feat-x", "w1", &[]).unwrap(), None);
        assert_eq!(only_pane("feat-x", "w1", &several[1..]).unwrap(), Some(2));

        let error = only_pane("feat-x", "w1", &several).unwrap_err();
        assert!(is_ambiguous(&error), "{error}");
        assert!(error.to_string().contains("%remote-w1-0, %remote-w1-2"));
    }
}
