use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::git;
use crate::github::{BranchQueryRequest, CheckState, CheckSummary, list_branch_summaries_batch};

use super::App;
use super::types::AppEvent;

const PR_FETCH_INTERVAL: Duration = Duration::from_secs(120);
const PENDING_CHECKS_FETCH_INTERVAL: Duration = Duration::from_secs(30);

type PrRequests = HashMap<PathBuf, (PathBuf, Vec<String>)>;

fn pr_fetch_interval(
    requests: &PrRequests,
    check_statuses: &HashMap<PathBuf, HashMap<String, CheckSummary>>,
) -> Duration {
    let has_pending_checks = requests.iter().any(|(repo_key, (_, branches))| {
        check_statuses.get(repo_key).is_some_and(|checks| {
            branches
                .iter()
                .filter_map(|branch| checks.get(branch))
                .any(|summary| matches!(summary.state, CheckState::Pending { .. }))
        })
    });
    if has_pending_checks {
        PENDING_CHECKS_FETCH_INTERVAL
    } else {
        PR_FETCH_INTERVAL
    }
}

fn group_pr_requests<'a>(
    requests: impl IntoIterator<Item = (&'a PathBuf, &'a PathBuf, &'a str)>,
) -> PrRequests {
    let mut grouped = PrRequests::new();
    for (key, path, branch) in requests {
        let (_, branches) = grouped
            .entry(key.clone())
            .or_insert_with(|| (path.clone(), Vec::new()));
        branches.push(branch.to_string());
    }
    for (_, branches) in grouped.values_mut() {
        branches.sort();
        branches.dedup();
    }
    grouped
}

impl App {
    pub(super) fn spawn_git_status_fetch(&self) {
        if self
            .is_git_fetching
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let tx = self.event_tx.clone();
        let is_fetching = self.is_git_fetching.clone();
        let main_branch = self.config.main_branch.clone();
        let mut paths: Vec<PathBuf> = self
            .all_agents
            .iter()
            .filter(|a| a.remote.is_none())
            .map(|a| a.path.clone())
            .collect();
        for wt in &self.worktrees {
            if !paths.contains(&wt.path) {
                paths.push(wt.path.clone());
            }
        }

        std::thread::spawn(move || {
            struct ResetFlag(Arc<AtomicBool>);
            impl Drop for ResetFlag {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let _reset = ResetFlag(is_fetching);

            for path in paths {
                let status = git::get_git_status(&path, main_branch.as_deref());
                let _ = tx.send(AppEvent::GitStatus(path, status));
            }
        });
    }

    fn pr_requests(&self) -> PrRequests {
        let worktree_requests = self
            .all_worktrees
            .iter()
            .map(|wt| (&wt.repo_key, &wt.path, wt.branch.as_str()));
        let agent_requests = self.all_agents.iter().filter_map(|agent| {
            let branch = self.git_statuses.get(&agent.path)?.branch.as_deref()?;
            let key = self.repo_keys.get(&agent.path)?;
            Some((key, &agent.path, branch))
        });
        group_pr_requests(worktree_requests.chain(agent_requests))
    }

    pub(super) fn maybe_spawn_pr_status_fetch(&mut self) {
        let requests = self.pr_requests();
        let interval = pr_fetch_interval(&requests, &self.check_statuses);
        if self
            .last_pr_fetch
            .is_none_or(|fetched_at| fetched_at.elapsed() >= interval)
            && self.spawn_pr_status_fetch(requests)
        {
            self.last_pr_fetch = Some(Instant::now());
        }
    }

    fn spawn_pr_status_fetch(&self, repo_branches: PrRequests) -> bool {
        if self
            .is_pr_fetching
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }

        if repo_branches.is_empty() {
            self.is_pr_fetching.store(false, Ordering::SeqCst);
            return false;
        }

        let tx = self.event_tx.clone();
        let is_fetching = self.is_pr_fetching.clone();

        std::thread::spawn(move || {
            struct ResetFlag(Arc<AtomicBool>);
            impl Drop for ResetFlag {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let _reset = ResetFlag(is_fetching);

            let requests = repo_branches
                .into_iter()
                .map(|(repo_key, (repo_root, branches))| BranchQueryRequest {
                    repo_key,
                    repo_root,
                    branches,
                    wanted: Default::default(),
                })
                .collect();
            for (repo_key, outcome) in list_branch_summaries_batch(requests) {
                let _ = tx.send(AppEvent::GithubStatus(repo_key, outcome));
            }
        });

        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_use_stable_keys_and_checkout_paths_without_main_rows() {
        let key = PathBuf::from("/project/.git");
        let first = PathBuf::from("/project/worktrees/branch-1");
        let second = PathBuf::from("/project/worktrees/branch-2");
        let agent = second.join("src");
        let grouped = group_pr_requests([
            (&key, &first, "branch-1"),
            (&key, &second, "branch-2"),
            (&key, &agent, "branch-2"),
        ]);
        assert_eq!(grouped.len(), 1);
        assert_eq!(
            grouped[&key],
            (first, vec!["branch-1".into(), "branch-2".into()])
        );
        let refreshed = group_pr_requests([(&key, &second, "branch-2")]);
        assert_eq!(refreshed[&key], (second, vec!["branch-2".into()]));
    }

    #[test]
    fn interval_follows_pending_checks_of_requested_branches() {
        let key = PathBuf::from("/project/.git");
        let checks_with = |branch: &str, state| {
            HashMap::from([(
                key.clone(),
                HashMap::from([(branch.to_string(), CheckSummary { state, meta: None })]),
            )])
        };
        let pending = || CheckState::Pending {
            passed: 0,
            total: 1,
        };
        let requests = group_pr_requests([(&key, &key, "feature")]);

        for (checks, expected_secs) in [
            (HashMap::new(), 120),
            (checks_with("feature", CheckState::Success), 120),
            (checks_with("removed", pending()), 120),
            (checks_with("feature", pending()), 30),
        ] {
            assert_eq!(
                pr_fetch_interval(&requests, &checks),
                Duration::from_secs(expected_secs)
            );
        }
    }

    #[test]
    fn same_named_repositories_have_separate_requests() {
        let key_a = PathBuf::from("/a/project/.git");
        let key_b = PathBuf::from("/b/project/.git");
        let checkout_a = PathBuf::from("/a/project/worktrees/feature");
        let checkout_b = PathBuf::from("/b/project/worktrees/feature");
        let grouped = group_pr_requests([
            (&key_a, &checkout_a, "feature"),
            (&key_b, &checkout_b, "feature"),
        ]);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[&key_a].0, checkout_a);
        assert_eq!(grouped[&key_b].0, checkout_b);
    }
}
