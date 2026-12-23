use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::RemoteSpec;
use super::cache::{WorkspaceRecord, now};
use super::client::Node;
use super::node::observe::{ObservedPane, ObservedWorkspace, Snapshot, WatchFrame, WatchRequest};
use super::protocol::{self, ErrorEnvelope};
use crate::config::Config;

pub const STALE_AFTER: Duration = Duration::from_secs(15);
const TAKEOVER_INTERVAL: Duration = Duration::from_secs(3);
const GENERATION: u32 = 4;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub last_seen: Option<u64>,
    #[serde(default)]
    pub skew: i64,
    #[serde(default)]
    pub workspaces: Vec<ObservedWorkspace>,
}

impl Observation {
    pub fn is_connected(&self, now: u64) -> bool {
        self.connected
            && self
                .last_seen
                .is_some_and(|seen| now.saturating_sub(seen) <= STALE_AFTER.as_secs())
    }

    pub fn execution(&self, ws_id: &str, ex_id: &str) -> Option<&ObservedWorkspace> {
        self.workspaces
            .iter()
            .find(|ws| ws.ws_id == ws_id && ws.ex_id == ex_id)
    }

    pub fn of(&self, record: &WorkspaceRecord) -> Option<&ObservedWorkspace> {
        self.execution(&record.ws_id, &record.execution.as_ref()?.ex_id)
    }

    pub fn pane(&self, ws_id: &str, ex_id: &str, index: usize) -> Option<&ObservedPane> {
        self.execution(ws_id, ex_id)?
            .panes
            .iter()
            .find(|pane| pane.index == index)
    }

    pub fn local_ts(&self, node_ts: u64) -> u64 {
        node_ts.saturating_add_signed(self.skew)
    }

    fn apply(&mut self, frame: WatchFrame, now: u64) {
        match frame {
            WatchFrame::Snapshot(Snapshot {
                now: node_now,
                workspaces,
            }) => {
                self.workspaces = workspaces;
                self.seen(now, node_now);
            }
            WatchFrame::Heartbeat { now: node_now } => self.seen(now, node_now),
            WatchFrame::Error { .. } => self.connected = false,
        }
    }

    fn seen(&mut self, now: u64, node_now: u64) {
        self.connected = true;
        self.last_seen = Some(now);
        self.skew = now as i64 - node_now as i64;
    }
}

fn path(name: &str) -> Result<PathBuf> {
    Ok(super::cache::remote_dir(name)?.join(format!("observed.v{GENERATION}.json")))
}

fn legacy_path(name: &str) -> Result<PathBuf> {
    Ok(super::cache::remote_dir(name)?.join("observed.json"))
}

pub fn load(name: &str) -> Option<Observation> {
    let parse = |bytes: Vec<u8>| {
        serde_json::from_slice::<Observation>(&bytes)
            .map_err(|err| tracing::warn!(remote = name, "unreadable observation: {err}"))
            .ok()
    };
    match fs::read(path(name).ok()?) {
        Ok(bytes) => parse(bytes),
        Err(_) => {
            let mut legacy = parse(fs::read(legacy_path(name).ok()?).ok()?)?;
            legacy.connected = false;
            Some(legacy)
        }
    }
}

pub fn load_connected(name: &str) -> Option<Observation> {
    load(name).filter(|observation| observation.is_connected(now()))
}

