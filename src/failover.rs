use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::config::FailoverConfig;
use crate::util::write_atomic_durable;

pub const ROUTE_CONTRACT_VERSION: u32 = 1;

pub const HANDED_OFF: &str = "handed-off";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Worker,
    Orchestrator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouteRequest {
    pub v: u32,
    pub event: &'static str,
    pub kind: Kind,
    pub item: String,
    pub exhausted: Exhausted,
    pub skip: Vec<String>,
    pub reason: String,
    pub attempt: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exhausted {
    pub harness: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Candidate {
    pub harness: String,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reset {
    pub harness: String,
    pub until: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct RouteAnswer {
    #[serde(default)]
    pub candidate: Option<Candidate>,
    #[serde(default)]
    pub resets: Vec<Reset>,
}

pub fn parse_route_answer(stdout: &[u8]) -> Result<RouteAnswer> {
    let answer: RouteAnswer =
        serde_json::from_slice(stdout).context("the route command did not print a JSON answer")?;
    if let Some(candidate) = &answer.candidate {
        ensure!(
            !candidate.harness.trim().is_empty() && !candidate.model.trim().is_empty(),
            "the route command returned a candidate without harness or model"
        );
    }
    for reset in &answer.resets {
        OffsetDateTime::parse(&reset.until, &Rfc3339)
            .with_context(|| format!("reset {:?} is not an ISO 8601 time", reset.until))?;
    }
    Ok(answer)
}

impl RouteAnswer {
    pub fn earliest_reset(&self) -> Option<&str> {
        self.resets
            .iter()
            .filter_map(|reset| {
                let at = OffsetDateTime::parse(&reset.until, &Rfc3339).ok()?;
                Some((at, reset.until.as_str()))
            })
            .min_by_key(|(at, _)| *at)
            .map(|(_, text)| text)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub item: String,
    pub chain: String,
    pub hop: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<String>,
    pub from_pane: String,
    pub from_handle: String,
    pub from_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_harness: Option<String>,
    pub to_pane: String,
    pub to_handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_branch: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Escalation {
    pub pane: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<String>,
    pub path: PathBuf,
    pub item: String,
    pub chain: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub pane: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    pub chain: String,
    pub item: String,
    pub hops: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub escalated: Vec<Escalation>,
    #[serde(default)]
    pub claimed: Vec<Claim>,
}

impl Ledger {
    pub fn handed_off_pane(&self, pane: &str, boot: Option<&str>) -> Option<&Link> {
        self.links
            .iter()
            .find(|link| link.from_pane == pane && link.boot.as_deref() == boot)
    }

    pub fn handed_off_path(&self, path: &Path, boot: Option<&str>) -> Option<&Link> {
        self.links
            .iter()
            .find(|link| link.from_path == path && link.boot.as_deref() == boot)
    }

    pub fn needs_human(&self, pane: &str, boot: Option<&str>) -> bool {
        self.escalated
            .iter()
            .any(|e| e.pane == pane && e.boot.as_deref() == boot)
    }

    pub fn needs_human_at(&self, path: &Path, boot: Option<&str>) -> bool {
        self.escalated
            .iter()
            .any(|e| e.path == path && e.boot.as_deref() == boot)
    }

    fn claimed(&self, pane: &str, boot: Option<&str>) -> bool {
        self.claimed
            .iter()
            .any(|c| c.pane == pane && c.boot.as_deref() == boot)
    }

    pub fn position(&self, subject: &Subject, item: &str, at: &str) -> Position {
        let boot = subject.boot.as_deref();
        match self
            .links
            .iter()
            .find(|link| link.to_pane == subject.pane_id && link.boot.as_deref() == boot)
        {
            Some(link) => Position {
                chain: link.chain.clone(),
                item: link.item.clone(),
                hops: link.hop,
            },
            None => Position {
                chain: format!("{item}@{}/{}@{at}", boot.unwrap_or("-"), subject.pane_id),
                item: item.to_string(),
                hops: 0,
            },
        }
    }

    pub fn exhausted_harnesses(&self, chain: &str) -> Vec<String> {
        let mut harnesses: Vec<String> = Vec::new();
        for harness in self
            .links
            .iter()
            .filter(|link| link.chain == chain)
            .filter_map(|link| link.from_harness.clone())
        {
            if !harnesses.contains(&harness) {
                harnesses.push(harness);
            }
        }
        harnesses
    }
}

pub struct LedgerStore {
    dir: PathBuf,
}

impl LedgerStore {
    pub fn at(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("failover"),
        }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("ledger.json")
    }

    pub fn read(&self) -> Result<Ledger> {
        let path = self.path();
        if !path.exists() {
            return Ok(Ledger::default());
        }
        let bytes =
            fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("Invalid {}", path.display()))
    }

    pub fn update<T>(&self, change: impl FnOnce(&mut Ledger) -> T) -> Result<T> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("Failed to create {}", self.dir.display()))?;
        let lock_path = self.dir.join("ledger.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("Failed to open {}", lock_path.display()))?;
        let _lock = Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_file, errno)| errno)
            .context("Failed to lock the failover ledger")?;
        let mut ledger = self.read()?;
        let result = change(&mut ledger);
        write_atomic_durable(&self.path(), &serde_json::to_vec_pretty(&ledger)?)?;
        Ok(result)
    }
}

pub fn ledger_for_display(mux: &dyn crate::multiplexer::Multiplexer) -> (Ledger, Option<String>) {
    let boot = mux.server_boot_id().ok().flatten();
    let ledger = crate::xdg::state_dir().and_then(|dir| LedgerStore::at(&dir).read());
    match ledger {
        Ok(ledger) => (ledger, boot),
        Err(error) => {
            eprintln!(
                "warning: failover state unreadable, handed-off workers are not shown: {error:#}"
            );
            (Ledger::default(), boot)
        }
    }
}

pub fn now() -> Result<String> {
    OffsetDateTime::now_utc()
        .replace_nanosecond(0)?
        .format(&Rfc3339)
        .context("Failed to format the current time")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub pane_id: String,
    pub handle: String,
    pub path: PathBuf,
    pub branch: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub codemaxxing: bool,
    pub orchestrator: bool,
    pub item: Option<String>,
    pub boot: Option<String>,
}

impl Subject {
    pub fn kind(&self) -> Kind {
        if self.orchestrator {
            Kind::Orchestrator
        } else {
            Kind::Worker
        }
    }

    fn default_item(&self) -> Option<String> {
        self.item.clone().or_else(|| self.branch.clone())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandoffContext {
    pub task: Option<String>,
    pub last_report: Option<String>,
    pub transcript_path: Option<PathBuf>,
    pub transcript_tail: Vec<String>,
}

pub struct Handoff<'a> {
    pub subject: &'a Subject,
    pub candidate: &'a Candidate,
    pub branch: Option<String>,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub pane_id: String,
    pub handle: String,
    pub branch: Option<String>,
}

pub trait Env {
    fn subject(&self, pane_id: &str) -> Result<Option<Subject>>;
    fn route(&self, request: &RouteRequest) -> Result<RouteAnswer>;
    fn context(&self, subject: &Subject) -> HandoffContext;
    fn start(&self, handoff: &Handoff) -> Result<Started>;
    fn pause_foreman(&self, subject: &Subject, until: &str, reason: &str) -> Result<()>;
    fn notify(&self, title: &str, message: &str);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Skipped(String),
    FailedOver(Started),
    NoCandidate { paused_until: Option<String> },
    Escalated { failovers: u32 },
    Failed(String),
}

pub fn run(
    env: &dyn Env,
    ledger: &LedgerStore,
    config: &FailoverConfig,
    pane_id: &str,
    limit: &str,
) -> Result<Outcome> {
    let Some(subject) = env.subject(pane_id)? else {
        return Ok(Outcome::Skipped(
            "the pane is gone or not waiting on a limit".to_string(),
        ));
    };
    if !config.applies_to(subject.codemaxxing) {
        return Ok(Outcome::Skipped(
            "failover is off for this agent".to_string(),
        ));
    }
    let Some(default_item) = subject.default_item() else {
        return Ok(Outcome::Skipped("no item to carry over".to_string()));
    };
    let boot = subject.boot.clone();
    let claimed = ledger.update(|l| {
        let taken = l.handed_off_pane(pane_id, boot.as_deref()).is_some()
            || l.needs_human(pane_id, boot.as_deref())
            || l.claimed(pane_id, boot.as_deref());
        if !taken {
            l.claimed.push(Claim {
                pane: pane_id.to_string(),
                boot: boot.clone(),
            });
        }
        !taken
    })?;
    if !claimed {
        return Ok(Outcome::Skipped("already handled".to_string()));
    }
    let outcome = attempt(env, ledger, config, &subject, limit, &default_item);
    ledger.update(|l| {
        l.claimed
            .retain(|c| !(c.pane == pane_id && c.boot.as_deref() == boot.as_deref()));
    })?;
    outcome
}

fn attempt(
    env: &dyn Env,
    ledger: &LedgerStore,
    config: &FailoverConfig,
    subject: &Subject,
    limit: &str,
    default_item: &str,
) -> Result<Outcome> {
    let before = ledger.read()?;
    let Position {
        chain,
        item,
        hops: done,
    } = before.position(subject, default_item, &now()?);
    if done >= config.max_failovers() {
        return escalate(env, ledger, subject, &item, &chain, done);
    }
    let mut skip = before.exhausted_harnesses(&chain);
    if let Some(harness) = &subject.harness
        && !skip.contains(harness)
    {
        skip.push(harness.clone());
    }
    let request = RouteRequest {
        v: ROUTE_CONTRACT_VERSION,
        event: "failover",
        kind: subject.kind(),
        item: item.clone(),
        exhausted: Exhausted {
            harness: subject.harness.clone(),
            model: subject.model.clone(),
        },
        skip,
        reason: limit.to_string(),
        attempt: done + 1,
    };
    let answer = match env.route(&request) {
        Ok(answer) => answer,
        Err(error) => return Ok(Outcome::Failed(format!("route command: {error:#}"))),
    };
    let Some(candidate) = answer.candidate.as_ref() else {
        return no_candidate(env, subject, &answer);
    };
    let branch = subject
        .branch
        .as_ref()
        .filter(|_| !subject.orchestrator)
        .map(|branch| next_branch(branch, done + 1));
    let context = env.context(subject);
    let handoff = Handoff {
        subject,
        candidate,
        branch,
        prompt: handoff_prompt(subject, candidate, &context, done + 1),
    };
    let started = match env.start(&handoff) {
        Ok(started) => started,
        Err(error) => return Ok(Outcome::Failed(format!("start: {error:#}"))),
    };
    let link = Link {
        item,
        chain,
        hop: done + 1,
        boot: subject.boot.clone(),
        from_pane: subject.pane_id.clone(),
        from_handle: subject.handle.clone(),
        from_path: subject.path.clone(),
        from_harness: subject.harness.clone(),
        to_pane: started.pane_id.clone(),
        to_handle: started.handle.clone(),
        to_branch: started.branch.clone(),
        at: now()?,
    };
    ledger.update(|l| l.links.push(link))?;
    Ok(Outcome::FailedOver(started))
}

fn no_candidate(env: &dyn Env, subject: &Subject, answer: &RouteAnswer) -> Result<Outcome> {
    let Some(until) = answer.earliest_reset().filter(|_| subject.orchestrator) else {
        return Ok(Outcome::NoCandidate { paused_until: None });
    };
    env.pause_foreman(subject, until, "every harness is out of quota")?;
    Ok(Outcome::NoCandidate {
        paused_until: Some(until.to_string()),
    })
}

fn escalate(
    env: &dyn Env,
    ledger: &LedgerStore,
    subject: &Subject,
    item: &str,
    chain: &str,
    failovers: u32,
) -> Result<Outcome> {
    let escalation = Escalation {
        pane: subject.pane_id.clone(),
        boot: subject.boot.clone(),
        path: subject.path.clone(),
        item: item.to_string(),
        chain: chain.to_string(),
        at: now()?,
    };
    ledger.update(|l| l.escalated.push(escalation))?;
    env.notify(
        "Failover limit reached",
        &format!(
            "{item} hit a usage limit after {failovers} failovers; it needs a human ({})",
            subject.handle
        ),
    );
    Ok(Outcome::Escalated { failovers })
}

pub fn next_branch(old: &str, hop: u32) -> String {
    let root = old.rsplit_once("-failover-").map_or(old, |(root, _)| root);
    format!("{root}-failover-{hop}")
}

pub fn handoff_prompt(
    subject: &Subject,
    candidate: &Candidate,
    context: &HandoffContext,
    hop: u32,
) -> String {
    let harness = subject.harness.as_deref().unwrap_or("its harness");
    let mut prompt = format!(
        "# Continuation (failover {hop})\n\n\
         This is a continuation, not a new task. The previous worker ran out of usage on {harness} \
         and you ({} {}) take over its work.\n",
        candidate.harness, candidate.model
    );
    let branch_line = match &subject.branch {
        Some(branch) if !subject.orchestrator => format!(
            "\n## Branch\n\nYou are on a new branch created from `{branch}`. The old worktree `{}` is \
             untouched. Its uncommitted and untracked changes were applied here: run `git status` first.\n",
            subject.path.display()
        ),
        _ => format!(
            "\n## Where\n\nThe previous session ran in `{}`.\n",
            subject.path.display()
        ),
    };
    prompt.push_str(&branch_line);
    prompt.push_str(&format!(
        "\n## Original task\n\n{}\n",
        context
            .task
            .as_deref()
            .unwrap_or("(not recorded; read the transcript below)")
    ));
    prompt.push_str(&format!(
        "\n## What the previous worker reported last\n\n{}\n",
        context
            .last_report
            .as_deref()
            .unwrap_or("(nothing recorded)")
    ));
    if let Some(path) = &context.transcript_path {
        prompt.push_str(&format!(
            "\n## Session transcript\n\nFull transcript: `{}`\n",
            path.display()
        ));
    }
    if !context.transcript_tail.is_empty() {
        prompt.push_str("\nThe last messages of it:\n\n");
        for line in &context.transcript_tail {
            prompt.push_str(&format!("- {line}\n"));
        }
    }
    prompt
}

pub fn bounded_tail(
    messages: &[(String, String)],
    max_messages: usize,
    max_chars: usize,
) -> Vec<String> {
    let mut budget = max_chars;
    let mut tail: Vec<String> = messages
        .iter()
        .rev()
        .take(max_messages)
        .map_while(|(role, text)| {
            let line = format!(
                "{role}: {}",
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            );
            let clipped: String = line.chars().take(budget).collect();
            budget = budget.saturating_sub(clipped.chars().count());
            (!clipped.is_empty()).then_some(clipped)
        })
        .collect();
    tail.reverse();
    tail
}

pub fn describe(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Skipped(why) => format!("skipped: {why}"),
        Outcome::FailedOver(started) => format!("handed off to {}", started.handle),
        Outcome::NoCandidate {
            paused_until: Some(until),
        } => {
            format!("no candidate; foreman paused until {until}")
        }
        Outcome::NoCandidate { paused_until: None } => "no candidate".to_string(),
        Outcome::Escalated { failovers } => format!("escalated after {failovers} failovers"),
        Outcome::Failed(why) => format!("failed: {why}"),
    }
}

#[cfg(test)]
#[path = "failover_tests.rs"]
mod tests;

pub fn require_route_command(config: &FailoverConfig) -> Result<&str> {
    let command = config.route_command().trim();
    if command.is_empty() {
        bail!("failover.route_command is empty");
    }
    Ok(command)
}
