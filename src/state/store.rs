use anyhow::{Context, Result, anyhow};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{info, trace, warn};

use super::sent::TurnFence;
use super::types::{AgentState, GlobalSettings, PaneKey};
use crate::agent_identity::AgentKind;
use crate::command::chat::is_chat_window;
use crate::command::orchestrator::{ORCHESTRATOR_LABEL, is_orchestrator_window, is_shell_command};
use crate::config::SandboxRuntime;
use crate::util::{write_atomic, write_atomic_durable};

pub struct StateStore {
    base_path: PathBuf,
}

struct AgentStateLock {
    _lock: Flock<File>,
}

// lint-allow(hardcoded-limit): only stops endless retries, nobody needs to tune it
const MAX_OBSERVE_ATTEMPTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileRevision {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
    ctime_sec: i64,
    ctime_nsec: i64,
}

#[derive(Clone)]
struct CachedAgentFile {
    revision: FileRevision,
    state: Option<AgentState>,
}

#[derive(Default)]
pub(crate) struct AgentStateCache {
    files: HashMap<PathBuf, CachedAgentFile>,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct AgentCacheStats {
    pub listed: usize,
    pub metadata: usize,
    pub reads: usize,
    pub parses: usize,
}

pub(crate) struct CachedAgentLoad {
    pub agents: Vec<AgentState>,
    pub stats: AgentCacheStats,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct RecoveryManifest {
    version: u32,
    backend: String,
    instance: String,
    #[serde(default)]
    last_compacted_boot: Option<String>,
    #[serde(default)]
    entries: Vec<RecoveryEntry>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct RecoveryEntry {
    state: AgentState,
    #[serde(default = "default_source_count")]
    source_count: usize,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    pending_sources: Vec<RecoverySourceId>,
    #[serde(default)]
    recent_sources: Vec<RecoverySourceId>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub(crate) struct RecoverySourceId {
    pane_key: PaneKey,
    workdir: PathBuf,
    boot_id: Option<String>,
    pane_pid: u32,
    command: String,
    updated_ts: u64,
}

impl From<&AgentState> for RecoverySourceId {
    fn from(state: &AgentState) -> Self {
        Self {
            pane_key: state.pane_key.clone(),
            workdir: state.workdir.clone(),
            boot_id: state.boot_id.clone(),
            pane_pid: state.pane_pid,
            command: state.command.clone(),
            updated_ts: state.updated_ts,
        }
    }
}

fn default_source_count() -> usize {
    1
}

#[derive(Debug, Clone)]
pub(crate) enum AgentStateSource {
    Flat {
        path: PathBuf,
        revision: FileRevision,
        backend: String,
        instance: String,
        source: Box<RecoverySourceId>,
    },
    Recovery {
        backend: String,
        instance: String,
        workdir: PathBuf,
        slot: Option<String>,
        revision: u64,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct ResurrectionAgentState {
    pub state: AgentState,
    pub source: AgentStateSource,
    pub represented_count: usize,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct CompactionStats {
    pub scanned: usize,
    pub compacted: usize,
    pub retained_flat: usize,
    pub recovery_entries: usize,
}

#[derive(Default)]
pub struct ReconciledAgentReport {
    pub backend: String,
    pub instance: String,
    pub state_files_total: usize,
    pub state_files_invalid: usize,
    pub state_files_invalid_unattributed: usize,
    pub state_files_invalid_matching_context: usize,
    pub state_files_matching_context: usize,
    pub agents: Vec<crate::multiplexer::AgentPane>,
    pub remote_agents: Vec<crate::multiplexer::AgentPane>,
}

struct AgentInventory {
    states: Vec<AgentState>,
    total: usize,
    invalid: Vec<Option<PaneKey>>,
}

fn unambiguous_pane_key_from_filename(filename: &str) -> Option<PaneKey> {
    let stem = filename.strip_suffix(".json")?;
    if stem.matches("__").count() != 2 || stem.contains("___") {
        return None;
    }
    let key = PaneKey::from_filename(filename)?;
    (!key.backend.is_empty()
        && !key.instance.is_empty()
        && !key.pane_id.is_empty()
        && key.to_filename() == filename)
        .then_some(key)
}

impl AgentStateLock {
    fn acquire(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .with_context(|| format!("Failed to open agent state lock: {}", path.display()))?;
        let lock = Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_file, errno)| errno)
            .with_context(|| format!("Failed to acquire agent state lock: {}", path.display()))?;
        Ok(Self { _lock: lock })
    }
}

fn file_revision(metadata: &fs::Metadata) -> FileRevision {
    FileRevision {
        dev: metadata.dev(),
        ino: metadata.ino(),
        len: metadata.len(),
        mtime_sec: metadata.mtime(),
        mtime_nsec: metadata.mtime_nsec(),
        ctime_sec: metadata.ctime(),
        ctime_nsec: metadata.ctime_nsec(),
    }
}

fn is_agent_json(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "json")
        && !path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".tmp"))
}

fn read_agent_with_revision(path: &Path) -> Result<Option<(AgentState, FileRevision)>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Failed to read agent state: {}", path.display()));
        }
    };
    let revision = file_revision(&file.metadata()?);
    let mut content = String::new();
    file.read_to_string(&mut content)?;
    match serde_json::from_str(&content) {
        Ok(state) => Ok(Some((state, revision))),
        Err(error) => {
            warn!(?path, %error, "invalid agent state file");
            Ok(None)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecoveryAgentChoice {
    pub command: String,
    updated_ts: u64,
    source_rank: u8,
}

impl RecoveryAgentChoice {
    pub(crate) fn from_state(state: &AgentState) -> Option<Self> {
        let (command, source_rank) = if let Some(kind) = state.agent_kind.as_deref()
            && AgentKind::from_str(kind).is_some()
        {
            (kind.to_string(), 1)
        } else {
            let profile = crate::multiplexer::agent::resolve_profile(Some(&state.command));
            if profile.name() == "default" {
                return None;
            }
            (profile.name().to_string(), 0)
        };
        Some(Self {
            command,
            updated_ts: state.updated_ts,
            source_rank,
        })
    }

    pub(crate) fn preferred_over(&self, current: &Self) -> bool {
        self.updated_ts > current.updated_ts
            || (self.updated_ts == current.updated_ts
                && (self.source_rank > current.source_rank
                    || (self.source_rank == current.source_rank && self.command < current.command)))
    }
}

fn prefer_recovery_state(candidate: &AgentState, current: &AgentState) -> bool {
    match (
        RecoveryAgentChoice::from_state(candidate),
        RecoveryAgentChoice::from_state(current),
    ) {
        (Some(candidate), Some(current)) => candidate.preferred_over(&current),
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => candidate.updated_ts > current.updated_ts,
    }
}

impl AgentStateCache {
    pub(crate) fn load_context(
        &mut self,
        store: &StateStore,
        backend: &str,
        instance: &str,
    ) -> Result<CachedAgentLoad> {
        let agents_dir = store.agents_dir();
        if !agents_dir.exists() {
            self.files.clear();
            return Ok(CachedAgentLoad {
                agents: Vec::new(),
                stats: AgentCacheStats::default(),
            });
        }

        let mut stats = AgentCacheStats::default();
        let mut seen = HashSet::new();
        let mut agents = Vec::new();
        for entry in fs::read_dir(&agents_dir)? {
            let path = entry?.path();
            if !is_agent_json(&path) {
                continue;
            }
            stats.listed += 1;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            if unambiguous_pane_key_from_filename(name)
                .is_some_and(|key| key.backend != backend || key.instance != instance)
            {
                continue;
            }
            seen.insert(path.clone());

            let mut file = match File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            stats.metadata += 1;
            let revision = file_revision(&file.metadata()?);
            let cached = self
                .files
                .get(&path)
                .filter(|cached| cached.revision == revision)
                .cloned();
            let cached = match cached {
                Some(cached) => cached,
                None => {
                    let mut content = String::new();
                    file.read_to_string(&mut content)?;
                    stats.reads += 1;
                    stats.parses += 1;
                    let state = match serde_json::from_str(&content) {
                        Ok(state) => Some(state),
                        Err(error) => {
                            warn!(?path, %error, "invalid agent state file");
                            None
                        }
                    };
                    let cached = CachedAgentFile { revision, state };
                    self.files.insert(path.clone(), cached.clone());
                    cached
                }
            };
            if let Some(state) = cached.state
                && state.pane_key.backend == backend
                && state.pane_key.instance == instance
            {
                agents.push(state);
            }
        }
        self.files.retain(|path, _| seen.contains(path));
        Ok(CachedAgentLoad { agents, stats })
    }
}

impl StateStore {
    pub fn open_read_only() -> Result<Self> {
        Ok(Self {
            base_path: get_state_dir()?,
        })
    }

    pub fn new() -> Result<Self> {
        let base = get_state_dir()?;
        fs::create_dir_all(&base).context("Failed to create state directory")?;
        fs::create_dir_all(base.join("agents")).context("Failed to create agents directory")?;
        Ok(Self { base_path: base })
    }

    pub(crate) fn open_read_only_at(base_path: PathBuf) -> Self {
        Self { base_path }
    }

    #[cfg(test)]
    pub fn with_path(base_path: PathBuf) -> Result<Self> {
        fs::create_dir_all(&base_path)?;
        fs::create_dir_all(base_path.join("agents"))?;
        Ok(Self { base_path })
    }

    pub(crate) fn base_path(&self) -> &Path {
        &self.base_path
    }

    fn agents_dir(&self) -> PathBuf {
        self.base_path.join("agents")
    }

    fn containers_dir(&self) -> PathBuf {
        self.base_path.join("containers")
    }

    fn runtime_dir(&self) -> PathBuf {
        self.base_path.join("runtime")
    }

    fn settings_path(&self) -> PathBuf {
        self.base_path.join("settings.json")
    }

    fn recovery_dir(&self) -> PathBuf {
        self.base_path.join("agent-recovery")
    }

    fn recovery_path(&self, backend: &str, instance: &str) -> PathBuf {
        let safe_backend =
            percent_encoding::utf8_percent_encode(backend, super::types::FILENAME_ENCODE_SET);
        let safe_instance =
            percent_encoding::utf8_percent_encode(instance, super::types::FILENAME_ENCODE_SET);
        self.recovery_dir()
            .join(safe_backend.to_string())
            .join(format!("{safe_instance}.json"))
    }

    fn with_agent_read_lock<T>(&self, operation: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let _lock = AgentStateLock::acquire(&self.base_path.join("agent-state.lock"))?;
        operation(self)
    }

    fn pane_lock_path(&self, key: &PaneKey) -> PathBuf {
        self.base_path
            .join("pane-locks")
            .join(key.to_filename())
            .with_extension("lock")
    }

    fn lock_pane(&self, key: &PaneKey) -> Result<AgentStateLock> {
        let path = self.pane_lock_path(key);
        let dir = path.parent().expect("pane lock path has a parent");
        fs::create_dir_all(dir).with_context(|| format!("Failed to create {}", dir.display()))?;
        AgentStateLock::acquire(&path)
    }

    /// Commits what `observe` saw of a pane, unless the stored state changed meanwhile.
    ///
    /// Observers of one pane queue on its own lock, so they never invalidate each other.
    /// `observe` runs without the global lock: a slow backend must not block other panes.
    pub(crate) fn update_observed_pane<O, T>(
        &self,
        key: &PaneKey,
        observe: impl Fn() -> Result<Option<O>>,
        commit: impl Fn(&Self, O) -> Result<T>,
    ) -> Result<Option<T>> {
        let _pane_lock = self.lock_pane(key)?;
        for _ in 0..MAX_OBSERVE_ATTEMPTS {
            let (revision, boot) = self.pane_revision(key)?;
            let Some(observed) = observe()? else {
                return Ok(None);
            };
            let committed =
                self.with_pane_revision(key, revision.as_ref(), boot.as_deref(), |store| {
                    commit(store, observed)
                })?;
            if committed.is_some() {
                return Ok(committed);
            }
        }
        warn!(pane_id = %key.pane_id, "agent state changed during every snapshot attempt, skipping state persist");
        Ok(None)
    }

    fn agent_generation_locked(&self) -> Result<u64> {
        let path = self.base_path.join("agent-state.revision");
        match fs::read_to_string(&path) {
            Ok(content) => content.parse().context("Invalid agent state revision"),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error).context("Failed to read agent state revision"),
        }
    }

    fn advance_agent_generation_locked(&self, generation: u64) -> Result<()> {
        let next = generation
            .checked_add(1)
            .context("Agent state revision overflow")?;
        write_atomic_durable(
            &self.base_path.join("agent-state.revision"),
            next.to_string().as_bytes(),
        )
    }

    #[cfg(test)]
    pub(crate) fn agent_generation(&self) -> Result<u64> {
        self.with_agent_read_lock(Self::agent_generation_locked)
    }

    fn pane_revision_locked(&self, key: &PaneKey) -> Result<Option<FileRevision>> {
        let path = self.agent_path(key);
        match fs::metadata(&path) {
            Ok(metadata) => Ok(Some(file_revision(&metadata))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error)
                .with_context(|| format!("Failed to stat agent state: {}", path.display())),
        }
    }

    fn pane_revision(&self, key: &PaneKey) -> Result<(Option<FileRevision>, Option<String>)> {
        self.with_agent_read_lock(|store| {
            Ok((
                store.pane_revision_locked(key)?,
                store.last_compacted_boot_locked(&key.backend, &key.instance)?,
            ))
        })
    }

    fn last_compacted_boot_locked(&self, backend: &str, instance: &str) -> Result<Option<String>> {
        Ok(self
            .load_recovery_manifest_locked(backend, instance)?
            .last_compacted_boot)
    }

    fn with_pane_revision<T>(
        &self,
        key: &PaneKey,
        expected: Option<&FileRevision>,
        expected_boot: Option<&str>,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<Option<T>> {
        self.with_agent_read_lock(|store| {
            if store.pane_revision_locked(key)?.as_ref() != expected
                || store
                    .last_compacted_boot_locked(&key.backend, &key.instance)?
                    .as_deref()
                    != expected_boot
            {
                return Ok(None);
            }
            store.advance_agent_generation_locked(store.agent_generation_locked()?)?;
            operation(store).map(Some)
        })
    }

    pub(crate) fn with_agent_lock<T>(
        &self,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.with_agent_read_lock(|store| {
            store.advance_agent_generation_locked(store.agent_generation_locked()?)?;
            operation(store)
        })
    }

    #[cfg(test)]
    pub(crate) fn with_agent_generation<T>(
        &self,
        expected: u64,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<Option<T>> {
        self.with_agent_read_lock(|store| {
            if store.agent_generation_locked()? != expected {
                return Ok(None);
            }
            store.advance_agent_generation_locked(expected)?;
            operation(store).map(Some)
        })
    }

    fn agent_path(&self, key: &PaneKey) -> PathBuf {
        self.agents_dir().join(key.to_filename())
    }

    fn sent_path(&self, key: &PaneKey) -> PathBuf {
        self.base_path.join("sent").join(key.to_filename())
    }

    pub fn sent_turn(&self, key: &PaneKey) -> Option<TurnFence> {
        let bytes = fs::read(self.sent_path(key)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub fn set_sent_turn(&self, key: &PaneKey, fence: &TurnFence) -> Result<()> {
        let path = self.sent_path(key);
        let dir = path.parent().expect("sent path has a parent");
        fs::create_dir_all(dir).with_context(|| format!("Failed to create {}", dir.display()))?;
        write_atomic(&path, &serde_json::to_vec(fence)?)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn upsert_agent(&self, state: &AgentState) -> Result<()> {
        self.with_agent_lock(|store| store.upsert_agent_locked(state))
    }

    pub(crate) fn upsert_agent_locked(&self, state: &AgentState) -> Result<()> {
        let path = self.agent_path(&state.pane_key);
        let historical = read_agent_file(&path)?.filter(|existing| {
            existing
                .boot_id
                .as_deref()
                .zip(state.boot_id.as_deref())
                .is_some_and(|(stored, current)| {
                    stored != current
                        && !(same_server_boot(&state.pane_key.backend, stored, current)
                            && existing.pane_pid == state.pane_pid)
                })
        });
        if let Some(existing) = historical.as_ref() {
            self.merge_recovery_locked(
                &state.pane_key.backend,
                &state.pane_key.instance,
                std::slice::from_ref(existing),
            )?;
        }
        let content = serde_json::to_string_pretty(state)?;
        write_atomic(&path, content.as_bytes())?;
        if historical.is_some() {
            self.finalize_recovery_locked(&state.pane_key.backend, &state.pane_key.instance, None)?;
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get_agent(&self, key: &PaneKey) -> Result<Option<AgentState>> {
        read_agent_file(&self.agent_path(key))
    }

    pub(crate) fn get_agent_with_revision(
        &self,
        key: &PaneKey,
    ) -> Result<Option<(AgentState, FileRevision)>> {
        read_agent_with_revision(&self.agent_path(key))
    }

    pub(crate) fn upsert_agent_if_revision(
        &self,
        state: &AgentState,
        expected: &FileRevision,
    ) -> Result<bool> {
        self.with_agent_lock(|store| {
            let path = store.agent_path(&state.pane_key);
            let metadata = match fs::metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error.into()),
            };
            if file_revision(&metadata) != *expected {
                return Ok(false);
            }
            let content = serde_json::to_string_pretty(state)?;
            write_atomic(&path, content.as_bytes())?;
            Ok(true)
        })
    }

    pub fn list_all_agents(&self) -> Result<Vec<AgentState>> {
        let agents_dir = self.agents_dir();
        if !agents_dir.exists() {
            return Ok(Vec::new());
        }

        let mut agents = Vec::new();
        for entry in fs::read_dir(&agents_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "json")
                && !path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().ends_with(".tmp"))
                && let Some(state) = read_agent_file(&path)?
            {
                agents.push(state);
            }
        }
        Ok(agents)
    }

    pub(super) fn has_unnamed_agent(&self, backend: &str, instance: &str) -> Result<bool> {
        Ok(self.list_all_agents()?.iter().any(|agent| {
            agent.name.is_none()
                && agent.remote.is_none()
                && agent.pane_key.backend == backend
                && agent.pane_key.instance == instance
        }))
    }

    fn inspect_agent_inventory(&self) -> Result<AgentInventory> {
        let agents_dir = self.agents_dir();
        if !agents_dir.exists() {
            return Ok(AgentInventory {
                states: Vec::new(),
                total: 0,
                invalid: Vec::new(),
            });
        }

        let mut states = Vec::new();
        let mut total = 0;
        let mut invalid = Vec::new();
        for entry in fs::read_dir(&agents_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "json")
                || path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().ends_with(".tmp"))
            {
                continue;
            }

            let content = match fs::read_to_string(&path) {
                Ok(content) => content,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!("Failed to read agent state: {}", path.display())
                    });
                }
            };
            total += 1;
            match serde_json::from_str(&content) {
                Ok(state) => states.push(state),
                Err(error) => {
                    warn!(?path, %error, "invalid agent state file");
                    invalid.push(
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .and_then(unambiguous_pane_key_from_filename),
                    );
                }
            }
        }

        Ok(AgentInventory {
            states,
            total,
            invalid,
        })
    }

    pub fn clear_agent_status(&self, key: &PaneKey, clear_prompt: bool) -> Result<bool> {
        self.with_agent_lock(|store| store.clear_agent_status_locked(key, clear_prompt))
    }

    fn clear_agent_status_locked(&self, key: &PaneKey, clear_prompt: bool) -> Result<bool> {
        let Some(mut state) = self.get_agent(key)? else {
            return Ok(false);
        };
        state.status = None;
        state.status_ts = None;
        state.status_token = None;
        state.waiting_reason = None;
        if clear_prompt {
            state.prompt = None;
        }
        state.updated_ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        self.upsert_agent_locked(&state)?;
        Ok(true)
    }

    pub fn delete_remote_attachments(&self, remote: &str, ws_id: &str) -> Result<()> {
        let relays = |state: &AgentState| {
            state
                .remote
                .as_ref()
                .is_some_and(|at| at.remote == remote && at.ws_id == ws_id)
        };
        self.with_agent_lock(|store| {
            for state in store.list_all_agents()? {
                if relays(&state) {
                    store.delete_agent_locked(&state.pane_key)?;
                }
            }
            for path in store.recovery_manifest_paths()? {
                let mut manifest = match store.load_recovery_manifest_path_locked(&path) {
                    Ok(manifest) => manifest,
                    Err(error) => {
                        warn!(?path, %error, "invalid recovery state file");
                        continue;
                    }
                };
                let before = manifest.entries.len();
                manifest.entries.retain(|entry| !relays(&entry.state));
                if manifest.entries.len() != before {
                    store.save_recovery_manifest_locked(&manifest)?;
                }
            }
            Ok(())
        })
    }

    fn recovery_manifest_paths(&self) -> Result<Vec<PathBuf>> {
        let recovery_dir = self.recovery_dir();
        let mut paths = Vec::new();
        if !recovery_dir.exists() {
            return Ok(paths);
        }
        for backend_dir in fs::read_dir(&recovery_dir)? {
            let backend_dir = backend_dir?.path();
            if !backend_dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(backend_dir)? {
                let path = entry?.path();
                if path
                    .extension()
                    .is_some_and(|extension| extension == "json")
                {
                    paths.push(path);
                }
            }
        }
        Ok(paths)
    }

    pub fn delete_agent(&self, key: &PaneKey) -> Result<()> {
        self.with_agent_lock(|store| store.delete_agent_locked(key))
    }

    fn delete_agent_locked(&self, key: &PaneKey) -> Result<()> {
        let _ = fs::remove_file(self.sent_path(key));
        let _ = fs::remove_file(self.pane_lock_path(key));
        let path = self.agent_path(key);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("Failed to delete agent state"),
        }
    }

    fn load_recovery_manifest_locked(
        &self,
        backend: &str,
        instance: &str,
    ) -> Result<RecoveryManifest> {
        let path = self.recovery_path(backend, instance);
        match self.load_recovery_manifest_path_locked(&path) {
            Ok(manifest) => Ok(manifest),
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|error| error.kind() == io::ErrorKind::NotFound) =>
            {
                Ok(RecoveryManifest {
                    version: 1,
                    backend: backend.to_string(),
                    instance: instance.to_string(),
                    last_compacted_boot: None,
                    entries: Vec::new(),
                })
            }
            Err(error) => Err(error),
        }
    }

    fn load_recovery_manifest_path_locked(&self, path: &Path) -> Result<RecoveryManifest> {
        let content = fs::read_to_string(path).map_err(anyhow::Error::from)?;
        let manifest: RecoveryManifest = serde_json::from_str(&content)
            .with_context(|| format!("Invalid recovery state: {}", path.display()))?;
        if manifest.version != 1
            || self.recovery_path(&manifest.backend, &manifest.instance) != path
        {
            return Err(anyhow!(
                "Recovery state identity mismatch: {}",
                path.display()
            ));
        }
        Ok(manifest)
    }

    fn save_recovery_manifest_locked(&self, manifest: &RecoveryManifest) -> Result<()> {
        let path = self.recovery_path(&manifest.backend, &manifest.instance);
        let parent = path
            .parent()
            .ok_or_else(|| anyhow!("recovery path has no parent"))?;
        fs::create_dir_all(parent)?;
        let content = serde_json::to_vec_pretty(manifest)?;
        write_atomic_durable(&path, &content)
    }

    fn merge_recovery_locked(
        &self,
        backend: &str,
        instance: &str,
        states: &[AgentState],
    ) -> Result<usize> {
        if states.is_empty() {
            return Ok(self
                .load_recovery_manifest_locked(backend, instance)?
                .entries
                .len());
        }
        let mut manifest = self.load_recovery_manifest_locked(backend, instance)?;
        for state in states {
            let source = RecoverySourceId::from(state);
            let state = &AgentState {
                prompt: None,
                ..state.clone()
            };
            if let Some(entry) = manifest.entries.iter_mut().find(|entry| {
                entry.state.workdir == state.workdir
                    && recovery_slot(&entry.state) == recovery_slot(state)
            }) {
                if entry.pending_sources.contains(&source) || entry.recent_sources.contains(&source)
                {
                    continue;
                }
                entry.source_count = entry.source_count.saturating_add(1);
                entry.revision = entry.revision.saturating_add(1);
                entry.pending_sources.push(source);
                if prefer_recovery_state(state, &entry.state) {
                    entry.state = state.clone();
                }
            } else {
                manifest.entries.push(RecoveryEntry {
                    state: state.clone(),
                    source_count: 1,
                    revision: 1,
                    pending_sources: vec![source],
                    recent_sources: Vec::new(),
                });
            }
        }
        self.save_recovery_manifest_locked(&manifest)?;
        Ok(manifest.entries.len())
    }

    fn finalize_recovery_locked(
        &self,
        backend: &str,
        instance: &str,
        compacted_boot: Option<&str>,
    ) -> Result<usize> {
        let mut manifest = self.load_recovery_manifest_locked(backend, instance)?;
        for entry in &mut manifest.entries {
            if !entry.pending_sources.is_empty() {
                entry.recent_sources = std::mem::take(&mut entry.pending_sources);
            }
        }
        if let Some(boot) = compacted_boot {
            manifest.last_compacted_boot = Some(boot.to_string());
        }
        let entries = manifest.entries.len();
        self.save_recovery_manifest_locked(&manifest)?;
        Ok(entries)
    }

    pub(crate) fn compact_context(
        &self,
        backend: &str,
        instance: &str,
        current_boot_id: Option<&str>,
    ) -> Result<CompactionStats> {
        let Some(current_boot_id) = current_boot_id else {
            return Ok(CompactionStats::default());
        };
        self.with_agent_lock(|store| {
            store.compact_context_locked(backend, instance, current_boot_id)
        })
    }

    pub(crate) fn compact_context_locked(
        &self,
        backend: &str,
        instance: &str,
        current_boot_id: &str,
    ) -> Result<CompactionStats> {
        let existing_manifest = self.load_recovery_manifest_locked(backend, instance)?;
        if existing_manifest.last_compacted_boot.as_deref() == Some(current_boot_id) {
            return Ok(CompactionStats {
                recovery_entries: existing_manifest.entries.len(),
                ..CompactionStats::default()
            });
        }

        let mut historical = Vec::new();
        let mut retained_flat = 0;
        for entry in fs::read_dir(self.agents_dir())? {
            let path = entry?.path();
            if !is_agent_json(&path) {
                continue;
            }
            let Some((state, revision)) = read_agent_with_revision(&path)? else {
                continue;
            };
            if state.pane_key.backend != backend || state.pane_key.instance != instance {
                continue;
            }
            if state
                .boot_id
                .as_deref()
                .is_some_and(|boot| !same_server_boot(backend, boot, current_boot_id))
            {
                historical.push((path, revision, state));
            } else {
                retained_flat += 1;
            }
        }

        let states: Vec<_> = historical
            .iter()
            .map(|(_, _, state)| state.clone())
            .collect();
        self.merge_recovery_locked(backend, instance, &states)?;
        let mut compacted = 0;
        for (path, revision, _) in &historical {
            if self.delete_path_if_revision_locked(path, revision)? {
                compacted += 1;
            }
        }
        let recovery_entries = if compacted == historical.len() {
            self.finalize_recovery_locked(backend, instance, Some(current_boot_id))?
        } else {
            self.load_recovery_manifest_locked(backend, instance)?
                .entries
                .len()
        };
        Ok(CompactionStats {
            scanned: historical.len() + retained_flat,
            compacted,
            retained_flat,
            recovery_entries,
        })
    }

    fn delete_path_if_revision_locked(&self, path: &Path, expected: &FileRevision) -> Result<bool> {
        let metadata = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        if file_revision(&metadata) != *expected {
            return Ok(false);
        }
        fs::remove_file(path)?;
        Ok(true)
    }

    pub(crate) fn resurrection_snapshot(
        &self,
        backend: &str,
        instance: &str,
    ) -> Result<Vec<ResurrectionAgentState>> {
        self.with_agent_read_lock(|store| {
            let mut result = Vec::new();
            let agents_dir = store.agents_dir();
            if agents_dir.exists() {
                for entry in fs::read_dir(&agents_dir)? {
                    let path = entry?.path();
                    if !is_agent_json(&path) {
                        continue;
                    }
                    let Some((state, revision)) = read_agent_with_revision(&path)? else {
                        continue;
                    };
                    if state.pane_key.backend == backend && state.pane_key.instance == instance {
                        result.push(ResurrectionAgentState {
                            source: AgentStateSource::Flat {
                                path,
                                revision,
                                backend: backend.to_string(),
                                instance: instance.to_string(),
                                source: Box::new(RecoverySourceId::from(&state)),
                            },
                            represented_count: 1,
                            state,
                        });
                    }
                }
            }
            let manifest = store.load_recovery_manifest_locked(backend, instance)?;
            result.extend(
                manifest
                    .entries
                    .into_iter()
                    .map(|entry| ResurrectionAgentState {
                        source: AgentStateSource::Recovery {
                            backend: backend.to_string(),
                            instance: instance.to_string(),
                            workdir: entry.state.workdir.clone(),
                            slot: recovery_slot(&entry.state),
                            revision: entry.revision,
                        },
                        represented_count: entry.source_count,
                        state: entry.state,
                    }),
            );
            Ok(result)
        })
    }

    pub(crate) fn consume_agent_sources(&self, sources: &[AgentStateSource]) -> Result<()> {
        self.with_agent_lock(|store| {
            let mut manifests: HashMap<(String, String), RecoveryManifest> = HashMap::new();
            for source in sources {
                match source {
                    AgentStateSource::Flat {
                        path,
                        revision,
                        backend,
                        instance,
                        source,
                    } => {
                        if !store.delete_path_if_revision_locked(path, revision)? {
                            let key = (backend.clone(), instance.clone());
                            if !manifests.contains_key(&key) {
                                manifests.insert(
                                    key.clone(),
                                    store.load_recovery_manifest_locked(backend, instance)?,
                                );
                            }
                            manifests.get_mut(&key).unwrap().entries.retain(|entry| {
                                let fully_planned = entry.pending_sources.is_empty()
                                    && entry.source_count == entry.recent_sources.len()
                                    && entry.recent_sources.iter().all(|recent| {
                                        sources.iter().any(|planned| {
                                            matches!(planned,
                                                    AgentStateSource::Flat {
                                                        backend: planned_backend,
                                                        instance: planned_instance,
                                                        source: planned_source,
                                                        ..
                                                    } if planned_backend == backend
                                                        && planned_instance == instance
                                                        && planned_source.as_ref() == recent)
                                        })
                                    });
                                !(fully_planned && entry.recent_sources.contains(source.as_ref()))
                            });
                        }
                    }
                    AgentStateSource::Recovery {
                        backend,
                        instance,
                        workdir,
                        slot,
                        revision,
                    } => {
                        let key = (backend.clone(), instance.clone());
                        if !manifests.contains_key(&key) {
                            manifests.insert(
                                key.clone(),
                                store.load_recovery_manifest_locked(backend, instance)?,
                            );
                        }
                        manifests.get_mut(&key).unwrap().entries.retain(|entry| {
                            let matches = entry.state.workdir == *workdir
                                && recovery_slot(&entry.state) == *slot
                                && entry.revision == *revision;
                            trace!(
                                entry_workdir = %entry.state.workdir.display(),
                                planned_workdir = %workdir.display(),
                                entry_revision = entry.revision,
                                planned_revision = *revision,
                                matches,
                                "resurrect:consume recovery state"
                            );
                            !matches
                        });
                    }
                }
            }
            for manifest in manifests.values_mut() {
                store.save_recovery_manifest_locked(manifest)?;
            }
            Ok(())
        })
    }

    pub fn load_settings(&self) -> Result<GlobalSettings> {
        let path = self.settings_path();
        match fs::read_to_string(&path) {
            Ok(content) => match serde_json::from_str(&content) {
                Ok(settings) => Ok(settings),
                Err(e) => {
                    warn!(?path, error = %e, "corrupted settings file, using defaults");
                    Ok(GlobalSettings::default())
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(GlobalSettings::default()),
            Err(e) => Err(e).context("Failed to read settings"),
        }
    }

    pub fn save_settings(&self, settings: &GlobalSettings) -> Result<()> {
        let path = self.settings_path();
        let content = serde_json::to_string_pretty(settings)?;
        write_atomic(&path, content.as_bytes())
    }

    pub(crate) fn codemaxxing_path(&self) -> PathBuf {
        Self::codemaxxing_file(&self.base_path)
    }

    pub(crate) fn codemaxxing_file(state_dir: &Path) -> PathBuf {
        state_dir.join("codemaxxing.json")
    }

    pub fn codemaxxing_overrides(&self) -> Result<BTreeMap<PathBuf, bool>> {
        let path = self.codemaxxing_path();
        match fs::read_to_string(&path) {
            Ok(content) => serde_json::from_str(&content)
                .with_context(|| format!("Failed to parse {}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e).with_context(|| format!("Failed to read {}", path.display())),
        }
    }

    pub fn set_codemaxxing_override(&self, project_root: PathBuf, enabled: bool) -> Result<()> {
        self.with_agent_read_lock(|store| {
            let mut overrides = store.codemaxxing_overrides()?;
            overrides.insert(project_root, enabled);
            let content = serde_json::to_string_pretty(&overrides)?;
            write_atomic(&store.codemaxxing_path(), content.as_bytes())
        })
    }

    pub fn register_container(
        &self,
        handle: &str,
        container_name: &str,
        runtime: &SandboxRuntime,
    ) -> Result<()> {
        let dir = self.containers_dir().join(handle);
        fs::create_dir_all(&dir).context("Failed to create container state directory")?;
        fs::write(dir.join(container_name), runtime.serde_name())
            .context("Failed to write container marker")?;
        Ok(())
    }

    pub fn unregister_container(&self, handle: &str, container_name: &str) {
        let dir = self.containers_dir().join(handle);
        let path = dir.join(container_name);

        if path.exists() {
            let _ = fs::remove_file(&path);
        }

        let _ = fs::remove_dir(&dir);
    }

    pub fn list_containers(&self, handle: &str) -> Vec<(String, SandboxRuntime)> {
        let dir = self.containers_dir().join(handle);
        if !dir.exists() {
            return Vec::new();
        }

        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                if name.starts_with('.') {
                    return None;
                }
                let runtime = fs::read_to_string(entry.path())
                    .ok()
                    .and_then(|content| SandboxRuntime::from_serde_name(content.trim()))
                    .unwrap_or_default();
                Some((name, runtime))
            })
            .collect()
    }

    pub fn migrate_container_handle(&self, old_handle: &str, new_handle: &str) -> Result<()> {
        if old_handle == new_handle {
            return Ok(());
        }
        let old = self.containers_dir().join(old_handle);
        if !old.exists() {
            return Ok(());
        }
        let new = self.containers_dir().join(new_handle);
        if new.exists() {
            return Err(anyhow::anyhow!(
                "Container state directory already exists: {}",
                new.display()
            ));
        }
        if let Some(parent) = new.parent() {
            fs::create_dir_all(parent)
                .context("Failed to create container state parent directory")?;
        }
        fs::rename(&old, &new).context("Failed to rename container state directory")?;
        Ok(())
    }

    pub fn migrate_worktree_paths(
        &self,
        old_root_canonical: &Path,
        new_root: &Path,
        old_full_base: &str,
        new_full_base: &str,
    ) -> Result<usize> {
        self.with_agent_lock(|store| {
            store.migrate_worktree_paths_locked(
                old_root_canonical,
                new_root,
                old_full_base,
                new_full_base,
            )
        })
    }

    fn migrate_worktree_paths_locked(
        &self,
        old_root_canonical: &Path,
        new_root: &Path,
        old_full_base: &str,
        new_full_base: &str,
    ) -> Result<usize> {
        use crate::util::canon_or_self;

        let mut migrated = 0;
        let agents_dir = self.agents_dir();
        if agents_dir.exists() {
            for entry in fs::read_dir(&agents_dir)? {
                let path = entry?.path();
                let Some(mut state) = read_agent_file(&path)? else {
                    continue;
                };
                let stored_canon = canon_or_self(&state.workdir);
                let Ok(relpath) = stored_canon.strip_prefix(old_root_canonical) else {
                    continue;
                };
                remap_agent_state(
                    &mut state,
                    new_root.join(relpath),
                    old_full_base,
                    new_full_base,
                );
                let content = serde_json::to_string_pretty(&state)?;
                write_atomic(&path, content.as_bytes())?;
                migrated += 1;
            }
        }

        for path in self.recovery_manifest_paths()? {
            let mut manifest = match self.load_recovery_manifest_path_locked(&path) {
                Ok(manifest) => manifest,
                Err(error) => {
                    warn!(?path, %error, "invalid recovery state file");
                    continue;
                }
            };
            let mut changed = false;
            for entry in &mut manifest.entries {
                let stored_canon = canon_or_self(&entry.state.workdir);
                let Ok(relpath) = stored_canon.strip_prefix(old_root_canonical) else {
                    continue;
                };
                remap_agent_state(
                    &mut entry.state,
                    new_root.join(relpath),
                    old_full_base,
                    new_full_base,
                );
                for source in entry
                    .pending_sources
                    .iter_mut()
                    .chain(&mut entry.recent_sources)
                {
                    let source_canon = canon_or_self(&source.workdir);
                    if let Ok(source_relpath) = source_canon.strip_prefix(old_root_canonical) {
                        source.workdir = new_root.join(source_relpath);
                    }
                }
                entry.revision = entry.revision.saturating_add(1);
                migrated += 1;
                changed = true;
            }
            if changed {
                self.save_recovery_manifest_locked(&manifest)?;
            }
        }
        Ok(migrated)
    }

    pub fn write_runtime(
        &self,
        backend: &str,
        instance: &str,
        state: &super::types::RuntimeState,
    ) -> Result<()> {
        let dir = self.runtime_dir();
        fs::create_dir_all(&dir).context("Failed to create runtime directory")?;
        let safe_instance =
            percent_encoding::utf8_percent_encode(instance, super::types::FILENAME_ENCODE_SET)
                .to_string();
        let path = dir.join(format!("{}__{}.json", backend, safe_instance));
        let content = serde_json::to_string(state)?;
        write_atomic(&path, content.as_bytes())
    }

    pub fn read_runtime(&self, backend: &str, instance: &str) -> super::types::RuntimeState {
        let safe_instance =
            percent_encoding::utf8_percent_encode(instance, super::types::FILENAME_ENCODE_SET)
                .to_string();
        let path = self
            .runtime_dir()
            .join(format!("{}__{}.json", backend, safe_instance));
        match fs::read_to_string(&path) {
            Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
            Err(_) => super::types::RuntimeState::default(),
        }
    }

    pub fn delete_runtime(&self, backend: &str, instance: &str) {
        let safe_instance =
            percent_encoding::utf8_percent_encode(instance, super::types::FILENAME_ENCODE_SET)
                .to_string();
        let path = self
            .runtime_dir()
            .join(format!("{}__{}.json", backend, safe_instance));
        let _ = fs::remove_file(path);
    }

    pub fn load_reconciled_agents(
        &self,
        mux: &dyn crate::multiplexer::Multiplexer,
    ) -> Result<Vec<crate::multiplexer::AgentPane>> {
        Ok(split_remote(self.load_all_reconciled_agents(mux)?).0)
    }

    pub fn load_all_reconciled_agents(
        &self,
        mux: &dyn crate::multiplexer::Multiplexer,
    ) -> Result<Vec<crate::multiplexer::AgentPane>> {
        let all_agents = self.list_all_agents()?;
        let instance = mux.instance_id();
        self.reconcile_agents_for_context(all_agents, mux, &instance, false, true)
    }

    pub(crate) fn load_all_reconciled_agents_from_snapshot(
        &self,
        mux: &dyn crate::multiplexer::Multiplexer,
        live_panes: &HashMap<String, crate::multiplexer::LivePaneInfo>,
        current_boot_id: Option<&str>,
        prune_stale: bool,
    ) -> Result<Vec<crate::multiplexer::AgentPane>> {
        let all_agents = self.list_all_agents()?;
        let instance = mux.instance_id();
        self.reconcile_agents_from_snapshot(
            all_agents,
            mux,
            &instance,
            live_panes,
            current_boot_id,
            prune_stale,
        )
    }

    pub fn load_reconciled_agent_report(
        &self,
        mux: &dyn crate::multiplexer::Multiplexer,
    ) -> Result<ReconciledAgentReport> {
        let inventory = self.inspect_agent_inventory()?;
        let backend = mux.name();
        let instance = mux.resolve_instance_id()?;
        let state_files_matching_context = inventory
            .states
            .iter()
            .filter(|state| {
                state.pane_key.backend == backend && state.pane_key.instance == instance
            })
            .count();
        let state_files_invalid = inventory.invalid.len();
        let state_files_invalid_unattributed =
            inventory.invalid.iter().filter(|key| key.is_none()).count();
        let state_files_invalid_matching_context = inventory
            .invalid
            .iter()
            .filter_map(Option::as_ref)
            .filter(|key| key.backend == backend && key.instance == instance)
            .count();
        let (agents, remote_agents) = split_remote(self.reconcile_agents_for_context(
            inventory.states,
            mux,
            &instance,
            true,
            false,
        )?);

        Ok(ReconciledAgentReport {
            backend: backend.to_string(),
            instance,
            state_files_total: inventory.total,
            state_files_invalid,
            state_files_invalid_unattributed,
            state_files_invalid_matching_context,
            state_files_matching_context,
            agents,
            remote_agents,
        })
    }

    fn reconcile_agents_for_context(
        &self,
        all_agents: Vec<AgentState>,
        mux: &dyn crate::multiplexer::Multiplexer,
        instance: &str,
        strict_server_identity: bool,
        prune_stale: bool,
    ) -> Result<Vec<crate::multiplexer::AgentPane>> {
        let (live_panes, current_boot_id) =
            mux.get_all_live_pane_info_with_boot_id(strict_server_identity)?;
        self.reconcile_agents_from_snapshot(
            all_agents,
            mux,
            instance,
            &live_panes,
            current_boot_id.as_deref(),
            prune_stale,
        )
    }

    pub(crate) fn load_reconciled_agents_from_snapshot_cached(
        &self,
        cache: &mut AgentStateCache,
        mux: &dyn crate::multiplexer::Multiplexer,
        live_panes: &HashMap<String, crate::multiplexer::LivePaneInfo>,
        current_boot_id: Option<&str>,
        prune_stale: bool,
    ) -> Result<(Vec<crate::multiplexer::AgentPane>, AgentCacheStats)> {
        let instance = mux.instance_id();
        let load = cache.load_context(self, mux.name(), &instance)?;
        let agents = self.reconcile_agents_from_snapshot(
            load.agents,
            mux,
            &instance,
            live_panes,
            current_boot_id,
            prune_stale,
        )?;
        Ok((agents, load.stats))
    }

    fn reconcile_agents_from_snapshot(
        &self,
        all_agents: Vec<AgentState>,
        mux: &dyn crate::multiplexer::Multiplexer,
        instance: &str,
        live_panes: &HashMap<String, crate::multiplexer::LivePaneInfo>,
        current_boot_id: Option<&str>,
        prune_stale: bool,
    ) -> Result<Vec<crate::multiplexer::AgentPane>> {
        let backend = mux.name();
        let auto_renamed_tmux_windows = if backend == "tmux" {
            tmux_auto_renamed_windows(live_panes)
        } else {
            HashSet::new()
        };

        let mut valid_agents = Vec::new();

        for state in all_agents {
            if state.pane_key.backend != backend || state.pane_key.instance != instance {
                continue;
            }

            let live_pane = live_panes.get(&state.pane_key.pane_id);

            let pane_id = &state.pane_key.pane_id;
            let previous_server =
                server_lifecycle_changed(backend, state.boot_id.as_deref(), current_boot_id);
            match live_pane {
                Some(_) if previous_server => {
                    trace!(
                        pane_id,
                        "reconcile: excluding agent from previous server lifecycle"
                    );
                }
                None if previous_server => {
                    trace!(
                        pane_id,
                        "reconcile: preserving agent from previous server lifecycle for resurrect"
                    );
                }
                None => {
                    if mux.validate_agent_alive(&state)? {
                        let agent_pane = state.to_agent_pane(
                            state.session_name.clone().unwrap_or_default(),
                            state.window_name.clone().unwrap_or_default(),
                        );
                        valid_agents.push(agent_pane);
                    } else {
                        info!(pane_id, "reconcile: agent pane no longer exists");
                        if prune_stale {
                            if state.remote.is_none() {
                                crate::costs::record_run_end_at_best_effort(
                                    &self.base_path,
                                    &state.workdir,
                                    crate::costs::now_unix_secs(),
                                    state.status.map(crate::multiplexer::AgentStatus::name),
                                    state.pane_title.as_deref(),
                                );
                            }
                            self.delete_agent(&state.pane_key)?;
                            let _ = mux.clear_status(&state.pane_key.pane_id);
                        }
                    }
                }
                Some(live) if pane_recycled(&state, live) => {
                    if previous_server {
                        trace!(
                            pane_id,
                            "reconcile: preserving agent from previous server lifecycle for resurrect"
                        );
                    } else {
                        info!(
                            pane_id,
                            stored_pid = state.pane_pid,
                            live_pid = live.pid.unwrap_or(0),
                            "reconcile: pane PID changed (pane ID recycled)"
                        );
                        if prune_stale {
                            if state.remote.is_none() {
                                crate::costs::record_run_end_at_best_effort(
                                    &self.base_path,
                                    &state.workdir,
                                    crate::costs::now_unix_secs(),
                                    state.status.map(crate::multiplexer::AgentStatus::name),
                                    state.pane_title.as_deref(),
                                );
                            }
                            self.delete_agent(&state.pane_key)?;
                            let _ = mux.clear_status(&state.pane_key.pane_id);
                        }
                    }
                }
                Some(live) if foreground_changed(&state, live) => {
                    if previous_server {
                        trace!(
                            pane_id,
                            "reconcile: preserving agent from previous server lifecycle for resurrect"
                        );
                    } else {
                        info!(
                            pane_id,
                            stored_command = state.command,
                            live_command = live.current_command.as_deref().unwrap_or(""),
                            "reconcile: foreground command changed"
                        );
                        if prune_stale {
                            if state.remote.is_none() {
                                crate::costs::record_run_end_at_best_effort(
                                    &self.base_path,
                                    &state.workdir,
                                    crate::costs::now_unix_secs(),
                                    state.status.map(crate::multiplexer::AgentStatus::name),
                                    state.pane_title.as_deref(),
                                );
                            }
                            self.delete_agent(&state.pane_key)?;
                            let _ = mux.clear_status(&state.pane_key.pane_id);
                        }
                    }
                }
                Some(live) => {
                    if (awaits_launch(&state) || awaits_remote_attach(&state))
                        && let Some(command) = &live.current_command
                        && *command != state.command
                    {
                        self.upsert_agent(&AgentState {
                            command: command.clone(),
                            ..state.clone()
                        })?;
                    }
                    let mut agent_pane = state.to_agent_pane(
                        live.session
                            .clone()
                            .unwrap_or_else(|| state.session_name.clone().unwrap_or_default()),
                        live.window
                            .clone()
                            .unwrap_or_else(|| state.window_name.clone().unwrap_or_default()),
                    );
                    if live.title.is_some() {
                        agent_pane.pane_title = live.title.clone();
                    }
                    agent_pane.window_index = live.window_index;
                    if let Some(window_id) = live.window_id.clone() {
                        agent_pane.window_id = window_id;
                    }
                    if backend == "tmux" {
                        if live
                            .window
                            .as_ref()
                            .is_some_and(|window| auto_renamed_tmux_windows.contains(window))
                        {
                            agent_pane.window_cmd = live.window.clone();
                        } else {
                            agent_pane.window_cmd = live.current_command.clone();
                        }
                    }
                    valid_agents.push(agent_pane);
                }
            }
        }

        valid_agents
            .retain(|agent| !is_chat_window(Some(&agent.session), Some(&agent.window_name)));
        Ok(valid_agents)
    }
}

pub(crate) fn split_remote(
    agents: Vec<crate::multiplexer::AgentPane>,
) -> (
    Vec<crate::multiplexer::AgentPane>,
    Vec<crate::multiplexer::AgentPane>,
) {
    agents.into_iter().partition(|agent| agent.remote.is_none())
}

fn recovery_slot(state: &AgentState) -> Option<String> {
    let window = match &state.orchestrator {
        Some(meta) => &meta.window_name,
        None => state
            .window_name
            .as_ref()
            .filter(|window| is_orchestrator_window(window, ORCHESTRATOR_LABEL))?,
    };
    let session = state.session_name.as_deref().unwrap_or_default();
    Some(format!("{session}:{window}"))
}

pub(crate) fn is_previous_server_boot(backend: &str, stored: &str, current: &str) -> bool {
    !same_server_boot(backend, stored, current)
}

pub(crate) fn launch_unconfirmed(state: &AgentState) -> bool {
    awaits_launch(state) && state.status.is_none() && state.agent_session_id.is_none()
}

fn awaits_launch(state: &AgentState) -> bool {
    state.orchestrator.is_some() && is_shell_command(Some(&state.command))
}

fn awaits_remote_attach(state: &AgentState) -> bool {
    state.remote.is_some() && (state.command == "tmux" || is_shell_command(Some(&state.command)))
}

fn pane_recycled(state: &AgentState, live: &crate::multiplexer::LivePaneInfo) -> bool {
    live.pid.is_some_and(|pid| pid != state.pane_pid)
}

fn foreground_changed(state: &AgentState, live: &crate::multiplexer::LivePaneInfo) -> bool {
    live.current_command
        .as_ref()
        .is_some_and(|command| *command != state.command)
        && !awaits_launch(state)
        && !awaits_remote_attach(state)
}

pub(super) fn is_live_agent(
    state: &AgentState,
    live: &crate::multiplexer::LivePaneInfo,
    current_boot_id: Option<&str>,
) -> bool {
    !server_lifecycle_changed(
        &state.pane_key.backend,
        state.boot_id.as_deref(),
        current_boot_id,
    ) && !pane_recycled(state, live)
        && !foreground_changed(state, live)
}

pub(super) fn same_server_boot(backend: &str, stored: &str, current: &str) -> bool {
    stored == current
        || (backend == "tmux"
            && !stored.is_empty()
            && stored.bytes().all(|byte| byte.is_ascii_digit())
            && current.split_once(':').is_some_and(|(start, pid)| {
                start == stored && !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit())
            }))
}

