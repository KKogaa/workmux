use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::bot_agents::{Reason, Stop};
use crate::bot_start::BotOwner;
use crate::bot_store::Bot;
use crate::costs::ledger::{RunLedger, RunRecord};
use crate::merged_prs::{Merge, used_since};

// lint-allow(hardcoded-limit): how late a source may write a record that still counts
const LATE_RECORD_SECS: u64 = 24 * 60 * 60;
// lint-allow(hardcoded-limit): moving the position in steps saves an idle trigger from a write on every look
const POSITION_STEP_SECS: u64 = 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trigger {
    pub id: String,
    pub on: SavedEvent,
    pub projects: Projects,
    pub min_gap_secs: u64,
    pub instruction: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    pub round: u64,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip: Vec<String>,
    #[serde(flatten)]
    unknown_fields: Map<String, Value>,
}

impl Trigger {
    pub fn new(
        id: String,
        on: On,
        projects: Projects,
        min_gap_secs: u64,
        instruction: String,
        start: Start,
    ) -> Self {
        Self {
            id,
            on: SavedEvent::Known(on),
            projects,
            min_gap_secs,
            instruction,
            paused: false,
            round: 0,
            since: start.since,
            skip: start.skip,
            unknown_fields: Map::new(),
        }
    }

    pub fn resume(&mut self, start: Start) {
        self.paused = false;
        self.round += 1;
        self.since = start.since;
        self.skip = start.skip;
    }

    pub fn gap_end(&self, last_wake: Option<u64>) -> Option<u64> {
        last_wake.map(|at| at.saturating_add(self.min_gap_secs))
    }

    pub fn threshold(&self) -> Option<u64> {
        match self.on {
            SavedEvent::Known(
                On::RunEnded { every } | On::AgentStopped { every } | On::PrMerged { every },
            ) => Some(u64::from(every.get())),
            SavedEvent::Unknown(_) => None,
        }
    }

    pub fn reads_runs(&self) -> bool {
        !self.paused && matches!(self.on, SavedEvent::Known(On::RunEnded { .. }))
    }

    pub fn reads_agents(&self) -> bool {
        !self.paused && matches!(self.on, SavedEvent::Known(On::AgentStopped { .. }))
    }

    pub fn reads_merges(&self) -> bool {
        !self.paused && matches!(self.on, SavedEvent::Known(On::PrMerged { .. }))
    }

    pub fn repos<'a>(&'a self, bot: &'a Bot) -> Option<&'a [PathBuf]> {
        match &self.projects {
            Projects::Bot => Some(&bot.repos),
            Projects::Named(repos) => Some(repos),
            Projects::All => None,
        }
    }

    pub fn watched_since(&self, bot: &Bot, repo: &Path, runs: &[RunRecord]) -> u64 {
        let joined = match &self.projects {
            Projects::Bot => bot.repos_added.get(repo).copied(),
            Projects::Named(_) => None,
            Projects::All => used_since(repo, runs),
        };
        joined.map_or(self.since, |joined| joined.max(self.since))
    }

