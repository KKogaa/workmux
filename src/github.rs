use anyhow::{Context, Result, anyhow};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

use crate::github_facts::{FactKind, FoundFact, ReviewResult, Wanted};
use crate::util::write_atomic;

#[derive(Debug, Deserialize)]
pub struct PrDetails {
    #[serde(rename = "headRefName")]
    pub head_ref_name: String,
    #[serde(rename = "baseRefName")]
    pub base_ref_name: String,
    #[serde(rename = "headRepositoryOwner")]
    pub head_repository_owner: RepositoryOwner,
    pub state: String,
    #[serde(rename = "isDraft")]
    pub is_draft: bool,
    pub title: String,
    pub author: Author,
}

#[derive(Debug, Deserialize)]
pub struct RepositoryOwner {
    pub login: String,
}

#[derive(Debug, Deserialize)]
pub struct Author {
    pub login: String,
}

impl PrDetails {
    pub fn is_fork(&self, current_repo_owner: &str) -> bool {
        self.head_repository_owner.login != current_repo_owner
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum CheckState {
    Success,
    Failure { passed: u32, total: u32 },
    Pending { passed: u32, total: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClosingIssue {
    pub number: u32,
    pub repository: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PrSummary {
    pub number: u32,
    pub title: String,
    pub state: String,
    #[serde(rename = "isDraft")]
    pub is_draft: bool,
    #[serde(default)]
    pub checks: Option<CheckState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_meta: Option<CheckMeta>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closing_issues: Vec<ClosingIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct CheckMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failing_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CheckSummary {
    pub state: CheckState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<CheckMeta>,
}

impl CheckSummary {
    pub fn should_display_for_branch(&self, branch: &str) -> bool {
        !matches!(branch, "main" | "master") || matches!(self.state, CheckState::Failure { .. })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BranchSummary {
    pub pr: Option<PrSummary>,
    pub checks: Option<CheckSummary>,
}

pub struct BranchQueryRequest {
    pub repo_key: PathBuf,
    pub repo_root: PathBuf,
    pub branches: Vec<String>,
    pub wanted: BTreeSet<Wanted>,
}

pub struct BranchQueryOutcome {
    pub requested: HashSet<String>,
    pub answered: HashMap<String, BranchSummary>,
    pub merged: Option<Vec<MergedPr>>,
    pub facts: Option<Vec<FoundFact>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedPr {
    pub number: u64,
    pub url: String,
    pub branch: String,
    pub merged_at: u64,
}

pub fn merge_branch_outcome(
    mut prs: HashMap<String, PrSummary>,
    mut checks: HashMap<String, CheckSummary>,
    outcome: BranchQueryOutcome,
) -> (HashMap<String, PrSummary>, HashMap<String, CheckSummary>) {
    prs.retain(|branch, _| outcome.requested.contains(branch));
    checks.retain(|branch, _| outcome.requested.contains(branch));
    for (branch, summary) in outcome.answered {
        if let Some(pr) = summary.pr {
            prs.insert(branch.clone(), pr);
        } else {
            prs.remove(&branch);
        }
        if let Some(check_summary) = summary.checks {
            checks.insert(branch, check_summary);
        } else {
            checks.remove(&branch);
        }
    }
    (prs, checks)
}

#[derive(Debug, Deserialize)]
struct CheckRollupItem {
    #[serde(alias = "state")]
    status: Option<String>,
    conclusion: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    started_at: Option<String>,
}

fn parse_github_timestamp(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.len() < 20 || !s.ends_with('Z') {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let year: u64 = s[0..4].parse().ok()?;
    let month: u64 = s[5..7].parse().ok()?;
    let day: u64 = s[8..10].parse().ok()?;
    let hour: u64 = s[11..13].parse().ok()?;
    let min: u64 = s[14..16].parse().ok()?;
    let sec: u64 = s[17..19].parse().ok()?;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }

    let mut days: u64 = 0;
    for y in 1970..year {
        days += if is_leap_year(y) { 366 } else { 365 };
    }
    let month_days = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for m in 1..month {
        days += month_days[(m - 1) as usize] as u64;
        if m == 2 && is_leap_year(year) {
            days += 1;
        }
    }
    days += day - 1;

    Some(days * 86400 + hour * 3600 + min * 60 + sec)
}

fn is_leap_year(y: u64) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

fn aggregate_checks(checks: &[CheckRollupItem]) -> (Option<CheckState>, Option<CheckMeta>) {
    if checks.is_empty() {
        return (None, None);
    }

    let mut passed = 0u32;
    let mut failed = 0u32;
    let mut pending = 0u32;
    let mut skipped = 0u32;
    let mut earliest_pending_start: Option<u64> = None;
    let mut earliest_any_start: Option<u64> = None;
    let mut latest_any_start: Option<u64> = None;
    let mut failing_name: Option<String> = None;

    for check in checks {
        let status = check.status.as_deref().unwrap_or("");
        let conclusion = check.conclusion.as_deref().unwrap_or("");
        let ts = check.started_at.as_deref().and_then(parse_github_timestamp);

        if let Some(t) = ts {
            earliest_any_start = Some(earliest_any_start.map_or(t, |prev: u64| prev.min(t)));
            latest_any_start = Some(latest_any_start.map_or(t, |prev: u64| prev.max(t)));
        }

        match (status, conclusion) {
            (_, "SUCCESS") | ("SUCCESS", _) => passed += 1,
            (_, "FAILURE" | "CANCELLED" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED")
            | ("FAILURE" | "ERROR", _) => {
                failed += 1;
                if failing_name.is_none() {
                    failing_name = check.name.clone();
                }
            }
            (_, "NEUTRAL" | "SKIPPED") => skipped += 1,
            ("IN_PROGRESS" | "QUEUED" | "PENDING" | "REQUESTED" | "WAITING", _) => {
                pending += 1;
                if let Some(t) = ts {
                    earliest_pending_start =
                        Some(earliest_pending_start.map_or(t, |prev: u64| prev.min(t)));
                }
            }
            _ => {}
        }
    }

    let total = passed + failed + pending;

    if total == 0 {
        return if skipped > 0 {
            (Some(CheckState::Success), None)
        } else {
            (None, None)
        };
    }

    let state = if failed > 0 {
        CheckState::Failure { passed, total }
    } else if pending > 0 {
        CheckState::Pending { passed, total }
    } else {
        CheckState::Success
    };

    let meta = if pending > 0 {
        let started = earliest_pending_start.or(earliest_any_start);
        if started.is_some() || failing_name.is_some() {
            Some(CheckMeta {
                started_at: started,
                duration_secs: None,
                failing_name,
            })
        } else {
            None
        }
    } else if failed > 0 {
        let duration_secs = match (earliest_any_start, current_unix_timestamp()) {
            (Some(start), Some(now)) => Some(now.saturating_sub(start)),
            _ => None,
        };
        if failing_name.is_some() || duration_secs.is_some() {
            Some(CheckMeta {
                started_at: earliest_any_start,
                duration_secs,
                failing_name,
            })
        } else {
            None
        }
    } else {
        None
    };

    (Some(state), meta)
}

fn summarize_checks(checks: &[CheckRollupItem]) -> Option<CheckSummary> {
    let (state, meta) = aggregate_checks(checks);
    state.map(|state| CheckSummary { state, meta })
}

fn current_unix_timestamp() -> Option<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

#[derive(Debug, Deserialize)]
struct PrListResult {
    pub number: u32,
    pub title: String,
    pub state: String,
    #[serde(rename = "isDraft")]
    pub is_draft: bool,
    #[serde(rename = "headRepositoryOwner")]
    pub head_repository_owner: RepositoryOwner,
    #[serde(default)]
    pub url: Option<String>,
}

pub fn find_pr_by_head_ref(owner: &str, branch: &str) -> Result<Option<PrSummary>> {
    let output = Command::new("gh")
        .args([
            "pr",
            "list",
            "--head",
            branch,
            "--state",
            "all",
            "--json",
            "number,title,state,isDraft,headRepositoryOwner,url",
            "--limit",
            "50",
        ])
        .output();

    let output = match output {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            debug!("github:gh CLI not found, skipping PR lookup");
            return Ok(None);
        }
        Err(e) => {
            return Err(e).context("Failed to execute gh command");
        }
    };

    if !output.status.success() {
        debug!(
            owner = owner,
            branch = branch,
            "github:pr list failed, treating as no PR found"
        );
        return Ok(None);
    }

    let json_str = String::from_utf8(output.stdout).context("gh output is not valid UTF-8")?;

    let prs: Vec<PrListResult> =
        serde_json::from_str(&json_str).context("Failed to parse gh JSON output")?;

    let matching_pr = prs
        .into_iter()
        .find(|pr| pr.head_repository_owner.login.eq_ignore_ascii_case(owner));

    Ok(matching_pr.map(|pr| PrSummary {
        number: pr.number,
        title: pr.title,
        state: pr.state,
        is_draft: pr.is_draft,
        checks: None,
        check_meta: None,
        url: pr.url,
        closing_issues: Vec::new(),
    }))
}

pub struct PrListEntry {
    pub number: u32,
    pub title: String,
    pub head_ref_name: String,
    pub author: String,
    pub is_draft: bool,
}

pub fn list_open_prs(repo_root: &Path) -> Result<Vec<PrListEntry>> {
    #[derive(Deserialize)]
    struct RawPr {
        number: u32,
        title: String,
        #[serde(rename = "headRefName")]
        head_ref_name: String,
        #[serde(rename = "isDraft")]
        is_draft: bool,
        author: Author,
    }

    let output = Command::new("gh")
        .current_dir(repo_root)
        .args([
            "pr",
            "list",
            "--state",
            "open",
            "--json",
            "number,title,headRefName,isDraft,author",
            "--limit",
            "100",
        ])
        .output();

    let output = match output {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(anyhow!("GitHub CLI (gh) not found"));
        }
        Err(e) => return Err(e).context("Failed to execute gh command"),
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(anyhow!("gh pr list failed: {}", stderr.trim()));
    }

    let raw: Vec<RawPr> =
        serde_json::from_slice(&output.stdout).context("Failed to parse gh pr list output")?;

    Ok(raw
        .into_iter()
        .map(|pr| PrListEntry {
            number: pr.number,
            title: pr.title,
            head_ref_name: pr.head_ref_name,
            author: pr.author.login,
            is_draft: pr.is_draft,
        })
        .collect())
}

pub fn get_pr_details(pr_number: u32) -> Result<PrDetails> {
    get_pr_details_in(None, pr_number)
}

pub fn get_pr_details_in(repo_root: Option<&Path>, pr_number: u32) -> Result<PrDetails> {
    let mut command = Command::new("gh");
    if let Some(path) = repo_root {
        command.current_dir(path);
    }
    let output = command
        .args([
            "pr",
            "view",
            &pr_number.to_string(),
            "--json",
            "headRefName,baseRefName,headRepositoryOwner,state,isDraft,title,author",
        ])
        .output();

    let output = match output {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            debug!("github:gh CLI not found");
            return Err(anyhow!(
                "GitHub CLI (gh) is required for --pr. Install from https://cli.github.com"
            ));
        }
        Err(e) => {
            return Err(e).context("Failed to execute gh command");
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        debug!(pr = pr_number, stderr = %stderr, "github:pr view failed");
        return Err(anyhow!(
            "Failed to fetch PR #{}: {}",
            pr_number,
            stderr.trim()
        ));
    }

    let json_str = String::from_utf8(output.stdout).context("gh output is not valid UTF-8")?;

    let pr_details: PrDetails =
        serde_json::from_str(&json_str).context("Failed to parse gh JSON output")?;

    Ok(pr_details)
}

const PR_LIST_FIELDS_WITH_CHECKS: &str =
    "number,title,state,isDraft,headRefName,url,statusCheckRollup";
const PR_LIST_FIELDS: &str = "number,title,state,isDraft,headRefName,url";

fn run_pr_list(
    repo_root: Option<&Path>,
    args: &[&str],
    json_fields: &str,
) -> std::io::Result<std::process::Output> {
    let mut command = Command::new("gh");
    if let Some(path) = repo_root {
        command.current_dir(path);
    }
    command.args(args).args(["--json", json_fields]).output()
}

#[derive(Debug, Deserialize)]
struct RawClosingIssue {
    number: u32,
    repository: RawIssueRepository,
}

#[derive(Debug, Deserialize)]
struct RawIssueRepository {
    name: String,
    owner: RepositoryOwner,
}

impl From<RawClosingIssue> for ClosingIssue {
    fn from(issue: RawClosingIssue) -> Self {
        Self {
            number: issue.number,
            repository: format!("{}/{}", issue.repository.owner.login, issue.repository.name),
        }
    }
}

#[derive(Debug, Deserialize)]
struct PrBatchItem {
    number: u32,
    title: String,
    state: String,
    #[serde(rename = "isDraft")]
    is_draft: bool,
    #[serde(rename = "headRefName")]
    head_ref_name: String,
    url: String,
    #[serde(rename = "statusCheckRollup", default)]
    status_check_rollup: Vec<CheckRollupItem>,
}

pub fn list_prs_in(repo_root: Option<&Path>) -> Result<HashMap<String, PrSummary>> {
    let args = ["pr", "list", "--state", "all", "--limit", "200"];
    let output = run_pr_list(repo_root, &args, PR_LIST_FIELDS_WITH_CHECKS);

    let output = match output {
        Ok(out) if out.status.success() => out,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            debug!(stderr = %stderr, "github:pr list batch with checks failed, retrying without checks");
            match run_pr_list(repo_root, &args, PR_LIST_FIELDS) {
                Ok(retry) => retry,
                Err(e) => return Err(e).context("Failed to execute gh command"),
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            debug!("github:gh CLI not found, skipping PR lookup");
            return Ok(HashMap::new());
        }
        Err(e) => return Err(e).context("Failed to execute gh command"),
    };

    if !output.status.success() {
        debug!("github:pr list batch failed, treating as no PRs found");
        return Ok(HashMap::new());
    }

    let json_str = String::from_utf8(output.stdout).context("gh output is not valid UTF-8")?;

    let prs: Vec<PrBatchItem> =
        serde_json::from_str(&json_str).context("Failed to parse gh JSON output")?;

    let pr_map = prs
        .into_iter()
        .map(|pr| {
            (pr.head_ref_name, {
                let (checks, check_meta) = aggregate_checks(&pr.status_check_rollup);
                PrSummary {
                    number: pr.number,
                    title: pr.title,
                    state: pr.state,
                    is_draft: pr.is_draft,
                    checks,
                    check_meta,
                    url: Some(pr.url),
                    closing_issues: Vec::new(),
                }
            })
        })
        .collect();

    Ok(pr_map)
}

#[derive(Debug, Deserialize)]
struct GraphqlError {
    message: String,
    #[serde(default)]
    path: Vec<serde_json::Value>,
}

fn is_closing_issues_error(error: &GraphqlError) -> bool {
    error
        .path
        .iter()
        .any(|segment| segment.as_str() == Some("closingIssuesReferences"))
}

#[derive(Debug, Deserialize)]
struct GraphqlPrConnection {
    nodes: Vec<GraphqlPrNode>,
}

#[derive(Debug, Deserialize)]
struct GraphqlBranchRef {
    target: Option<GraphqlCommit>,
}

#[derive(Debug, Deserialize)]
struct GraphqlPrNode {
    number: u32,
    title: String,
    state: String,
    #[serde(rename = "isDraft")]
    is_draft: bool,
    url: String,
    commits: GraphqlCommits,
    #[serde(rename = "closingIssuesReferences", default)]
    closing_issues: Option<GraphqlClosingIssues>,
}

#[derive(Debug, Deserialize)]
struct GraphqlClosingIssues {
    nodes: Vec<RawClosingIssue>,
}

#[derive(Debug, Deserialize)]
struct GraphqlCommits {
    nodes: Vec<GraphqlCommitNode>,
}

#[derive(Debug, Deserialize)]
struct GraphqlCommitNode {
    commit: GraphqlCommit,
}

#[derive(Debug, Deserialize)]
struct GraphqlCommit {
    #[serde(rename = "statusCheckRollup")]
    status_check_rollup: Option<GraphqlCheckRollup>,
}

fn check_items_for_commit(commit: &GraphqlCommit) -> Vec<CheckRollupItem> {
    commit
        .status_check_rollup
        .as_ref()
        .map(|rollup| {
            rollup
                .contexts
                .nodes
                .iter()
                .map(GraphqlCheckNode::to_rollup_item)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Deserialize)]
struct GraphqlCheckRollup {
    contexts: GraphqlCheckContexts,
}

#[derive(Debug, Deserialize)]
struct GraphqlCheckContexts {
    nodes: Vec<GraphqlCheckNode>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "__typename")]
enum GraphqlCheckNode {
    CheckRun {
        name: Option<String>,
        status: Option<String>,
        conclusion: Option<String>,
        #[serde(rename = "startedAt")]
        started_at: Option<String>,
    },
    StatusContext {
        context: Option<String>,
        state: Option<String>,
        #[serde(rename = "createdAt")]
        created_at: Option<String>,
    },
}

impl GraphqlCheckNode {
    fn to_rollup_item(&self) -> CheckRollupItem {
        match self {
            GraphqlCheckNode::CheckRun {
                name,
                status,
                conclusion,
                started_at,
            } => CheckRollupItem {
                status: status.clone(),
                conclusion: conclusion.clone(),
                name: name.clone(),
                started_at: started_at.clone(),
            },
            GraphqlCheckNode::StatusContext {
                context,
                state,
                created_at,
            } => CheckRollupItem {
                status: state.clone(),
                conclusion: None,
                name: context.clone(),
                started_at: created_at.clone(),
            },
        }
    }
}

#[derive(Debug, Deserialize)]
struct RepoContext {
    name: String,
    owner: RepositoryOwner,
    url: String,
}

type ResolvedRepoContext = (String, String, String);
const REPOSITORY_NOT_FOUND_RETRY: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, thiserror::Error)]
#[error("repository not found on GitHub")]
struct RepositoryNotFound;

// lint-allow(hardcoded-limit): soon enough after someone adds a remote, without a lookup on every fetch
const NO_GITHUB_REMOTE_RETRY: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, thiserror::Error)]
#[error("no git remote on GitHub")]
struct NoGithubRemote;

fn lookup_retry(error: &anyhow::Error) -> Option<Duration> {
    if error.is::<RepositoryNotFound>() {
        Some(REPOSITORY_NOT_FOUND_RETRY)
    } else if error.is::<NoGithubRemote>() {
        Some(NO_GITHUB_REMOTE_RETRY)
    } else {
        None
    }
}

enum CachedRepoLookup {
    Found(ResolvedRepoContext),
    NotFound { retry_at: Instant },
}

type RepoContextCache = Mutex<HashMap<PathBuf, CachedRepoLookup>>;
static REPO_CONTEXT_CACHE: OnceLock<RepoContextCache> = OnceLock::new();

fn repo_context_cache_key(repo_root: &Path) -> PathBuf {
    crate::git::get_git_common_dir_in(Some(repo_root))
        .ok()
        .and_then(|path| path.canonicalize().ok().or(Some(path)))
        .unwrap_or_else(|| repo_root.to_path_buf())
}

fn get_repo_context(repo_root: &Path) -> Result<ResolvedRepoContext> {
    resolve_repo_context(
        REPO_CONTEXT_CACHE.get_or_init(|| Mutex::new(HashMap::new())),
        repo_context_cache_key(repo_root),
        Instant::now(),
        || lookup_repo_context(repo_root),
    )
}

fn resolve_repo_context(
    cache: &RepoContextCache,
    cache_key: PathBuf,
    now: Instant,
    lookup: impl FnOnce() -> Result<ResolvedRepoContext>,
) -> Result<ResolvedRepoContext> {
    match lock_ignoring_poison(cache).get(&cache_key) {
        Some(CachedRepoLookup::Found(context)) => return Ok(context.clone()),
        Some(CachedRepoLookup::NotFound { retry_at }) if now < *retry_at => {
            return Err(RepositoryNotFound.into());
        }
        _ => {}
    }

    let result = lookup();
    let cached = match &result {
        Ok(context) => Some(CachedRepoLookup::Found(context.clone())),
        Err(error) => {
            warn!(repo = %cache_key.display(), %error, "github:repository lookup failed");
            lookup_retry(error).map(|delay| CachedRepoLookup::NotFound {
                retry_at: now + delay,
            })
        }
    };
    if let Some(cached) = cached {
        lock_ignoring_poison(cache).insert(cache_key, cached);
    }
    result
}

fn has_no_github_remote(stderr: &str) -> bool {
    [
        "no git remotes found",
        "none of the git remotes configured for this repository point to a known GitHub host",
    ]
    .iter()
    .any(|message| stderr.contains(message))
}

fn lookup_repo_context(repo_root: &Path) -> Result<ResolvedRepoContext> {
    let output = Command::new("gh")
        .current_dir(repo_root)
        .args(["repo", "view", "--json", "owner,name,url"])
        .output()
        .context("Failed to run gh repo view")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if is_rate_limit_message(&stderr) {
            return Err(RateLimited.into());
        }
        if stderr.contains("Could not resolve to a Repository") {
            return Err(RepositoryNotFound.into());
        }
        if has_no_github_remote(&stderr) {
            return Err(NoGithubRemote.into());
        }
        return Err(anyhow!("gh repo view failed: {stderr}"));
    }

    let ctx: RepoContext =
        serde_json::from_slice(&output.stdout).context("Failed to parse gh repo view output")?;

    let hostname = ctx
        .url
        .strip_prefix("https://")
        .or_else(|| ctx.url.strip_prefix("http://"))
        .and_then(|s| s.split('/').next())
        .unwrap_or("github.com")
        .to_string();

    Ok((ctx.owner.login, ctx.name, hostname))
}

#[derive(Debug, thiserror::Error)]
#[error("GitHub rate limit reached")]
struct RateLimited;

fn is_rate_limit_message(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    stderr.contains("rate limit") || stderr.contains("http 429")
}

const MIN_RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(60);
const MAX_RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(15 * 60);

struct RateLimitBackoff {
    next_delay: Duration,
    retry_at: Option<Instant>,
}

impl RateLimitBackoff {
    const fn new() -> Self {
        Self {
            next_delay: MIN_RATE_LIMIT_BACKOFF,
            retry_at: None,
        }
    }

    fn is_waiting(&self, now: Instant) -> bool {
        self.retry_at.is_some_and(|retry_at| now < retry_at)
    }

    fn record_rate_limit(&mut self, now: Instant) {
        warn!(
            retry_in_secs = self.next_delay.as_secs(),
            "github:rate limit reached, pausing status requests"
        );
        self.retry_at = Some(now + self.next_delay);
        self.next_delay = (self.next_delay * 2).min(MAX_RATE_LIMIT_BACKOFF);
    }
}

static RATE_LIMIT_BACKOFF: Mutex<RateLimitBackoff> = Mutex::new(RateLimitBackoff::new());

const MAX_BATCH_BRANCHES: usize = 32;
const MAX_BATCH_BODY_BYTES: usize = 64 * 1024;
// lint-allow(hardcoded-limit): enough for the merges of a long outage without a second page
const MERGED_PAGE: usize = 50;
// lint-allow(hardcoded-limit): matches MERGED_PAGE for pull requests queried for bot events
const FACTS_PR_PAGE: usize = 50;
// lint-allow(hardcoded-limit): matches MERGED_PAGE for open issues assigned to the viewer
const FACTS_ISSUE_PAGE: usize = 50;
// lint-allow(hardcoded-limit): enough PR review events to cover a burst between polls
const FACTS_REVIEWS_PAGE: usize = 20;
// lint-allow(hardcoded-limit): enough issue assignment events to cover a burst between polls
const FACTS_ASSIGNED_PAGE: usize = 20;
// lint-allow(hardcoded-limit): GitHub's GraphQL maximum page size for status check rollup contexts
const CHECK_CONTEXTS_PAGE: usize = 100;
// lint-allow(hardcoded-limit): GitHub's GraphQL maximum node count per nodes(ids:) lookup
const REPLY_CHECK_CHUNK: usize = 100;

#[derive(Default)]
pub struct FactQueryContext {
    pub viewer_logins: HashMap<String, String>,
    pub known_review_marks: BTreeSet<String>,
    pub pr_reviewed_since: Option<u64>,
}

struct LocalQuery {
    repo_key: PathBuf,
    branches: BTreeSet<String>,
    wanted: BTreeSet<Wanted>,
}

struct RemoteQuery {
    hostname: String,
    owner: String,
    name: String,
    branches: Vec<String>,
    locals: Vec<LocalQuery>,
}

impl RemoteQuery {
    fn wants(&self, wanted: Wanted) -> bool {
        self.locals
            .iter()
            .any(|local| local.wanted.contains(&wanted))
    }

    fn wants_repo(&self) -> bool {
        !self.branches.is_empty() || self.wants(Wanted::Merged)
    }

    fn wants_ci(&self) -> bool {
        self.wants(Wanted::Fact(FactKind::CiFailed))
    }

    fn wants_prs(&self) -> bool {
        self.wants(Wanted::Fact(FactKind::PrOpened))
            || self.wants(Wanted::Fact(FactKind::PrReviewed))
    }

    fn wants_issues(&self) -> bool {
        self.wants(Wanted::Fact(FactKind::IssueAssigned))
    }
}

struct ParsedFact {
    fact: FoundFact,
    review_node_id: Option<String>,
}

struct RemoteQueryOutcome {
    branches: HashMap<String, BranchSummary>,
    merged: Option<Vec<MergedPr>>,
    facts: Option<Vec<ParsedFact>>,
    viewer_login: Option<String>,
    queried_login: Option<String>,
}

#[derive(Debug, Deserialize)]
struct BatchGraphqlResponse {
    data: Option<HashMap<String, serde_json::Value>>,
    #[serde(default)]
    errors: Vec<GraphqlError>,
}

struct BatchFetch {
    outcomes: HashMap<PathBuf, BranchQueryOutcome>,
    rate_limited: bool,
}

pub fn list_branch_summaries_batch(
    requests: Vec<BranchQueryRequest>,
) -> HashMap<PathBuf, BranchQueryOutcome> {
    list_branch_summaries_with_facts(requests, &mut FactQueryContext::default())
}

pub fn list_branch_summaries_with_facts(
    requests: Vec<BranchQueryRequest>,
    context: &mut FactQueryContext,
) -> HashMap<PathBuf, BranchQueryOutcome> {
    fetch_unless_backing_off(
        &RATE_LIMIT_BACKOFF,
        Instant::now(),
        requests,
        context,
        &mut get_repo_context,
        &mut run_graphql,
    )
}

fn fetch_unless_backing_off(
    backoff: &Mutex<RateLimitBackoff>,
    now: Instant,
    requests: Vec<BranchQueryRequest>,
    context: &mut FactQueryContext,
    resolve: &mut impl FnMut(&Path) -> Result<ResolvedRepoContext>,
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
) -> HashMap<PathBuf, BranchQueryOutcome> {
    if lock_ignoring_poison(backoff).is_waiting(now) {
        return HashMap::new();
    }
    let fetch = fetch_branch_summaries(requests, context, resolve, run);
    if fetch.rate_limited {
        lock_ignoring_poison(backoff).record_rate_limit(now);
    } else if !fetch.outcomes.is_empty() {
        *lock_ignoring_poison(backoff) = RateLimitBackoff::new();
    }
    fetch.outcomes
}

fn lock_ignoring_poison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fetch_branch_summaries(
    requests: Vec<BranchQueryRequest>,
    context: &mut FactQueryContext,
    resolve: &mut impl FnMut(&Path) -> Result<ResolvedRepoContext>,
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
) -> BatchFetch {
    let mut remotes: BTreeMap<(String, String, String), RemoteQuery> = BTreeMap::new();

    for request in requests {
        let requested: BTreeSet<String> = request.branches.into_iter().collect();
        let (owner, name, hostname) = match resolve(&request.repo_root) {
            Ok(context) => context,
            Err(error) if error.is::<RateLimited>() => {
                return BatchFetch {
                    outcomes: HashMap::new(),
                    rate_limited: true,
                };
            }
            Err(error) => {
                debug!(repo = %request.repo_root.display(), %error, "github:skipping repository");
                continue;
            }
        };
        let key = (
            hostname.to_ascii_lowercase(),
            owner.to_ascii_lowercase(),
            name.to_ascii_lowercase(),
        );
        let remote = remotes.entry(key).or_insert_with(|| RemoteQuery {
            hostname,
            owner,
            name,
            branches: Vec::new(),
            locals: Vec::new(),
        });
        remote.locals.push(LocalQuery {
            repo_key: request.repo_key,
            branches: requested.clone(),
            wanted: request.wanted,
        });
        remote.branches.extend(requested);
    }

    let mut by_host: BTreeMap<String, Vec<RemoteQuery>> = BTreeMap::new();
    for mut remote in remotes.into_values() {
        remote.branches.sort();
        remote.branches.dedup();
        by_host
            .entry(remote.hostname.to_ascii_lowercase())
            .or_default()
            .push(remote);
    }

    let mut outcomes = HashMap::new();
    for (host_key, remotes) in by_host {
        if fetch_host_remotes(&host_key, remotes, context, run, &mut outcomes).is_err() {
            return BatchFetch {
                outcomes,
                rate_limited: true,
            };
        }
    }
    BatchFetch {
        outcomes,
        rate_limited: false,
    }
}

fn fetch_host_remotes(
    host_key: &str,
    remotes: Vec<RemoteQuery>,
    context: &mut FactQueryContext,
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
    outcomes: &mut HashMap<PathBuf, BranchQueryOutcome>,
) -> std::result::Result<(), RateLimited> {
    let mut queried_login = context.viewer_logins.get(host_key).cloned();
    for chunk in pack_remote_queries(remotes, queried_login.as_deref()) {
        let remote_outcomes = execute_remote_chunk(&chunk, queried_login.as_deref(), run)?;
        let learned_login = remote_outcomes
            .iter()
            .flatten()
            .find_map(|outcome| outcome.viewer_login.clone());
        if let Some(login) = learned_login.as_deref()
            && queried_login.as_deref() != Some(login)
        {
            context
                .viewer_logins
                .insert(host_key.to_string(), login.to_string());
            queried_login = Some(login.to_string());
        }
        record_chunk_outcomes(chunk, remote_outcomes, context, run, outcomes)?;
    }
    Ok(())
}

fn record_chunk_outcomes(
    chunk: Vec<RemoteQuery>,
    remote_outcomes: Vec<Option<RemoteQueryOutcome>>,
    context: &FactQueryContext,
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
    outcomes: &mut HashMap<PathBuf, BranchQueryOutcome>,
) -> std::result::Result<(), RateLimited> {
    for (remote, remote_outcome) in chunk.into_iter().zip(remote_outcomes) {
        let Some(remote_outcome) = remote_outcome else {
            continue;
        };
        record_remote_outcomes(remote, remote_outcome, context, run, outcomes)?;
    }
    Ok(())
}

fn record_remote_outcomes(
    remote: RemoteQuery,
    remote_outcome: RemoteQueryOutcome,
    context: &FactQueryContext,
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
    outcomes: &mut HashMap<PathBuf, BranchQueryOutcome>,
) -> std::result::Result<(), RateLimited> {
    let resolved_facts = remote_outcome
        .facts
        .map(|facts| {
            resolve_remote_facts(
                &remote,
                facts,
                remote_outcome.queried_login.as_deref(),
                remote_outcome.viewer_login.as_deref(),
                context,
                run,
            )
        })
        .transpose()?;
    for local in remote.locals {
        let answered: HashMap<String, BranchSummary> = remote_outcome
            .branches
            .iter()
            .filter(|(branch, _)| local.branches.contains(*branch))
            .map(|(branch, summary)| (branch.clone(), summary.clone()))
            .collect();
        let merged = remote_outcome
            .merged
            .clone()
            .filter(|_| local.wanted.contains(&Wanted::Merged));
        let facts = resolved_facts.as_ref().map(|all| {
            all.iter()
                .filter(|fact| local.wanted.contains(&Wanted::Fact(fact.kind)))
                .cloned()
                .collect::<Vec<_>>()
        });
        if !answered.is_empty() || merged.is_some() || facts.is_some() {
            outcomes.insert(
                local.repo_key,
                BranchQueryOutcome {
                    requested: local.branches.into_iter().collect(),
                    answered,
                    merged,
                    facts,
                },
            );
        }
    }
    Ok(())
}

fn resolve_remote_facts(
    remote: &RemoteQuery,
    facts: Vec<ParsedFact>,
    queried_login: Option<&str>,
    viewer_login: Option<&str>,
    context: &FactQueryContext,
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
) -> std::result::Result<Vec<FoundFact>, RateLimited> {
    let login_matches = queried_login.is_some()
        && viewer_login.is_some_and(|actual| {
            queried_login.is_some_and(|queried| actual.eq_ignore_ascii_case(queried))
        });
    let mut kept: Vec<ParsedFact> = facts
        .into_iter()
        .filter(|parsed| parsed.fact.kind != FactKind::IssueAssigned || login_matches)
        .collect();

    let min_since = context.pr_reviewed_since.unwrap_or(0);
    let pending_reply_ids: Vec<String> = kept
        .iter()
        .filter(|parsed| {
            parsed.fact.kind == FactKind::PrReviewed
                && parsed.fact.result == Some(ReviewResult::Commented)
                && parsed.fact.at >= min_since
                && !context.known_review_marks.contains(&parsed.fact.mark)
        })
        .filter_map(|parsed| parsed.review_node_id.clone())
        .collect();

    if !pending_reply_ids.is_empty() {
        match fetch_reply_only_reviews(&remote.hostname, &pending_reply_ids, run) {
            Ok(reply_only) => {
                kept.retain(|parsed| {
                    parsed
                        .review_node_id
                        .as_deref()
                        .is_none_or(|id| !reply_only.contains(id))
                });
            }
            Err(error) if error.is::<RateLimited>() => return Err(RateLimited),
            Err(error) => {
                warn!(%error, "github:graphql review reply check failed; retrying next round");
                kept.retain(|parsed| parsed.fact.kind != FactKind::PrReviewed);
            }
        }
    }

    Ok(kept.into_iter().map(|parsed| parsed.fact).collect())
}

fn fetch_reply_only_reviews(
    hostname: &str,
    ids: &[String],
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
) -> Result<HashSet<String>> {
    let mut reply_only = HashSet::new();
    for chunk in ids.chunks(REPLY_CHECK_CHUNK) {
        let body = serde_json::to_vec(&serde_json::json!({
            "query": "query($ids: [ID!]!) { nodes(ids: $ids) { ... on PullRequestReview { id comments(first: 100) { totalCount nodes { replyTo { id } } } } } }",
            "variables": { "ids": chunk },
        }))
        .context("JSON serialize")?;
        let response = run(hostname, &body)?;
        if let Some(error) = response.errors.first() {
            return Err(anyhow!("GraphQL reply check failed: {}", error.message));
        }
        let nodes = response
            .data
            .as_ref()
            .and_then(|data| data.get("nodes"))
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| anyhow!("No nodes in GraphQL reply check response"))?;
        collect_reply_only_ids(nodes, &mut reply_only);
    }
    Ok(reply_only)
}

#[derive(Deserialize)]
struct GraphqlReviewReplyNode {
    id: Option<String>,
    comments: Option<GraphqlReviewComments>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlReviewComments {
    total_count: usize,
    #[serde(default)]
    nodes: Vec<Option<GraphqlReviewCommentNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlReviewCommentNode {
    reply_to: Option<serde_json::Value>,
}

fn collect_reply_only_ids(nodes: &[serde_json::Value], out: &mut HashSet<String>) {
    for value in nodes {
        let Ok(node) = GraphqlReviewReplyNode::deserialize(value) else {
            continue;
        };
        let (Some(id), Some(comments)) = (node.id, node.comments) else {
            continue;
        };
        if comments.total_count > 0
            && comments.nodes.len() == comments.total_count
            && comments
                .nodes
                .iter()
                .flatten()
                .all(|comment| comment.reply_to.is_some())
        {
            out.insert(id);
        }
    }
}

fn pack_remote_queries(
    remotes: Vec<RemoteQuery>,
    viewer_login: Option<&str>,
) -> Vec<Vec<RemoteQuery>> {
    let mut chunks = Vec::new();
    let mut chunk = Vec::new();
    let mut branch_count = 0usize;

    for remote in remotes {
        let remote_branches = remote.branches.len()
            + usize::from(remote.wants(Wanted::Merged))
            + usize::from(remote.wants_ci())
            + usize::from(remote.wants_prs())
            + usize::from(remote.wants_issues());
        chunk.push(remote);
        let candidate_bytes = build_batch_body(&chunk, viewer_login)
            .map(|body| body.len())
            .unwrap_or(usize::MAX);
        if chunk.len() > 1
            && (branch_count + remote_branches > MAX_BATCH_BRANCHES
                || candidate_bytes > MAX_BATCH_BODY_BYTES)
        {
            let remote = chunk.pop().expect("candidate was just pushed");
            chunks.push(std::mem::take(&mut chunk));
            branch_count = 0;
            chunk.push(remote);
        }
        branch_count += remote_branches;
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    chunks
}

fn build_batch_body(remotes: &[RemoteQuery], viewer_login: Option<&str>) -> Result<Vec<u8>> {
    let mut declarations = Vec::new();
    let mut repositories = Vec::new();
    let mut variables = serde_json::Map::new();
    let any_wants_issues = remotes.iter().any(RemoteQuery::wants_issues);

    if any_wants_issues {
        repositories.push("  viewer { login }".to_string());
    }

    for (repo_index, remote) in remotes.iter().enumerate() {
        let owner_var = format!("owner_{repo_index}");
        let name_var = format!("name_{repo_index}");
        let need_repo_vars = remote.wants_repo()
            || remote.wants_ci()
            || remote.wants_prs()
            || (remote.wants_issues() && viewer_login.is_some());
        if need_repo_vars {
            declarations.push(format!("${owner_var}: String!"));
            declarations.push(format!("${name_var}: String!"));
            variables.insert(owner_var.clone(), remote.owner.clone().into());
            variables.insert(name_var.clone(), remote.name.clone().into());
        }

        let mut branches = Vec::new();
        for (branch_index, branch) in remote.branches.iter().enumerate() {
            let head_var = format!("head_{repo_index}_{branch_index}");
            let ref_var = format!("qualified_{repo_index}_{branch_index}");
            declarations.push(format!("${head_var}: String!"));
            declarations.push(format!("${ref_var}: String!"));
            variables.insert(head_var.clone(), branch.clone().into());
            variables.insert(ref_var.clone(), format!("refs/heads/{branch}").into());
            branches.push(format!(
                r#"    pr_r{repo_index}_b{branch_index}: pullRequests(headRefName: ${head_var}, first: 1, states: [OPEN, MERGED, CLOSED], orderBy: {{field: CREATED_AT, direction: DESC}}) {{
      nodes {{
        number title state isDraft url
        closingIssuesReferences(first: 100) {{ nodes {{ number repository {{ name owner {{ login }} }} }} }}
        commits(last: 1) {{ nodes {{ commit {{ statusCheckRollup {{ contexts(first: 100) {{
          nodes {{ __typename ... on CheckRun {{ name status conclusion startedAt }} ... on StatusContext {{ context state createdAt }} }}
        }} }} }} }} }}
      }}
    }}
    ref_r{repo_index}_b{branch_index}: ref(qualifiedName: ${ref_var}) {{
      target {{ ... on Commit {{ statusCheckRollup {{ contexts(first: 100) {{
        nodes {{ __typename ... on CheckRun {{ name status conclusion startedAt }} ... on StatusContext {{ context state createdAt }} }}
      }} }} }} }}
    }}"#
            ));
        }
        if remote.wants(Wanted::Merged) {
            branches.push(format!(
                "    merged_r{repo_index}: pullRequests(first: {MERGED_PAGE}, states: [MERGED], orderBy: {{field: UPDATED_AT, direction: DESC}}) {{ nodes {{ number url headRefName mergedAt }} }}"
            ));
        }
        if remote.wants_repo() {
            repositories.push(format!(
                "  repo_{repo_index}: repository(owner: ${owner_var}, name: ${name_var}) {{\n{}\n  }}",
                branches.join("\n")
            ));
        }
        let assignee_var = if remote.wants_issues() {
            viewer_login.map(|login| {
                let var = format!("assignee_{repo_index}");
                declarations.push(format!("${var}: String!"));
                variables.insert(var.clone(), login.to_string().into());
                var
            })
        } else {
            None
        };
        if let Some(selection) = facts_repository_selection(
            repo_index,
            &owner_var,
            &name_var,
            remote,
            assignee_var.as_deref(),
        ) {
            repositories.push(selection);
        }
    }

    let query = if declarations.is_empty() {
        format!("query {{\n{}\n}}", repositories.join("\n"))
    } else {
        format!(
            "query({}) {{\n{}\n}}",
            declarations.join(", "),
            repositories.join("\n")
        )
    };
    serde_json::to_vec(&serde_json::json!({
        "query": query,
        "variables": variables,
    }))
    .context("JSON serialize")
}

fn run_graphql(hostname: &str, body: &[u8]) -> Result<BatchGraphqlResponse> {
    let mut child = Command::new("gh")
        .args(["api", "graphql", "--hostname", hostname, "--input", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Failed to spawn gh api graphql")?;

    child
        .stdin
        .take()
        .expect("stdin was piped")
        .write_all(body)
        .context("Failed to write to gh stdin")?;
    let output = child
        .wait_with_output()
        .context("Failed to wait for gh api graphql")?;

    if !output.status.success() && is_rate_limit_message(&String::from_utf8_lossy(&output.stderr)) {
        return Err(RateLimited.into());
    }

    serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "gh api graphql returned invalid JSON with status {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
    })
}

fn execute_remote_chunk(
    chunk: &[RemoteQuery],
    viewer_login: Option<&str>,
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
) -> std::result::Result<Vec<Option<RemoteQueryOutcome>>, RateLimited> {
    let error = match execute_remote_chunk_once(chunk, viewer_login, run) {
        Ok(outcomes) => return Ok(outcomes),
        Err(error) => error.downcast::<RateLimited>(),
    };
    match error {
        Ok(rate_limited) => Err(rate_limited),
        Err(error) if chunk.len() > 1 => {
            debug!(%error, "github:graphql batch failed, retrying each repository");
            chunk
                .iter()
                .map(|remote| {
                    execute_remote_chunk(std::slice::from_ref(remote), viewer_login, run)
                        .map(|mut outcomes| outcomes.pop().flatten())
                })
                .collect()
        }
        Err(error) => {
            warn!(%error, "github:graphql repository query failed");
            Ok(vec![None])
        }
    }
}

fn execute_remote_chunk_once(
    chunk: &[RemoteQuery],
    viewer_login: Option<&str>,
    run: &mut impl FnMut(&str, &[u8]) -> Result<BatchGraphqlResponse>,
) -> Result<Vec<Option<RemoteQueryOutcome>>> {
    let body = build_batch_body(chunk, viewer_login)?;
    let response = run(&chunk[0].hostname, &body)?;
    let mut aliases: HashSet<String> = (0..chunk.len())
        .flat_map(|index| [format!("repo_{index}"), format!("facts_{index}")])
        .collect();
    aliases.insert("viewer".to_string());
    if let Some(error) = response.errors.iter().find(|error| {
        !is_closing_issues_error(error)
            && error
                .path
                .first()
                .and_then(serde_json::Value::as_str)
                .is_none_or(|alias| !aliases.contains(alias))
    }) {
        return Err(anyhow!(
            "GraphQL response contained an unscoped error: {}",
            error.message
        ));
    }
    let data = response
        .data
        .ok_or_else(|| anyhow!("No data in GraphQL response"))?;
    let actual_login = data
        .get("viewer")
        .and_then(|viewer| viewer.get("login"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    Ok(chunk
        .iter()
        .enumerate()
        .map(|(repo_index, remote)| {
            parse_remote_query(
                &data,
                &response.errors,
                repo_index,
                remote,
                viewer_login,
                actual_login.as_deref(),
            )
        })
        .collect())
}

fn facts_repository_selection(
    repo_index: usize,
    owner_var: &str,
    name_var: &str,
    remote: &RemoteQuery,
    assignee_var: Option<&str>,
) -> Option<String> {
    let mut fields = Vec::new();
    if remote.wants_ci() {
        let rollup = format!(
            "statusCheckRollup {{ contexts(first: {CHECK_CONTEXTS_PAGE}) {{ checkRunCountsByState {{ state count }} statusContextCountsByState {{ state count }} nodes {{ __typename ... on CheckRun {{ completedAt }} ... on StatusContext {{ createdAt }} }} }} }}"
        );
        fields.push(format!(
            "    ci_prs_r{repo_index}: pullRequests(first: {FACTS_PR_PAGE}, states: [OPEN], orderBy: {{field: UPDATED_AT, direction: DESC}}) {{\n      nodes {{ number url headRefName headRefOid commits(last: 1) {{ nodes {{ commit {{ {rollup} }} }} }} }}\n    }}"
        ));
        fields.push(format!(
            "    ci_default_r{repo_index}: defaultBranchRef {{\n      name target {{ oid ... on Commit {{ url {rollup} }} }}\n    }}"
        ));
    }
    if remote.wants_prs() {
        fields.push(format!(
            "    prs_r{repo_index}: pullRequests(first: {FACTS_PR_PAGE}, orderBy: {{field: UPDATED_AT, direction: DESC}}) {{\n      nodes {{\n        number url headRefName isDraft createdAt closedAt\n        timelineItems(first: 1, itemTypes: [READY_FOR_REVIEW_EVENT, CONVERT_TO_DRAFT_EVENT]) {{\n          nodes {{ __typename ... on ReadyForReviewEvent {{ createdAt }} ... on ConvertToDraftEvent {{ createdAt }} }}\n        }}\n        reviews(last: {FACTS_REVIEWS_PAGE}) {{\n          nodes {{ id fullDatabaseId state submittedAt }}\n        }}\n      }}\n    }}"
        ));
    }
    if let Some(assignee_var) = assignee_var {
        fields.push(format!(
            "    issues_r{repo_index}: issues(first: {FACTS_ISSUE_PAGE}, states: [OPEN], filterBy: {{ assignee: ${assignee_var} }}, orderBy: {{field: UPDATED_AT, direction: DESC}}) {{\n      nodes {{\n        number url\n        timelineItems(last: {FACTS_ASSIGNED_PAGE}, itemTypes: [ASSIGNED_EVENT]) {{\n          nodes {{ __typename ... on AssignedEvent {{ id createdAt assignee {{ ... on User {{ login }} }} }} }}\n        }}\n      }}\n    }}"
        ));
    }
    if fields.is_empty() {
        return None;
    }
    Some(format!(
        "  facts_{repo_index}: repository(owner: ${owner_var}, name: ${name_var}) {{\n{}\n  }}",
        fields.join("\n")
    ))
}

fn has_root_error(errors: &[GraphqlError], alias: &str) -> bool {
    errors.iter().any(|error| {
        error.path.len() == 1
            && error.path.first().and_then(serde_json::Value::as_str) == Some(alias)
    })
}

fn parse_remote_query(
    data: &HashMap<String, serde_json::Value>,
    errors: &[GraphqlError],
    repo_index: usize,
    remote: &RemoteQuery,
    queried_login: Option<&str>,
    actual_login: Option<&str>,
) -> Option<RemoteQueryOutcome> {
    let repo_outcome = parse_repo_alias(data, errors, repo_index, remote);
    let facts = parse_facts_alias(data, errors, repo_index, remote, actual_login);
    if repo_outcome.is_none() && facts.is_none() && actual_login.is_none() {
        return None;
    }
    let (branches, merged) = repo_outcome.unwrap_or_default();
    Some(RemoteQueryOutcome {
        branches,
        merged,
        facts,
        viewer_login: actual_login.map(str::to_string),
        queried_login: queried_login.map(str::to_string),
    })
}

type RepoAliasOutcome = (HashMap<String, BranchSummary>, Option<Vec<MergedPr>>);

fn parse_repo_alias(
    data: &HashMap<String, serde_json::Value>,
    errors: &[GraphqlError],
    repo_index: usize,
    remote: &RemoteQuery,
) -> Option<RepoAliasOutcome> {
    let repo_alias = format!("repo_{repo_index}");
    let repo = data
        .get(&repo_alias)
        .filter(|value| !value.is_null() && !has_root_error(errors, &repo_alias))?
        .as_object()?;
    let mut answered = HashMap::new();

    for (branch_index, branch) in remote.branches.iter().enumerate() {
        let pr_alias = format!("pr_r{repo_index}_b{branch_index}");
        let ref_alias = format!("ref_r{repo_index}_b{branch_index}");
        let branch_error = errors.iter().any(|error| {
            !is_closing_issues_error(error)
                && error.path.len() >= 2
                && error.path.first().and_then(serde_json::Value::as_str)
                    == Some(repo_alias.as_str())
                && error
                    .path
                    .get(1)
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|alias| alias == pr_alias || alias == ref_alias)
        });
        if branch_error {
            continue;
        }
        let (Some(pr_value), Some(ref_value)) = (repo.get(&pr_alias), repo.get(&ref_alias)) else {
            continue;
        };
        if let Ok(summary) = parse_branch_summary_values(pr_value.clone(), ref_value.clone()) {
            answered.insert(branch.clone(), summary);
        }
    }

    Some((
        answered,
        parse_merged_prs(repo.get(&format!("merged_r{repo_index}"))),
    ))
}

fn has_field_error(errors: &[GraphqlError], root_alias: &str, field_alias: &str) -> bool {
    errors.iter().any(|error| {
        error.path.len() >= 2
            && error.path.first().and_then(serde_json::Value::as_str) == Some(root_alias)
            && error.path.get(1).and_then(serde_json::Value::as_str) == Some(field_alias)
    })
}

fn parse_facts_alias(
    data: &HashMap<String, serde_json::Value>,
    errors: &[GraphqlError],
    repo_index: usize,
    remote: &RemoteQuery,
    viewer_login: Option<&str>,
) -> Option<Vec<ParsedFact>> {
    let alias = format!("facts_{repo_index}");
    let repo = data
        .get(&alias)
        .filter(|value| !value.is_null() && !has_root_error(errors, &alias))?
        .as_object()?;
    let mut facts = Vec::new();
    let mut any_answered = false;

    if remote.wants_ci() {
        let prs_alias = format!("ci_prs_r{repo_index}");
        let default_alias = format!("ci_default_r{repo_index}");
        if !has_field_error(errors, &alias, &prs_alias)
            && !has_field_error(errors, &alias, &default_alias)
            && let (Some(prs), Some(default_branch)) = (
                parse_ci_prs(repo.get(&prs_alias)),
                parse_ci_default(repo.get(&default_alias)),
            )
        {
            any_answered = true;
            facts.extend(prs.into_iter().map(|fact| ParsedFact {
                fact,
                review_node_id: None,
            }));
            if let Some(default_branch) = default_branch {
                facts.push(ParsedFact {
                    fact: default_branch,
                    review_node_id: None,
                });
            }
        }
    }

    if remote.wants_prs() {
        let prs_alias = format!("prs_r{repo_index}");
        if !has_field_error(errors, &alias, &prs_alias)
            && let Some(parsed) = parse_pr_events(repo.get(&prs_alias), remote)
        {
            any_answered = true;
            facts.extend(parsed);
        }
    }

    if remote.wants_issues()
        && let Some(login) = viewer_login
    {
        let issues_alias = format!("issues_r{repo_index}");
        if !has_field_error(errors, &alias, &issues_alias)
            && let Some(parsed) = parse_issue_assigned(repo.get(&issues_alias), login)
        {
            any_answered = true;
            facts.extend(parsed.into_iter().map(|fact| ParsedFact {
                fact,
                review_node_id: None,
            }));
        }
    }

    any_answered.then_some(facts)
}

#[derive(Deserialize)]
struct GraphqlEventPrConnection {
    nodes: Vec<Option<GraphqlEventPrNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlEventPrNode {
    number: u64,
    url: String,
    head_ref_name: String,
    is_draft: bool,
    created_at: String,
    closed_at: Option<String>,
    timeline_items: Option<GraphqlPrTimelineConnection>,
    reviews: Option<GraphqlReviewConnection>,
}

#[derive(Deserialize)]
struct GraphqlPrTimelineConnection {
    nodes: Vec<Option<GraphqlPrTimelineNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlPrTimelineNode {
    #[serde(rename = "__typename")]
    kind: String,
    created_at: Option<String>,
}

#[derive(Deserialize)]
struct GraphqlReviewConnection {
    nodes: Vec<Option<GraphqlReviewNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlReviewNode {
    id: String,
    full_database_id: Option<String>,
    state: String,
    submitted_at: Option<String>,
}

fn parse_pr_events(
    value: Option<&serde_json::Value>,
    remote: &RemoteQuery,
) -> Option<Vec<ParsedFact>> {
    let connection = GraphqlEventPrConnection::deserialize(value?).ok()?;
    let wants_opened = remote.wants(Wanted::Fact(FactKind::PrOpened));
    let wants_reviewed = remote.wants(Wanted::Fact(FactKind::PrReviewed));
    let mut facts = Vec::new();
    for node in connection.nodes.into_iter().flatten() {
        if wants_opened && let Some(fact) = parse_pr_opened(&node) {
            facts.push(ParsedFact {
                fact,
                review_node_id: None,
            });
        }
        if wants_reviewed {
            parse_pr_reviews(&node, &mut facts);
        }
    }
    Some(facts)
}

fn parse_pr_opened(node: &GraphqlEventPrNode) -> Option<FoundFact> {
    let first_item = node
        .timeline_items
        .as_ref()
        .and_then(|timeline| timeline.nodes.first())
        .and_then(Option::as_ref);
    let at = match first_item {
        Some(item) if item.kind == "ReadyForReviewEvent" => {
            parse_github_timestamp(item.created_at.as_deref()?)?
        }
        None if node.is_draft => return None,
        _ => parse_github_timestamp(&node.created_at)?,
    };
    Some(FoundFact {
        kind: FactKind::PrOpened,
        number: Some(node.number),
        branch: Some(node.head_ref_name.clone()),
        url: node.url.clone(),
        at,
        mark: String::new(),
        result: None,
    })
}

fn parse_pr_reviews(node: &GraphqlEventPrNode, out: &mut Vec<ParsedFact>) {
    let closed_at = node.closed_at.as_deref().and_then(parse_github_timestamp);
    let Some(reviews) = node.reviews.as_ref() else {
        return;
    };
    for review in reviews.nodes.iter().flatten() {
        let result = match review.state.as_str() {
            "APPROVED" => ReviewResult::Approved,
            "CHANGES_REQUESTED" => ReviewResult::ChangesRequested,
            "COMMENTED" => ReviewResult::Commented,
            _ => continue,
        };
        let Some(at) = review
            .submitted_at
            .as_deref()
            .and_then(parse_github_timestamp)
        else {
            continue;
        };
        if closed_at.is_some_and(|closed| at > closed) {
            continue;
        }
        let mark = review
            .full_database_id
            .clone()
            .unwrap_or_else(|| review.id.clone());
        let review_node_id = (result == ReviewResult::Commented).then(|| review.id.clone());
        out.push(ParsedFact {
            fact: FoundFact {
                kind: FactKind::PrReviewed,
                number: Some(node.number),
                branch: Some(node.head_ref_name.clone()),
                url: node.url.clone(),
                at,
                mark,
                result: Some(result),
            },
            review_node_id,
        });
    }
}

#[derive(Deserialize)]
struct GraphqlIssueConnection {
    nodes: Vec<Option<GraphqlIssueNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlIssueNode {
    number: u64,
    url: String,
    timeline_items: Option<GraphqlAssignedConnection>,
}

#[derive(Deserialize)]
struct GraphqlAssignedConnection {
    nodes: Vec<Option<GraphqlAssignedNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlAssignedNode {
    id: Option<String>,
    created_at: Option<String>,
    assignee: Option<GraphqlAssignee>,
}

#[derive(Deserialize)]
struct GraphqlAssignee {
    login: Option<String>,
}

fn parse_issue_assigned(
    value: Option<&serde_json::Value>,
    viewer_login: &str,
) -> Option<Vec<FoundFact>> {
    let connection = GraphqlIssueConnection::deserialize(value?).ok()?;
    let mut facts = Vec::new();
    for issue in connection.nodes.into_iter().flatten() {
        parse_issue_assigned_events(issue, viewer_login, &mut facts);
    }
    Some(facts)
}

fn parse_issue_assigned_events(
    issue: GraphqlIssueNode,
    viewer_login: &str,
    out: &mut Vec<FoundFact>,
) {
    let Some(timeline) = issue.timeline_items else {
        return;
    };
    for item in timeline.nodes.into_iter().flatten() {
        let assignee_login = item.assignee.as_ref().and_then(|a| a.login.as_deref());
        if !assignee_login.is_some_and(|login| login.eq_ignore_ascii_case(viewer_login)) {
            continue;
        }
        let (Some(id), Some(created_at)) = (item.id, item.created_at) else {
            continue;
        };
        let Some(at) = parse_github_timestamp(&created_at) else {
            continue;
        };
        out.push(FoundFact {
            kind: FactKind::IssueAssigned,
            number: Some(issue.number),
            branch: None,
            url: issue.url.clone(),
            at,
            mark: id,
            result: None,
        });
    }
}

#[derive(Deserialize)]
struct GraphqlCiPrConnection {
    nodes: Vec<Option<GraphqlCiPrNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlCiPrNode {
    number: u64,
    url: String,
    head_ref_name: String,
    head_ref_oid: String,
    commits: GraphqlCiCommitConnection,
}

#[derive(Deserialize)]
struct GraphqlCiCommitConnection {
    nodes: Vec<Option<GraphqlCiCommitNode>>,
}

#[derive(Deserialize)]
struct GraphqlCiCommitNode {
    commit: GraphqlCiCommit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlCiCommit {
    status_check_rollup: Option<GraphqlCiRollup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlCiDefaultBranch {
    name: String,
    target: Option<GraphqlCiDefaultTarget>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlCiDefaultTarget {
    oid: String,
    url: Option<String>,
    status_check_rollup: Option<GraphqlCiRollup>,
}

#[derive(Deserialize)]
pub(crate) struct GraphqlCiRollup {
    contexts: GraphqlCiContexts,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlCiContexts {
    #[serde(default)]
    check_run_counts_by_state: Vec<GraphqlStateCount>,
    #[serde(default)]
    status_context_counts_by_state: Vec<GraphqlStateCount>,
    #[serde(default)]
    nodes: Vec<Option<GraphqlCiContextNode>>,
}

#[derive(Deserialize)]
struct GraphqlStateCount {
    state: String,
    count: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlCiContextNode {
    completed_at: Option<String>,
    created_at: Option<String>,
}

fn parse_ci_prs(value: Option<&serde_json::Value>) -> Option<Vec<FoundFact>> {
    let connection = GraphqlCiPrConnection::deserialize(value?).ok()?;
    let facts = connection
        .nodes
        .into_iter()
        .flatten()
        .filter_map(|node| {
            let rollup = node
                .commits
                .nodes
                .into_iter()
                .flatten()
                .next()?
                .commit
                .status_check_rollup?;
            let at = ci_failed_at(&rollup)?;
            Some(FoundFact {
                kind: FactKind::CiFailed,
                number: Some(node.number),
                branch: Some(node.head_ref_name),
                url: node.url,
                at,
                mark: node.head_ref_oid,
                result: None,
            })
        })
        .collect();
    Some(facts)
}

fn parse_ci_default(value: Option<&serde_json::Value>) -> Option<Option<FoundFact>> {
    let value = value?;
    if value.is_null() {
        return Some(None);
    }
    let default_branch = GraphqlCiDefaultBranch::deserialize(value).ok()?;
    let Some(target) = default_branch.target else {
        return Some(None);
    };
    let Some(rollup) = target.status_check_rollup else {
        return Some(None);
    };
    let Some(at) = ci_failed_at(&rollup) else {
        return Some(None);
    };
    let Some(url) = target.url else {
        return Some(None);
    };
    Some(Some(FoundFact {
        kind: FactKind::CiFailed,
        number: None,
        branch: Some(default_branch.name),
        url,
        at,
        mark: target.oid,
        result: None,
    }))
}

pub(crate) fn ci_failed_at(rollup: &GraphqlCiRollup) -> Option<u64> {
    let counts = rollup
        .contexts
        .check_run_counts_by_state
        .iter()
        .chain(&rollup.contexts.status_context_counts_by_state);
    let mut failed = false;
    for entry in counts {
        if entry.count == 0 {
            continue;
        }
        match entry.state.as_str() {
            "QUEUED" | "IN_PROGRESS" | "PENDING" | "REQUESTED" | "WAITING" | "EXPECTED" => {
                return None;
            }
            "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE" | "ERROR" => failed = true,
            _ => {}
        }
    }
    if !failed {
        return None;
    }
    rollup
        .contexts
        .nodes
        .iter()
        .flatten()
        .filter_map(|node| node.completed_at.as_deref().or(node.created_at.as_deref()))
        .filter_map(parse_github_timestamp)
        .max()
}

#[derive(Deserialize)]
struct GraphqlMergedConnection {
    nodes: Vec<Option<GraphqlMergedNode>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphqlMergedNode {
    number: u64,
    url: String,
    head_ref_name: String,
    merged_at: String,
}

fn parse_merged_prs(value: Option<&serde_json::Value>) -> Option<Vec<MergedPr>> {
    let connection = GraphqlMergedConnection::deserialize(value?).ok()?;
    let merged = connection.nodes.into_iter().flatten().filter_map(|node| {
        Some(MergedPr {
            merged_at: parse_github_timestamp(&node.merged_at)?,
            number: node.number,
            url: node.url,
            branch: node.head_ref_name,
        })
    });
    Some(merged.collect())
}

fn parse_branch_summary_values(
    pr_value: serde_json::Value,
    ref_value: serde_json::Value,
) -> Result<BranchSummary> {
    let connection: GraphqlPrConnection =
        serde_json::from_value(pr_value).context("Failed to parse GraphQL PR data")?;
    let branch_ref: Option<GraphqlBranchRef> =
        serde_json::from_value(ref_value).context("Failed to parse GraphQL ref data")?;
    let pr = connection.nodes.into_iter().next().map(|node| {
        let check_items = node
            .commits
            .nodes
            .first()
            .map(|node| check_items_for_commit(&node.commit))
            .unwrap_or_default();
        let (checks, check_meta) = aggregate_checks(&check_items);
        PrSummary {
            number: node.number,
            title: node.title,
            state: node.state,
            is_draft: node.is_draft,
            checks,
            check_meta,
            url: Some(node.url),
            closing_issues: node
                .closing_issues
                .map(|issues| issues.nodes.into_iter().map(Into::into).collect())
                .unwrap_or_default(),
        }
    });
    let branch_checks = branch_ref
        .and_then(|branch_ref| branch_ref.target)
        .and_then(|commit| summarize_checks(&check_items_for_commit(&commit)));
    let checks = pr
        .as_ref()
        .and_then(|pr| {
            pr.checks.clone().map(|state| CheckSummary {
                state,
                meta: pr.check_meta.clone(),
            })
        })
        .or(branch_checks);
    Ok(BranchSummary { pr, checks })
}

fn get_pr_cache_path() -> Result<PathBuf> {
    let cache_dir = crate::xdg::cache_dir()?;
    std::fs::create_dir_all(&cache_dir)?;
    Ok(cache_dir.join("pr_status_cache.json"))
}

pub fn load_pr_cache() -> HashMap<PathBuf, HashMap<String, PrSummary>> {
    if let Ok(path) = get_pr_cache_path()
        && path.exists()
        && let Ok(content) = std::fs::read_to_string(&path)
    {
        return serde_json::from_str(&content).unwrap_or_default();
    }
    HashMap::new()
}

pub fn save_pr_cache(statuses: &HashMap<PathBuf, HashMap<String, PrSummary>>) {
    let Ok(path) = get_pr_cache_path() else {
        return;
    };
    let lock_path = path.with_extension("json.lock");
    let lock_file = match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(_) => return,
    };
    let Ok(_lock) = Flock::lock(lock_file, FlockArg::LockExclusive).map_err(|(_file, errno)| errno)
    else {
        return;
    };

    let mut merged = load_pr_cache();
    for (repo, prs) in statuses {
        if prs.is_empty() {
            merged.remove(repo);
        } else {
            merged.insert(repo.clone(), prs.clone());
        }
    }
    let Ok(content) = serde_json::to_string(&merged) else {
        return;
    };
    let _ = write_atomic(&path, content.as_bytes());
}

fn get_check_cache_path() -> Result<PathBuf> {
    let cache_dir = crate::xdg::cache_dir()?;
    std::fs::create_dir_all(&cache_dir)?;
    Ok(cache_dir.join("check_status_cache.json"))
}

pub fn load_check_cache() -> HashMap<PathBuf, HashMap<String, CheckSummary>> {
    if let Ok(path) = get_check_cache_path()
        && path.exists()
        && let Ok(content) = std::fs::read_to_string(&path)
    {
        return serde_json::from_str(&content).unwrap_or_default();
    }
    HashMap::new()
}

pub fn save_check_cache(statuses: &HashMap<PathBuf, HashMap<String, CheckSummary>>) {
    let Ok(path) = get_check_cache_path() else {
        return;
    };
    let lock_path = path.with_extension("json.lock");
    let lock_file = match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(_) => return,
    };
    let Ok(_lock) = Flock::lock(lock_file, FlockArg::LockExclusive).map_err(|(_file, errno)| errno)
    else {
        return;
    };

    let mut merged = load_check_cache();
    for (repo, checks) in statuses {
        if checks.is_empty() {
            merged.remove(repo);
        } else {
            merged.insert(repo.clone(), checks.clone());
        }
    }
    let Ok(content) = serde_json::to_string(&merged) else {
        return;
    };
    let _ = write_atomic(&path, content.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_item(status: Option<&str>, conclusion: Option<&str>) -> CheckRollupItem {
        CheckRollupItem {
            status: status.map(String::from),
            conclusion: conclusion.map(String::from),
            name: None,
            started_at: None,
        }
    }

    #[test]
    fn aggregate_checks_empty() {
        assert_eq!(aggregate_checks(&[]).0, None);
    }

    #[test]
    fn aggregate_checks_all_success() {
        let checks = vec![
            check_item(Some("COMPLETED"), Some("SUCCESS")),
            check_item(Some("COMPLETED"), Some("SUCCESS")),
        ];
        assert_eq!(aggregate_checks(&checks).0, Some(CheckState::Success));
    }

    #[test]
    fn aggregate_checks_with_failure() {
        let checks = vec![
            check_item(Some("COMPLETED"), Some("SUCCESS")),
            check_item(Some("COMPLETED"), Some("FAILURE")),
        ];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Failure {
                passed: 1,
                total: 2
            })
        );
    }

    #[test]
    fn aggregate_checks_with_pending() {
        let checks = vec![
            check_item(Some("COMPLETED"), Some("SUCCESS")),
            check_item(Some("IN_PROGRESS"), None),
        ];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Pending {
                passed: 1,
                total: 2
            })
        );
    }

    #[test]
    fn aggregate_checks_failure_takes_priority_over_pending() {
        let checks = vec![
            check_item(Some("COMPLETED"), Some("SUCCESS")),
            check_item(Some("COMPLETED"), Some("FAILURE")),
            check_item(Some("IN_PROGRESS"), None),
        ];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Failure {
                passed: 1,
                total: 3
            })
        );
    }

    #[test]
    fn aggregate_checks_status_context_success() {
        let checks = vec![check_item(Some("SUCCESS"), None)];
        assert_eq!(aggregate_checks(&checks).0, Some(CheckState::Success));
    }

    #[test]
    fn aggregate_checks_status_context_pending() {
        let checks = vec![check_item(Some("PENDING"), None)];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Pending {
                passed: 0,
                total: 1
            })
        );
    }

    #[test]
    fn aggregate_checks_status_context_error() {
        let checks = vec![check_item(Some("ERROR"), None)];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Failure {
                passed: 0,
                total: 1
            })
        );
    }

    #[test]
    fn aggregate_checks_all_skipped_returns_success() {
        let checks = vec![
            check_item(Some("COMPLETED"), Some("SKIPPED")),
            check_item(Some("COMPLETED"), Some("NEUTRAL")),
        ];
        assert_eq!(aggregate_checks(&checks).0, Some(CheckState::Success));
    }

    #[test]
    fn aggregate_checks_skipped_not_counted_in_total() {
        let checks = vec![
            check_item(Some("COMPLETED"), Some("SUCCESS")),
            check_item(Some("COMPLETED"), Some("SKIPPED")),
            check_item(Some("IN_PROGRESS"), None),
        ];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Pending {
                passed: 1,
                total: 2
            })
        );
    }

    #[test]
    fn aggregate_checks_cancelled_is_failure() {
        let checks = vec![check_item(Some("COMPLETED"), Some("CANCELLED"))];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Failure {
                passed: 0,
                total: 1
            })
        );
    }

    #[test]
    fn aggregate_checks_timed_out_is_failure() {
        let checks = vec![check_item(Some("COMPLETED"), Some("TIMED_OUT"))];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Failure {
                passed: 0,
                total: 1
            })
        );
    }

    #[test]
    fn aggregate_checks_mixed_check_types() {
        let checks = vec![
            check_item(Some("COMPLETED"), Some("SUCCESS")),
            check_item(Some("IN_PROGRESS"), None),
            check_item(Some("SUCCESS"), None),
        ];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Pending {
                passed: 2,
                total: 3
            })
        );
    }

    #[test]
    fn aggregate_checks_queued_is_pending() {
        let checks = vec![check_item(Some("QUEUED"), None)];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Pending {
                passed: 0,
                total: 1
            })
        );
    }

    #[test]
    fn aggregate_checks_waiting_is_pending() {
        let checks = vec![check_item(Some("WAITING"), None)];
        assert_eq!(
            aggregate_checks(&checks).0,
            Some(CheckState::Pending {
                passed: 0,
                total: 1
            })
        );
    }

    #[test]
    fn graphql_check_node_to_rollup_item_check_run() {
        let node = GraphqlCheckNode::CheckRun {
            name: Some("build".to_string()),
            status: Some("COMPLETED".to_string()),
            conclusion: Some("SUCCESS".to_string()),
            started_at: Some("2026-03-24T14:00:00Z".to_string()),
        };
        let item = node.to_rollup_item();
        assert_eq!(item.status.as_deref(), Some("COMPLETED"));
        assert_eq!(item.conclusion.as_deref(), Some("SUCCESS"));
        assert_eq!(item.name.as_deref(), Some("build"));
        assert_eq!(item.started_at.as_deref(), Some("2026-03-24T14:00:00Z"));
    }

    #[test]
    fn graphql_check_node_to_rollup_item_status_context() {
        let node = GraphqlCheckNode::StatusContext {
            context: Some("ci/circleci".to_string()),
            state: Some("PENDING".to_string()),
            created_at: Some("2026-03-24T14:00:00Z".to_string()),
        };
        let item = node.to_rollup_item();
        assert_eq!(item.status.as_deref(), Some("PENDING"));
        assert_eq!(item.conclusion, None);
        assert_eq!(item.name.as_deref(), Some("ci/circleci"));
        assert_eq!(item.started_at.as_deref(), Some("2026-03-24T14:00:00Z"));
    }

    #[test]
    fn main_branch_checks_only_display_failures() {
        let success = CheckSummary {
            state: CheckState::Success,
            meta: None,
        };
        let pending = CheckSummary {
            state: CheckState::Pending {
                passed: 1,
                total: 2,
            },
            meta: None,
        };
        let failure = CheckSummary {
            state: CheckState::Failure {
                passed: 1,
                total: 2,
            },
            meta: None,
        };

        assert!(!success.should_display_for_branch("main"));
        assert!(!pending.should_display_for_branch("main"));
        assert!(failure.should_display_for_branch("main"));
        assert!(!success.should_display_for_branch("master"));
        assert!(success.should_display_for_branch("feature"));
        assert!(pending.should_display_for_branch("feature"));
    }

    #[test]
    fn parses_branch_checks_without_pr() {
        let repository = serde_json::from_value(serde_json::json!({
            "pr_br0_feature": { "nodes": [] },
            "ref_br0_feature": {
                "target": {
                    "statusCheckRollup": {
                        "contexts": {
                            "nodes": [
                                {
                                    "__typename": "CheckRun",
                                    "name": "build",
                                    "status": "COMPLETED",
                                    "conclusion": "SUCCESS",
                                    "startedAt": "2026-03-24T14:00:00Z"
                                }
                            ]
                        }
                    }
                }
            }
        }))
        .unwrap();

        let mut repository: HashMap<String, serde_json::Value> = repository;
        let summary = parse_branch_summary_values(
            repository.remove("pr_br0_feature").unwrap(),
            repository.remove("ref_br0_feature").unwrap(),
        )
        .unwrap();

        assert!(summary.pr.is_none());
        assert_eq!(
            summary.checks.as_ref().map(|checks| &checks.state),
            Some(&CheckState::Success)
        );
    }

    #[test]
    fn graphql_closing_issues_include_their_repository() {
        let issue = serde_json::json!({
            "number": 308,
            "repository": { "name": "workmux", "owner": { "login": "raine" } }
        });
        let summary = parse_branch_summary_values(
            serde_json::json!({
                "nodes": [{
                    "number": 42,
                    "title": "Feature",
                    "state": "OPEN",
                    "isDraft": false,
                    "url": "https://github.com/raine/workmux/pull/42",
                    "closingIssuesReferences": { "nodes": [issue] },
                    "commits": { "nodes": [] }
                }]
            }),
            serde_json::Value::Null,
        )
        .unwrap();

        assert_eq!(
            summary.pr.unwrap().closing_issues,
            vec![ClosingIssue {
                number: 308,
                repository: "raine/workmux".to_string(),
            }]
        );
    }

    #[test]
    fn old_pr_cache_entry_defaults_closing_issues() {
        let pr: PrSummary = serde_json::from_value(serde_json::json!({
            "number": 42,
            "title": "Feature",
            "state": "OPEN",
            "isDraft": false,
            "checks": null,
            "url": "https://github.com/raine/workmux/pull/42"
        }))
        .unwrap();

        assert!(pr.closing_issues.is_empty());
    }

    #[test]
    fn closing_issue_field_error_keeps_branch_summary() {
        let remote = remote_query("repo", vec!["feature".to_string()]);
        let data = HashMap::from([(
            "repo_0".to_string(),
            serde_json::json!({
                "pr_r0_b0": { "nodes": [{
                    "number": 42,
                    "title": "Feature",
                    "state": "OPEN",
                    "isDraft": false,
                    "url": "https://github.com/raine/workmux/pull/42",
                    "closingIssuesReferences": null,
                    "commits": { "nodes": [] }
                }] },
                "ref_r0_b0": null
            }),
        )]);
        let errors = vec![GraphqlError {
            message: "issues unavailable".to_string(),
            path: vec![
                "repo_0".into(),
                "pr_r0_b0".into(),
                "nodes".into(),
                0.into(),
                "closingIssuesReferences".into(),
            ],
        }];

        let outcome = parse_remote_query(&data, &errors, 0, &remote, None, None).unwrap();
        assert_eq!(outcome.branches["feature"].pr.as_ref().unwrap().number, 42);
        assert!(
            outcome.branches["feature"]
                .pr
                .as_ref()
                .unwrap()
                .closing_issues
                .is_empty()
        );
    }

    #[test]
    fn pr_checks_take_precedence_over_branch_checks() {
        let repository = serde_json::from_value(serde_json::json!({
            "pr_br0_feature": {
                "nodes": [{
                    "number": 42,
                    "title": "Feature",
                    "state": "OPEN",
                    "isDraft": false,
                    "url": "https://github.com/owner/repo/pull/42",
                    "commits": {
                        "nodes": [{
                            "commit": {
                                "statusCheckRollup": {
                                    "contexts": {
                                        "nodes": [{
                                            "__typename": "CheckRun",
                                            "name": "test",
                                            "status": "COMPLETED",
                                            "conclusion": "FAILURE",
                                            "startedAt": null
                                        }]
                                    }
                                }
                            }
                        }]
                    }
                }]
            },
            "ref_br0_feature": {
                "target": {
                    "statusCheckRollup": {
                        "contexts": {
                            "nodes": [{
                                "__typename": "CheckRun",
                                "name": "build",
                                "status": "COMPLETED",
                                "conclusion": "SUCCESS",
                                "startedAt": null
                            }]
                        }
                    }
                }
            }
        }))
        .unwrap();

        let mut repository: HashMap<String, serde_json::Value> = repository;
        let summary = parse_branch_summary_values(
            repository.remove("pr_br0_feature").unwrap(),
            repository.remove("ref_br0_feature").unwrap(),
        )
        .unwrap();

        assert_eq!(summary.pr.as_ref().map(|pr| pr.number), Some(42));
        assert_eq!(
            summary.checks.as_ref().map(|checks| &checks.state),
            Some(&CheckState::Failure {
                passed: 0,
                total: 1,
            })
        );
    }

    #[test]
    fn parse_github_timestamp_valid() {
        assert_eq!(
            parse_github_timestamp("2026-03-24T14:02:00Z"),
            Some(1774360920)
        );
        assert_eq!(parse_github_timestamp("1970-01-01T00:00:00Z"), Some(0));
    }

    #[test]
    fn parse_github_timestamp_invalid() {
        assert_eq!(parse_github_timestamp(""), None);
        assert_eq!(parse_github_timestamp("not a date"), None);
        assert_eq!(parse_github_timestamp("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn aggregate_checks_captures_failing_name() {
        let checks = vec![
            CheckRollupItem {
                status: Some("COMPLETED".into()),
                conclusion: Some("SUCCESS".into()),
                name: Some("build".into()),
                started_at: None,
            },
            CheckRollupItem {
                status: Some("COMPLETED".into()),
                conclusion: Some("FAILURE".into()),
                name: Some("lint-check".into()),
                started_at: None,
            },
        ];
        let (state, meta) = aggregate_checks(&checks);
        assert_eq!(
            state,
            Some(CheckState::Failure {
                passed: 1,
                total: 2
            })
        );
        assert_eq!(
            meta.as_ref().and_then(|m| m.failing_name.as_deref()),
            Some("lint-check")
        );
    }

    fn remote_query(name: &str, branches: Vec<String>) -> RemoteQuery {
        RemoteQuery {
            hostname: "github.com".to_string(),
            owner: "owner".to_string(),
            name: name.to_string(),
            branches,
            locals: Vec::new(),
        }
    }

    #[test]
    fn batch_query_uses_variables_for_repository_and_branch_values() {
        let branch = "feat/quote-\"-line\n-unicode-雪".to_string();
        let body = build_batch_body(&[remote_query("repo", vec![branch.clone()])], None).unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let query = body["query"].as_str().unwrap();

        assert!(!query.contains(&branch));
        assert!(query.contains("closingIssuesReferences"));
        assert_eq!(body["variables"]["head_0_0"], branch);
        assert_eq!(
            body["variables"]["qualified_0_0"],
            "refs/heads/feat/quote-\"-line\n-unicode-雪"
        );
    }

    #[test]
    fn batch_packing_limits_total_branches() {
        let remotes = (0..33)
            .map(|index| remote_query(&format!("repo-{index}"), vec!["main".to_string()]))
            .collect();
        let chunks = pack_remote_queries(remotes, None);

        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 32);
        assert_eq!(chunks[1].len(), 1);
    }

    #[test]
    fn batch_packing_keeps_oversized_repository_atomic() {
        let branches = (0..(MAX_BATCH_BRANCHES + 8))
            .map(|index| format!("branch-{index}"))
            .collect();
        let chunks = pack_remote_queries(
            vec![
                remote_query("large", branches),
                remote_query("next", vec!["main".to_string()]),
            ],
            None,
        );

        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 1);
        assert_eq!(chunks[0][0].branches.len(), MAX_BATCH_BRANCHES + 8);
        assert_eq!(chunks[1][0].name, "next");
    }

    #[test]
    fn batch_packing_limits_serialized_body_size() {
        let long_branch = "x".repeat(MAX_BATCH_BODY_BYTES);
        let chunks = pack_remote_queries(
            vec![
                remote_query("first", vec![long_branch.clone()]),
                remote_query("second", vec![long_branch]),
            ],
            None,
        );

        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 1);
        assert_eq!(chunks[1].len(), 1);
    }

    fn branch_request(name: &str) -> BranchQueryRequest {
        BranchQueryRequest {
            repo_key: PathBuf::from(format!("/{name}/.git")),
            repo_root: PathBuf::from(format!("/{name}")),
            branches: vec!["main".to_string()],
            wanted: BTreeSet::new(),
        }
    }

    fn resolve_by_directory(repo_root: &Path) -> Result<ResolvedRepoContext> {
        let name = repo_root.file_name().unwrap().to_string_lossy();
        Ok((
            "owner".to_string(),
            name.into_owned(),
            "github.com".to_string(),
        ))
    }

    fn empty_answer(body: &[u8]) -> BatchGraphqlResponse {
        let request: serde_json::Value = serde_json::from_slice(body).unwrap();
        let repositories = request["variables"]
            .as_object()
            .unwrap()
            .keys()
            .filter_map(|key| key.strip_prefix("owner_"))
            .map(|index| {
                (
                    format!("repo_{index}"),
                    serde_json::json!({
                        format!("pr_r{index}_b0"): { "nodes": [] },
                        format!("ref_r{index}_b0"): null
                    }),
                )
            })
            .collect();
        BatchGraphqlResponse {
            data: Some(repositories),
            errors: Vec::new(),
        }
    }

    #[test]
    fn two_repositories_share_one_request() {
        let mut calls = 0;
        let outcomes = fetch_unless_backing_off(
            &Mutex::new(RateLimitBackoff::new()),
            Instant::now(),
            vec![branch_request("one"), branch_request("two")],
            &mut FactQueryContext::default(),
            &mut resolve_by_directory,
            &mut |_, body| {
                calls += 1;
                Ok(empty_answer(body))
            },
        );

        assert_eq!(calls, 1);
        assert_eq!(outcomes.len(), 2);
    }

    #[test]
    fn rate_limit_stops_requests_until_backoff_ends() {
        let backoff = Mutex::new(RateLimitBackoff::new());
        let start = Instant::now();
        let calls = std::cell::Cell::new(0);
        let fetch_at = |seconds: u64, limited: bool| {
            calls.set(0);
            let outcomes = fetch_unless_backing_off(
                &backoff,
                start + Duration::from_secs(seconds),
                vec![branch_request("one"), branch_request("two")],
                &mut FactQueryContext::default(),
                &mut resolve_by_directory,
                &mut |_, body| {
                    calls.set(calls.get() + 1);
                    if limited {
                        Err(RateLimited.into())
                    } else {
                        Ok(empty_answer(body))
                    }
                },
            );
            (calls.get(), outcomes.len())
        };

        assert_eq!(fetch_at(0, true), (1, 0));
        assert_eq!(fetch_at(59, true), (0, 0));
        assert_eq!(fetch_at(60, true), (1, 0));
        assert_eq!(fetch_at(179, false), (0, 0));
        assert_eq!(fetch_at(180, false), (1, 2));
        assert_eq!(fetch_at(181, true), (1, 0));
        assert_eq!(fetch_at(241, false), (1, 2));
    }

    #[test]
    fn rate_limit_backoff_is_capped_at_fifteen_minutes() {
        let mut backoff = RateLimitBackoff::new();
        let now = Instant::now();
        let delays: Vec<u64> = (0..6)
            .map(|_| {
                backoff.record_rate_limit(now);
                (backoff.retry_at.unwrap() - now).as_secs() / 60
            })
            .collect();

        assert_eq!(delays, [1, 2, 4, 8, 15, 15]);
    }

    #[test]
    fn rate_limited_repository_lookup_stops_the_batch() {
        let mut lookups = 0;
        let backoff = Mutex::new(RateLimitBackoff::new());
        let now = Instant::now();
        let outcomes = fetch_unless_backing_off(
            &backoff,
            now,
            vec![branch_request("one"), branch_request("two")],
            &mut FactQueryContext::default(),
            &mut |_| {
                lookups += 1;
                Err(RateLimited.into())
            },
            &mut |_, _| panic!("no query may follow a rate-limited lookup"),
        );

        assert!(outcomes.is_empty());
        assert_eq!(lookups, 1);
        assert!(lock_ignoring_poison(&backoff).is_waiting(now));
    }

    #[test]
    fn missing_repository_is_looked_up_again_only_after_an_hour() {
        let cache = RepoContextCache::default();
        let start = Instant::now();
        let mut lookups = 0;
        let mut resolve_at = |secs| {
            let result = resolve_repo_context(
                &cache,
                "/repo/.git".into(),
                start + Duration::from_secs(secs),
                || {
                    lookups += 1;
                    Err(RepositoryNotFound.into())
                },
            );
            assert!(result.unwrap_err().is::<RepositoryNotFound>());
            lookups
        };

        assert_eq!(resolve_at(0), 1);
        assert_eq!(resolve_at(3599), 1);
        assert_eq!(resolve_at(3600), 2);
    }

    #[test]
    fn a_project_without_a_github_remote_is_looked_up_again_after_five_minutes() {
        assert!(has_no_github_remote("no git remotes found\n"));
        assert!(!has_no_github_remote("error connecting to api.github.com"));
        let minutes = |error| lookup_retry(&error).map(|delay| delay.as_secs() / 60);
        assert_eq!(minutes(NoGithubRemote.into()), Some(5));
        assert_eq!(minutes(RepositoryNotFound.into()), Some(60));
        assert_eq!(minutes(anyhow!("error connecting")), None);
    }

    #[test]
    fn failed_lookup_is_retried_and_success_is_kept() {
        let cache = RepoContextCache::default();
        let now = Instant::now();
        let context = ("o".to_string(), "r".to_string(), "github.com".to_string());
        let resolve = |answer: Result<ResolvedRepoContext>| {
            resolve_repo_context(&cache, "/repo/.git".into(), now, || answer)
        };

        assert!(resolve(Err(anyhow!("network is down"))).is_err());
        assert_eq!(resolve(Ok(context.clone())).unwrap(), context);
        assert_eq!(resolve(Err(anyhow!("not asked"))).unwrap(), context);
    }

    #[test]
    fn rate_limit_during_repository_retries_stops_the_rest() {
        let remotes = ["one", "two", "three"].map(|name| remote_query(name, vec!["main".into()]));
        let mut calls = 0;
        let result = execute_remote_chunk(&remotes, None, &mut |_, _| {
            calls += 1;
            if calls == 1 {
                Err(anyhow!("HTTP 502"))
            } else {
                Err(RateLimited.into())
            }
        });

        assert!(result.is_err());
        assert_eq!(calls, 2);
    }

    #[test]
    fn recognizes_github_rate_limit_errors() {
        for stderr in [
            "gh: API rate limit exceeded for user ID 1.",
            "GraphQL: API rate limit already exceeded for user ID 1.",
            "gh: You have exceeded a secondary rate limit. (HTTP 403)",
            "gh: HTTP 429",
        ] {
            assert!(is_rate_limit_message(stderr), "{stderr}");
        }
        assert!(!is_rate_limit_message("gh: Not Found (HTTP 404)"));
    }

    #[test]
    fn unscoped_batch_failure_retries_each_repository_once() {
        let remotes = vec![
            remote_query("one", vec!["main".to_string()]),
            remote_query("two", vec!["main".to_string()]),
            remote_query("three", vec!["main".to_string()]),
        ];
        let mut calls = 0;
        let outcomes = execute_remote_chunk(&remotes, None, &mut |_hostname, body| {
            calls += 1;
            if calls == 1 {
                return Ok(BatchGraphqlResponse {
                    data: None,
                    errors: vec![GraphqlError {
                        message: "unscoped".to_string(),
                        path: Vec::new(),
                    }],
                });
            }
            let request: serde_json::Value = serde_json::from_slice(body).unwrap();
            assert_eq!(
                request["variables"]
                    .as_object()
                    .unwrap()
                    .keys()
                    .filter(|key| key.starts_with("owner_"))
                    .count(),
                1
            );
            Ok(BatchGraphqlResponse {
                data: Some(HashMap::from([(
                    "repo_0".to_string(),
                    serde_json::json!({
                        "pr_r0_b0": { "nodes": [] },
                        "ref_r0_b0": null
                    }),
                )])),
                errors: Vec::new(),
            })
        })
        .unwrap();

        assert_eq!(calls, 4);
        assert_eq!(outcomes.len(), 3);
        assert!(outcomes.into_iter().all(|outcome| {
            outcome.is_some_and(|outcome| outcome.branches.contains_key("main"))
        }));
    }

    #[test]
    fn batch_parser_accepts_sibling_data_on_unsuccessful_command() {
        let response: BatchGraphqlResponse = serde_json::from_value(serde_json::json!({
            "data": {
                "repo_0": null,
                "repo_1": {
                    "pr_r1_b0": { "nodes": [] },
                    "ref_r1_b0": null
                }
            },
            "errors": [
                { "message": "hidden", "path": ["repo_0"] }
            ]
        }))
        .unwrap();
        let remotes = [
            remote_query("hidden", vec!["main".to_string()]),
            remote_query("visible", vec!["feature".to_string()]),
        ];
        let mut response = Some(response);
        let outcomes = execute_remote_chunk(&remotes, None, &mut |_hostname, _body| {
            Ok(response.take().unwrap())
        })
        .unwrap();

        assert!(outcomes[0].is_none());
        assert_eq!(
            outcomes[1].as_ref().unwrap().branches.get("feature"),
            Some(&BranchSummary {
                pr: None,
                checks: None,
            })
        );
    }

    #[test]
    fn batch_parser_leaves_nested_failed_branch_unanswered_and_keeps_siblings() {
        let successful_commit = serde_json::json!({
            "statusCheckRollup": {
                "contexts": {
                    "nodes": [{
                        "__typename": "CheckRun",
                        "name": "test",
                        "status": "COMPLETED",
                        "conclusion": "SUCCESS",
                        "startedAt": null
                    }]
                }
            }
        });
        for failed_alias in ["pr_r0_b0", "ref_r0_b0"] {
            let failed_commit = serde_json::json!({ "statusCheckRollup": null });
            let (pr_commit, ref_commit, path) = if failed_alias == "pr_r0_b0" {
                (
                    &failed_commit,
                    &successful_commit,
                    serde_json::json!([
                        "repo_0",
                        failed_alias,
                        "nodes",
                        0,
                        "commits",
                        "nodes",
                        0,
                        "commit",
                        "statusCheckRollup"
                    ]),
                )
            } else {
                (
                    &successful_commit,
                    &failed_commit,
                    serde_json::json!(["repo_0", failed_alias, "target", "statusCheckRollup"]),
                )
            };
            let response: BatchGraphqlResponse = serde_json::from_value(serde_json::json!({
                "data": {
                    "repo_0": {
                        "pr_r0_b0": { "nodes": [{
                            "number": 42,
                            "title": "Feature",
                            "state": "OPEN",
                            "isDraft": false,
                            "url": "https://github.com/owner/repo/pull/42",
                            "commits": { "nodes": [{ "commit": pr_commit }] }
                        }] },
                        "ref_r0_b0": { "target": ref_commit },
                        "pr_r0_b1": { "nodes": [] },
                        "ref_r0_b1": null
                    },
                    "repo_1": {
                        "pr_r1_b0": { "nodes": [] },
                        "ref_r1_b0": null
                    }
                },
                "errors": [{ "message": "rollup resolver failed", "path": path }]
            }))
            .unwrap();
            let remotes = [
                remote_query("one", vec!["failed".to_string(), "healthy".to_string()]),
                remote_query("two", vec!["healthy".to_string()]),
            ];
            let mut response = Some(response);
            let outcomes =
                execute_remote_chunk(&remotes, None, &mut |_, _| Ok(response.take().unwrap()))
                    .unwrap();

            let first = &outcomes[0].as_ref().unwrap().branches;
            assert!(!first.contains_key("failed"), "{failed_alias}: {first:?}");
            let healthy = BranchSummary {
                pr: None,
                checks: None,
            };
            assert_eq!(first.get("healthy"), Some(&healthy));
            let second = &outcomes[1].as_ref().unwrap().branches;
            assert_eq!(second.get("healthy"), Some(&healthy));
        }
    }

    #[test]
    fn batch_parser_leaves_directly_failed_branch_unanswered() {
        let response: BatchGraphqlResponse = serde_json::from_value(serde_json::json!({
            "data": {
                "repo_0": {
                    "pr_r0_b0": null,
                    "ref_r0_b0": null
                }
            },
            "errors": [
                { "message": "field failed", "path": ["repo_0", "pr_r0_b0"] }
            ]
        }))
        .unwrap();
        let remote = remote_query("repo", vec!["feature".to_string()]);
        let outcome = parse_remote_query(
            &response.data.unwrap(),
            &response.errors,
            0,
            &remote,
            None,
            None,
        )
        .unwrap();

        assert!(outcome.branches.is_empty());
    }

    fn merged_request(name: &str) -> BranchQueryRequest {
        BranchQueryRequest {
            branches: Vec::new(),
            wanted: BTreeSet::from([Wanted::Merged]),
            ..branch_request(name)
        }
    }

    fn ci_request(name: &str, branches: Vec<String>) -> BranchQueryRequest {
        BranchQueryRequest {
            branches,
            wanted: BTreeSet::from([Wanted::Fact(FactKind::CiFailed)]),
            ..branch_request(name)
        }
    }

    fn fetch_merged(
        requests: Vec<BranchQueryRequest>,
        answer: serde_json::Value,
    ) -> (HashMap<PathBuf, BranchQueryOutcome>, Vec<String>) {
        let mut queries = Vec::new();
        let outcomes = fetch_unless_backing_off(
            &Mutex::new(RateLimitBackoff::new()),
            Instant::now(),
            requests,
            &mut FactQueryContext::default(),
            &mut resolve_by_directory,
            &mut |_, body| {
                let body: serde_json::Value = serde_json::from_slice(body).unwrap();
                queries.push(body["query"].as_str().unwrap().to_string());
                Ok(serde_json::from_value(answer.clone()).unwrap())
            },
        );
        (outcomes, queries)
    }

    #[test]
    fn merged_pull_requests_come_with_the_branches_in_one_request() {
        let node = serde_json::json!({
            "number": 7,
            "url": "https://github.com/owner/app/pull/7",
            "headRefName": "fix/login",
            "mergedAt": "2026-03-24T14:05:00Z"
        });
        let answer = serde_json::json!({"data": {
            "repo_0": { "merged_r0": { "nodes": [node, null] } },
            "repo_1": { "pr_r1_b0": { "nodes": [] }, "ref_r1_b0": null }
        }});

        let (outcomes, queries) =
            fetch_merged(vec![merged_request("app"), branch_request("web")], answer);

        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].matches("states: [MERGED]").count(), 1);
        let app = &outcomes[Path::new("/app/.git")];
        assert_eq!(
            app.merged,
            Some(vec![MergedPr {
                number: 7,
                url: "https://github.com/owner/app/pull/7".to_string(),
                branch: "fix/login".to_string(),
                merged_at: 1_774_361_100,
            }])
        );
        assert_eq!(outcomes[Path::new("/web/.git")].merged, None);
    }

    #[test]
    fn a_failed_list_of_merged_pull_requests_is_not_an_empty_one() {
        let answer = serde_json::json!({
            "data": { "repo_0": { "merged_r0": null } },
            "errors": [{ "message": "field failed", "path": ["repo_0", "merged_r0"] }]
        });

        let (outcomes, _) = fetch_merged(vec![merged_request("app")], answer);

        assert!(outcomes.is_empty());
    }

    #[test]
    fn ci_failed_at_ignores_running_cancelled_and_skipped_and_reads_counts() {
        let rollup = |check_counts: serde_json::Value,
                      status_counts: serde_json::Value,
                      nodes: serde_json::Value| {
            serde_json::from_value::<GraphqlCiRollup>(serde_json::json!({
                "contexts": {
                    "checkRunCountsByState": check_counts,
                    "statusContextCountsByState": status_counts,
                    "nodes": nodes,
                }
            }))
            .unwrap()
        };
        let done_node = serde_json::json!([{ "completedAt": "2026-03-24T14:05:00Z" }]);
        let running = rollup(
            serde_json::json!([
                { "state": "FAILURE", "count": 1 },
                { "state": "IN_PROGRESS", "count": 1 }
            ]),
            serde_json::json!([]),
            done_node.clone(),
        );
        assert_eq!(ci_failed_at(&running), None);

        let waiting = rollup(
            serde_json::json!([
                { "state": "FAILURE", "count": 1 },
                { "state": "WAITING", "count": 1 }
            ]),
            serde_json::json!([]),
            done_node.clone(),
        );
        assert_eq!(ci_failed_at(&waiting), None);

        let requested = rollup(
            serde_json::json!([
                { "state": "FAILURE", "count": 1 },
                { "state": "REQUESTED", "count": 1 }
            ]),
            serde_json::json!([]),
            done_node.clone(),
        );
        assert_eq!(ci_failed_at(&requested), None);

        let cancelled = rollup(
            serde_json::json!([
                { "state": "CANCELLED", "count": 2 },
                { "state": "SKIPPED", "count": 1 }
            ]),
            serde_json::json!([]),
            done_node.clone(),
        );
        assert_eq!(ci_failed_at(&cancelled), None);

        let failed_past_100 = rollup(
            serde_json::json!([
                { "state": "SUCCESS", "count": 120 },
                { "state": "TIMED_OUT", "count": 1 }
            ]),
            serde_json::json!([]),
            done_node.clone(),
        );
        assert_eq!(ci_failed_at(&failed_past_100), Some(1_774_361_100));

        let status_error = rollup(
            serde_json::json!([]),
            serde_json::json!([{ "state": "ERROR", "count": 1 }]),
            serde_json::json!([{ "createdAt": "2026-03-24T14:10:00Z" }]),
        );
        assert_eq!(ci_failed_at(&status_error), Some(1_774_361_400));

        let empty = rollup(
            serde_json::json!([]),
            serde_json::json!([]),
            serde_json::json!([]),
        );
        assert_eq!(ci_failed_at(&empty), None);
    }

    #[test]
    fn facts_error_leaves_repo_badges_intact() {
        let answer = serde_json::json!({
            "data": {
                "repo_0": { "pr_r0_b0": { "nodes": [] }, "ref_r0_b0": null },
                "facts_0": null
            },
            "errors": [{ "message": "boom", "path": ["facts_0"] }]
        });

        let (outcomes, queries) =
            fetch_merged(vec![ci_request("app", vec!["main".to_string()])], answer);

        assert_eq!(queries.len(), 1);
        assert!(queries[0].contains("facts_0: repository"));
        assert!(queries[0].contains("repo_0: repository"));
        let app = &outcomes[Path::new("/app/.git")];
        assert!(app.answered.contains_key("main"));
        assert_eq!(app.facts, None);
    }

    #[test]
    fn ci_facts_parse_pr_and_default_branch_failures() {
        let rollup = serde_json::json!({
            "contexts": {
                "checkRunCountsByState": [{ "state": "FAILURE", "count": 1 }],
                "statusContextCountsByState": [],
                "nodes": [{ "completedAt": "2026-03-24T14:05:00Z" }]
            }
        });
        let answer = serde_json::json!({
            "data": {
                "facts_0": {
                    "ci_prs_r0": {
                        "nodes": [{
                            "number": 9,
                            "url": "https://github.com/owner/app/pull/9",
                            "headRefName": "feat/ci",
                            "headRefOid": "oid9",
                            "commits": { "nodes": [{ "commit": { "statusCheckRollup": rollup } }] }
                        }]
                    },
                    "ci_default_r0": {
                        "name": "main",
                        "target": {
                            "oid": "oidmain",
                            "url": "https://github.com/owner/app/commit/oidmain",
                            "statusCheckRollup": rollup
                        }
                    }
                }
            }
        });

        let (outcomes, _) = fetch_merged(vec![ci_request("app", Vec::new())], answer);
        let facts = outcomes[Path::new("/app/.git")].facts.as_ref().unwrap();
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0].number, Some(9));
        assert_eq!(facts[0].mark, "oid9");
        assert_eq!(facts[1].number, None);
        assert_eq!(facts[1].branch.as_deref(), Some("main"));
        assert_eq!(facts[1].mark, "oidmain");
    }

    fn fact_request(name: &str, kinds: &[FactKind]) -> BranchQueryRequest {
        BranchQueryRequest {
            branches: Vec::new(),
            wanted: kinds.iter().copied().map(Wanted::Fact).collect(),
            ..branch_request(name)
        }
    }

    #[test]
    fn pr_opened_handles_ready_draft_and_converted_prs() {
        let answer = serde_json::json!({
            "data": {
                "facts_0": {
                    "prs_r0": {
                        "nodes": [
                            {
                                "number": 1,
                                "url": "https://github.com/owner/app/pull/1",
                                "headRefName": "feat/ready",
                                "isDraft": false,
                                "createdAt": "2026-03-24T14:00:00Z",
                                "closedAt": null,
                                "timelineItems": { "nodes": [] },
                                "reviews": { "nodes": [] }
                            },
                            {
                                "number": 2,
                                "url": "https://github.com/owner/app/pull/2",
                                "headRefName": "feat/draft",
                                "isDraft": true,
                                "createdAt": "2026-03-24T14:01:00Z",
                                "closedAt": null,
                                "timelineItems": { "nodes": [] },
                                "reviews": { "nodes": [] }
                            },
                            {
                                "number": 3,
                                "url": "https://github.com/owner/app/pull/3",
                                "headRefName": "feat/was-draft",
                                "isDraft": false,
                                "createdAt": "2026-03-24T14:02:00Z",
                                "closedAt": null,
                                "timelineItems": {
                                    "nodes": [{
                                        "__typename": "ReadyForReviewEvent",
                                        "createdAt": "2026-03-24T14:10:00Z"
                                    }]
                                },
                                "reviews": { "nodes": [] }
                            },
                            {
                                "number": 4,
                                "url": "https://github.com/owner/app/pull/4",
                                "headRefName": "feat/converted",
                                "isDraft": true,
                                "createdAt": "2026-03-24T14:03:00Z",
                                "closedAt": null,
                                "timelineItems": {
                                    "nodes": [{
                                        "__typename": "ConvertToDraftEvent",
                                        "createdAt": "2026-03-24T14:12:00Z"
                                    }]
                                },
                                "reviews": { "nodes": [] }
                            }
                        ]
                    }
                }
            }
        });

        let (outcomes, _) = fetch_merged(vec![fact_request("app", &[FactKind::PrOpened])], answer);
        let facts = outcomes[Path::new("/app/.git")].facts.as_ref().unwrap();
        let summary: Vec<(Option<u64>, u64)> = facts.iter().map(|f| (f.number, f.at)).collect();
        assert_eq!(
            summary,
            vec![
                (Some(1), 1_774_360_800),
                (Some(3), 1_774_361_400),
                (Some(4), 1_774_360_980),
            ]
        );
    }

    #[test]
    fn pr_reviewed_filters_pending_dismissed_post_close_and_thread_replies() {
        let primary = serde_json::json!({
            "data": {
                "facts_0": {
                    "prs_r0": {
                        "nodes": [{
                            "number": 11,
                            "url": "https://github.com/owner/app/pull/11",
                            "headRefName": "feat/rev",
                            "isDraft": false,
                            "createdAt": "2026-03-24T14:00:00Z",
                            "closedAt": "2026-03-24T14:20:00Z",
                            "timelineItems": { "nodes": [] },
                            "reviews": {
                                "nodes": [
                                    { "id": "R1", "fullDatabaseId": "101", "state": "APPROVED", "submittedAt": "2026-03-24T14:05:00Z" },
                                    { "id": "R2", "fullDatabaseId": "102", "state": "CHANGES_REQUESTED", "submittedAt": "2026-03-24T14:06:00Z" },
                                    { "id": "R3", "fullDatabaseId": "103", "state": "PENDING", "submittedAt": null },
                                    { "id": "R4", "fullDatabaseId": "104", "state": "DISMISSED", "submittedAt": "2026-03-24T14:07:00Z" },
                                    { "id": "R5", "fullDatabaseId": "105", "state": "APPROVED", "submittedAt": "2026-03-24T14:25:00Z" },
                                    { "id": "R6", "fullDatabaseId": "106", "state": "COMMENTED", "submittedAt": "2026-03-24T14:08:00Z" },
                                    { "id": "R7", "fullDatabaseId": "107", "state": "COMMENTED", "submittedAt": "2026-03-24T14:09:00Z" }
                                ]
                            }
                        }]
                    }
                }
            }
        });
        let replies = serde_json::json!({
            "data": {
                "nodes": [
                    {
                        "id": "R6",
                        "comments": { "totalCount": 1, "nodes": [{ "replyTo": { "id": "C0" } }] }
                    },
                    {
                        "id": "R7",
                        "comments": { "totalCount": 0, "nodes": [] }
                    }
                ]
            }
        });
        let mut calls = 0;
        let mut context = FactQueryContext::default();
        let outcomes = fetch_unless_backing_off(
            &Mutex::new(RateLimitBackoff::new()),
            Instant::now(),
            vec![fact_request("app", &[FactKind::PrReviewed])],
            &mut context,
            &mut resolve_by_directory,
            &mut |_, _| {
                calls += 1;
                let value = if calls == 1 {
                    primary.clone()
                } else {
                    replies.clone()
                };
                Ok(serde_json::from_value(value).unwrap())
            },
        );
        assert_eq!(calls, 2);
        let facts = outcomes[Path::new("/app/.git")].facts.as_ref().unwrap();
        let marks: Vec<(&str, Option<ReviewResult>)> =
            facts.iter().map(|f| (f.mark.as_str(), f.result)).collect();
        assert_eq!(
            marks,
            vec![
                ("101", Some(ReviewResult::Approved)),
                ("102", Some(ReviewResult::ChangesRequested)),
                ("107", Some(ReviewResult::Commented)),
            ]
        );
    }

    #[test]
    fn pr_reviewed_reply_check_failure_drops_reviews_but_keeps_pr_opened() {
        let primary = serde_json::json!({
            "data": {
                "facts_0": {
                    "prs_r0": {
                        "nodes": [{
                            "number": 11,
                            "url": "https://github.com/owner/app/pull/11",
                            "headRefName": "feat/rev",
                            "isDraft": false,
                            "createdAt": "2026-03-24T14:00:00Z",
                            "closedAt": null,
                            "timelineItems": { "nodes": [] },
                            "reviews": {
                                "nodes": [
                                    { "id": "R6", "fullDatabaseId": "106", "state": "COMMENTED", "submittedAt": "2026-03-24T14:08:00Z" }
                                ]
                            }
                        }]
                    }
                }
            }
        });
        let failed_replies = serde_json::json!({
            "errors": [{ "message": "temporary error" }]
        });
        let mut calls = 0;
        let mut context = FactQueryContext::default();
        let outcomes = fetch_unless_backing_off(
            &Mutex::new(RateLimitBackoff::new()),
            Instant::now(),
            vec![fact_request(
                "app",
                &[FactKind::PrOpened, FactKind::PrReviewed],
            )],
            &mut context,
            &mut resolve_by_directory,
            &mut |_, _| {
                calls += 1;
                let value = if calls == 1 {
                    primary.clone()
                } else {
                    failed_replies.clone()
                };
                Ok(serde_json::from_value(value).unwrap())
            },
        );
        let facts = outcomes[Path::new("/app/.git")].facts.as_ref().unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].kind, FactKind::PrOpened);
    }

    #[test]
    fn issue_assigned_learns_viewer_login_and_drops_mismatched_login() {
        let mut context = FactQueryContext::default();
        let first_answer = serde_json::json!({
            "data": { "viewer": { "login": "octocat" } }
        });
        let mut queries = Vec::new();
        let outcomes = fetch_unless_backing_off(
            &Mutex::new(RateLimitBackoff::new()),
            Instant::now(),
            vec![fact_request("app", &[FactKind::IssueAssigned])],
            &mut context,
            &mut resolve_by_directory,
            &mut |_, body| {
                let body: serde_json::Value = serde_json::from_slice(body).unwrap();
                queries.push(body["query"].as_str().unwrap().to_string());
                Ok(serde_json::from_value(first_answer.clone()).unwrap())
            },
        );
        assert!(outcomes.is_empty());
        assert!(queries[0].contains("viewer { login }"));
        assert!(!queries[0].contains("issues_r0"));
        assert_eq!(
            context.viewer_logins.get("github.com").map(String::as_str),
            Some("octocat")
        );

        let second_answer = serde_json::json!({
            "data": {
                "viewer": { "login": "octocat" },
                "facts_0": {
                    "issues_r0": {
                        "nodes": [{
                            "number": 22,
                            "url": "https://github.com/owner/app/issues/22",
                            "timelineItems": {
                                "nodes": [
                                    { "id": "AE_other", "createdAt": "2026-03-24T14:00:00Z", "assignee": { "login": "someone-else" } },
                                    { "id": "AE_me_1", "createdAt": "2026-03-24T14:05:00Z", "assignee": { "login": "OctoCat" } },
                                    { "id": "AE_me_2", "createdAt": "2026-03-24T14:10:00Z", "assignee": { "login": "octocat" } }
                                ]
                            }
                        }]
                    }
                }
            }
        });
        let outcomes = fetch_unless_backing_off(
            &Mutex::new(RateLimitBackoff::new()),
            Instant::now(),
            vec![fact_request("app", &[FactKind::IssueAssigned])],
            &mut context,
            &mut resolve_by_directory,
            &mut |_, _| Ok(serde_json::from_value(second_answer.clone()).unwrap()),
        );
        let facts = outcomes[Path::new("/app/.git")].facts.as_ref().unwrap();
        let marks: Vec<&str> = facts.iter().map(|f| f.mark.as_str()).collect();
        assert_eq!(marks, vec!["AE_me_1", "AE_me_2"]);
        assert!(facts.iter().all(|f| f.branch.is_none()));

        let changed_login_answer = serde_json::json!({
            "data": {
                "viewer": { "login": "other-user" },
                "facts_0": {
                    "issues_r0": {
                        "nodes": [{
                            "number": 22,
                            "url": "https://github.com/owner/app/issues/22",
                            "timelineItems": {
                                "nodes": [
                                    { "id": "AE_me_3", "createdAt": "2026-03-24T14:15:00Z", "assignee": { "login": "other-user" } }
                                ]
                            }
                        }]
                    }
                }
            }
        });
        let outcomes = fetch_unless_backing_off(
            &Mutex::new(RateLimitBackoff::new()),
            Instant::now(),
            vec![fact_request("app", &[FactKind::IssueAssigned])],
            &mut context,
            &mut resolve_by_directory,
            &mut |_, _| Ok(serde_json::from_value(changed_login_answer.clone()).unwrap()),
        );
        let facts = outcomes[Path::new("/app/.git")].facts.as_ref().unwrap();
        assert!(facts.is_empty());
        assert_eq!(
            context.viewer_logins.get("github.com").map(String::as_str),
            Some("other-user")
        );
    }

    #[test]
    fn aggregate_checks_captures_pending_started_at() {
        let checks = vec![
            CheckRollupItem {
                status: Some("COMPLETED".into()),
                conclusion: Some("SUCCESS".into()),
                name: Some("build".into()),
                started_at: Some("2026-03-24T14:00:00Z".into()),
            },
            CheckRollupItem {
                status: Some("IN_PROGRESS".into()),
                conclusion: None,
                name: Some("test".into()),
                started_at: Some("2026-03-24T14:05:00Z".into()),
            },
        ];
        let (_state, meta) = aggregate_checks(&checks);
        let meta = meta.unwrap();
        assert_eq!(meta.started_at, Some(1774361100));
    }
}