fn save(name: &str, observation: &Observation) -> Result<()> {
    let path = path(name)?;
    let dir = path.parent().expect("observation path has a parent");
    fs::create_dir_all(dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    crate::util::write_atomic(&path, &serde_json::to_vec(observation)?)
}

static STARTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
static EPOCH: AtomicU64 = AtomicU64::new(0);

fn started() -> MutexGuard<'static, HashSet<String>> {
    STARTED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

/// Ends this process's observers, releasing their locks; `spawn` starts new ones.
pub fn stop_all() {
    let mut started = started();
    if !started.is_empty() {
        EPOCH.fetch_add(1, Ordering::Relaxed);
        started.clear();
    }
}

fn stopped(epoch: u64) -> bool {
    EPOCH.load(Ordering::Relaxed) != epoch
}

fn sleep_unless_stopped(duration: Duration, epoch: u64) -> bool {
    let step = Duration::from_millis(200);
    let steps = duration.as_millis().div_ceil(step.as_millis()) as u32;
    (0..steps).all(|_| {
        thread::sleep(step);
        !stopped(epoch)
    })
}

pub fn spawn(config: &Config, names: &[String]) {
    let mut started = started();
    let epoch = EPOCH.load(Ordering::Relaxed);
    for name in names {
        if started.contains(name) {
            continue;
        }
        let spec = match RemoteSpec::resolve(config, name) {
            Ok(spec) => spec,
            Err(err) => {
                tracing::debug!(remote = name, "not observing: {err:#}");
                continue;
            }
        };
        started.insert(name.clone());
        let lock = take_lock(name).unwrap_or_else(|err| {
            tracing::warn!(remote = name, "observer lock: {err:#}");
            None
        });
        if lock.is_some() {
            mark_stale(name);
        }
        let spawned = thread::Builder::new()
            .name(format!("observe-{name}"))
            .spawn(move || observe(spec, lock, epoch));
        if let Err(err) = spawned {
            tracing::warn!(remote = name, "failed to start observer: {err}");
        }
    }
}

fn mark_stale(name: &str) {
    let mut observation = load(name).unwrap_or_default();
    observation.connected = false;
    if let Err(err) = save(name, &observation) {
        tracing::warn!(remote = name, "failed to save observation: {err:#}");
    }
}

fn observe(spec: RemoteSpec, lock: Option<File>, epoch: u64) {
    let _lock = match lock {
        Some(lock) => lock,
        None => loop {
            thread::sleep(TAKEOVER_INTERVAL);
            if stopped(epoch) {
                return;
            }
            match take_lock(&spec.name) {
                Ok(Some(lock)) => {
                    mark_stale(&spec.name);
                    break lock;
                }
                Ok(None) => {}
                Err(err) => tracing::warn!(remote = %spec.name, "observer lock: {err:#}"),
            }
        },
    };
    tracing::info!(remote = %spec.name, "observing remote");
    let mut observation = load(&spec.name).unwrap_or_default();
    let mut attempt = 0;
    loop {
        let started = Instant::now();
        let reason = match stream(&spec, &mut observation, epoch) {
            Ok(reason) => reason,
            Err(err) => format!("{err:#}"),
        };
        tracing::info!(remote = %spec.name, reason, "remote observation lost");
        observation.connected = false;
        if let Err(err) = save(&spec.name, &observation) {
            tracing::warn!(remote = %spec.name, "failed to save observation: {err:#}");
        }
        if stopped(epoch) {
            return;
        }
        if started.elapsed() >= super::attach::STABLE {
            attempt = 0;
        }
        if !sleep_unless_stopped(super::attach::backoff(attempt), epoch) {
            return;
        }
        attempt += 1;
    }
}

fn take_lock(name: &str) -> Result<Option<File>> {
    let file = super::cache::lock_file(name, &format!("observer.v{GENERATION}.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(err)) => Err(err).context("Failed to lock"),
    }
}

struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn stream(spec: &RemoteSpec, observation: &mut Observation, epoch: u64) -> Result<String> {
    let node = Node::connect_reader(spec, protocol::WATCH)?;
    let request = serde_json::to_vec(&WatchRequest { stream: true })?;
    let mut child = Child(
        node.transport
            .spawn(&node.verb_script(protocol::WATCH), request)?,
    );
    let stdout = child.0.stdout.take().expect("stdout is piped");
    let mut stderr = child.0.stderr.take().expect("stderr is piped");
    let stderr = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text);
        text
    });
    let (lines, receiver) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let mut deadline = now() + STALE_AFTER.as_secs();
    loop {
        if stopped(epoch) {
            return Ok("observer stopped".to_string());
        }
        match receiver.recv_timeout(Duration::from_secs(1)) {
            Ok(line) => {
                if let Ok(frame) = serde_json::from_str::<WatchFrame>(&line) {
                    if let WatchFrame::Error { message } = &frame {
                        tracing::info!(remote = %spec.name, message, "remote observation failed");
                    }
                    let snapshot = matches!(frame, WatchFrame::Snapshot(_));
                    observation.apply(frame, now());
                    save(&spec.name, observation)?;
                    if snapshot {
                        super::siblings::adopt(&spec.name, observation, false);
                        super::operation::dispatch(&spec.name, observation);
                    }
                    deadline = now() + STALE_AFTER.as_secs();
                } else if let Ok(envelope) = serde_json::from_str::<ErrorEnvelope>(&line) {
                    return Ok(envelope.error.message);
                } else {
                    tracing::debug!(remote = %spec.name, line, "unexpected watch output");
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if now() > deadline {
                    return Ok(format!(
                        "no answer from '{}' for {}s",
                        spec.name,
                        STALE_AFTER.as_secs()
                    ));
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                let status = child.0.wait().ok().and_then(|status| status.code());
                let stderr = stderr.join().unwrap_or_default();
                if let Some(failure) = node.transport.terminal_failure(status, &stderr) {
                    return Ok(failure.message);
                }
                let detail = protocol::first_line(&String::from_utf8_lossy(&stderr))
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("exit status {status:?}"));
                return Ok(format!("watch on '{}' ended: {detail}", spec.name));
            }
        }
    }
}

