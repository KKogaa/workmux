use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::events::{EventEnvelope, ForemanPayload, Topic, publish_best_effort};
use crate::util::write_atomic_durable;

pub const SCHEMA_VERSION: u32 = 1;
const MAX_EVENT_REASON_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Running,
    Paused,
    Stopped,
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        })
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    #[serde(rename = "start")]
    Start,
    #[serde(rename = "tick")]
    Tick,
    #[serde(rename = "woke")]
    Woke,
    #[serde(rename = "dispatch")]
    Dispatch,
    #[serde(rename = "idle")]
    Idle,
    #[serde(rename = "pause_until")]
    PauseUntil,
    #[serde(rename = "outside-window")]
    OutsideWindow,
    #[serde(rename = "at-cap")]
    AtCap,
    #[serde(rename = "would-dispatch")]
    WouldDispatch,
    #[serde(rename = "policy-error")]
    PolicyError,
    #[serde(rename = "parked")]
    Parked,
    #[serde(rename = "merged")]
    Merged,
    #[serde(rename = "failed")]
    Failed,
    #[serde(rename = "gated")]
    Gated,
    #[serde(rename = "revived")]
    Revived,
    #[serde(rename = "killed")]
    Killed,
    #[serde(rename = "paused")]
    Paused,
    #[serde(rename = "stopped")]
    Stopped,
    #[serde(rename = "watchdog")]
    Watchdog,
    #[serde(rename = "failover")]
    Failover,
    #[serde(rename = "allowed")]
    Allowed,
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = serde_json::to_value(self).map_err(|_| std::fmt::Error)?;
        f.write_str(name.as_str().unwrap_or_default())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub time: String,
    pub cycle: u64,
    pub state: State,
    pub action: Action,
    pub item: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigSnapshot {
    pub cycle_interval_secs: u64,
    pub boundary_poll_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_orchestrators: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub name: String,
    pub session: Option<String>,
    pub pane_id: String,
}

