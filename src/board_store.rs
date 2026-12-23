use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use time::format_description::well_known::Rfc3339;
use time::{Duration, OffsetDateTime};

use crate::command::foreman_store::ends_mid_line;
use crate::util::write_atomic_durable;

pub const SCHEMA_VERSION: u32 = 1;
const LOG_TAIL_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Todo,
    Claimed,
    InProgress,
    InReview,
    Merged,
    Parked,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Actor {
    Foreman,
    Worker,
    Merge,
    Import,
    Human,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub title: String,
    pub url: String,
    pub open: bool,
    pub labels: Vec<String>,
    pub depends_on: Vec<u64>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub priority: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub size: Option<String>,
    pub boundaries: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub gh_status: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub gh_updated_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub by: String,
    pub branch: Option<String>,
    pub run_id: Option<String>,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    #[serde(flatten)]
    pub issue: Issue,
    pub state: ItemState,
    pub state_at: String,
    pub state_by: Actor,
    pub claim: Option<Claim>,
    pub pr: Option<u64>,
    pub attempts: u32,
    pub parked: Option<String>,
    pub conflict: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub holder: String,
    pub until: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sync {
    pub imported_at: Option<String>,
    pub etags: serde_json::Map<String, Value>,
    pub failures: u32,
    pub retry_at: Option<String>,
    pub lease: Option<Lease>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WriteKind {
    Status,
    Assign,
    Unassign,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingWrite {
    pub id: String,
    pub item: u64,
    pub op: WriteKind,
    pub value: String,
    pub tries: u32,
    pub next_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Board {
    pub v: u32,
    pub repo: String,
    pub rev: u64,
    pub project: Option<Value>,
    pub sync: Sync,
    pub items: BTreeMap<u64, Item>,
    pub outbox: Vec<PendingWrite>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub v: u32,
    pub ops: Vec<Op>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Op {
    Transition {
        item: u64,
        from: Vec<ItemState>,
        to: ItemState,
        by: Actor,
        claim: Option<NewClaim>,
        pr: Option<u64>,
        #[serde(default)]
        queue: Vec<NewWrite>,
    },
    Import {
        items: Vec<ImportedItem>,
        project: Option<Value>,
        etags: Option<serde_json::Map<String, Value>>,
    },
    Note {
        item: u64,
        attempts: Option<u32>,
        #[serde(default, deserialize_with = "null_clears")]
        parked: Option<Option<String>>,
        #[serde(default, deserialize_with = "null_clears")]
        conflict: Option<Option<String>>,
    },
    Ack {
        id: String,
    },
    Retry {
        id: Option<String>,
        delay_secs: u32,
    },
    Lease {
        holder: String,
        ttl_secs: u32,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewClaim {
    pub by: String,
    pub branch: Option<String>,
    pub run_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewWrite {
    pub op: WriteKind,
    pub value: String,
}

#[derive(Debug, Deserialize)]
pub struct ImportedItem {
    pub item: u64,
    #[serde(flatten)]
    pub issue: Issue,
}

fn null_clears<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Option<String>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    NotFound,
    Conflict { current: Current },
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Current {
    Item(Box<Item>),
    Lease(Lease),
}

#[derive(Debug, Serialize)]
pub struct Applied {
    pub v: u32,
    pub rev: u64,
    pub results: Vec<Outcome>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Change {
    rev: u64,
    at: String,
    items: BTreeMap<u64, Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outbox: Option<Vec<PendingWrite>>,
}

impl Change {
    fn between(before: &Board, after: &Board, at: String) -> Option<Self> {
        let items: BTreeMap<u64, Item> = after
            .items
            .iter()
            .filter(|(number, item)| before.items.get(number) != Some(item))
            .map(|(number, item)| (*number, item.clone()))
            .collect();
        let outbox = (before.outbox != after.outbox).then(|| after.outbox.clone());
        (!items.is_empty() || outbox.is_some()).then_some(Self {
            rev: before.rev + 1,
            at,
            items,
            outbox,
        })
    }
}

fn timestamp(at: OffsetDateTime) -> Result<String> {
    at.replace_nanosecond(0)?
        .format(&Rfc3339)
        .context("Failed to format a board timestamp")
}

fn after(now: OffsetDateTime, secs: u32) -> Result<String> {
    timestamp(now + Duration::seconds(i64::from(secs)))
}

impl Board {
    fn empty(repo: &RepoId) -> Self {
        Self {
            v: SCHEMA_VERSION,
            repo: repo.to_string(),
            rev: 0,
            project: None,
            sync: Sync::default(),
            items: BTreeMap::new(),
            outbox: Vec::new(),
        }
    }

    fn replay(&mut self, changes: Vec<Change>) {
        for change in changes {
            if change.rev <= self.rev {
                continue;
            }
            self.rev = change.rev;
            self.items.extend(change.items);
            if let Some(outbox) = change.outbox {
                self.outbox = outbox;
            }
        }
    }

    fn apply(&mut self, index: usize, op: Op, now: OffsetDateTime) -> Result<Outcome> {
        match op {
            Op::Transition {
                item,
                from,
                to,
                by,
                claim,
                pr,
                queue,
            } => {
                ensure!(
                    to != ItemState::Claimed || claim.is_some(),
                    "a transition to claimed needs a claim (item {item})"
                );
                ensure!(
                    to != ItemState::Todo || (claim.is_none() && pr.is_none()),
                    "a transition to todo can't carry a claim or a pr (item {item})"
                );
                let Some(current) = self.items.get_mut(&item) else {
                    return Ok(Outcome::NotFound);
                };
                if !from.contains(&current.state) {
                    return Ok(Outcome::Conflict {
                        current: Current::Item(Box::new(current.clone())),
                    });
                }
                let at = timestamp(now)?;
                current.state = to;
                current.state_at = at.clone();
                current.state_by = by;
                current.pr = pr.or(current.pr);
                if to == ItemState::Todo {
                    current.claim = None;
                    current.pr = None;
                }
                if let Some(claim) = claim {
                    current.claim = Some(Claim {
                        by: claim.by,
                        branch: claim.branch,
                        run_id: claim.run_id,
                        at: at.clone(),
                    });
                }
                let id_prefix = format!("{}-{index}", self.rev + 1);
                self.outbox.extend(
                    queue
                        .into_iter()
                        .enumerate()
                        .map(|(n, write)| PendingWrite {
                            id: format!("{id_prefix}-{n}"),
                            item,
                            op: write.op,
                            value: write.value,
                            tries: 0,
                            next_at: at.clone(),
                        }),
                );
                Ok(Outcome::Ok)
            }
            Op::Import {
                items,
                project,
                etags,
            } => {
                let at = timestamp(now)?;
                for imported in items {
                    self.import(imported, &at);
                }
                self.project = project.or(self.project.take());
                if let Some(etags) = etags {
                    self.sync.etags = etags;
                }
                self.sync.imported_at = Some(at);
                self.sync.failures = 0;
                self.sync.retry_at = None;
                Ok(Outcome::Ok)
            }
            Op::Note {
                item,
                attempts,
                parked,
                conflict,
            } => {
                let Some(current) = self.items.get_mut(&item) else {
                    return Ok(Outcome::NotFound);
                };
                current.attempts = attempts.unwrap_or(current.attempts);
                if let Some(parked) = parked {
                    current.parked = parked;
                }
                if let Some(conflict) = conflict {
                    current.conflict = conflict;
                }
                Ok(Outcome::Ok)
            }
            Op::Ack { id } => Ok(self.ack(&id)),
            Op::Retry { id, delay_secs } => self.retry(id, after(now, delay_secs)?),
            Op::Lease { holder, ttl_secs } => self.lease(holder, ttl_secs, now),
        }
    }

    fn import(&mut self, imported: ImportedItem, at: &str) {
        let ImportedItem { item, issue } = imported;
        self.items
            .entry(item)
            .and_modify(|known| known.issue = issue.clone())
            .or_insert_with(|| Item {
                issue,
                state: ItemState::Todo,
                state_at: at.to_string(),
                state_by: Actor::Import,
                claim: None,
                pr: None,
                attempts: 0,
                parked: None,
                conflict: None,
            });
    }

    fn ack(&mut self, id: &str) -> Outcome {
        let Some(position) = self.outbox.iter().position(|write| write.id == id) else {
            return Outcome::NotFound;
        };
        let write = self.outbox.remove(position);
        if write.op == WriteKind::Status
            && let Some(item) = self.items.get_mut(&write.item)
        {
            item.issue.gh_status = Some(write.value);
        }
        Outcome::Ok
    }

    fn retry(&mut self, id: Option<String>, at: String) -> Result<Outcome> {
        let Some(id) = id else {
            self.sync.failures = self.sync.failures.saturating_add(1);
            self.sync.retry_at = Some(at);
            return Ok(Outcome::Ok);
        };
        let Some(write) = self.outbox.iter_mut().find(|write| write.id == id) else {
            return Ok(Outcome::NotFound);
        };
        write.tries = write.tries.saturating_add(1);
        write.next_at = at;
        Ok(Outcome::Ok)
    }

    fn lease(&mut self, holder: String, ttl_secs: u32, now: OffsetDateTime) -> Result<Outcome> {
        if let Some(lease) = &self.sync.lease
            && lease.holder != holder
            && OffsetDateTime::parse(&lease.until, &Rfc3339)
                .with_context(|| format!("Invalid lease expiry {}", lease.until))?
                > now
        {
            return Ok(Outcome::Conflict {
                current: Current::Lease(lease.clone()),
            });
        }
        self.sync.lease = match ttl_secs {
            0 => None,
            secs => Some(Lease {
                holder,
                until: after(now, secs)?,
            }),
        };
        Ok(Outcome::Ok)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoId {
    owner: String,
    name: String,
}

impl FromStr for RepoId {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        let valid = |part: &str| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        };
        match value.split_once('/') {
            Some((owner, name)) if valid(owner) && valid(name) => Ok(Self {
                owner: owner.to_ascii_lowercase(),
                name: name.to_ascii_lowercase(),
            }),
            _ => Err(format!("expected OWNER/REPO, got '{value}'")),
        }
    }
}

impl std::fmt::Display for RepoId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

pub struct BoardStore {
    repo: RepoId,
    dir: PathBuf,
}

impl BoardStore {
    pub fn new(state_dir: &Path, repo: RepoId) -> Self {
        let dir = state_dir.join("board").join(&repo.owner).join(&repo.name);
        Self { repo, dir }
    }

    pub fn show(&self) -> Result<Board> {
        if !self.dir.exists() {
            return Ok(Board::empty(&self.repo));
        }
        let _lock = self.lock()?;
        self.load()
    }

    pub fn apply(&self, request: Request) -> Result<Applied> {
        ensure!(
            request.v == SCHEMA_VERSION,
            "unsupported board request version {} (this workmux speaks {SCHEMA_VERSION})",
            request.v
        );
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("Failed to create {}", self.dir.display()))?;
        let _lock = self.lock()?;
        let before = self.load()?;
        let mut board = before.clone();
        let now = OffsetDateTime::now_utc();
        let results = request
            .ops
            .into_iter()
            .enumerate()
            .map(|(index, op)| board.apply(index, op, now))
            .collect::<Result<Vec<_>>>()?;
        if let Some(change) = Change::between(&before, &board, timestamp(now)?) {
            board.rev = change.rev;
            self.append(&change)?;
        }
        if board != before {
            self.save(&board)?;
        }
        Ok(Applied {
            v: SCHEMA_VERSION,
            rev: board.rev,
            results,
        })
    }

    pub fn rebuild(&self) -> Result<Board> {
        ensure!(self.dir.exists(), "no board store for {}", self.repo);
        let _lock = self.lock()?;
        let readable = self.read_board()?.is_some();
        let changes = self.changes()?;
        ensure!(
            !readable || !changes.is_empty(),
            "the log in {} has no entries to rebuild from; board.json was left as it is",
            self.dir.display()
        );
        self.restore(changes)
    }

    fn board_path(&self) -> PathBuf {
        self.dir.join("board.json")
    }

    fn log_path(&self) -> PathBuf {
        self.dir.join("log.jsonl")
    }

    fn lock(&self) -> Result<Flock<File>> {
        let path = self.dir.join("board.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("Failed to open {}", path.display()))?;
        Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_file, errno)| errno)
            .with_context(|| format!("Failed to lock {}", path.display()))
    }

    fn load(&self) -> Result<Board> {
        let Some(mut board) = self.read_board()? else {
            return self.restore(self.changes()?);
        };
        if self.last_logged_rev()?.is_some_and(|rev| rev > board.rev) {
            board.replay(self.changes()?);
            self.save(&board)?;
        }
        Ok(board)
    }

    fn read_board(&self) -> Result<Option<Board>> {
        let path = self.board_path();
        if !path.exists() {
            return Ok(None);
        }
        let content =
            fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
        let version = serde_json::from_slice::<Value>(&content)
            .ok()
            .and_then(|value| value.get("v")?.as_u64());
        if let Some(version) = version
            && version != u64::from(SCHEMA_VERSION)
        {
            bail!(
                "{} has version {version}; this workmux reads {SCHEMA_VERSION}",
                path.display()
            );
        }
        match serde_json::from_slice(&content) {
            Ok(board) => Ok(Some(board)),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "unreadable board");
                Ok(None)
            }
        }
    }

    fn restore(&self, changes: Vec<Change>) -> Result<Board> {
        let path = self.board_path();
        let had_board = path.exists();
        if had_board {
            let aside = self.dir.join(format!(
                "board.json.aside-{}",
                OffsetDateTime::now_utc().unix_timestamp_nanos()
            ));
            fs::rename(&path, &aside)
                .with_context(|| format!("Failed to move {} aside", path.display()))?;
        }
        let mut board = Board::empty(&self.repo);
        board.replay(changes);
        if had_board || board.rev > 0 {
            self.save(&board)?;
        }
        Ok(board)
    }

    fn save(&self, board: &Board) -> Result<()> {
        write_atomic_durable(&self.board_path(), &serde_json::to_vec_pretty(board)?)
    }

    fn append(&self, change: &Change) -> Result<()> {
        let path = self.log_path();
        let mut line = serde_json::to_vec(change)?;
        line.push(b'\n');
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&path)
            .with_context(|| format!("Failed to open {}", path.display()))?;
        if ends_mid_line(&mut file)? {
            line.insert(0, b'\n');
        }
        file.write_all(&line)
            .and_then(|()| file.sync_data())
            .with_context(|| format!("Failed to append to {}", path.display()))
    }

    fn changes(&self) -> Result<Vec<Change>> {
        let path = self.log_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let content =
            fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
        Ok(content
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect())
    }

    fn last_logged_rev(&self) -> Result<Option<u64>> {
        let path = self.log_path();
        if !path.exists() {
            return Ok(None);
        }
        let mut tail = Vec::new();
        let start = File::open(&path)
            .and_then(|mut file| {
                let start = file.metadata()?.len().saturating_sub(LOG_TAIL_BYTES);
                file.seek(SeekFrom::Start(start))?;
                file.read_to_end(&mut tail)?;
                Ok(start)
            })
            .with_context(|| format!("Failed to read {}", path.display()))?;
        let lines = tail.strip_suffix(b"\n").unwrap_or(&tail);
        let last = match lines.iter().rposition(|byte| *byte == b'\n') {
            Some(newline) => &lines[newline + 1..],
            None if start == 0 => lines,
            None => return Ok(self.changes()?.last().map(|change| change.rev)),
        };
        Ok(serde_json::from_slice::<Change>(last)
            .ok()
            .map(|change| change.rev))
    }
}

#[cfg(test)]
#[path = "board_store_tests.rs"]
mod tests;