    fn watches(&self, bot: &Bot, repo: Option<&Path>) -> bool {
        self.repos(bot)
            .is_none_or(|repos| repo.is_some_and(|repo| repos.iter().any(|own| own == repo)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub since: u64,
    pub skip: Vec<String>,
}

impl Start {
    pub fn now(ledger: &RunLedger, now: u64) -> Result<Self> {
        ledger.reconcile(now)?;
        let ended = ledger.load()?.into_iter();
        Ok(Self {
            since: now,
            skip: ended
                .filter(|run| run.ended_at.is_some_and(|at| at >= now))
                .map(|run| run.id)
                .collect(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SavedEvent {
    Known(On),
    Unknown(Value),
}

impl SavedEvent {
    pub fn name(&self) -> &str {
        match self {
            Self::Known(On::RunEnded { .. }) => "run-ended",
            Self::Known(On::AgentStopped { .. }) => "agent-stopped",
            Self::Known(On::PrMerged { .. }) => "pr-merged",
            Self::Unknown(value) => value["event"].as_str().unwrap_or("unknown"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case", deny_unknown_fields)]
pub enum On {
    RunEnded { every: NonZeroU32 },
    AgentStopped { every: NonZeroU32 },
    PrMerged { every: NonZeroU32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Projects {
    Bot,
    Named(Vec<PathBuf>),
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerEvent {
    pub key: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<PathBuf>,
    pub name: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<Stopped>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stopped {
    pub reason: Reason,
    pub dir: PathBuf,
    pub mark: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    after: u64,
    seen: BTreeSet<String>,
}

impl Position {
    pub fn starting(trigger: &Trigger) -> Self {
        Self {
            after: trigger.since,
            seen: trigger.skip.iter().cloned().collect(),
        }
    }

    fn is_new(&self, key: &str, at: u64) -> bool {
        at >= self.after && !self.seen.contains(key)
    }

    fn past<K: Into<String>>(&self, recorded: impl Iterator<Item = (K, u64)>, now: u64) -> Self {
        let oldest = now.saturating_sub(LATE_RECORD_SECS);
        let after = self.after.max(oldest - oldest % POSITION_STEP_SECS);
        Self {
            after,
            seen: recorded
                .filter(|(_, at)| *at >= after)
                .map(|(key, _)| key.into())
                .collect(),
        }
    }
}

pub struct Found {
    pub events: Vec<TriggerEvent>,
    pub next: Position,
}

impl Found {
    pub fn nothing(from: &Position) -> Self {
        Self {
            events: Vec::new(),
            next: from.clone(),
        }
    }
}

pub fn ended_runs(
    trigger: &Trigger,
    bot: &Bot,
    chat_dir: &Path,
    runs: &[RunRecord],
    from: &Position,
    now: u64,
) -> Found {
    let ended = || runs.iter().filter_map(|run| Some((run, run.ended_at?)));
    let mut events: Vec<TriggerEvent> = ended()
        .filter(|(run, at)| from.is_new(&run.id, *at))
        .filter(|(run, _)| trigger.watches(bot, run.repo.as_deref()))
        .filter(|(run, _)| {
            run.worktree_path != chat_dir && !is_unasked_work_of(bot, run.bot.as_ref())
        })
        .map(|(run, at)| run_event(run, at))
        .collect();
    events.sort_by_key(|event| event.at);
    Found {
        events,
        next: from.past(ended().map(|(run, at)| (run.id.as_str(), at)), now),
    }
}

pub fn stopped_agents(
    trigger: &Trigger,
    bot: &Bot,
    chat_dir: &Path,
    stops: &[Stop],
    from: &Position,
    now: u64,
) -> Found {
    let mut events: Vec<TriggerEvent> = stops
        .iter()
        .filter(|stop| from.is_new(&stop.key, stop.at))
        .filter(|stop| trigger.watches(bot, stop.project.as_deref()))
        .filter(|stop| stop.dir != chat_dir && !is_unasked_work_of(bot, stop.owner.as_ref()))
        .map(stop_event)
        .collect();
    events.sort_by_key(|event| event.at);
    let recorded = stops.iter().map(|stop| (stop.key.as_str(), stop.at));
    Found {
        events,
        next: from.past(recorded, now),
    }
}

fn stop_event(stop: &Stop) -> TriggerEvent {
    TriggerEvent {
        key: stop.key.clone(),
        at: stop.at,
        project: stop.project.clone(),
        name: stop.name.clone(),
        id: stop.pane_id.clone(),
        stopped: Some(Stopped {
            reason: stop.reason,
            dir: stop.dir.clone(),
            mark: String::new(),
        }),
        link: None,
    }
}

pub fn merged_prs(
    trigger: &Trigger,
    bot: &Bot,
    runs: &[RunRecord],
    merges: &[Merge],
    from: &Position,
    now: u64,
) -> Found {
    let mut watched: Vec<&Merge> = merges
        .iter()
        .filter(|merge| trigger.watches(bot, Some(&merge.project)))
        .filter(|merge| merge.merged_at > trigger.watched_since(bot, &merge.project, runs))
        .collect();
    watched.sort_by_key(|merge| merge.seen_at);
    let mut links = BTreeSet::new();
    watched.retain(|merge| links.insert(&merge.url));
    let events = watched
        .into_iter()
        .filter(|merge| from.is_new(&merge.key(), merge.seen_at))
        .filter(|merge| !is_unasked_work_of(bot, owner_of(merge, runs)))
        .map(merge_event)
        .collect();
    let recorded = merges.iter().map(|merge| (merge.key(), merge.seen_at));
    Found {
        events,
        next: from.past(recorded, now),
    }
}

fn owner_of<'r>(merge: &Merge, runs: &'r [RunRecord]) -> Option<&'r BotOwner> {
    let run = runs.iter().rev().find(|run| {
        run.repo.as_ref() == Some(&merge.project)
            && run.branch == merge.branch
            && run.started_at <= merge.merged_at
    })?;
    run.bot.as_ref()
}

fn merge_event(merge: &Merge) -> TriggerEvent {
    TriggerEvent {
        key: merge.key(),
        at: merge.seen_at,
        project: Some(merge.project.clone()),
        name: merge.branch.clone(),
        id: merge.number.to_string(),
        stopped: None,
        link: Some(merge.url.clone()),
    }
}

pub fn check_instruction(text: &str) -> Result<String> {
    let text = text.trim();
    if text.is_empty() {
        bail!("The instruction is empty");
    }
    if text.chars().any(|c| c.is_control() && c != '\n') {
        bail!("The instruction has a control character other than a line break");
    }
    Ok(text.to_string())
}

fn is_unasked_work_of(bot: &Bot, owner: Option<&BotOwner>) -> bool {
    owner.is_some_and(|owner| owner.bot_id == bot.id && !owner.from_person)
}

fn run_event(run: &RunRecord, at: u64) -> TriggerEvent {
    let folder = || {
        let name = run.worktree_path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    TriggerEvent {
        key: run.id.clone(),
        at,
        project: run.repo.clone(),
        name: run.handle.clone().unwrap_or_else(folder),
        id: run.id.clone(),
        stopped: None,
        link: None,
    }
}

#[cfg(test)]
#[path = "bot_trigger_tests.rs"]
pub(crate) mod tests;