impl std::fmt::Display for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let session = self.session.as_deref().unwrap_or("unknown");
        write!(
            f,
            "'{}' (session {session}, pane {})",
            self.name, self.pane_id
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InFlight {
    pub item: String,
    pub window: String,
    pub pane_id: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub death_counted: bool,
    #[serde(default)]
    pub launched_cycle: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_output: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub same_output_count: u32,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyPause {
    pub until: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breaker {
    #[serde(default)]
    pub failures: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub failure_streak: u32,
    #[serde(default)]
    pub cycles_without_merge: u32,
    #[serde(default)]
    pub dispatched_since_merge: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub v: u32,
    pub loop_id: String,
    pub repo: PathBuf,
    pub objective: String,
    pub config: ConfigSnapshot,
    pub cycle: u64,
    pub state: State,
    pub paused_at: Option<String>,
    pub started_at: String,
    pub updated_at: String,
    pub last_decision: Option<Decision>,
    pub window: Option<Window>,
    #[serde(default)]
    pub policy_state: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub attempts: BTreeMap<String, u32>,
    #[serde(default)]
    pub parked: Vec<String>,
    #[serde(default)]
    pub in_flight: Vec<InFlight>,
    #[serde(default)]
    pub breaker: Breaker,
    #[serde(default)]
    pub paused_until: Option<PolicyPause>,
    #[serde(default)]
    pub logged_window_opening: Option<String>,
    #[serde(default)]
    pub policy_errors: u32,
}

const HASH_LEN: usize = 12;

fn is_slug(name: &str) -> bool {
    name.rsplit_once('-').is_some_and(|(repo, hash)| {
        !repo.is_empty()
            && hash.len() == HASH_LEN
            && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn log_skip_once(dir: &Path, reason: &str) {
    static LOGGED: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
    let first = LOGGED
        .lock()
        .is_ok_and(|mut logged| logged.insert(dir.to_path_buf()));
    if first {
        tracing::debug!(dir = %dir.display(), reason, "skipping foreman state directory");
    }
}

fn skip_reason(dir: &Path) -> Option<&'static str> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    if !is_slug(&name) {
        return Some("not a foreman slug");
    }
    File::open(dir.join("record.json"))
        .err()
        .map(|_| "no readable record.json")
}

pub fn now() -> Result<String> {
    OffsetDateTime::now_utc()
        .replace_nanosecond(0)?
        .format(&Rfc3339)
        .context("Failed to format the current time")
}

pub struct Lock {
    _lock: Flock<File>,
}

#[derive(Clone)]
pub struct Store {
    dir: PathBuf,
    event_instance: Option<String>,
}

impl Store {
    pub fn at(dir: PathBuf) -> Self {
        Self {
            dir,
            event_instance: None,
        }
    }

    #[cfg(test)]
    pub fn with_event_instance(mut self, instance_id: impl Into<String>) -> Self {
        self.event_instance = Some(instance_id.into());
        self
    }

    pub(crate) fn event_instance(&self) -> Option<String> {
        if let Some(instance) = &self.event_instance {
            return Some(instance.clone());
        }
        #[cfg(not(test))]
        {
            Some(
                crate::multiplexer::create_backend(crate::multiplexer::detect_backend())
                    .instance_id(),
            )
        }
        #[cfg(test)]
        {
            None
        }
    }

    fn state_base(&self) -> &Path {
        if let Some(foreman_dir) = self.dir.parent()
            && foreman_dir.file_name().is_some_and(|n| n == "foreman")
            && let Some(base) = foreman_dir.parent()
        {
            return base;
        }
        &self.dir
    }

    pub fn for_repo(state_dir: &Path, repo: &Path) -> Self {
        let name = repo.file_name().unwrap_or_default().to_string_lossy();
        let digest = Sha256::digest(repo.as_os_str().as_encoded_bytes());
        let hash: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
        Self::at(state_dir.join("foreman").join(format!("{name}-{hash}")))
    }

    pub fn all(state_dir: &Path) -> Result<Vec<Self>> {
        let root = state_dir.join("foreman");
        if !root.exists() {
            return Ok(Vec::new());
        }
        let mut dirs = fs::read_dir(&root)
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|e| e.path()))
                    .collect::<std::io::Result<Vec<_>>>()
            })
            .with_context(|| format!("Failed to list {}", root.display()))?;
        dirs.retain(|path| path.is_dir());
        dirs.sort();
        Ok(dirs
            .into_iter()
            .filter(|path| match skip_reason(path) {
                Some(reason) => {
                    log_skip_once(path, reason);
                    false
                }
                None => true,
            })
            .map(Self::at)
            .collect())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn record_path(&self) -> PathBuf {
        self.dir.join("record.json")
    }

    fn log_path(&self) -> PathBuf {
        self.dir.join("decisions.jsonl")
    }

    pub fn ensure_writable(&self) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .and_then(|()| tempfile::tempfile_in(&self.dir).map(drop))
            .and_then(|()| self.open_log().map(drop))
            .with_context(|| format!("foreman state dir {} is not writable", self.dir.display()))
    }

    fn open_log(&self) -> std::io::Result<File> {
        OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(self.log_path())
    }

    fn open_lock(&self, name: &str) -> Result<File> {
        let path = self.dir.join(name);
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .with_context(|| format!("Failed to open {}", path.display()))
    }

    fn lock(&self, name: &str) -> Result<Lock> {
        let lock = Flock::lock(self.open_lock(name)?, FlockArg::LockExclusive)
            .map_err(|(_file, errno)| errno)
            .with_context(|| format!("Failed to lock {name} in {}", self.dir.display()))?;
        Ok(Lock { _lock: lock })
    }

    pub fn lock_record(&self) -> Result<Lock> {
        self.lock("record.lock")
    }

    pub fn lock_loop(&self) -> Result<Lock> {
        self.lock("loop.lock")
    }

    pub fn loop_alive(&self) -> Result<bool> {
        if !self.dir.join("loop.lock").exists() {
            return Ok(false);
        }
        let file = self.open_lock("loop.lock")?;
        match Flock::lock(file, FlockArg::LockSharedNonblock) {
            Ok(_free) => Ok(false),
            Err((_file, Errno::EWOULDBLOCK)) => Ok(true),
            Err((_file, errno)) => Err(errno).context("Failed to probe the foreman loop lock"),
        }
    }

    pub fn load(&self) -> Result<Option<Record>> {
        self.load_as()
    }

    pub fn load_as<T: DeserializeOwned>(&self) -> Result<Option<T>> {
        let path = self.record_path();
        if !path.exists() {
            return Ok(None);
        }
        let content =
            fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
        serde_json::from_slice(&content)
            .with_context(|| format!("Invalid foreman record {}", path.display()))
            .map(Some)
    }

    pub fn save(&self, record: &Record) -> Result<()> {
        write_atomic_durable(&self.record_path(), &serde_json::to_vec_pretty(record)?)
    }

    pub fn record_decision(&self, record: &mut Record, action: Action, reason: &str) -> Result<()> {
        self.record_item_decision(record, action, None, reason)
    }

    pub fn record_item_decision(
        &self,
        record: &mut Record,
        action: Action,
        item: Option<String>,
        reason: &str,
    ) -> Result<()> {
        let decision = Decision {
            time: now()?,
            cycle: record.cycle,
            state: record.state,
            action,
            item,
            reason: reason.to_string(),
        };
        self.append(&decision)?;
        record.updated_at = decision.time.clone();
        record.last_decision = Some(decision);
        self.save(record)?;
        let item = record.last_decision.as_ref().and_then(|d| d.item.clone());
        self.publish_foreman_event(record, "decision", Some(action), item, reason);
        Ok(())
    }

    pub(crate) fn publish_state_event(
        &self,
        record: &Record,
        kind: &str,
        item: Option<String>,
        reason: &str,
    ) {
        self.publish_foreman_event(record, kind, None, item, reason);
    }

    fn publish_foreman_event(
        &self,
        record: &Record,
        kind: &str,
        action: Option<Action>,
        item: Option<String>,
        reason: &str,
    ) {
        let Some(instance_id) = self.event_instance() else {
            return;
        };
        let Ok(payload) = serde_json::to_value(ForemanPayload {
            repo: record.repo.to_string_lossy().into_owned(),
            state: record.state.to_string(),
            cycle: record.cycle,
            action: action.map(|a| a.to_string()),
            item,
            reason: truncate_utf8(reason, MAX_EVENT_REASON_BYTES),
        }) else {
            return;
        };
        publish_best_effort(
            &instance_id,
            self.state_base(),
            EventEnvelope::new(Topic::Foreman, kind, None, payload),
        );
    }

    pub(super) fn append(&self, decision: &Decision) -> Result<()> {
        let path = self.log_path();
        let mut line = serde_json::to_vec(decision)?;
        line.push(b'\n');
        let mut file = self
            .open_log()
            .with_context(|| format!("Failed to open {}", path.display()))?;
        if ends_mid_line(&mut file)? {
            line.insert(0, b'\n');
        }
        file.write_all(&line)
            .and_then(|()| file.sync_data())
            .with_context(|| format!("Failed to append to {}", path.display()))
    }

    pub fn decisions_stamp(&self) -> Option<(u64, std::time::SystemTime)> {
        let metadata = fs::metadata(self.log_path()).ok()?;
        Some((metadata.len(), metadata.modified().ok()?))
    }

    pub fn decisions(&self) -> Result<Vec<Decision>> {
        let path = self.log_path();
        if !path.exists() {
            return Ok(Vec::new());
        }
        let content = fs::read_to_string(&path)
            .with_context(|| format!("Failed to read {}", path.display()))?;
        Ok(content
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect())
    }
}

fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let end = (0..=max_bytes)
        .rev()
        .find(|&idx| value.is_char_boundary(idx))
        .unwrap_or(0);
    value[..end].to_string()
}

pub(crate) fn ends_mid_line(file: &mut File) -> std::io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}
