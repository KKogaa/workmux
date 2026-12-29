use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};

use crate::bot_store::{Bot, BotStore};
use crate::bot_trigger::{Projects, Trigger};
use crate::costs::ledger::{RunLedger, RunRecord};
use crate::git;
use crate::github::MergedPr;
use crate::util::write_atomic_durable;
use crate::xdg;

const MERGES_FILE: &str = "merged-prs.json";
// lint-allow(hardcoded-limit): how long a merge stays known; an older one on GitHub's list is never new
const KEPT_SECS: u64 = 30 * 24 * 60 * 60;
// lint-allow(hardcoded-limit): a trigger on every project asks GitHub only about projects that were used lately
const RECENT_RUN_SECS: u64 = 30 * 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merge {
    pub project: PathBuf,
    pub number: u64,
    pub url: String,
    pub branch: String,
    pub merged_at: u64,
    pub seen_at: u64,
}

impl Merge {
    fn is_same(&self, other: &Self) -> bool {
        (&self.project, self.number, self.merged_at)
            == (&other.project, other.number, other.merged_at)
    }

    pub fn key(&self) -> String {
        format!("{}#{}", self.project.display(), self.number)
    }
}

pub struct MergeStore {
    path: PathBuf,
}

impl MergeStore {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            path: state_dir.join(MERGES_FILE),
        }
    }

    pub fn load(&self) -> Result<Vec<Merge>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error).with_context(|| self.unreadable()),
        };
        serde_json::from_str(&text).with_context(|| self.unreadable())
    }

    fn record(&self, mut found: Vec<Merge>, now: u64) -> Result<Vec<Merge>> {
        if found.is_empty() {
            return Ok(found);
        }
        let _lock = self.lock()?;
        let mut known = self.load()?;
        found.retain(|merge| !known.iter().any(|old| old.is_same(merge)));
        if found.is_empty() {
            return Ok(found);
        }
        known.retain(|merge| now.saturating_sub(merge.seen_at) <= KEPT_SECS);
        known.extend(found.iter().cloned());
        write_atomic_durable(&self.path, &serde_json::to_vec(&known)?)?;
        Ok(found)
    }

    fn unreadable(&self) -> String {
        format!("Failed to read {}", self.path.display())
    }

    fn lock(&self) -> Result<Flock<File>> {
        let path = self.path.with_extension("json.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("Failed to open {}", path.display()))?;
        Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_, errno)| errno)
            .with_context(|| format!("Failed to lock {}", path.display()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedProject {
    pub root: PathBuf,
    pub since: u64,
}

pub struct MergeWatch {
    bots: BotStore,
    ledger: RunLedger,
    store: MergeStore,
    repo_keys: HashMap<PathBuf, PathBuf>,
}

impl MergeWatch {
    pub fn open_default() -> Result<Self> {
        let bots = BotStore::new(&xdg::state_dir()?);
        Ok(Self::new(bots, RunLedger::open_default()?))
    }

    pub fn new(bots: BotStore, ledger: RunLedger) -> Self {
        let store = MergeStore::new(bots.state_dir());
        Self {
            bots,
            ledger,
            store,
            repo_keys: HashMap::new(),
        }
    }

    pub fn projects(&mut self, now: u64) -> Result<HashMap<PathBuf, WatchedProject>> {
        let bots = self.bots.list()?.bots;
        let runs = if merge_triggers(&bots).any(|(_, trigger)| trigger.projects == Projects::All) {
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

    pub fn note(
        &self,
        project: &WatchedProject,
        merged: Vec<MergedPr>,
        now: u64,
    ) -> Result<Vec<Merge>> {
        let oldest = project.since.max(now.saturating_sub(KEPT_SECS));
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
        self.store.record(found, now)
    }
}

fn merge_triggers(bots: &[Bot]) -> impl Iterator<Item = (&Bot, &Trigger)> {
    bots.iter()
        .flat_map(|bot| bot.triggers.iter().map(move |trigger| (bot, trigger)))
        .filter(|(_, trigger)| trigger.reads_merges())
}

fn watched_projects(bots: &[Bot], runs: &[RunRecord], now: u64) -> BTreeMap<PathBuf, u64> {
    let all = recent_projects(runs, now);
    let mut watched = BTreeMap::new();
    merge_triggers(bots)
        .flat_map(|(bot, trigger)| {
            let repos = trigger.repos(bot).unwrap_or(&all);
            repos
                .iter()
                .map(move |repo| (repo, trigger.watched_since(bot, repo, runs)))
        })
        .for_each(|(repo, since)| {
            let first = watched.entry(repo.clone()).or_insert(since);
            *first = since.min(*first);
        });
    watched
}

fn recent_projects(runs: &[RunRecord], now: u64) -> Vec<PathBuf> {
    let oldest = now.saturating_sub(RECENT_RUN_SECS);
    let repos: BTreeSet<&PathBuf> = runs
        .iter()
        .filter(|run| last_used(run) >= oldest)
        .filter_map(|run| run.repo.as_ref())
        .collect();
    repos.into_iter().cloned().collect()
}

pub fn used_since(repo: &Path, runs: &[RunRecord]) -> Option<u64> {
    let mut uses: Vec<(u64, u64)> = runs
        .iter()
        .filter(|run| run.repo.as_deref() == Some(repo))
        .map(|run| (run.started_at, last_used(run)))
        .collect();
    uses.sort_unstable();
    let (first, last) = *uses.first()?;
    let (since, _) = uses
        .into_iter()
        .fold((first, last), |(since, last), (start, end)| {
            if start > last.saturating_add(RECENT_RUN_SECS) {
                (start, end)
            } else {
                (since, last.max(end))
            }
        });
    Some(since)
}

fn last_used(run: &RunRecord) -> u64 {
    run.ended_at.unwrap_or(run.started_at)
}

#[cfg(test)]
#[path = "merged_prs_tests.rs"]
pub(crate) mod tests;
