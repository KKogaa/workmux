use std::collections::HashMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wait_timeout::ChildExt;

// lint-allow(hardcoded-limit): existing PR cache TTL widened for web graph reuse
pub(super) const PR_TTL: Duration = Duration::from_secs(60);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

const LINKED_PRS_QUERY: &str = "\
query($owner:String!,$name:String!,$number:Int!){\
repository(owner:$owner,name:$name){\
issue(number:$number){\
closedByPullRequestsReferences(first:10,includeClosedPrs:true){\
nodes{\
number url state isDraft reviewDecision mergedAt closedAt \
commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){nodes{\
... on CheckRun{name status conclusion}\
... on StatusContext{context state}\
}}}}}}\
}}}}}";

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct CheckCounts {
    pub passing: u32,
    pub failing: u32,
    pub running: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_failing: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    Open,
    Merged,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PrView {
    pub number: u64,
    pub url: String,
    pub state: PrState,
    pub is_draft: bool,
    pub review_decision: Option<String>,
    pub merged_at: Option<String>,
    pub closed_at: Option<String>,
    pub checks: CheckCounts,
}

pub trait PrSource: Send + Sync {
    fn pr(&self, repo: &str, issue: u64, branches: &[String]) -> Option<PrView>;
}

#[derive(Default)]
struct Cache {
    by_branch: HashMap<(String, String), (Instant, Option<PrView>)>,
    by_issue: HashMap<(String, u64), (Instant, Option<PrView>)>,
}

#[derive(Default)]
pub struct GhPrs {
    cache: Mutex<Cache>,
}

impl GhPrs {
    fn lookup_at<FB, FI>(
        &self,
        repo: &str,
        issue: u64,
        branches: &[String],
        now: Instant,
        mut fetch_branch: FB,
        mut fetch_issue: FI,
    ) -> Option<PrView>
    where
        FB: FnMut(&str, &str) -> Option<PrView>,
        FI: FnMut(&str, u64) -> Option<PrView>,
    {
        for branch in branches {
            let key = (repo.to_string(), branch.clone());
            let cached = self
                .cache
                .lock()
                .ok()?
                .by_branch
                .get(&key)
                .cloned()
                .filter(|(at, _)| now.saturating_duration_since(*at) < PR_TTL);
            let pr = match cached {
                Some((_, pr)) => pr,
                None => {
                    let fetched = fetch_branch(repo, branch);
                    self.cache
                        .lock()
                        .ok()?
                        .by_branch
                        .insert(key, (now, fetched.clone()));
                    fetched
                }
            };
            if pr.is_some() {
                return pr;
            }
        }
        let key = (repo.to_string(), issue);
        let cached = self
            .cache
            .lock()
            .ok()?
            .by_issue
            .get(&key)
            .cloned()
            .filter(|(at, _)| now.saturating_duration_since(*at) < PR_TTL);
        if let Some((_, pr)) = cached {
            return pr;
        }
        let fetched = fetch_issue(repo, issue);
        self.cache
            .lock()
            .ok()?
            .by_issue
            .insert(key, (now, fetched.clone()));
        fetched
    }
}

impl PrSource for GhPrs {
    fn pr(&self, repo: &str, issue: u64, branches: &[String]) -> Option<PrView> {
        self.lookup_at(
            repo,
            issue,
            branches,
            Instant::now(),
            lookup_by_branch,
            lookup_by_issue,
        )
    }
}

fn run_gh(args: &[String]) -> Option<String> {
    let mut child = Command::new("gh")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let status = child.wait_timeout(LOOKUP_TIMEOUT).ok().flatten();
    if !status.is_some_and(|status| status.success()) {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let mut output = String::new();
    child.stdout.take()?.read_to_string(&mut output).ok()?;
    Some(output)
}

fn lookup_by_branch(repo: &str, branch: &str) -> Option<PrView> {
    let args = [
        "pr",
        "list",
        "-R",
        repo,
        "--head",
        branch,
        "--state",
        "all",
        "--limit",
        "5",
        "--json",
        "number,url,state,isDraft,reviewDecision,mergedAt,closedAt,statusCheckRollup",
    ]
    .map(str::to_string);
    let output = run_gh(&args)?;
    parse_branch_prs(&output)
}

fn lookup_by_issue(repo: &str, issue: u64) -> Option<PrView> {
    let (owner, name) = repo.split_once('/')?;
    let args = [
        "api".to_string(),
        "graphql".to_string(),
        "-f".to_string(),
        format!("query={LINKED_PRS_QUERY}"),
        "-f".to_string(),
        format!("owner={owner}"),
        "-f".to_string(),
        format!("name={name}"),
        "-F".to_string(),
        format!("number={issue}"),
    ];
    let output = run_gh(&args)?;
    parse_issue_prs(&output)
}

#[derive(Debug, Deserialize)]
struct RawCheck {
    #[serde(alias = "context")]
    name: Option<String>,
    #[serde(alias = "state")]
    status: Option<String>,
    conclusion: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawBranchPr {
    number: u64,
    url: String,
    state: String,
    is_draft: bool,
    review_decision: Option<String>,
    merged_at: Option<String>,
    closed_at: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<RawCheck>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawIssuePr {
    number: u64,
    url: String,
    state: String,
    is_draft: bool,
    review_decision: Option<String>,
    merged_at: Option<String>,
    closed_at: Option<String>,
    commits: Option<RawCommits>,
}

#[derive(Debug, Deserialize)]
struct RawCommits {
    nodes: Vec<RawCommitNode>,
}

#[derive(Debug, Deserialize)]
struct RawCommitNode {
    commit: RawCommit,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCommit {
    status_check_rollup: Option<RawRollup>,
}

#[derive(Debug, Deserialize)]
struct RawRollup {
    contexts: Option<RawContexts>,
}

#[derive(Debug, Deserialize)]
struct RawContexts {
    nodes: Vec<RawCheck>,
}

#[derive(Debug, Deserialize)]
struct GraphqlResponse {
    data: Option<GraphqlData>,
}

#[derive(Debug, Deserialize)]
struct GraphqlData {
    repository: Option<GraphqlRepo>,
}

#[derive(Debug, Deserialize)]
struct GraphqlRepo {
    issue: Option<GraphqlIssue>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlIssue {
    closed_by_pull_requests_references: Option<GraphqlPrConnection>,
}

#[derive(Debug, Deserialize)]
struct GraphqlPrConnection {
    nodes: Vec<RawIssuePr>,
}

fn parse_state(state: &str) -> PrState {
    match state {
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => PrState::Open,
    }
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.is_empty())
}

fn aggregate_checks(checks: &[RawCheck]) -> CheckCounts {
    let mut counts = CheckCounts::default();
    for check in checks {
        let status = check.status.as_deref().unwrap_or("");
        let conclusion = check.conclusion.as_deref().unwrap_or("");
        match (status, conclusion) {
            (_, "SUCCESS") | ("SUCCESS", _) => counts.passing += 1,
            (_, "FAILURE" | "CANCELLED" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED")
            | ("FAILURE" | "ERROR", _) => {
                counts.failing += 1;
                if counts.first_failing.is_none() {
                    counts.first_failing = non_empty(check.name.clone());
                }
            }
            (_, "NEUTRAL" | "SKIPPED") => {}
            ("IN_PROGRESS" | "QUEUED" | "PENDING" | "REQUESTED" | "WAITING", _) => {
                counts.running += 1;
            }
            _ => {}
        }
    }
    counts
}

fn state_rank(state: PrState) -> u8 {
    match state {
        PrState::Open => 2,
        PrState::Merged => 1,
        PrState::Closed => 0,
    }
}

fn pick_pr(prs: Vec<PrView>) -> Option<PrView> {
    prs.into_iter()
        .max_by_key(|pr| (state_rank(pr.state), pr.number))
}

fn parse_branch_prs(json: &str) -> Option<PrView> {
    let raw: Vec<RawBranchPr> = serde_json::from_str(json).ok()?;
    let prs = raw
        .into_iter()
        .map(|pr| PrView {
            number: pr.number,
            url: pr.url,
            state: parse_state(&pr.state),
            is_draft: pr.is_draft,
            review_decision: non_empty(pr.review_decision),
            merged_at: non_empty(pr.merged_at),
            closed_at: non_empty(pr.closed_at),
            checks: aggregate_checks(pr.status_check_rollup.as_deref().unwrap_or(&[])),
        })
        .collect();
    pick_pr(prs)
}

fn parse_issue_prs(json: &str) -> Option<PrView> {
    let response: GraphqlResponse = serde_json::from_str(json).ok()?;
    let nodes = response
        .data?
        .repository?
        .issue?
        .closed_by_pull_requests_references?
        .nodes;
    let prs = nodes
        .into_iter()
        .map(|pr| {
            let checks = pr
                .commits
                .and_then(|c| c.nodes.into_iter().next())
                .and_then(|n| n.commit.status_check_rollup)
                .and_then(|r| r.contexts)
                .map(|c| c.nodes)
                .unwrap_or_default();
            PrView {
                number: pr.number,
                url: pr.url,
                state: parse_state(&pr.state),
                is_draft: pr.is_draft,
                review_decision: non_empty(pr.review_decision),
                merged_at: non_empty(pr.merged_at),
                closed_at: non_empty(pr.closed_at),
                checks: aggregate_checks(&checks),
            }
        })
        .collect();
    pick_pr(prs)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn sample_pr(number: u64, state: PrState) -> PrView {
        PrView {
            number,
            url: format!("https://github.com/o/r/pull/{number}"),
            state,
            is_draft: false,
            review_decision: None,
            merged_at: None,
            closed_at: None,
            checks: CheckCounts::default(),
        }
    }

    #[test]
    fn checks_count_passing_failing_running_and_name_first_failure() {
        let checks = [
            RawCheck {
                name: Some("lint".to_string()),
                status: Some("COMPLETED".to_string()),
                conclusion: Some("SUCCESS".to_string()),
            },
            RawCheck {
                name: Some("unit-tests".to_string()),
                status: Some("COMPLETED".to_string()),
                conclusion: Some("FAILURE".to_string()),
            },
            RawCheck {
                name: Some("ci/legacy".to_string()),
                status: Some("FAILURE".to_string()),
                conclusion: None,
            },
            RawCheck {
                name: Some("build".to_string()),
                status: Some("IN_PROGRESS".to_string()),
                conclusion: None,
            },
            RawCheck {
                name: Some("skip".to_string()),
                status: Some("COMPLETED".to_string()),
                conclusion: Some("SKIPPED".to_string()),
            },
        ];

        assert_eq!(
            aggregate_checks(&checks),
            CheckCounts {
                passing: 1,
                failing: 2,
                running: 1,
                first_failing: Some("unit-tests".to_string()),
            }
        );
    }

    #[test]
    fn picks_open_then_merged_then_closed_and_newest_number() {
        let closed = sample_pr(30, PrState::Closed);
        let merged = sample_pr(20, PrState::Merged);
        let open_old = sample_pr(10, PrState::Open);
        let open_new = sample_pr(15, PrState::Open);

        assert_eq!(pick_pr(vec![closed.clone(), merged.clone()]), Some(merged));
        assert_eq!(
            pick_pr(vec![closed, open_old, open_new.clone()]),
            Some(open_new)
        );
    }

    #[test]
    fn parses_branch_pr_list_with_checks_and_review_decision() {
        let json = r#"[
            {
                "number": 42,
                "url": "https://github.com/o/r/pull/42",
                "state": "OPEN",
                "isDraft": true,
                "reviewDecision": "CHANGES_REQUESTED",
                "mergedAt": null,
                "closedAt": null,
                "statusCheckRollup": [
                    {"name": "clippy", "status": "COMPLETED", "conclusion": "SUCCESS"},
                    {"context": "deploy", "state": "ERROR"}
                ]
            }
        ]"#;

        assert_eq!(
            parse_branch_prs(json),
            Some(PrView {
                number: 42,
                url: "https://github.com/o/r/pull/42".to_string(),
                state: PrState::Open,
                is_draft: true,
                review_decision: Some("CHANGES_REQUESTED".to_string()),
                merged_at: None,
                closed_at: None,
                checks: CheckCounts {
                    passing: 1,
                    failing: 1,
                    running: 0,
                    first_failing: Some("deploy".to_string()),
                },
            })
        );
    }

    #[test]
    fn parses_graphql_linked_pr_with_missing_rollup() {
        let json = r#"{
            "data": {
                "repository": {
                    "issue": {
                        "closedByPullRequestsReferences": {
                            "nodes": [
                                {
                                    "number": 134,
                                    "url": "https://github.com/o/r/pull/134",
                                    "state": "MERGED",
                                    "isDraft": false,
                                    "reviewDecision": "",
                                    "mergedAt": "2026-12-20T17:29:46Z",
                                    "closedAt": "2026-12-20T17:29:46Z",
                                    "commits": {"nodes": [{"commit": {"statusCheckRollup": null}}]}
                                }
                            ]
                        }
                    }
                }
            }
        }"#;

        assert_eq!(
            parse_issue_prs(json),
            Some(PrView {
                number: 134,
                url: "https://github.com/o/r/pull/134".to_string(),
                state: PrState::Merged,
                is_draft: false,
                review_decision: None,
                merged_at: Some("2026-12-20T17:29:46Z".to_string()),
                closed_at: Some("2026-12-20T17:29:46Z".to_string()),
                checks: CheckCounts::default(),
            })
        );
    }

    #[test]
    fn caches_branch_and_issue_lookups_for_sixty_seconds() {
        let prs = GhPrs::default();
        let branch_calls = Cell::new(0);
        let issue_calls = Cell::new(0);
        let start = Instant::now();
        let branches = vec!["feat/131-web-pr-state".to_string()];

        let first = prs.lookup_at(
            "o/r",
            131,
            &branches,
            start,
            |_, _| {
                branch_calls.set(branch_calls.get() + 1);
                None
            },
            |_, _| {
                issue_calls.set(issue_calls.get() + 1);
                Some(sample_pr(145, PrState::Open))
            },
        );
        assert_eq!(first.map(|pr| pr.number), Some(145));
        assert_eq!((branch_calls.get(), issue_calls.get()), (1, 1));

        let cached = prs.lookup_at(
            "o/r",
            131,
            &branches,
            start + Duration::from_secs(59),
            |_, _| {
                branch_calls.set(branch_calls.get() + 1);
                Some(sample_pr(999, PrState::Open))
            },
            |_, _| {
                issue_calls.set(issue_calls.get() + 1);
                None
            },
        );
        assert_eq!(cached.map(|pr| pr.number), Some(145));
        assert_eq!((branch_calls.get(), issue_calls.get()), (1, 1));

        let refreshed = prs.lookup_at(
            "o/r",
            131,
            &branches,
            start + PR_TTL,
            |_, _| {
                branch_calls.set(branch_calls.get() + 1);
                Some(sample_pr(146, PrState::Open))
            },
            |_, _| {
                issue_calls.set(issue_calls.get() + 1);
                None
            },
        );
        assert_eq!(refreshed.map(|pr| pr.number), Some(146));
        assert_eq!((branch_calls.get(), issue_calls.get()), (2, 1));
    }
}
