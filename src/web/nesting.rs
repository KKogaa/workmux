use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;
use wait_timeout::ChildExt;

use super::agents::AgentCard;
use super::pr::{PrSource, PrView};
use crate::command::foreman_store::InFlight;

const FOUND_TTL: Duration = Duration::from_secs(600);
const MISSED_TTL: Duration = Duration::from_secs(60);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize, Debug, PartialEq)]
pub struct ItemView {
    pub item: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub started_at: String,
    pub orchestrator: Option<String>,
    pub workers: Vec<String>,
    pub pr: Option<PrView>,
}

pub trait TitleSource: Send + Sync {
    fn title(&self, repo: &str, issue: u64) -> Option<String>;
}

type Seen = HashMap<(String, u64), (Instant, Option<String>)>;

#[derive(Default)]
pub struct GhTitles {
    seen: Mutex<Seen>,
}

impl GhTitles {
    fn lookup(repo: &str, issue: u64) -> Option<String> {
        let mut child = std::process::Command::new("gh")
            .args(["issue", "view", &issue.to_string(), "-R", repo])
            .args(["--json", "title", "--jq", ".title"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let status = child.wait_timeout(LOOKUP_TIMEOUT).ok().flatten();
        if !status.is_some_and(|status| status.success()) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        let mut title = String::new();
        std::io::Read::read_to_string(&mut child.stdout.take()?, &mut title).ok()?;
        let title = title.trim().to_string();
        (!title.is_empty()).then_some(title)
    }
}

impl TitleSource for GhTitles {
    fn title(&self, repo: &str, issue: u64) -> Option<String> {
        let key = (repo.to_string(), issue);
        let known = self.seen.lock().ok()?.get(&key).cloned();
        if let Some((at, title)) = known {
            let ttl = if title.is_some() {
                FOUND_TTL
            } else {
                MISSED_TTL
            };
            if at.elapsed() < ttl {
                return title;
            }
        }
        let title = Self::lookup(repo, issue);
        self.seen
            .lock()
            .ok()?
            .insert(key, (Instant::now(), title.clone()));
        title
    }
}

#[derive(Debug, PartialEq)]
pub struct WorkerRun {
    pub worktree: String,
    pub branch: String,
}

pub(super) fn issue_of_branch(branch: &str) -> Option<u64> {
    let (kind, rest) = branch.split_once(['/', '-'])?;
    if kind.is_empty() || !kind.bytes().all(|b| b.is_ascii_lowercase()) {
        return None;
    }
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let after = rest[digits.len()..].chars().next();
    (after == Some('-') || after.is_none())
        .then(|| digits.parse().ok())
        .flatten()
}

fn split_item(item: &str) -> Option<(&str, u64)> {
    let (repo, number) = item.rsplit_once('#')?;
    Some((repo, number.parse().ok()?))
}

pub fn read_runs(path: &Path) -> Vec<WorkerRun> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|fact| fact["type"] == "start")
        .filter_map(|fact| {
            let dir = PathBuf::from(fact["worktree_path"].as_str()?);
            Some(WorkerRun {
                worktree: dir.file_name()?.to_string_lossy().into_owned(),
                branch: fact["branch"].as_str()?.to_string(),
            })
        })
        .collect()
}

fn branch_of_worker(agent: &AgentCard, runs: &[WorkerRun]) -> Option<String> {
    runs.iter()
        .rev()
        .find(|run| run.worktree == agent.worktree)
        .map(|run| run.branch.clone())
}

fn issue_of_worker(agent: &AgentCard, runs: &[WorkerRun]) -> Option<u64> {
    branch_of_worker(agent, runs)
        .and_then(|branch| issue_of_branch(&branch))
        .or_else(|| issue_of_branch(&agent.worktree))
}

fn repo_name(repo: &str) -> &str {
    repo.rsplit('/').next().unwrap_or(repo)
}

