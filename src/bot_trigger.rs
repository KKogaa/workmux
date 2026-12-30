use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::bot_agents::{Reason, Stop};
use crate::bot_clock::{ClockTime, Schedule, Weekday};
use crate::bot_start::BotOwner;
use crate::bot_store::Bot;
use crate::bot_webhook::Delivery;
use crate::costs::ledger::{RunLedger, RunRecord};
use crate::github_facts::{FactKind, GithubFact, ReviewResult, Wanted};
use crate::merged_prs::{Merge, used_since};

const CLOCK_KEY: &str = "time:";
const WEBHOOK_KEY: &str = "webhook:";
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify: bool,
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
            notify: false,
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
                On::RunEnded { every }
                | On::AgentStopped { every }
                | On::PrMerged { every }
                | On::CiFailed { every }
                | On::PrOpened { every }
                | On::PrReviewed { every }
                | On::IssueAssigned { every }
                | On::Webhook { every, .. },
            ) => Some(u64::from(every.get())),
            SavedEvent::Known(On::Time { .. }) => Some(1),
            SavedEvent::Unknown(_) => None,
        }
    }

    pub fn time(&self) -> Option<(ClockTime, &BTreeSet<Weekday>)> {
        match &self.on {
            SavedEvent::Known(On::Time { at, weekdays, .. }) => Some((*at, weekdays)),
            _ => None,
        }
    }

    pub fn min_runs(&self) -> Option<NonZeroU32> {
        match self.on {
            SavedEvent::Known(On::Time { min_runs, .. }) => min_runs,
            _ => None,
        }
    }

    pub fn reads_runs(&self) -> bool {
        !self.paused && matches!(self.on, SavedEvent::Known(On::RunEnded { .. }))
    }

    pub fn reads_clock(&self) -> bool {
        !self.paused && self.time().is_some()
    }

    pub fn reads_agents(&self) -> bool {
        !self.paused && matches!(self.on, SavedEvent::Known(On::AgentStopped { .. }))
    }

    pub fn reads_merges(&self) -> bool {
        !self.paused && matches!(self.on, SavedEvent::Known(On::PrMerged { .. }))
    }

    pub fn is_webhook(&self) -> bool {
        matches!(self.on, SavedEvent::Known(On::Webhook { .. }))
    }

    pub fn keeps_content(&self) -> bool {
        matches!(
            self.on,
            SavedEvent::Known(On::Webhook {
                keep_content: true,
                ..
            })
        )
    }

    pub fn reads_webhooks(&self) -> bool {
        !self.paused && self.is_webhook()
    }

    pub fn fact_kind(&self) -> Option<FactKind> {
        if self.paused {
            return None;
        }
        match self.on {
            SavedEvent::Known(On::CiFailed { .. }) => Some(FactKind::CiFailed),
            SavedEvent::Known(On::PrOpened { .. }) => Some(FactKind::PrOpened),
            SavedEvent::Known(On::PrReviewed { .. }) => Some(FactKind::PrReviewed),
            SavedEvent::Known(On::IssueAssigned { .. }) => Some(FactKind::IssueAssigned),
            _ => None,
        }
    }

    pub fn reads_facts(&self) -> bool {
        self.fact_kind().is_some()
    }

    pub fn wanted_github(&self) -> Option<Wanted> {
        if self.reads_merges() {
            return Some(Wanted::Merged);
        }
        self.fact_kind().map(Wanted::Fact)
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
            Self::Known(On::CiFailed { .. }) => "ci-failed",
            Self::Known(On::PrOpened { .. }) => "pr-opened",
            Self::Known(On::PrReviewed { .. }) => "pr-reviewed",
            Self::Known(On::IssueAssigned { .. }) => "issue-assigned",
            Self::Known(On::Webhook { .. }) => "webhook",
            Self::Known(On::Time { .. }) => "time",
            Self::Unknown(value) => value["event"].as_str().unwrap_or("unknown"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case", deny_unknown_fields)]
pub enum On {
    RunEnded {
        every: NonZeroU32,
    },
    AgentStopped {
        every: NonZeroU32,
    },
    PrMerged {
        every: NonZeroU32,
    },
    CiFailed {
        every: NonZeroU32,
    },
    PrOpened {
        every: NonZeroU32,
    },
    PrReviewed {
        every: NonZeroU32,
    },
    IssueAssigned {
        every: NonZeroU32,
    },
    Webhook {
        every: NonZeroU32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        keep_content: bool,
    },
    Time {
        at: ClockTime,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        weekdays: BTreeSet<Weekday>,
        /// The bot is woken only when this many runs ended since the trigger's last wake.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_runs: Option<NonZeroU32>,
    },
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub news: Option<GithubNews>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubNews {
    pub kind: FactKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ReviewResult>,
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

    /// The latest local date a time trigger came on, as a day number.
    pub fn served_day(&self) -> Option<i64> {
        let days = self.seen.iter();
        days.filter_map(|key| key.strip_prefix(CLOCK_KEY)?.parse().ok())
            .max()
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
    /// Why something that happened doesn't wake the bot, for its log.
    pub skipped: Option<String>,
}

impl Found {
    pub fn nothing(from: &Position) -> Self {
        Self {
            events: Vec::new(),
            next: from.clone(),
            skipped: None,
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
        skipped: None,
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
        skipped: None,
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
        news: None,
        content: None,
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
        skipped: None,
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
        news: None,
        content: None,
    }
}

pub fn github_facts(
    trigger: &Trigger,
    bot: &Bot,
    runs: &[RunRecord],
    facts: &[GithubFact],
    from: &Position,
    now: u64,
) -> Found {
    let Some(kind) = trigger.fact_kind() else {
        return Found::nothing(from);
    };
    let mut watched: Vec<&GithubFact> = facts
        .iter()
        .filter(|fact| fact.kind == kind)
        .filter(|fact| trigger.watches(bot, Some(&fact.project)))
        .filter(|fact| fact.at >= trigger.watched_since(bot, &fact.project, runs))
        .collect();
    watched.sort_by_key(|fact| fact.seen_at);
    let events = watched
        .into_iter()
        .filter(|fact| from.is_new(&fact.key(), fact.seen_at))
        .filter(|fact| !is_unasked_fact_of(bot, fact, runs))
        .map(fact_event)
        .collect();
    let recorded = facts
        .iter()
        .filter(|fact| fact.kind == kind)
        .map(|fact| (fact.key(), fact.seen_at));
    Found {
        events,
        next: from.past(recorded, now),
        skipped: None,
    }
}

fn is_unasked_fact_of(bot: &Bot, fact: &GithubFact, runs: &[RunRecord]) -> bool {
    let (Some(_), Some(branch)) = (fact.number, fact.branch.as_deref()) else {
        return false;
    };
    let owner = runs
        .iter()
        .rev()
        .find(|run| {
            run.repo.as_ref() == Some(&fact.project)
                && run.branch == branch
                && run.started_at <= fact.at
        })
        .and_then(|run| run.bot.as_ref());
    is_unasked_work_of(bot, owner)
}

fn fact_event(fact: &GithubFact) -> TriggerEvent {
    TriggerEvent {
        key: fact.key(),
        at: fact.seen_at,
        project: Some(fact.project.clone()),
        name: fact.branch.clone().unwrap_or_default(),
        id: fact.number.map_or_else(String::new, |n| n.to_string()),
        stopped: None,
        link: Some(fact.url.clone()),
        news: Some(GithubNews {
            kind: fact.kind,
            result: fact.result,
        }),
        content: None,
    }
}

/// What a time trigger counts: one event when its time came since it last looked, however many
/// times were missed, and at most one for a local date.
pub struct ClockLook<'a> {
    pub trigger: &'a Trigger,
    pub bot: &'a Bot,
    pub chat_dir: &'a Path,
    pub runs: &'a [RunRecord],
    pub last_wake: Option<u64>,
    pub now: u64,
    pub offset_of: &'a dyn Fn(u64) -> i64,
}

impl ClockLook<'_> {
    pub fn came(&self, from: &Position) -> Found {
        let Some((at, weekdays)) = self.trigger.time() else {
            return Found::nothing(from);
        };
        let schedule = Schedule {
            at,
            weekdays,
            offset_of: self.offset_of,
        };
        let served = from.served_day();
        let due = schedule
            .latest(from.after, self.now)
            .filter(|due| served.is_none_or(|served| due.day > served || served > due.day + 1));
        let Some(due) = due else {
            return Found::nothing(from);
        };
        let key = format!("{CLOCK_KEY}{}", due.day);
        let words = schedule.words(due);
        let next = Position {
            after: from.after,
            seen: BTreeSet::from([key.clone()]),
        };
        let skipped = self.too_few_runs().map(|(ended, wanted)| {
            let id = &self.trigger.id;
            format!(
                "trigger {id} skipped its time, {words}: {ended} of {wanted} runs ended since its last wake"
            )
        });
        let event = TriggerEvent {
            key,
            at: due.at,
            project: None,
            name: words,
            id: self.trigger.id.clone(),
            stopped: None,
            link: None,
            news: None,
            content: None,
        };
        Found {
            events: skipped.is_none().then_some(event).into_iter().collect(),
            next,
            skipped,
        }
    }

    fn too_few_runs(&self) -> Option<(usize, u32)> {
        let wanted = self.trigger.min_runs()?.get();
        let since = self.last_wake.unwrap_or_default();
        let from = Position {
            after: since.max(self.trigger.since),
            seen: self.trigger.skip.iter().cloned().collect(),
        };
        let found = ended_runs(
            self.trigger,
            self.bot,
            self.chat_dir,
            self.runs,
            &from,
            self.now,
        );
        let ended = found.events.len();
        (ended < wanted as usize).then_some((ended, wanted))
    }
}

pub fn webhook_deliveries(
    trigger: &Trigger,
    deliveries: &[Delivery],
    from: &Position,
    now: u64,
) -> Found {
    if !trigger.reads_webhooks() {
        return Found::nothing(from);
    }
    let key_of = |id: &str| format!("{WEBHOOK_KEY}{id}");
    let mut events: Vec<TriggerEvent> = deliveries
        .iter()
        .filter(|delivery| from.is_new(&key_of(&delivery.id), delivery.seen_at))
        .map(|delivery| TriggerEvent {
            key: key_of(&delivery.id),
            at: delivery.at,
            project: None,
            name: String::new(),
            id: delivery.id.clone(),
            stopped: None,
            link: None,
            news: None,
            content: delivery.content.clone(),
        })
        .collect();
    events.sort_by_key(|event| event.at);
    let recorded = deliveries
        .iter()
        .map(|delivery| (key_of(&delivery.id), delivery.seen_at));
    Found {
        events,
        next: from.past(recorded, now),
        skipped: None,
    }
}

pub fn is_clock_event(event: &TriggerEvent) -> bool {
    event.key.starts_with(CLOCK_KEY)
}

pub fn is_webhook_event(event: &TriggerEvent) -> bool {
    event.key.starts_with(WEBHOOK_KEY)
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
        news: None,
        content: None,
    }
}

#[cfg(test)]
#[path = "bot_trigger_tests.rs"]
pub(crate) mod tests;
