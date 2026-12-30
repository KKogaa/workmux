use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::bot_store::{Bot, BotStore};
use crate::bot_trigger::{Projects, Trigger};
use crate::costs::ledger::{RunLedger, RunRecord};
use crate::git;
use crate::github::MergedPr;
use crate::merged_prs::{KEPT_SECS, Merge, MergeStore, recent_projects};
use crate::record_store::RecordStore;
use crate::xdg;

const FACTS_FILE: &str = "github-events.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FactKind {
    CiFailed,
    PrOpened,
    PrReviewed,
    IssueAssigned,
}

impl FactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CiFailed => "ci-failed",
            Self::PrOpened => "pr-opened",
            Self::PrReviewed => "pr-reviewed",
            Self::IssueAssigned => "issue-assigned",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewResult {
    Approved,
    ChangesRequested,
    Commented,
}

impl ReviewResult {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::ChangesRequested => "changes-requested",
            Self::Commented => "commented",
        }
    }

    pub fn words(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::ChangesRequested => "changes requested",
            Self::Commented => "commented",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Wanted {
    Merged,
    Fact(FactKind),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubFact {
    pub project: PathBuf,
    pub kind: FactKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub url: String,
    pub at: u64,
    pub seen_at: u64,
    pub mark: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ReviewResult>,
}

impl GithubFact {
    pub fn key(&self) -> String {
        match self.number {
            Some(number) => format!(
                "{}:{}:{number}:{}",
                self.kind.as_str(),
                self.project.display(),
                self.mark
            ),
            None => format!(
                "{}:{}:branch:{}:{}",
                self.kind.as_str(),
                self.project.display(),
                self.branch.as_deref().unwrap_or_default(),
                self.mark
            ),
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFact {
    pub kind: FactKind,
    pub number: Option<u64>,
    pub branch: Option<String>,
    pub url: String,
    pub at: u64,
    pub mark: String,
    pub result: Option<ReviewResult>,
}

pub struct FactStore {
    store: RecordStore<GithubFact>,
}

impl FactStore {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            store: RecordStore::new(state_dir.join(FACTS_FILE), KEPT_SECS),
        }
    }

    pub fn load(&self) -> Result<Vec<GithubFact>> {
        self.store.load()
    }

    pub fn known_review_marks(&self) -> Result<BTreeSet<String>> {
        Ok(self
            .load()?
            .into_iter()
            .filter(|fact| fact.kind == FactKind::PrReviewed)
            .map(|fact| fact.mark)
            .collect())
    }

    pub fn record(&self, found: Vec<GithubFact>, now: u64) -> Result<Vec<GithubFact>> {
        self.store
            .record(found, now, GithubFact::is_same, |fact| fact.seen_at)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedProject {
    pub root: PathBuf,
    pub since: BTreeMap<Wanted, u64>,
}

impl WatchedProject {
    pub fn wanted(&self) -> BTreeSet<Wanted> {
        self.since.keys().copied().collect()
    }
}

pub struct GithubWatch {
    bots: BotStore,
    ledger: RunLedger,
    merges: MergeStore,
    facts: FactStore,
    repo_keys: HashMap<PathBuf, PathBuf>,
}

impl GithubWatch {
    pub fn open_default() -> Result<Self> {
        let bots = BotStore::new(&xdg::state_dir()?);
        Ok(Self::new(bots, RunLedger::open_default()?))
    }

    pub fn new(bots: BotStore, ledger: RunLedger) -> Self {
        let merges = MergeStore::new(bots.state_dir());
        let facts = FactStore::new(bots.state_dir());
        Self {
            bots,
            ledger,
            merges,
            facts,
            repo_keys: HashMap::new(),
        }
    }

    pub fn projects(&mut self, now: u64) -> Result<HashMap<PathBuf, WatchedProject>> {
        let bots = self.bots.list()?.bots;
        let runs = if github_triggers(&bots).any(|(_, trigger)| trigger.projects == Projects::All) {
            self.ledger.load()?
        } else {
            Default::default()
        };
        Ok(watched_projects(&bots, &runs, now)
            .into_iter()
            .filter_map(|(root, since)| {
                Some((self.repo_key(&root)?, WatchedProject { root, since }))
            })
            .collect())
    }

    fn repo_key(&mut self, root: &Path) -> Option<PathBuf> {
        if let Some(key) = self.repo_keys.get(root) {
            return Some(key.clone());
        }
        let key = git::get_repository_key_in(Some(root)).ok()?;
        self.repo_keys.insert(root.to_path_buf(), key.clone());
        Some(key)
    }

    pub fn note_merges(
        &self,
        project: &WatchedProject,
        merged: Vec<MergedPr>,
        now: u64,
    ) -> Result<Vec<Merge>> {
        let Some(&since) = project.since.get(&Wanted::Merged) else {
            return Ok(Vec::new());
        };
        let oldest = since.max(now.saturating_sub(KEPT_SECS));
        let found = merged
            .into_iter()
            .filter(|pr| pr.merged_at >= oldest)
            .map(|pr| Merge {
                project: project.root.clone(),
                number: pr.number,
                url: pr.url,
                branch: pr.branch,
                merged_at: pr.merged_at,
                seen_at: now.max(pr.merged_at),
            })
            .collect();
        self.merges.record(found, now)
    }

    pub fn known_review_marks(&self) -> Result<BTreeSet<String>> {
        self.facts.known_review_marks()
    }

    pub fn note_facts(
        &self,
        project: &WatchedProject,
        facts: Vec<FoundFact>,
        now: u64,
    ) -> Result<Vec<GithubFact>> {
        let min_kept = now.saturating_sub(KEPT_SECS);
        let found = facts
            .into_iter()
            .filter(|fact| {
                project
                    .since
                    .get(&Wanted::Fact(fact.kind))
                    .is_some_and(|&since| fact.at >= since.max(min_kept))
            })
            .map(|fact| GithubFact {
                project: project.root.clone(),
                kind: fact.kind,
                number: fact.number,
                branch: fact.branch,
                url: fact.url,
                at: fact.at,
                seen_at: now.max(fact.at),
                mark: fact.mark,
                result: fact.result,
            })
            .collect();
        self.facts.record(found, now)
    }
}

fn github_triggers(bots: &[Bot]) -> impl Iterator<Item = (&Bot, &Trigger)> {
    bots.iter()
        .flat_map(|bot| bot.triggers.iter().map(move |trigger| (bot, trigger)))
        .filter(|(_, trigger)| trigger.wanted_github().is_some())
}

fn watched_projects(
    bots: &[Bot],
    runs: &[RunRecord],
    now: u64,
) -> BTreeMap<PathBuf, BTreeMap<Wanted, u64>> {
    let all = recent_projects(runs, now);
    let mut watched: BTreeMap<PathBuf, BTreeMap<Wanted, u64>> = BTreeMap::new();
    for (bot, trigger) in github_triggers(bots) {
        record_trigger_projects(&mut watched, bot, trigger, &all, runs);
    }
    watched
}

fn record_trigger_projects(
    watched: &mut BTreeMap<PathBuf, BTreeMap<Wanted, u64>>,
    bot: &Bot,
    trigger: &Trigger,
    all: &[PathBuf],
    runs: &[RunRecord],
) {
    let Some(wanted) = trigger.wanted_github() else {
        return;
    };
    let repos = trigger.repos(bot).unwrap_or(all);
    for repo in repos {
        let since = trigger.watched_since(bot, repo, runs);
        let entry = watched.entry(repo.clone()).or_default();
        let first = entry.entry(wanted).or_insert(since);
        *first = since.min(*first);
    }
}

#[cfg(test)]
#[path = "github_facts_tests.rs"]
pub(crate) mod tests;
