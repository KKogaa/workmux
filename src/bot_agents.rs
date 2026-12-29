use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bot_start::BotOwner;
use crate::command::orchestrator::is_shell_command;
use crate::events::{AgentStatusPayload, EventEnvelope, PaneLifecyclePayload};
use crate::multiplexer::{AgentStatus, LivePaneInfo};
use crate::state::AgentState;

// lint-allow(hardcoded-limit): tmux reports an exit after the pane changed, and a stopping computer ends agents before its server
pub const CONFIRM_SECS: u64 = 15;
// lint-allow(hardcoded-limit): how long a recorded stop stays for a trigger to take it
const KEPT_SECS: u64 = 24 * 60 * 60;
const EXIT_KINDS: &[&str] = &["pane-exited", "pane-died"];

pub struct Observed {
    pub boot: String,
    pub saved: Vec<AgentState>,
    pub panes: HashMap<String, LivePaneInfo>,
    pub statuses: Vec<EventEnvelope>,
    pub lifecycle: Vec<EventEnvelope>,
    pub tags: HashMap<String, BotOwner>,
}

pub struct Lookup<'a> {
    pub project: &'a dyn Fn(&Path) -> Option<PathBuf>,
    pub owner: &'a dyn Fn(&Path) -> Option<BotOwner>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    UsageLimit,
    Exited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    pub key: String,
    pub at: u64,
    pub reason: Reason,
    pub pane_id: String,
    pub name: String,
    pub dir: PathBuf,
    pub project: Option<PathBuf>,
    pub owner: Option<BotOwner>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watch {
    boot: String,
    agents: BTreeMap<String, Agent>,
    stops: Vec<Stop>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Agent {
    dir: PathBuf,
    project: Option<PathBuf>,
    name: String,
    pid: Option<u32>,
    command: Option<String>,
    owner: Option<BotOwner>,
    status: Option<String>,
    since: u64,
    gone_at: Option<u64>,
    settled: bool,
    remote: bool,
}

struct Known {
    dir: PathBuf,
    name: String,
    pid: Option<u32>,
    command: Option<String>,
    owner: Option<BotOwner>,
    status: Option<String>,
    since: u64,
    remote: bool,
}

#[derive(PartialEq, Eq)]
enum Pane {
    Runs,
    Exited,
    Closed,
}

impl Watch {
    pub fn stops(&self) -> &[Stop] {
        &self.stops
    }

    pub fn forget_agents(&mut self) {
        self.agents.clear();
    }

    pub fn observe(&mut self, seen: &Observed, after: u64, now: u64, lookup: &Lookup) {
        if self.boot != seen.boot {
            self.agents.clear();
            self.boot.clone_from(&seen.boot);
        }
        known(seen)
            .into_iter()
            .for_each(|(pane_id, known)| self.note(seen, pane_id, known, after, lookup));
        let stops: Vec<Stop> = self
            .agents
            .iter_mut()
            .filter_map(|(pane_id, agent)| agent.check(seen, pane_id, after, now))
            .collect();
        for stop in stops {
            if self.stops.iter().all(|old| old.key != stop.key) {
                self.stops.push(stop);
            }
        }
        self.stops
            .retain(|stop| now.saturating_sub(stop.at) <= KEPT_SECS);
    }

    fn note(
        &mut self,
        seen: &Observed,
        pane_id: String,
        known: Known,
        after: u64,
        lookup: &Lookup,
    ) {
        let same = self.agents.get_mut(&pane_id);
        if let Some(agent) = same.filter(|agent| agent.is_still(&known)) {
            agent.update(known);
            return;
        }
        self.agents.remove(&pane_id);
        let runs = seen
            .panes
            .get(&pane_id)
            .is_some_and(|live| !is_shell_command(live.current_command.as_deref()));
        if known.since < after && !runs {
            return;
        }
        let owner = known.owner.clone().or_else(|| (lookup.owner)(&known.dir));
        let project = (lookup.project)(&known.dir);
        self.agents.insert(
            pane_id,
            Agent {
                dir: known.dir,
                project,
                name: known.name,
                pid: known.pid,
                command: known.command,
                owner,
                status: known.status,
                since: known.since,
                gone_at: None,
                settled: false,
                remote: known.remote,
            },
        );
    }
}

impl Agent {
    fn is_still(&self, known: &Known) -> bool {
        self.dir == known.dir || known.since < self.since
    }

    fn update(&mut self, known: Known) {
        let restated = known.pid.is_none() && known.status == self.status;
        if known.since < self.since || restated {
            return;
        }
        if (&known.status, known.since) != (&self.status, self.since) {
            self.status = known.status;
            self.since = known.since;
            self.gone_at = None;
            self.settled = false;
        }
        self.remote |= known.remote;
        self.pid = known.pid.or(self.pid);
        self.command = known.command.or(self.command.take());
        self.owner = known.owner.or(self.owner.take());
        self.name = known.name;
    }

    fn check(&mut self, seen: &Observed, pane_id: &str, after: u64, now: u64) -> Option<Stop> {
        if self.settled {
            return None;
        }
        match self.status.as_deref() {
            Some(status) if status == AgentStatus::Check.name() => {
                self.settled = true;
                (self.since >= after)
                    .then(|| self.stop(&seen.boot, pane_id, Reason::UsageLimit, now))
            }
            Some(status)
                if status == AgentStatus::Working.name()
                    || status == AgentStatus::Waiting.name() =>
            {
                self.check_exit(seen, pane_id, now)
            }
            _ => None,
        }
    }

    fn check_exit(&mut self, seen: &Observed, pane_id: &str, now: u64) -> Option<Stop> {
        let pane = self.pane(seen, pane_id);
        if self.remote || pane == Pane::Runs {
            self.gone_at = None;
            return None;
        }
        let gone_at = *self.gone_at.get_or_insert(now);
        if now.saturating_sub(gone_at) < CONFIRM_SECS {
            return None;
        }
        self.settled = true;
        (pane == Pane::Exited && self.dir.exists())
            .then(|| self.stop(&seen.boot, pane_id, Reason::Exited, now))
    }

    fn pane(&self, seen: &Observed, pane_id: &str) -> Pane {
        let live = seen.panes.get(pane_id);
        let respawned = live
            .and_then(|live| live.pid)
            .zip(self.pid)
            .is_some_and(|(live, own)| live != own);
        if respawned {
            return Pane::Closed;
        }
        if has_exit_event(seen, pane_id, self.since) {
            return Pane::Exited;
        }
        let Some(live) = live else {
            return Pane::Closed;
        };
        let started_by_shell = self
            .command
            .as_deref()
            .is_some_and(|command| is_shell_command(Some(command)));
        if is_shell_command(live.current_command.as_deref()) && !started_by_shell {
            Pane::Exited
        } else {
            Pane::Runs
        }
    }

    fn stop(&self, boot: &str, pane_id: &str, reason: Reason, at: u64) -> Stop {
        Stop {
            key: format!("{reason:?}:{boot}:{pane_id}:{}", self.since),
            at,
            reason,
            pane_id: pane_id.to_string(),
            name: self.name.clone(),
            dir: self.dir.clone(),
            project: self.project.clone(),
            owner: self.owner.clone(),
        }
    }
}

fn known(seen: &Observed) -> BTreeMap<String, Known> {
    let mut found: BTreeMap<String, Known> = seen
        .statuses
        .iter()
        .filter(|event| event.boot_id.as_deref() == Some(seen.boot.as_str()))
        .filter_map(from_event)
        .collect();
    let saved = seen
        .saved
        .iter()
        .filter(|state| state.boot_id.as_deref() == Some(seen.boot.as_str()));
    found.extend(saved.map(|state| {
        let pane_id = state.pane_key.pane_id.clone();
        let name = state
            .label
            .clone()
            .unwrap_or_else(|| folder(&state.workdir));
        let known = Known {
            dir: state.workdir.clone(),
            name,
            pid: Some(state.pane_pid),
            command: (state.remote.is_none()).then(|| state.command.clone()),
            owner: state.bot.clone(),
            status: state.status.map(|status| status.name().to_string()),
            since: state.status_ts.unwrap_or_default(),
            remote: state.remote.is_some(),
        };
        (pane_id, known)
    }));
    found
        .into_iter()
        .map(|(pane_id, mut known)| {
            known.owner = known.owner.or_else(|| seen.tags.get(&pane_id).cloned());
            (pane_id, known)
        })
        .collect()
}

fn from_event(event: &EventEnvelope) -> Option<(String, Known)> {
    let payload: AgentStatusPayload = serde_json::from_value(event.payload.clone()).ok()?;
    let dir = PathBuf::from(payload.workdir);
    let known = Known {
        name: payload.label.unwrap_or_else(|| folder(&dir)),
        dir,
        pid: None,
        command: None,
        owner: None,
        status: Some(payload.status),
        since: event_secs(event)?,
        remote: false,
    };
    Some((payload.pane_key.pane_id, known))
}

fn has_exit_event(seen: &Observed, pane_id: &str, since: u64) -> bool {
    seen.lifecycle.iter().any(|event| {
        EXIT_KINDS.contains(&event.kind.as_str())
            && event.boot_id.as_deref() == Some(seen.boot.as_str())
            && event_secs(event).is_some_and(|at| at >= since)
            && serde_json::from_value::<PaneLifecyclePayload>(event.payload.clone())
                .is_ok_and(|payload| payload.pane_id.as_deref() == Some(pane_id))
    })
}

fn event_secs(event: &EventEnvelope) -> Option<u64> {
    let format = &time::format_description::well_known::Rfc3339;
    let at = time::OffsetDateTime::parse(&event.ts, format).ok()?;
    u64::try_from(at.unix_timestamp()).ok()
}

fn folder(dir: &Path) -> String {
    let name = dir.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

#[cfg(test)]
#[path = "bot_agents_tests.rs"]
mod tests;
