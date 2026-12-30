use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::costs::ledger::RunRecord;
use crate::record_store::RecordStore;

const MERGES_FILE: &str = "merged-prs.json";
// lint-allow(hardcoded-limit): how long a merge stays known; an older one on GitHub's list is never new
pub const KEPT_SECS: u64 = 30 * 24 * 60 * 60;
// lint-allow(hardcoded-limit): a trigger on every project asks GitHub only about projects that were used lately
pub const RECENT_RUN_SECS: u64 = 30 * 24 * 60 * 60;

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
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        (&self.project, self.number, self.merged_at)
            == (&other.project, other.number, other.merged_at)
    }

    pub fn key(&self) -> String {
        format!("{}#{}", self.project.display(), self.number)
    }
}

pub struct MergeStore {
    store: RecordStore<Merge>,
}

impl MergeStore {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            store: RecordStore::new(state_dir.join(MERGES_FILE), KEPT_SECS),
        }
    }

    pub fn load(&self) -> Result<Vec<Merge>> {
        self.store.load()
    }

    pub(crate) fn record(&self, found: Vec<Merge>, now: u64) -> Result<Vec<Merge>> {
        self.store
            .record(found, now, Merge::is_same, |merge| merge.seen_at)
    }
}

pub fn recent_projects(runs: &[RunRecord], now: u64) -> Vec<PathBuf> {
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