pub fn items(
    in_flight: &[InFlight],
    agents: &[AgentCard],
    runs: &[WorkerRun],
    titles: &dyn TitleSource,
    prs: &dyn PrSource,
) -> Vec<ItemView> {
    let mut views: Vec<(ItemView, Vec<String>)> = in_flight
        .iter()
        .map(|flight| {
            let parsed = split_item(&flight.item);
            let orchestrator = agents
                .iter()
                .find(|agent| agent.pane_id == flight.pane_id)
                .map(|agent| agent.pane_id.clone());
            (
                ItemView {
                    item: flight.item.clone(),
                    url: parsed
                        .map(|(repo, issue)| format!("https://github.com/{repo}/issues/{issue}")),
                    title: parsed.and_then(|(repo, issue)| titles.title(repo, issue)),
                    started_at: flight.started_at.clone(),
                    orchestrator,
                    workers: Vec::new(),
                    pr: None,
                },
                Vec::new(),
            )
        })
        .collect();
    for agent in agents {
        let taken = views
            .iter()
            .any(|(view, _)| view.orchestrator.as_deref() == Some(agent.pane_id.as_str()));
        let Some(issue) = issue_of_worker(agent, runs).filter(|_| !taken) else {
            continue;
        };
        let owner = views.iter_mut().find(|(view, _)| {
            split_item(&view.item)
                .is_some_and(|(repo, number)| number == issue && repo_name(repo) == agent.project)
        });
        if let Some((view, branches)) = owner {
            view.workers.push(agent.pane_id.clone());
            if let Some(branch) = branch_of_worker(agent, runs)
                && !branches.contains(&branch)
            {
                branches.push(branch);
            }
        }
    }
    views
        .into_iter()
        .map(|(mut view, branches)| {
            view.pr =
                split_item(&view.item).and_then(|(repo, issue)| prs.pr(repo, issue, &branches));
            view
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Titles;

    impl TitleSource for Titles {
        fn title(&self, _repo: &str, issue: u64) -> Option<String> {
            (issue != 99).then(|| format!("title {issue}"))
        }
    }

    struct NoPrs;

    impl PrSource for NoPrs {
        fn pr(&self, _repo: &str, _issue: u64, _branches: &[String]) -> Option<PrView> {
            None
        }
    }

    fn agent(pane: &str, project: &str, worktree: &str) -> AgentCard {
        AgentCard {
            pane_id: pane.to_string(),
            project: project.to_string(),
            worktree: worktree.to_string(),
            session: "s".to_string(),
            window_name: format!("wm-{worktree}"),
            agent_kind: None,
            status: "working",
            stale: false,
            elapsed_secs: None,
            title: None,
            role: None,
            item: None,
            runtime: None,
            summary: None,
            waiting_reason: None,
            codemaxxing: false,
            remote_name: None,
            can_send_keys: true,
        }
    }

    fn flight(item: &str, pane: &str) -> InFlight {
        InFlight {
            item: item.to_string(),
            pane_id: pane.to_string(),
            started_at: "2026-01-01T00:00:00Z".to_string(),
            ..InFlight::default()
        }
    }

    #[test]
    fn branch_names_carry_the_issue_after_the_type() {
        assert_eq!(issue_of_branch("feat/127-web-panel"), Some(127));
        assert_eq!(issue_of_branch("fix-8-crash"), Some(8));
        assert_eq!(issue_of_branch("feat/127"), Some(127));
        assert_eq!(issue_of_branch("feat/1270x"), None);
        assert_eq!(issue_of_branch("main"), None);
        assert_eq!(issue_of_branch("feat/web-127-panel"), None);
        assert_eq!(issue_of_branch("2026-127-x"), None);
    }

    #[test]
    fn an_item_links_to_its_issue_with_a_title() {
        let shown = items(&[flight("o/r#8", "%2")], &[], &[], &Titles, &NoPrs);

        assert_eq!(
            shown[0].url.as_deref(),
            Some("https://github.com/o/r/issues/8")
        );
        assert_eq!(shown[0].title.as_deref(), Some("title 8"));
        assert_eq!(shown[0].orchestrator, None);
    }

    #[test]
    fn the_orchestrator_and_workers_nest_under_their_item() {
        let agents = [
            agent("%2", "r", "orchestrator-foreman-1"),
            agent("%3", "r", "feat-8-thing"),
            agent("%4", "r", "fix-9-other"),
        ];
        let shown = items(
            &[flight("o/r#8", "%2"), flight("o/r#9", "%7")],
            &agents,
            &[],
            &Titles,
            &NoPrs,
        );

        assert_eq!(shown[0].orchestrator.as_deref(), Some("%2"));
        assert_eq!(shown[0].workers, ["%3"]);
        assert_eq!(shown[1].orchestrator, None);
        assert_eq!(shown[1].workers, ["%4"]);
    }

    #[test]
    fn a_worker_without_a_link_or_of_another_repo_is_not_placed() {
        let agents = [
            agent("%3", "r", "scratch"),
            agent("%4", "elsewhere", "feat-8-thing"),
            agent("%5", "r", "feat-77-unlisted"),
        ];

        let shown = items(&[flight("o/r#8", "%2")], &agents, &[], &Titles, &NoPrs);

        assert!(shown[0].workers.is_empty());
    }

    #[test]
    fn the_worker_record_names_the_item_when_the_folder_does_not() {
        let agents = [agent("%3", "r", "custom-folder")];
        let runs = [WorkerRun {
            worktree: "custom-folder".to_string(),
            branch: "feat/8-thing".to_string(),
        }];

        let shown = items(&[flight("o/r#8", "%2")], &agents, &runs, &Titles, &NoPrs);

        assert_eq!(shown[0].workers, ["%3"]);
    }

    #[test]
    fn a_missing_title_leaves_the_item_listed() {
        let shown = items(&[flight("o/r#99", "%2")], &[], &[], &Titles, &NoPrs);

        assert_eq!(shown[0].title, None);
        assert_eq!(shown[0].item, "o/r#99");
    }

    #[test]
    fn run_facts_give_worktree_and_branch_of_each_start() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("run-facts.jsonl");
        std::fs::write(
            &path,
            concat!(
                "{\"type\":\"start\",\"branch\":\"feat/8-x\",\"worktree_path\":\"/w/feat-8-x\"}\n",
                "{\"type\":\"end\",\"branch\":\"feat/9-y\"}\n",
                "not json\n"
            ),
        )
        .unwrap();

        assert_eq!(
            read_runs(&path),
            [WorkerRun {
                worktree: "feat-8-x".to_string(),
                branch: "feat/8-x".to_string()
            }]
        );
    }

    #[test]
    fn pr_lookup_receives_the_worker_branches_for_each_item() {
        use std::sync::Mutex;

        struct RecordingPrs(Mutex<Vec<(String, u64, Vec<String>)>>);

        impl PrSource for RecordingPrs {
            fn pr(&self, repo: &str, issue: u64, branches: &[String]) -> Option<PrView> {
                self.0
                    .lock()
                    .unwrap()
                    .push((repo.to_string(), issue, branches.to_vec()));
                None
            }
        }

        let agents = [agent("%3", "r", "custom-folder")];
        let runs = [WorkerRun {
            worktree: "custom-folder".to_string(),
            branch: "feat/8-thing".to_string(),
        }];
        let prs = RecordingPrs(Mutex::default());

        items(&[flight("o/r#8", "%2")], &agents, &runs, &Titles, &prs);

        assert_eq!(
            *prs.0.lock().unwrap(),
            [("o/r".to_string(), 8, vec!["feat/8-thing".to_string()])]
        );
    }
}