pub fn current(config: &Config, name: &str) -> Observation {
    let observation = fetch(name, || {
        let spec = RemoteSpec::resolve(config, name)?;
        watch_once(&Node::connect_reader(&spec, protocol::WATCH)?)
    });
    adopt_siblings(name, observation)
}

pub fn current_on(node: &Node) -> Observation {
    let name = &node.spec.name;
    adopt_siblings(name, fetch(name, || watch_once(node)))
}

fn adopt_siblings(name: &str, observation: Observation) -> Observation {
    if observation.is_connected(now()) {
        super::siblings::adopt(name, &observation, true);
    }
    observation
}

fn watch_once(node: &Node) -> Result<Snapshot> {
    node.call(protocol::WATCH, &WatchRequest { stream: false }, false)
}

fn fetch(name: &str, snapshot: impl FnOnce() -> Result<Snapshot>) -> Observation {
    let now = now();
    let mut observation = load(name).unwrap_or_default();
    let observed = matches!(take_lock(name), Ok(None));
    if observed {
        return observation;
    }
    match snapshot() {
        Ok(snapshot) => observation.apply(WatchFrame::Snapshot(snapshot), now),
        Err(err) => {
            tracing::debug!(remote = name, "remote not reachable: {err:#}");
            observation.connected = false;
        }
    }
    observation
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiplexer::AgentStatus;
    use crate::remote::node::observe::ObservedAgent;

    fn snapshot(now: u64, status: AgentStatus) -> WatchFrame {
        WatchFrame::Snapshot(Snapshot {
            now,
            workspaces: vec![ObservedWorkspace {
                ws_id: "w1".into(),
                ex_id: "x1".into(),
                panes: vec![ObservedPane {
                    index: 0,
                    alive: true,
                    agent: Some(ObservedAgent {
                        status: Some(status),
                        status_ts: Some(now - 3),
                        title: None,
                        agent_kind: Some("claude".into()),
                        prompt: None,
                        detail: None,
                    }),
                }],
                git: None,
                sibling: None,
                operation: None,
                ended: None,
            }],
        })
    }

    #[test]
    fn frames_update_connectivity_and_skew() {
        let mut observation = Observation::default();
        assert!(!observation.is_connected(100));

        observation.apply(snapshot(90, AgentStatus::Working), 100);
        assert!(observation.is_connected(100));
        assert_eq!(observation.skew, 10);
        let pane = observation.pane("w1", "x1", 0).unwrap();
        let ts = pane.agent.as_ref().unwrap().status_ts.unwrap();
        assert_eq!(observation.local_ts(ts), 97);
        assert!(observation.pane("w1", "x2", 0).is_none());

        assert!(observation.is_connected(100 + STALE_AFTER.as_secs()));
        assert!(!observation.is_connected(101 + STALE_AFTER.as_secs()));

        observation.apply(WatchFrame::Heartbeat { now: 140 }, 150);
        assert!(observation.is_connected(150));

        observation.apply(
            WatchFrame::Error {
                message: "tmux failed".into(),
            },
            151,
        );
        assert!(!observation.is_connected(151));
        assert!(observation.pane("w1", "x1", 0).is_some());

        observation.apply(WatchFrame::Heartbeat { now: 150 }, 160);
        assert!(observation.is_connected(160));
    }

    #[test]
    fn negative_skew_moves_timestamps_back() {
        let mut observation = Observation::default();
        observation.apply(WatchFrame::Heartbeat { now: 110 }, 100);
        assert_eq!(observation.skew, -10);
        assert_eq!(observation.local_ts(50), 40);
        assert_eq!(observation.local_ts(5), 0);
    }

    fn key_paths(value: &serde_json::Value, prefix: &str, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    let path = format!("{prefix}.{key}");
                    out.push(path.clone());
                    key_paths(value, &path, out);
                }
            }
            serde_json::Value::Array(items) => {
                if let Some(first) = items.first() {
                    key_paths(first, &format!("{prefix}[]"), out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn format_is_pinned() {
        use crate::git::GitStatus;
        use crate::multiplexer::EndReason;
        use crate::remote::cache::LayoutPane;
        use crate::remote::node::Origin;
        use crate::remote::node::observe::Sibling;
        use crate::remote::protocol::WorkspaceIdentity;

        let variants = |status: AgentStatus, reason: EndReason| {
            let status = match status {
                AgentStatus::Working
                | AgentStatus::Waiting
                | AgentStatus::Check
                | AgentStatus::Done => 3,
            };
            let reason = match reason {
                EndReason::HostReboot => 1,
            };
            (status, reason)
        };
        assert_eq!(variants(AgentStatus::Done, EndReason::HostReboot), (3, 1));

        let mut full = snapshot(90, AgentStatus::Check);
        if let WatchFrame::Snapshot(snapshot) = &mut full {
            let ws = &mut snapshot.workspaces[0];
            if let Some(agent) = ws.panes[0].agent.as_mut() {
                agent.title = Some("t".into());
                agent.prompt = Some("p".into());
                agent.detail = Some("d".into());
            }
            ws.git = Some(GitStatus {
                cached_at: Some(1),
                branch: Some("b".into()),
                ..GitStatus::default()
            });
            ws.operation = Some(super::super::node::operation::Request {
                id: "r123456789abc".into(),
                operation: super::super::node::operation::Operation::Remove { force: false },
                requested_at: 90,
                claimed: false,
                sandboxed: false,
                progress: Vec::new(),
                outcome: None,
            });
            ws.ended = Some(EndReason::HostReboot);
            ws.sibling = Some(Sibling {
                identity: WorkspaceIdentity {
                    ws_id: "w2".into(),
                    project_id: "p".into(),
                    handle: "h".into(),
                    branch: "b".into(),
                    base_sha: "0".into(),
                },
                worktree: "/w".into(),
                pin: "workmux-1".into(),
                origin: Origin {
                    parent: "w1".into(),
                    base_label: "main".into(),
                    background: false,
                    spawned_at: 1,
                    layout: vec![LayoutPane {
                        index: 0,
                        pane: Default::default(),
                    }],
                },
            });
        }
        let mut observation = Observation::default();
        observation.apply(full, 100);
        let mut paths = Vec::new();
        key_paths(&serde_json::to_value(&observation).unwrap(), "", &mut paths);
        paths.sort();
        let expected = [
            ".connected",
            ".last_seen",
            ".skew",
            ".workspaces",
            ".workspaces[].ended",
            ".workspaces[].ex_id",
            ".workspaces[].git",
            ".workspaces[].git.ahead",
            ".workspaces[].git.base_branch",
            ".workspaces[].git.behind",
            ".workspaces[].git.branch",
            ".workspaces[].git.cached_at",
            ".workspaces[].git.has_conflict",
            ".workspaces[].git.has_upstream",
            ".workspaces[].git.is_dirty",
            ".workspaces[].git.is_rebasing",
            ".workspaces[].git.lines_added",
            ".workspaces[].git.lines_removed",
            ".workspaces[].git.uncommitted_added",
            ".workspaces[].git.uncommitted_removed",
            ".workspaces[].operation",
            ".workspaces[].operation.claimed",
            ".workspaces[].operation.id",
            ".workspaces[].operation.operation",
            ".workspaces[].operation.operation.force",
            ".workspaces[].operation.operation.kind",
            ".workspaces[].operation.outcome",
            ".workspaces[].operation.requested_at",
            ".workspaces[].panes",
            ".workspaces[].panes[].agent",
            ".workspaces[].panes[].agent.agent_kind",
            ".workspaces[].panes[].agent.detail",
            ".workspaces[].panes[].agent.prompt",
            ".workspaces[].panes[].agent.status",
            ".workspaces[].panes[].agent.status_ts",
            ".workspaces[].panes[].agent.title",
            ".workspaces[].panes[].alive",
            ".workspaces[].panes[].index",
            ".workspaces[].sibling",
            ".workspaces[].sibling.background",
            ".workspaces[].sibling.base_label",
            ".workspaces[].sibling.identity",
            ".workspaces[].sibling.identity.base_sha",
            ".workspaces[].sibling.identity.branch",
            ".workspaces[].sibling.identity.handle",
            ".workspaces[].sibling.identity.project_id",
            ".workspaces[].sibling.identity.ws_id",
            ".workspaces[].sibling.layout",
            ".workspaces[].sibling.layout[].index",
            ".workspaces[].sibling.layout[].pane",
            ".workspaces[].sibling.layout[].pane.command",
            ".workspaces[].sibling.layout[].pane.focus",
            ".workspaces[].sibling.layout[].pane.name",
            ".workspaces[].sibling.layout[].pane.percentage",
            ".workspaces[].sibling.layout[].pane.size",
            ".workspaces[].sibling.layout[].pane.split",
            ".workspaces[].sibling.layout[].pane.target",
            ".workspaces[].sibling.layout[].pane.zoom",
            ".workspaces[].sibling.parent",
            ".workspaces[].sibling.pin",
            ".workspaces[].sibling.spawned_at",
            ".workspaces[].sibling.worktree",
            ".workspaces[].ws_id",
        ];
        assert_eq!(paths, expected, "bump GENERATION, then update this list");
        assert_eq!(GENERATION, 4);
    }

    #[test]
    fn observation_file_round_trips() {
        let mut observation = Observation::default();
        observation.apply(snapshot(90, AgentStatus::Done), 100);
        let json = serde_json::to_string(&observation).unwrap();
        let back: Observation = serde_json::from_str(&json).unwrap();
        assert_eq!(back, observation);
        let empty: Observation = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, Observation::default());
    }
}