fn server_lifecycle_changed(backend: &str, stored: Option<&str>, current: Option<&str>) -> bool {
    stored.is_some_and(|stored| {
        current.is_none_or(|current| !same_server_boot(backend, stored, current))
    })
}

fn tmux_auto_renamed_windows(
    live_panes: &std::collections::HashMap<String, crate::multiplexer::LivePaneInfo>,
) -> HashSet<String> {
    live_panes
        .values()
        .filter_map(|pane| match (&pane.window, &pane.current_command) {
            (Some(window), Some(command)) if window == command => Some(window.clone()),
            _ => None,
        })
        .collect()
}

pub fn get_state_dir() -> Result<PathBuf> {
    crate::xdg::state_dir()
}

fn remap_agent_state(
    state: &mut AgentState,
    workdir: PathBuf,
    old_full_base: &str,
    new_full_base: &str,
) {
    state.workdir = workdir;
    state.window_name = state
        .window_name
        .take()
        .map(|name| remap_full_name(&name, old_full_base, new_full_base));
    state.session_name = state
        .session_name
        .take()
        .map(|name| remap_full_name(&name, old_full_base, new_full_base));
}

fn remap_full_name(name: &str, old_base: &str, new_base: &str) -> String {
    if name == old_base {
        return new_base.to_string();
    }
    let dash_prefix = format!("{}-", old_base);
    if let Some(suffix) = name.strip_prefix(&dash_prefix)
        && !suffix.is_empty()
        && suffix.chars().all(|c| c.is_ascii_digit())
    {
        return format!("{}-{}", new_base, suffix);
    }
    name.to_string()
}

fn read_agent_file(path: &Path) -> Result<Option<AgentState>> {
    match fs::read_to_string(path) {
        Ok(content) => match serde_json::from_str(&content) {
            Ok(state) => Ok(Some(state)),
            Err(e) => {
                warn!(?path, error = %e, "invalid agent state file");
                Ok(None)
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("Failed to read agent state"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiplexer::{AgentStatus, LivePaneInfo};
    use crate::state::test_support::{
        default_pane_key as test_pane_key, temp_store as test_store, tmux_pane_key,
    };
    use std::collections::HashMap;

    fn test_agent_state(key: PaneKey) -> AgentState {
        AgentState {
            name: None,
            orchestrator: None,
            parent: None,
            bot: None,
            waiting_reason: None,
            label: None,
            codemaxxing: false,
            pane_key: key,
            workdir: PathBuf::from("/home/user/project"),
            status: Some(AgentStatus::Working),
            status_ts: Some(1234567890),
            activity_ts: Some(1234567890),
            pane_title: Some("Implementing feature X".to_string()),
            pane_pid: 12345,
            command: "node".to_string(),
            updated_ts: 1234567890,
            window_name: Some("wm-test".to_string()),
            session_name: Some("main".to_string()),
            boot_id: None,
            agent_kind: None,
            agent_session_id: None,
            prompt: None,
            turn_from: None,
            remote: None,
            status_token: None,
        }
    }

    #[test]
    fn remote_pane_registered_before_exec_is_not_pruned() {
        let mut state = test_agent_state(tmux_pane_key("%1"));
        state.command = "tmux".to_string();
        assert!(!awaits_remote_attach(&state));

        state.remote = Some(crate::multiplexer::RemoteRef {
            remote: "box".into(),
            ws_id: "workspace".into(),
            ex_id: "x1".into(),
            pane: 0,
        });
        assert!(awaits_remote_attach(&state));
        state.command = "zsh".to_string();
        assert!(awaits_remote_attach(&state));
        state.command = "workmux".to_string();
        assert!(!awaits_remote_attach(&state));
    }

    #[test]
    fn recovery_keeps_two_orchestrators_of_one_directory_apart() {
        let (store, _dir) = test_store();
        let states: Vec<AgentState> = ["orchestrator", "orchestrator-2"]
            .iter()
            .enumerate()
            .map(|(index, window)| {
                let mut state = test_agent_state(tmux_pane_key(&format!("%{index}")));
                state.orchestrator = Some(crate::state::OrchestratorStateMeta {
                    harness: "claude".to_string(),
                    model: "sonnet".to_string(),
                    effort: None,
                    window_name: window.to_string(),
                    codemaxxing: false,
                    foreman_loop: None,
                });
                state
            })
            .collect();
        store
            .with_agent_lock(|store| store.merge_recovery_locked("tmux", "default", &states))
            .unwrap();
        let snapshot = store.resurrection_snapshot("tmux", "default").unwrap();
        assert_eq!(snapshot.len(), 2);

        store
            .consume_agent_sources(std::slice::from_ref(&snapshot[0].source))
            .unwrap();

        let left = store.resurrection_snapshot("tmux", "default").unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].state.orchestrator, snapshot[1].state.orchestrator);
    }

    #[test]
    fn agent_generations_cover_all_locked_mutations() {
        let (store, dir) = test_store();
        let other = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let state = test_agent_state(tmux_pane_key("%1"));
        assert_eq!(store.agent_generation().unwrap(), 0);
        let mut generation = 0;
        let check = |generation: &mut u64| {
            let next = other.agent_generation().unwrap();
            assert!(next > *generation);
            assert!(
                store
                    .with_agent_generation::<()>(*generation, |_| {
                        panic!("a stale observation must not mutate the store")
                    })
                    .unwrap()
                    .is_none()
            );
            assert_eq!(other.agent_generation().unwrap(), next);
            *generation = next;
        };
        store.upsert_agent(&state).unwrap();
        check(&mut generation);
        let mut another = state.clone();
        another.pane_key = tmux_pane_key("%2");
        store.upsert_agent(&another).unwrap();
        check(&mut generation);
        let (_, revision) = store
            .get_agent_with_revision(&state.pane_key)
            .unwrap()
            .unwrap();
        assert!(store.upsert_agent_if_revision(&state, &revision).unwrap());
        check(&mut generation);
        store.clear_agent_status(&state.pane_key, false).unwrap();
        check(&mut generation);
        store.delete_agent(&another.pane_key).unwrap();
        check(&mut generation);
        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        check(&mut generation);
        let mut historical = state.clone();
        historical.boot_id = Some("old".into());
        store.upsert_agent(&historical).unwrap();
        check(&mut generation);
        store
            .compact_context("tmux", "default", Some("new"))
            .unwrap();
        check(&mut generation);
        let sources: Vec<_> = store
            .resurrection_snapshot("tmux", "default")
            .unwrap()
            .into_iter()
            .map(|record| record.source)
            .collect();
        assert_eq!(other.agent_generation().unwrap(), generation);
        store.consume_agent_sources(&sources).unwrap();
        check(&mut generation);
        let mut relay = state.clone();
        relay.workdir = PathBuf::from("/old");
        relay.remote = Some(crate::multiplexer::RemoteRef {
            remote: "box".into(),
            ws_id: "workspace".into(),
            ex_id: "x1".into(),
            pane: 0,
        });
        store.upsert_agent(&relay).unwrap();
        check(&mut generation);
        assert_eq!(
            store
                .migrate_worktree_paths(Path::new("/old"), Path::new("/new"), "old", "new")
                .unwrap(),
            1
        );
        check(&mut generation);
        store.delete_remote_attachments("box", "workspace").unwrap();
        check(&mut generation);
        assert!(store.get_agent(&relay.pane_key).unwrap().is_none());
        let generation = other.agent_generation().unwrap();
        assert_eq!(
            store.with_agent_generation(generation, |_| Ok(42)).unwrap(),
            Some(42)
        );
        assert_eq!(other.agent_generation().unwrap(), generation + 1);
    }

    #[test]
    fn agent_generation_errors_refuse_mutation_and_partial_errors_invalidate() {
        let (store, _dir) = test_store();
        let path = store.base_path.join("agent-state.revision");
        for invalid in ["invalid", "18446744073709551615"] {
            fs::write(&path, invalid).unwrap();
            assert!(
                store
                    .with_agent_lock::<()>(|_| panic!("must not mutate"))
                    .is_err()
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(
            store
                .with_agent_lock::<()>(|_| panic!("must not mutate"))
                .is_err()
        );
        fs::remove_dir(&path).unwrap();
        use std::os::unix::fs::PermissionsExt;
        let permissions = fs::metadata(&store.base_path).unwrap().permissions();
        fs::set_permissions(&store.base_path, fs::Permissions::from_mode(0o555)).unwrap();
        let result = store.with_agent_lock::<()>(|_| panic!("must not mutate"));
        fs::set_permissions(&store.base_path, permissions).unwrap();
        assert!(result.is_err());
        let generation = store.agent_generation().unwrap();
        let state = test_agent_state(tmux_pane_key("%1"));
        assert!(
            store
                .with_agent_lock::<()>(|store| {
                    store.upsert_agent_locked(&state)?;
                    Err(anyhow!("failed after writing"))
                })
                .is_err()
        );
        assert!(store.get_agent(&state.pane_key).unwrap().is_some());
        assert!(
            store
                .with_agent_generation::<()>(generation, |_| panic!("must not mutate"))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn concurrent_observers_of_one_pane_all_commit() {
        const WRITERS: usize = MAX_OBSERVE_ATTEMPTS * 3;
        let (store, _dir) = test_store();
        let key = tmux_pane_key("%1");
        let start = std::sync::Barrier::new(WRITERS);

        let committed = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..WRITERS)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        store
                            .update_observed_pane(
                                &key,
                                || {
                                    std::thread::sleep(std::time::Duration::from_millis(5));
                                    Ok(Some(()))
                                },
                                |store, ()| {
                                    let mut state = store
                                        .get_agent(&key)?
                                        .unwrap_or_else(|| test_agent_state(key.clone()));
                                    state.pane_pid += 1;
                                    store.upsert_agent_locked(&state)
                                },
                            )
                            .unwrap()
                    })
                })
                .collect();
            writers
                .into_iter()
                .filter_map(|writer| writer.join().unwrap())
                .count()
        });

        assert_eq!(committed, WRITERS);
        let first_pid = test_agent_state(key.clone()).pane_pid;
        assert_eq!(
            store.get_agent(&key).unwrap().unwrap().pane_pid,
            first_pid + WRITERS as u32
        );
    }

    #[test]
    fn stale_observation_is_taken_again_instead_of_overwriting_a_newer_write() {
        let (store, _dir) = test_store();
        let key = tmux_pane_key("%1");
        let observations = std::cell::Cell::new(0);

        let committed = store
            .update_observed_pane(
                &key,
                || {
                    observations.set(observations.get() + 1);
                    if observations.get() == 1 {
                        store.upsert_agent(&test_agent_state(key.clone()))?;
                    }
                    Ok(Some(observations.get()))
                },
                |_, observed| Ok(observed),
            )
            .unwrap();

        assert_eq!(committed, Some(2));
    }

    #[test]
    fn observing_gives_up_when_every_attempt_conflicts() {
        let (store, _dir) = test_store();
        let key = tmux_pane_key("%1");
        let observations = std::cell::Cell::new(0);

        let committed = store
            .update_observed_pane(
                &key,
                || {
                    observations.set(observations.get() + 1);
                    store.upsert_agent(&test_agent_state(key.clone()))?;
                    Ok(Some(()))
                },
                |_, ()| -> Result<()> { panic!("must not commit a stale observation") },
            )
            .unwrap();

        assert_eq!(committed, None);
        assert_eq!(observations.get(), MAX_OBSERVE_ATTEMPTS);
    }

    #[test]
    fn observing_one_pane_does_not_block_another() {
        let (store, _dir) = test_store();
        let slow = tmux_pane_key("%1");
        let other = tmux_pane_key("%2");

        let committed = store
            .update_observed_pane(
                &slow,
                || store.update_observed_pane(&other, || Ok(Some(())), |_, ()| Ok("other")),
                |_, observed| Ok(observed),
            )
            .unwrap();

        assert_eq!(committed, Some("other"));
    }

    #[test]
    fn deleting_an_agent_removes_its_pane_lock() {
        let (store, _dir) = test_store();
        let key = tmux_pane_key("%1");
        store
            .update_observed_pane(&key, || Ok(Some(())), |_, ()| Ok(()))
            .unwrap();
        assert!(store.pane_lock_path(&key).exists());

        store.delete_agent(&key).unwrap();

        assert!(!store.pane_lock_path(&key).exists());
    }

    #[test]
    fn pane_revision_allows_unrelated_writes_and_rejects_stale_same_pane_writes() {
        let (store, _dir) = test_store();
        let pane_a = tmux_pane_key("%1");
        let pane_b = tmux_pane_key("%2");
        let mut state_a = test_agent_state(pane_a.clone());
        state_a.boot_id = Some("old".into());
        let mut state_b = test_agent_state(pane_b.clone());
        state_b.boot_id = Some("old".into());

        let (rev_none, boot_none) = store.pane_revision(&pane_a).unwrap();
        assert!(rev_none.is_none());
        assert!(boot_none.is_none());
        let gen_before = store.agent_generation().unwrap();

        store.upsert_agent(&state_b).unwrap();
        assert_eq!(store.agent_generation().unwrap(), gen_before + 1);
        assert_eq!(
            store
                .with_pane_revision(&pane_a, None, boot_none.as_deref(), |store| {
                    store.upsert_agent_locked(&state_a)?;
                    Ok(1)
                })
                .unwrap(),
            Some(1)
        );
        assert_eq!(store.agent_generation().unwrap(), gen_before + 2);

        let (rev_a, boot_a) = store.pane_revision(&pane_a).unwrap();
        let rev_a = rev_a.expect("pane_a revision");
        store.upsert_agent(&state_b).unwrap();
        let gen_after_b = store.agent_generation().unwrap();
        assert_eq!(
            store
                .with_pane_revision(&pane_a, Some(&rev_a), boot_a.as_deref(), |store| {
                    store.upsert_agent_locked(&state_a)?;
                    Ok(2)
                })
                .unwrap(),
            Some(2)
        );
        assert_eq!(store.agent_generation().unwrap(), gen_after_b + 1);

        let gen_before_stale = store.agent_generation().unwrap();
        assert!(
            store
                .with_pane_revision::<()>(&pane_a, None, boot_a.as_deref(), |_| {
                    panic!("must not mutate")
                })
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .with_pane_revision::<()>(&pane_a, Some(&rev_a), boot_a.as_deref(), |_| {
                    panic!("must not mutate")
                })
                .unwrap()
                .is_none()
        );
        assert_eq!(store.agent_generation().unwrap(), gen_before_stale);

        let (current_rev_a, current_boot_a) = store.pane_revision(&pane_a).unwrap();
        let current_rev_a = current_rev_a.expect("current pane_a revision");
        let pane_c = tmux_pane_key("%3");
        let (pane_c_rev, pane_c_boot) = store.pane_revision(&pane_c).unwrap();
        assert!(pane_c_rev.is_none());
        let stats = store
            .compact_context("tmux", "default", Some("new"))
            .unwrap();
        assert_eq!(stats.compacted, 2);
        let (after_rev_a, after_boot_a) = store.pane_revision(&pane_a).unwrap();
        assert!(after_rev_a.is_none());
        assert_eq!(after_boot_a, Some("new".into()));
        let gen_before_compacted = store.agent_generation().unwrap();
        assert!(
            store
                .with_pane_revision::<()>(
                    &pane_a,
                    Some(&current_rev_a),
                    current_boot_a.as_deref(),
                    |_| panic!("must not overwrite compacted state"),
                )
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .with_pane_revision::<()>(&pane_c, None, pane_c_boot.as_deref(), |_| {
                    panic!("must not mutate missing pane after compaction")
                })
                .unwrap()
                .is_none()
        );
        assert_eq!(store.agent_generation().unwrap(), gen_before_compacted);
    }

    #[test]
    fn test_previous_server_lifecycle_requires_stored_boot_id() {
        assert!(server_lifecycle_changed(
            "tmux",
            Some("old"),
            Some("current")
        ));
        assert!(server_lifecycle_changed("tmux", Some("old"), None));
        assert!(!server_lifecycle_changed(
            "tmux",
            Some("current"),
            Some("current")
        ));
        assert!(!server_lifecycle_changed("tmux", None, Some("current")));
        assert!(!server_lifecycle_changed("tmux", None, None));
    }

    #[test]
    fn test_upsert_and_get_agent() {
        let (store, _dir) = test_store();
        let key = test_pane_key();
        let state = test_agent_state(key.clone());

        store.upsert_agent(&state).unwrap();

        let retrieved = store.get_agent(&key).unwrap().unwrap();
        assert_eq!(retrieved.pane_key, state.pane_key);
        assert_eq!(retrieved.workdir, state.workdir);
        assert_eq!(retrieved.status, state.status);
        assert_eq!(retrieved.activity_ts, state.activity_ts);
        assert_eq!(retrieved.pane_pid, state.pane_pid);
    }

    #[test]
    fn test_get_nonexistent_agent() {
        let (store, _dir) = test_store();
        let key = test_pane_key();

        let result = store.get_agent(&key).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_list_all_agents() {
        let (store, _dir) = test_store();

        let key1 = tmux_pane_key("%1");
        let key2 = tmux_pane_key("%2");

        store.upsert_agent(&test_agent_state(key1)).unwrap();
        store.upsert_agent(&test_agent_state(key2)).unwrap();

        let agents = store.list_all_agents().unwrap();
        assert_eq!(agents.len(), 2);
    }

    #[test]
    fn test_delete_agent() {
        let (store, _dir) = test_store();
        let key = test_pane_key();
        let state = test_agent_state(key.clone());

        store.upsert_agent(&state).unwrap();
        assert!(store.get_agent(&key).unwrap().is_some());

        store.delete_agent(&key).unwrap();
        assert!(store.get_agent(&key).unwrap().is_none());
    }

    #[test]
    fn test_delete_nonexistent_agent() {
        let (store, _dir) = test_store();
        let key = test_pane_key();

        store.delete_agent(&key).unwrap();
    }

    #[test]
    fn clear_agent_status_resets_status_and_preserves_identity() {
        let (store, _dir) = test_store();
        let key = tmux_pane_key("%1");
        let mut state = test_agent_state(key.clone());
        state.agent_kind = Some("claude".to_string());
        state.agent_session_id = Some("session-1".to_string());
        store.upsert_agent(&state).unwrap();

        assert!(store.clear_agent_status(&key, false).unwrap());

        let cleared = store.get_agent(&key).unwrap().unwrap();
        assert_eq!(cleared.status, None);
        assert_eq!(cleared.status_ts, None);
        assert_eq!(cleared.pane_key, state.pane_key);
        assert_eq!(cleared.workdir, state.workdir);
        assert_eq!(cleared.pane_title, state.pane_title);
        assert_eq!(cleared.pane_pid, state.pane_pid);
        assert_eq!(cleared.command, state.command);
        assert_eq!(cleared.window_name, state.window_name);
        assert_eq!(cleared.session_name, state.session_name);
        assert_eq!(cleared.agent_kind, state.agent_kind);
        assert_eq!(cleared.agent_session_id, state.agent_session_id);
        assert_eq!(cleared.activity_ts, state.activity_ts);
    }

    #[test]
    fn clear_agent_status_leaves_other_panes_and_instances_untouched() {
        let (store, _dir) = test_store();
        let target = tmux_pane_key("%1");
        let other_pane = tmux_pane_key("%2");
        let other_instance = PaneKey {
            backend: "zellij".to_string(),
            instance: "other-session".to_string(),
            pane_id: "%1".to_string(),
        };
        store
            .upsert_agent(&test_agent_state(target.clone()))
            .unwrap();
        store
            .upsert_agent(&test_agent_state(other_pane.clone()))
            .unwrap();
        store
            .upsert_agent(&test_agent_state(other_instance.clone()))
            .unwrap();

        assert!(store.clear_agent_status(&target, false).unwrap());

        assert_eq!(store.get_agent(&target).unwrap().unwrap().status, None);
        assert_eq!(
            store.get_agent(&other_pane).unwrap().unwrap().status,
            Some(AgentStatus::Working)
        );
        assert_eq!(
            store.get_agent(&other_instance).unwrap().unwrap().status,
            Some(AgentStatus::Working)
        );
    }

    #[test]
    fn clear_agent_status_missing_record_is_a_noop() {
        let (store, _dir) = test_store();
        let key = test_pane_key();

        assert!(!store.clear_agent_status(&key, false).unwrap());
        assert!(store.get_agent(&key).unwrap().is_none());
    }

    #[test]
    fn test_atomic_write_creates_no_tmp_files() {
        let (store, dir) = test_store();
        let key = test_pane_key();
        let state = test_agent_state(key);

        store.upsert_agent(&state).unwrap();

        let agents_dir = dir.path().join("agents");
        for entry in fs::read_dir(&agents_dir).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(
                !name.contains(".tmp"),
                "temp file should be cleaned up: {name}"
            );
        }
    }

    #[test]
    fn invalid_agent_file_is_preserved() {
        let (store, dir) = test_store();
        let key = test_pane_key();
        let path = dir.path().join("agents").join(key.to_filename());
        fs::write(&path, "not valid json {{{").unwrap();

        let result = store.get_agent(&key).unwrap();

        assert!(result.is_none());
        assert!(path.exists());
    }

    #[test]
    fn test_settings_roundtrip() {
        let (store, _dir) = test_store();

        let settings = GlobalSettings {
            sort_mode: "priority".to_string(),
            preview_size: Some(30),
            last_pane_id: Some("%5".to_string()),
            graph_show_ended: Some(false),
            graph_density: Some("rows".to_string()),
            worktree_sort_mode: Some("age".to_string()),
            last_done_cycle: None,
            sidebar_layout: None,
            sidebar_width: None,
            sidebar_height: None,
            sidebar_filter: None,
            sidebar_group_by: None,
            sidebar_hint_version: None,
            sidebar_hint_since: None,
            sidebar_hint_dismissed: false,
        };

        store.save_settings(&settings).unwrap();
        let loaded = store.load_settings().unwrap();

        assert_eq!(loaded.sort_mode, settings.sort_mode);
        assert_eq!(loaded.preview_size, settings.preview_size);
        assert_eq!(loaded.last_pane_id, settings.last_pane_id);
    }

    #[test]
    fn test_settings_without_sidebar_height_preserve_existing_fields() {
        let (store, _dir) = test_store();
        fs::write(
            store.settings_path(),
            r#"{
  "sort_mode": "priority",
  "hide_stale": true,
  "preview_size": 30,
  "last_pane_id": "%5",
  "dashboard_scope": "session",
  "worktree_sort_mode": "age",
  "last_done_cycle": null,
  "sidebar_layout": null,
  "sidebar_width": 42
}"#,
        )
        .unwrap();

        let loaded = store.load_settings().unwrap();

        assert_eq!(loaded.sort_mode, "priority");
        assert_eq!(loaded.sidebar_width, Some(42));
        assert_eq!(loaded.sidebar_height, None);
        assert_eq!(loaded.last_pane_id.as_deref(), Some("%5"));

        store.save_settings(&loaded).unwrap();
        let saved = fs::read_to_string(store.settings_path()).unwrap();
        assert!(!saved.contains("dashboard_scope"));
    }

    #[test]
    fn test_missing_settings_returns_defaults() {
        let (store, _dir) = test_store();

        let settings = store.load_settings().unwrap();
        assert_eq!(settings.sort_mode, "");
        assert!(settings.preview_size.is_none());
        assert!(settings.last_pane_id.is_none());
    }

    #[test]
    fn test_corrupted_settings_returns_defaults() {
        let (store, dir) = test_store();

        let path = dir.path().join("settings.json");
        fs::write(&path, "not valid json").unwrap();

        let settings = store.load_settings().unwrap();
        assert_eq!(settings.sort_mode, "");
    }

    #[test]
    fn test_list_all_agents_ignores_tmp_files() {
        let (store, dir) = test_store();
        let key = test_pane_key();
        let state = test_agent_state(key);

        store.upsert_agent(&state).unwrap();

        let tmp_path = dir.path().join("agents").join("some_file.json.tmp");
        fs::write(&tmp_path, "{}").unwrap();

        let agents = store.list_all_agents().unwrap();
        assert_eq!(agents.len(), 1);
    }

    #[test]
    fn agent_inventory_counts_invalid_files_without_deleting_them() {
        let (store, dir) = test_store();
        store
            .upsert_agent(&test_agent_state(test_pane_key()))
            .unwrap();
        let invalid_path = dir.path().join("agents").join("invalid.json");
        fs::write(&invalid_path, "{").unwrap();

        let inventory = store.inspect_agent_inventory().unwrap();

        assert_eq!(inventory.total, 2);
        assert_eq!(inventory.invalid.len(), 1);
        assert_eq!(inventory.states.len(), 1);
        assert!(invalid_path.exists());
    }

    #[test]
    fn ambiguous_invalid_filename_is_not_attributed() {
        assert!(unambiguous_pane_key_from_filename("tmux__instance__part__%1.json").is_none());
        assert!(unambiguous_pane_key_from_filename("tmux__instance___%1.json").is_none());
        assert!(unambiguous_pane_key_from_filename("tmux__%FF__%1.json").is_none());
        assert!(unambiguous_pane_key_from_filename("tmux__instance__%251.json").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn agent_inventory_ignores_files_that_disappear_before_read() {
        let (store, dir) = test_store();
        let agents_dir = dir.path().join("agents");
        std::os::unix::fs::symlink(
            agents_dir.join("already-gone"),
            agents_dir.join("vanished.json"),
        )
        .unwrap();

        let inventory = store.inspect_agent_inventory().unwrap();

        assert_eq!(inventory.total, 0);
        assert!(inventory.invalid.is_empty());
        assert!(inventory.states.is_empty());
    }

    #[test]
    fn test_register_container_stores_runtime() {
        let (store, _dir) = test_store();
        store
            .register_container("handle", "container-1", &SandboxRuntime::AppleContainer)
            .unwrap();

        let containers = store.list_containers("handle");
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].0, "container-1");
        assert_eq!(containers[0].1, SandboxRuntime::AppleContainer);
    }

    #[test]
    fn test_register_container_runtime_roundtrip() {
        let (store, _dir) = test_store();

        for runtime in [
            SandboxRuntime::Docker,
            SandboxRuntime::Podman,
            SandboxRuntime::AppleContainer,
        ] {
            let name = format!("container-{}", runtime.binary_name());
            store.register_container("handle", &name, &runtime).unwrap();
        }

        let containers = store.list_containers("handle");
        assert_eq!(containers.len(), 3);

        let by_name: std::collections::HashMap<&str, &SandboxRuntime> =
            containers.iter().map(|(n, r)| (n.as_str(), r)).collect();
        assert_eq!(by_name["container-docker"], &SandboxRuntime::Docker);
        assert_eq!(by_name["container-podman"], &SandboxRuntime::Podman);
        assert_eq!(
            by_name["container-container"],
            &SandboxRuntime::AppleContainer
        );
    }

    #[test]
    fn test_migrate_worktree_paths_rewrites_root_and_subdirs() {
        let (store, _dir) = test_store();

        let root_key = PaneKey {
            backend: "tmux".to_string(),
            instance: "default".to_string(),
            pane_id: "%1".to_string(),
        };
        let mut root_state = test_agent_state(root_key.clone());
        root_state.workdir = PathBuf::from("/repo/wt/old");
        root_state.window_name = Some("wm-old".to_string());
        root_state.session_name = Some("wm-old".to_string());
        store.upsert_agent(&root_state).unwrap();

        let sub_key = PaneKey {
            backend: "tmux".to_string(),
            instance: "default".to_string(),
            pane_id: "%2".to_string(),
        };
        let mut sub_state = test_agent_state(sub_key.clone());
        sub_state.workdir = PathBuf::from("/repo/wt/old/src/nested");
        sub_state.window_name = Some("wm-old-2".to_string());
        sub_state.session_name = Some("wm-old".to_string());
        store.upsert_agent(&sub_state).unwrap();

        let other_key = PaneKey {
            backend: "tmux".to_string(),
            instance: "default".to_string(),
            pane_id: "%3".to_string(),
        };
        let mut other_state = test_agent_state(other_key.clone());
        other_state.workdir = PathBuf::from("/repo/wt/unrelated");
        other_state.window_name = Some("wm-unrelated".to_string());
        store.upsert_agent(&other_state).unwrap();

        let migrated = store
            .migrate_worktree_paths(
                &PathBuf::from("/repo/wt/old"),
                &PathBuf::from("/repo/wt/new"),
                "wm-old",
                "wm-new",
            )
            .unwrap();
        assert_eq!(migrated, 2);

        let root_after = store.get_agent(&root_key).unwrap().unwrap();
        assert_eq!(root_after.workdir, PathBuf::from("/repo/wt/new"));
        assert_eq!(root_after.window_name.as_deref(), Some("wm-new"));
        assert_eq!(root_after.session_name.as_deref(), Some("wm-new"));

        let sub_after = store.get_agent(&sub_key).unwrap().unwrap();
        assert_eq!(sub_after.workdir, PathBuf::from("/repo/wt/new/src/nested"));
        assert_eq!(sub_after.window_name.as_deref(), Some("wm-new-2"));
        assert_eq!(sub_after.session_name.as_deref(), Some("wm-new"));

        let other_after = store.get_agent(&other_key).unwrap().unwrap();
        assert_eq!(other_after.workdir, PathBuf::from("/repo/wt/unrelated"));
        assert_eq!(other_after.window_name.as_deref(), Some("wm-unrelated"));
    }

    #[test]
    fn the_chat_is_not_an_agent_row() {
        let (store, _dir) = test_store();
        let mux = crate::workflow::create::tests::TestMux::default();
        let rows = |session: &str, window: &str| {
            let live = LivePaneInfo {
                pid: Some(12345),
                current_command: Some("node".to_string()),
                working_dir: PathBuf::from("/home/user"),
                title: None,
                session: Some(session.to_string()),
                window: Some(window.to_string()),
                session_id: None,
                window_id: None,
                window_index: None,
            };
            store
                .reconcile_agents_from_snapshot(
                    vec![test_agent_state(tmux_pane_key("%1"))],
                    &mux,
                    "default",
                    &HashMap::from([("%1".to_string(), live)]),
                    None,
                    true,
                )
                .unwrap()
                .len()
        };
        assert_eq!(rows("main", "chat"), 1);
        assert_eq!(rows("workmux-chat", "chat"), 0);
        assert_eq!(rows("workmux-bots", "bot-0123456789ab"), 0);
        assert_eq!(rows("workmux-bots", "orchestrator"), 1);
    }

    #[test]
    fn test_tmux_auto_renamed_windows_detects_focused_pane_name() {
        let mut live_panes = HashMap::new();
        live_panes.insert(
            "%1".to_string(),
            LivePaneInfo {
                pid: Some(1),
                current_command: Some("node".to_string()),
                working_dir: PathBuf::from("/repo"),
                title: None,
                session: Some("work".to_string()),
                window: Some("node".to_string()),
                session_id: None,
                window_id: None,
                window_index: None,
            },
        );
        live_panes.insert(
            "%2".to_string(),
            LivePaneInfo {
                pid: Some(2),
                current_command: Some("python".to_string()),
                working_dir: PathBuf::from("/repo"),
                title: None,
                session: Some("work".to_string()),
                window: Some("node".to_string()),
                session_id: None,
                window_id: None,
                window_index: None,
            },
        );
        live_panes.insert(
            "%3".to_string(),
            LivePaneInfo {
                pid: Some(3),
                current_command: Some("bash".to_string()),
                working_dir: PathBuf::from("/repo"),
                title: None,
                session: Some("work".to_string()),
                window: Some("user-name".to_string()),
                session_id: None,
                window_id: None,
                window_index: None,
            },
        );

        let auto_renamed = tmux_auto_renamed_windows(&live_panes);
        assert!(auto_renamed.contains("node"));
        assert!(!auto_renamed.contains("user-name"));
    }

    #[test]
    fn test_migrate_container_handle_renames_directory() {
        let (store, _dir) = test_store();
        store
            .register_container("old-handle", "c1", &SandboxRuntime::Docker)
            .unwrap();

        store
            .migrate_container_handle("old-handle", "new-handle")
            .unwrap();

        assert!(store.list_containers("old-handle").is_empty());
        let containers = store.list_containers("new-handle");
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].0, "c1");
    }

    #[test]
    fn test_migrate_container_handle_noop_when_missing() {
        let (store, _dir) = test_store();
        store
            .migrate_container_handle("nonexistent", "anything")
            .unwrap();
    }

    #[test]
    fn test_list_containers_empty_marker_defaults_to_docker() {
        let (store, dir) = test_store();

        let container_dir = dir.path().join("containers").join("handle");
        fs::create_dir_all(&container_dir).unwrap();
        fs::write(container_dir.join("old-container"), "").unwrap();

        let containers = store.list_containers("handle");
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0].0, "old-container");
        assert_eq!(containers[0].1, SandboxRuntime::Docker);
    }

    fn write_raw_agent(store: &StateStore, state: &AgentState) {
        let path = store.agent_path(&state.pane_key);
        fs::write(path, serde_json::to_vec_pretty(state).unwrap()).unwrap();
    }

    fn context_state(
        backend: &str,
        instance: &str,
        pane: usize,
        boot: Option<&str>,
        workdir: usize,
    ) -> AgentState {
        let mut state = test_agent_state(PaneKey {
            backend: backend.to_string(),
            instance: instance.to_string(),
            pane_id: format!("%{pane}"),
        });
        state.boot_id = boot.map(str::to_string);
        state.workdir = PathBuf::from(format!("/repo/worktree-{workdir}"));
        state.updated_ts = pane as u64;
        state
    }

    #[test]
    fn sidebar_cache_filters_foreign_context_and_reuses_unchanged_parses() {
        let (store, dir) = test_store();
        for pane in 0..285 {
            write_raw_agent(
                &store,
                &context_state("tmux", "default", pane, Some("boot"), pane % 43),
            );
        }
        for pane in 285..302 {
            write_raw_agent(
                &store,
                &context_state("tmux", "test", pane, Some("test-boot"), pane),
            );
        }
        for pane in 302..311 {
            write_raw_agent(&store, &context_state("wezterm", "main", pane, None, pane));
        }
        fs::write(
            dir.path().join("agents/tmux__default__legacy__name.json"),
            "{",
        )
        .unwrap();

        let mut cache = AgentStateCache::default();
        let cold = cache.load_context(&store, "tmux", "default").unwrap();
        assert_eq!(cold.agents.len(), 285);
        assert_eq!(cold.stats.listed, 312);
        assert_eq!(cold.stats.reads, 286);
        assert_eq!(cold.stats.parses, 286);

        let warm = cache.load_context(&store, "tmux", "default").unwrap();
        assert_eq!(warm.agents.len(), 285);
        assert_eq!(warm.stats.listed, 312);
        assert_eq!(warm.stats.reads, 0);
        assert_eq!(warm.stats.parses, 0);
    }

    #[test]
    fn sidebar_cache_invalidates_atomic_replacement_and_deletion() {
        let (store, _dir) = test_store();
        let mut state = context_state("tmux", "default", 1, Some("boot"), 1);
        write_raw_agent(&store, &state);
        let mut cache = AgentStateCache::default();
        let first = cache.load_context(&store, "tmux", "default").unwrap();
        assert_eq!(first.stats.reads, 1);

        let path = store.agent_path(&state.pane_key);
        let original_mtime = fs::metadata(&path).unwrap().modified().unwrap();
        state.updated_ts += 1;
        let replacement = serde_json::to_vec_pretty(&state).unwrap();
        crate::util::write_atomic(&path, &replacement).unwrap();
        filetime::set_file_mtime(&path, filetime::FileTime::from_system_time(original_mtime))
            .unwrap();

        let replaced = cache.load_context(&store, "tmux", "default").unwrap();
        assert_eq!(replaced.stats.reads, 1);
        assert_eq!(replaced.agents[0].updated_ts, state.updated_ts);

        fs::remove_file(path).unwrap();
        let deleted = cache.load_context(&store, "tmux", "default").unwrap();
        assert!(deleted.agents.is_empty());
        assert!(cache.files.is_empty());
    }

    #[test]
    fn sidebar_cache_reparses_repaired_malformed_file() {
        let (store, _dir) = test_store();
        let state = context_state("tmux", "default", 1, Some("boot"), 1);
        let path = store.agent_path(&state.pane_key);
        fs::write(&path, "{").unwrap();
        let mut cache = AgentStateCache::default();
        let malformed = cache.load_context(&store, "tmux", "default").unwrap();
        assert!(malformed.agents.is_empty());
        assert_eq!(malformed.stats.parses, 1);
        let unchanged = cache.load_context(&store, "tmux", "default").unwrap();
        assert_eq!(unchanged.stats.parses, 0);

        crate::util::write_atomic(&path, &serde_json::to_vec_pretty(&state).unwrap()).unwrap();
        let repaired = cache.load_context(&store, "tmux", "default").unwrap();
        assert_eq!(repaired.stats.parses, 1);
        assert_eq!(repaired.agents.len(), 1);
    }

    #[test]
    fn deleting_remote_attachments_reaches_earlier_servers() {
        let (store, _dir) = test_store();
        let relay = |pane: usize, boot: &str, ws_id: &str| {
            let mut state = context_state("tmux", "default", pane, Some(boot), pane);
            state.remote = Some(crate::multiplexer::RemoteRef {
                remote: "box".into(),
                ws_id: ws_id.into(),
                ex_id: "x1".into(),
                pane: 0,
            });
            state
        };
        write_raw_agent(&store, &relay(1, "old", "w1"));
        write_raw_agent(&store, &relay(2, "old", "w2"));
        write_raw_agent(&store, &context_state("tmux", "default", 3, Some("old"), 3));
        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        write_raw_agent(&store, &relay(4, "current", "w1"));

        store.delete_remote_attachments("box", "w1").unwrap();

        let remaining: Vec<_> = store
            .resurrection_snapshot("tmux", "default")
            .unwrap()
            .into_iter()
            .map(|entry| entry.state.remote.map(|at| at.ws_id))
            .collect();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.contains(&Some("w2".into())));
        assert!(remaining.contains(&None));
    }

    #[test]
    fn compaction_bounds_boot_history_and_preserves_foreign_and_unknown_state() {
        let (store, _dir) = test_store();
        for pane in 0..242 {
            let boot = format!("boot-{}", pane % 17);
            write_raw_agent(
                &store,
                &context_state("tmux", "default", pane, Some(&boot), pane % 21),
            );
        }
        for pane in 242..285 {
            write_raw_agent(
                &store,
                &context_state("tmux", "default", pane, Some("current"), pane),
            );
        }
        write_raw_agent(&store, &context_state("tmux", "default", 285, None, 999));
        for pane in 286..303 {
            write_raw_agent(
                &store,
                &context_state("tmux", "test", pane, Some("old"), pane),
            );
        }
        for pane in 303..312 {
            write_raw_agent(&store, &context_state("wezterm", "main", pane, None, pane));
        }

        let stats = store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        assert_eq!(stats.compacted, 242);
        assert_eq!(stats.retained_flat, 44);
        assert_eq!(stats.recovery_entries, 21);
        assert_eq!(store.list_all_agents().unwrap().len(), 70);
        assert_eq!(
            store
                .resurrection_snapshot("tmux", "default")
                .unwrap()
                .len(),
            65
        );

        let repeated = store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        assert_eq!(repeated.compacted, 0);
        assert_eq!(repeated.recovery_entries, 21);
    }

    #[test]
    fn repeated_boots_remain_bounded_by_recovery_targets() {
        let (store, _dir) = test_store();
        for boot in 0..100 {
            for pane in 0..5 {
                write_raw_agent(
                    &store,
                    &context_state(
                        "tmux",
                        "default",
                        boot * 10 + pane,
                        Some(&format!("boot-{boot}")),
                        pane % 3,
                    ),
                );
            }
            let current = format!("boot-{}", boot + 1);
            store
                .compact_context("tmux", "default", Some(&current))
                .unwrap();
            assert_eq!(store.list_all_agents().unwrap().len(), 0);
            assert_eq!(
                store
                    .resurrection_snapshot("tmux", "default")
                    .unwrap()
                    .len(),
                3
            );
        }
    }

    #[test]
    fn compaction_preserves_resurrection_agent_selection() {
        let (store, _dir) = test_store();
        let mut recognized = context_state("tmux", "default", 1, Some("old-a"), 1);
        recognized.command = "claude".to_string();
        recognized.updated_ts = 10;
        let mut newer_unknown = context_state("tmux", "default", 2, Some("old-b"), 1);
        newer_unknown.command = "shell-with-no-profile".to_string();
        newer_unknown.updated_ts = 20;
        write_raw_agent(&store, &recognized);
        write_raw_agent(&store, &newer_unknown);

        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        let snapshot = store.resurrection_snapshot("tmux", "default").unwrap();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(
            RecoveryAgentChoice::from_state(&snapshot[0].state)
                .unwrap()
                .command,
            "claude"
        );
        assert_eq!(snapshot[0].represented_count, 2);
    }

    #[test]
    fn concurrent_cache_reads_observe_only_complete_atomic_writes() {
        let (store, _dir) = test_store();
        let store = std::sync::Arc::new(store);
        let state = context_state("tmux", "default", 1, Some("current"), 1);
        let key = state.pane_key.clone();
        store.upsert_agent(&state).unwrap();

        let writer_store = store.clone();
        let writer = std::thread::spawn(move || {
            for updated_ts in 1..=100 {
                let mut update = state.clone();
                update.updated_ts = updated_ts;
                writer_store.upsert_agent(&update).unwrap();
            }
        });
        let mut cache = AgentStateCache::default();
        for _ in 0..100 {
            let loaded = cache.load_context(&store, "tmux", "default").unwrap();
            assert!(loaded.agents.len() <= 1);
            if let Some(agent) = loaded.agents.first() {
                assert_eq!(agent.boot_id.as_deref(), Some("current"));
            }
        }
        writer.join().unwrap();
        assert_eq!(store.get_agent(&key).unwrap().unwrap().updated_ts, 100);
    }

    #[test]
    fn upsert_preserves_previous_boot_before_recycled_key_replacement() {
        let (store, _dir) = test_store();
        let mut old = context_state("tmux", "default", 1, Some("boot-a"), 7);
        old.command = "claude".to_string();
        store.upsert_agent(&old).unwrap();
        let mut current = old.clone();
        current.boot_id = Some("boot-b".to_string());
        current.pane_pid += 1;
        current.updated_ts += 1;
        store.upsert_agent(&current).unwrap();

        assert_eq!(
            store.get_agent(&current.pane_key).unwrap().unwrap().boot_id,
            current.boot_id
        );
        let recovery = store.resurrection_snapshot("tmux", "default").unwrap();
        assert!(
            recovery
                .iter()
                .any(|record| record.state.boot_id == old.boot_id)
        );
    }

    #[test]
    fn clear_agent_status_removes_prompt_only_when_asked() {
        let (store, _dir) = test_store();
        let key = tmux_pane_key("%1");
        let mut state = test_agent_state(key.clone());
        state.prompt = Some("fix the bug".to_string());
        store.upsert_agent(&state).unwrap();

        store.clear_agent_status(&key, false).unwrap();
        assert_eq!(
            store.get_agent(&key).unwrap().unwrap().prompt.as_deref(),
            Some("fix the bug")
        );

        store.clear_agent_status(&key, true).unwrap();
        assert_eq!(store.get_agent(&key).unwrap().unwrap().prompt, None);
    }

    #[test]
    fn recovery_entries_do_not_archive_prompts() {
        let (store, _dir) = test_store();
        let mut state = context_state("tmux", "default", 1, Some("old"), 1);
        state.prompt = Some("fix the bug".to_string());
        let manifest = store
            .with_agent_lock(|store| {
                store.merge_recovery_locked("tmux", "default", std::slice::from_ref(&state))?;
                store.load_recovery_manifest_locked("tmux", "default")
            })
            .unwrap();
        assert_eq!(manifest.entries.len(), 1);
        assert_eq!(manifest.entries[0].state.prompt, None);
    }

    #[test]
    fn interrupted_recovery_publication_is_idempotent() {
        let (store, _dir) = test_store();
        let state = context_state("tmux", "default", 1, Some("old"), 1);
        store
            .with_agent_lock(|store| {
                store.merge_recovery_locked("tmux", "default", std::slice::from_ref(&state))?;
                store.merge_recovery_locked("tmux", "default", std::slice::from_ref(&state))?;
                Ok(())
            })
            .unwrap();
        let snapshot = store.resurrection_snapshot("tmux", "default").unwrap();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].represented_count, 1);
    }

    #[test]
    fn flat_plan_consumes_state_compacted_during_restoration() {
        let (store, _dir) = test_store();
        let state = context_state("tmux", "default", 1, Some("old"), 1);
        write_raw_agent(&store, &state);
        let snapshot = store.resurrection_snapshot("tmux", "default").unwrap();
        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();

        let sources: Vec<_> = snapshot.into_iter().map(|record| record.source).collect();
        store.consume_agent_sources(&sources).unwrap();
        assert!(
            store
                .resurrection_snapshot("tmux", "default")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn recovery_consumption_removes_the_planned_revision() {
        let (store, _dir) = test_store();
        let state = context_state("tmux", "default", 1, Some("old"), 1);
        write_raw_agent(&store, &state);
        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        let snapshot = store.resurrection_snapshot("tmux", "default").unwrap();
        let sources: Vec<_> = snapshot.into_iter().map(|record| record.source).collect();
        store.consume_agent_sources(&sources).unwrap();
        assert!(
            store
                .resurrection_snapshot("tmux", "default")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn conditional_consumption_preserves_atomic_replacement() {
        let (store, _dir) = test_store();
        let old = context_state("tmux", "default", 1, Some("boot-a"), 1);
        write_raw_agent(&store, &old);
        let snapshot = store.resurrection_snapshot("tmux", "default").unwrap();
        let mut replacement = old.clone();
        replacement.boot_id = Some("boot-b".to_string());
        replacement.updated_ts += 1;
        write_raw_agent(&store, &replacement);

        let sources: Vec<_> = snapshot.into_iter().map(|record| record.source).collect();
        store.consume_agent_sources(&sources).unwrap();
        assert_eq!(
            store
                .get_agent(&replacement.pane_key)
                .unwrap()
                .unwrap()
                .boot_id,
            replacement.boot_id
        );
    }

    #[test]
    fn recovery_path_migration_updates_compacted_state() {
        let (store, _dir) = test_store();
        let mut state = context_state("tmux", "default", 1, Some("old"), 1);
        state.workdir = PathBuf::from("/repo/wt/old/src");
        write_raw_agent(&store, &state);
        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();

        let migrated = store
            .migrate_worktree_paths(
                Path::new("/repo/wt/old"),
                Path::new("/repo/wt/new"),
                "wm-old",
                "wm-new",
            )
            .unwrap();
        assert_eq!(migrated, 1);
        let snapshot = store.resurrection_snapshot("tmux", "default").unwrap();
        assert_eq!(snapshot[0].state.workdir, PathBuf::from("/repo/wt/new/src"));
    }

    #[test]
    fn recovery_path_migration_preserves_identity_mismatch() {
        let (store, _dir) = test_store();
        let path = store.recovery_path("tmux", "default");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let manifest = RecoveryManifest {
            version: 1,
            backend: "wezterm".to_string(),
            instance: "other".to_string(),
            last_compacted_boot: None,
            entries: Vec::new(),
        };
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();

        let migrated = store
            .migrate_worktree_paths(
                Path::new("/repo/old"),
                Path::new("/repo/new"),
                "wm-old",
                "wm-new",
            )
            .unwrap();
        assert_eq!(migrated, 0);
        assert!(path.exists());
        assert!(!store.recovery_path("wezterm", "other").exists());
    }

    #[test]
    #[ignore = "manual release-mode filesystem benchmark"]
    fn benchmark_sidebar_cache_with_311_files() {
        let (store, _dir) = test_store();
        for pane in 0..242 {
            write_raw_agent(
                &store,
                &context_state(
                    "tmux",
                    "default",
                    pane,
                    Some(&format!("old-{}", pane % 18)),
                    pane % 103,
                ),
            );
        }
        for pane in 242..285 {
            write_raw_agent(
                &store,
                &context_state("tmux", "default", pane, Some("current"), pane),
            );
        }
        for pane in 285..311 {
            write_raw_agent(
                &store,
                &context_state("tmux", "other", pane, Some("other"), pane),
            );
        }

        let listing_start = std::time::Instant::now();
        let initial_file_count = fs::read_dir(store.agents_dir()).unwrap().count();
        let listing_elapsed = listing_start.elapsed();
        let compact_start = std::time::Instant::now();
        let compact = store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        let compact_elapsed = compact_start.elapsed();
        let retained_agent_files = fs::read_dir(store.agents_dir()).unwrap().count();

        let mut cache = AgentStateCache::default();
        let cold_start = std::time::Instant::now();
        let cold = cache.load_context(&store, "tmux", "default").unwrap();
        let cold_elapsed = cold_start.elapsed();
        let mut warm_samples = Vec::new();
        let mut warm = CachedAgentLoad {
            agents: Vec::new(),
            stats: AgentCacheStats::default(),
        };
        for _ in 0..100 {
            let start = std::time::Instant::now();
            warm = cache.load_context(&store, "tmux", "default").unwrap();
            warm_samples.push(start.elapsed());
        }
        warm_samples.sort_unstable();

        let key = PaneKey {
            backend: "tmux".to_string(),
            instance: "default".to_string(),
            pane_id: "%242".to_string(),
        };
        let mut updated = store.get_agent(&key).unwrap().unwrap();
        updated.updated_ts += 1;
        store.upsert_agent(&updated).unwrap();
        let update_start = std::time::Instant::now();
        let update = cache.load_context(&store, "tmux", "default").unwrap();
        let update_elapsed = update_start.elapsed();

        eprintln!(
            "initial_files={initial_file_count} listing_311={listing_elapsed:?} compact={compact_elapsed:?} compacted={} recovery_entries={} retained_agent_files={retained_agent_files} cold={cold_elapsed:?} cold_reads={} cold_parses={} warm_p50={:?} warm_p95={:?} warm_reads={} warm_parses={} update={update_elapsed:?} update_reads={} update_parses={}",
            compact.compacted,
            compact.recovery_entries,
            cold.stats.reads,
            cold.stats.parses,
            warm_samples[50],
            warm_samples[95],
            warm.stats.reads,
            warm.stats.parses,
            update.stats.reads,
            update.stats.parses,
        );
    }

    #[test]
    fn legacy_tmux_boot_matches_only_a_valid_same_start_time() {
        assert!(same_server_boot("tmux", "1700000000", "1700000000:42"));
        assert!(!same_server_boot("tmux", "1700000000", "1700000001:42"));
        assert!(!same_server_boot("tmux", "1700000000:41", "1700000000:42"));
        assert!(!same_server_boot("tmux", "1700000000", "1700000000:"));
        assert!(!same_server_boot(
            "tmux",
            "1700000000",
            "1700000000:unknown"
        ));
        assert!(!same_server_boot("tmux", "unknown", "unknown:42"));
        assert!(!same_server_boot("wezterm", "1700000000", "1700000000:42"));
        assert!(!server_lifecycle_changed(
            "tmux",
            Some("1700000000"),
            Some("1700000000:42")
        ));
    }

    #[test]
    fn compaction_retains_same_start_legacy_tmux_records() {
        let (store, _dir) = test_store();
        let legacy = context_state("tmux", "default", 1, Some("1700000000"), 1);
        let older = context_state("tmux", "default", 2, Some("1699999999"), 2);
        write_raw_agent(&store, &legacy);
        write_raw_agent(&store, &older);
        let stats = store
            .compact_context("tmux", "default", Some("1700000000:42"))
            .unwrap();
        assert_eq!(stats.compacted, 1);
        assert_eq!(stats.retained_flat, 1);
        assert!(store.get_agent(&legacy.pane_key).unwrap().is_some());
        assert!(store.get_agent(&older.pane_key).unwrap().is_none());
    }

    #[test]
    fn legacy_boot_upgrade_archives_only_a_different_pane_process() {
        for same_pid in [true, false] {
            let (store, _dir) = test_store();
            let legacy = context_state("tmux", "default", 1, Some("1700000000"), 1);
            write_raw_agent(&store, &legacy);
            let mut current = legacy.clone();
            current.boot_id = Some("1700000000:42".to_string());
            if !same_pid {
                current.pane_pid += 1;
            }
            store.upsert_agent(&current).unwrap();
            let manifest = store
                .load_recovery_manifest_locked("tmux", "default")
                .unwrap();
            assert_eq!(manifest.entries.len(), usize::from(!same_pid));
        }
    }

    #[test]
    fn flat_consumption_preserves_unplanned_compacted_sources() {
        let (store, _dir) = test_store();
        let mut planned = context_state("tmux", "default", 1, Some("old"), 1);
        planned.command = "claude".to_string();
        write_raw_agent(&store, &planned);
        let sources: Vec<_> = store
            .resurrection_snapshot("tmux", "default")
            .unwrap()
            .into_iter()
            .map(|record| record.source)
            .collect();
        let mut unplanned = context_state("tmux", "default", 2, Some("old"), 1);
        unplanned.command = "codex".to_string();
        store.upsert_agent(&unplanned).unwrap();
        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        store.consume_agent_sources(&sources).unwrap();
        let remaining = store.resurrection_snapshot("tmux", "default").unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].represented_count, 2);
        assert_eq!(remaining[0].state.command, "codex");
    }

    #[test]
    fn flat_consumption_removes_a_fully_planned_compaction_batch() {
        let (store, _dir) = test_store();
        for pane in 1..=2 {
            write_raw_agent(
                &store,
                &context_state("tmux", "default", pane, Some("old"), 1),
            );
        }
        let sources: Vec<_> = store
            .resurrection_snapshot("tmux", "default")
            .unwrap()
            .into_iter()
            .map(|record| record.source)
            .collect();
        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        store.consume_agent_sources(&sources).unwrap();
        assert!(
            store
                .resurrection_snapshot("tmux", "default")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn flat_consumption_preserves_history_outside_the_recent_batch() {
        let (store, _dir) = test_store();
        write_raw_agent(&store, &context_state("tmux", "default", 1, Some("old"), 1));
        store
            .compact_context("tmux", "default", Some("middle"))
            .unwrap();
        write_raw_agent(
            &store,
            &context_state("tmux", "default", 2, Some("middle"), 1),
        );
        let sources: Vec<_> = store
            .resurrection_snapshot("tmux", "default")
            .unwrap()
            .into_iter()
            .map(|record| record.source)
            .collect();
        store
            .compact_context("tmux", "default", Some("current"))
            .unwrap();
        store.consume_agent_sources(&sources).unwrap();
        let remaining = store.resurrection_snapshot("tmux", "default").unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].represented_count, 2);
    }
}
