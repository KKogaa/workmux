use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};

use crate::bot_memory::{DEFAULT_MEMORY_LIMIT, MEMORY_FILE, read_memory};
use crate::bot_rules::{Rule, RuleAnswer};
use crate::bot_trigger::{Start, Trigger};
use crate::bot_webhook::{self, WebhookSecret};
use crate::cmd::Cmd;
use crate::costs::ledger::now_unix_secs;
use crate::git;
use crate::util::{expand_tilde, write_atomic_durable};

const VERSION: u32 = 1;
const ROOT_DIR: &str = "bots";
pub(crate) const RECORD_FILE: &str = "bot.json";
const JOB_FILE: &str = "job.md";
const LOCK_FILE: &str = ".lock";
const START_LOCK_FILE: &str = "bot-start.lock";
const ANSWER_LOCK_FILE: &str = "answer.lock";
const ID_BYTES: usize = 6;
// lint-allow(hardcoded-limit): the default when a bot has no limit of its own; `workmux bot edit --limit` changes it
pub const DEFAULT_LIMIT: NonZeroUsize = NonZeroUsize::new(2).unwrap();
// lint-allow(hardcoded-limit): the default when a bot has no cap of its own; `workmux bot edit --trigger-wakes-per-day` changes it
pub const DEFAULT_TRIGGER_WAKES_PER_DAY: u32 = 5;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Record {
    v: u32,
    pub(crate) name: String,
    repos: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    repos_added: BTreeMap<PathBuf, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit: Option<NonZeroUsize>,
    #[serde(default)]
    ask_first: bool,
    #[serde(default)]
    paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pause_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    triggers: Vec<Trigger>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allow_rules: Vec<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trigger_wakes_per_day: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory_limit: Option<NonZeroUsize>,
    #[serde(flatten)]
    unknown_fields: serde_json::Map<String, serde_json::Value>,
}

impl Record {
    pub(crate) fn memory_limit(&self) -> NonZeroUsize {
        self.memory_limit.unwrap_or(DEFAULT_MEMORY_LIMIT)
    }

    fn all_rules(&self) -> Vec<Rule> {
        [self.rules.as_slice(), &self.allow_rules].concat()
    }

    fn set_rules(&mut self, rules: Vec<Rule>) {
        (self.allow_rules, self.rules) = rules
            .into_iter()
            .partition(|rule| rule.answer == RuleAnswer::AlwaysAllow);
    }

    fn set_repos(&mut self, repos: Vec<PathBuf>, now: u64) {
        self.repos_added.retain(|repo, _| repos.contains(repo));
        let added = repos.iter().filter(|repo| !self.repos.contains(repo));
        self.repos_added
            .extend(added.map(|repo| (repo.clone(), now)));
        self.repos = repos;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bot {
    pub id: String,
    pub name: String,
    pub job: String,
    pub repos: Vec<PathBuf>,
    #[serde(skip)]
    pub repos_added: BTreeMap<PathBuf, u64>,
    pub limit: NonZeroUsize,
    pub ask_first: bool,
    pub paused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    #[serde(skip)]
    pub triggers: Vec<Trigger>,
    #[serde(skip)]
    pub rules: Vec<Rule>,
    #[serde(skip)]
    pub trigger_wakes_per_day: u32,
    #[serde(skip)]
    pub memory: Option<String>,
    #[serde(skip)]
    pub memory_limit: NonZeroUsize,
    pub dir: PathBuf,
    pub job_file: PathBuf,
}

#[derive(Debug)]
pub struct Damaged {
    pub dir: PathBuf,
    pub error: String,
}

#[derive(Debug, Default)]
pub struct Listing {
    pub bots: Vec<Bot>,
    pub damaged: Vec<Damaged>,
}

#[derive(Debug, Default)]
pub struct Changes {
    pub name: Option<String>,
    pub job: Option<String>,
    pub repos: Option<Vec<String>>,
    pub limit: Option<NonZeroUsize>,
    pub ask_first: Option<bool>,
    pub trigger_wakes_per_day: Option<NonZeroU32>,
    pub memory_limit: Option<NonZeroUsize>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StartRules {
    pub limit: Option<NonZeroUsize>,
    pub ask_first: bool,
}

pub struct BotStore {
    root: PathBuf,
}

impl BotStore {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            root: state_dir.join(ROOT_DIR),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn state_dir(&self) -> &Path {
        self.root.parent().unwrap_or(&self.root)
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    pub(crate) fn start_lock_file(&self) -> PathBuf {
        self.root.with_file_name(START_LOCK_FILE)
    }

    pub(crate) fn ids(&self) -> Result<Vec<String>> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("Failed to read {}", self.root.display()));
            }
        };
        let mut ids: Vec<String> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| !name.starts_with('.'))
            .collect();
        ids.sort();
        Ok(ids)
    }

    pub(crate) fn record(&self, id: &str) -> Result<Record> {
        let path = self.dir(id).join(RECORD_FILE);
        let text = fs::read_to_string(&path)
            .with_context(|| format!("Failed to read {}", path.display()))?;
        let record: Record = serde_json::from_str(&text)
            .with_context(|| format!("Failed to parse {}", path.display()))?;
        if record.v != VERSION {
            bail!("Unsupported version {} in {}", record.v, path.display());
        }
        Ok(record)
    }

    pub fn load(&self, id: &str) -> Result<Bot> {
        let record = self.record(id)?;
        let dir = self.dir(id);
        let job_file = dir.join(JOB_FILE);
        let job = fs::read_to_string(&job_file)
            .with_context(|| format!("Failed to read {}", job_file.display()))?;
        let memory = read_memory(&dir.join(MEMORY_FILE))?;
        let memory_limit = record.memory_limit();
        let rules = record.all_rules();
        Ok(Bot {
            id: id.to_string(),
            name: record.name,
            job,
            repos: record.repos,
            repos_added: record.repos_added,
            limit: record.limit.unwrap_or(DEFAULT_LIMIT),
            ask_first: record.ask_first,
            paused: record.paused,
            pause_reason: record.pause_reason,
            triggers: record.triggers,
            rules,
            trigger_wakes_per_day: record
                .trigger_wakes_per_day
                .unwrap_or(DEFAULT_TRIGGER_WAKES_PER_DAY),
            memory,
            memory_limit,
            dir,
            job_file,
        })
    }

    pub fn list(&self) -> Result<Listing> {
        let mut listing = self
            .ids()?
            .into_iter()
            .fold(Listing::default(), |mut listing, id| {
                match self.load(&id) {
                    Ok(bot) => listing.bots.push(bot),
                    Err(error) => listing.damaged.push(Damaged {
                        dir: self.dir(&id),
                        error: format!("{error:#}"),
                    }),
                }
                listing
            });
        listing.bots.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(listing)
    }

    pub fn resolve(&self, key: &str) -> Result<String> {
        let ids = self.ids()?;
        if ids.iter().any(|id| id == key) {
            return Ok(key.to_string());
        }
        self.id_named(&ids, key)
            .with_context(|| format!("No bot with the id or name '{key}'"))
    }

    fn id_named(&self, ids: &[String], name: &str) -> Option<String> {
        ids.iter()
            .find(|id| self.record(id).is_ok_and(|record| record.name == name))
            .cloned()
    }

    pub(crate) fn lock(&self) -> Result<Flock<File>> {
        fs::create_dir_all(&self.root)
            .with_context(|| format!("Failed to create {}", self.root.display()))?;
        lock_file(&self.root.join(LOCK_FILE))
    }

    pub(crate) fn lock_answers(&self, id: &str) -> Result<Flock<File>> {
        lock_file(&self.dir(id).join(ANSWER_LOCK_FILE))
    }

    pub(crate) fn check_name(&self, name: &str, own_id: Option<&str>) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            bail!("The name is empty");
        }
        let mut ids = self.ids()?;
        ids.retain(|id| Some(id.as_str()) != own_id);
        if self.id_named(&ids, name).is_some() {
            bail!("The name '{name}' is already in use");
        }
        Ok(name.to_string())
    }

    pub fn create(
        &self,
        name: &str,
        job: &str,
        repos: &[String],
        start_rules: StartRules,
    ) -> Result<Bot> {
        check_job(job)?;
        let repos = unique_main_worktree_roots(repos)?;
        let _lock = self.lock()?;
        let record = Record {
            v: VERSION,
            name: self.check_name(name, None)?,
            repos,
            repos_added: BTreeMap::new(),
            limit: start_rules.limit,
            ask_first: start_rules.ask_first,
            paused: false,
            pause_reason: None,
            triggers: Vec::new(),
            rules: Vec::new(),
            allow_rules: Vec::new(),
            trigger_wakes_per_day: None,
            memory_limit: None,
            unknown_fields: Default::default(),
        };
        let id = new_id()?;
        self.publish_atomically(&id, job, &record)?;
        self.load(&id)
    }

    fn publish_atomically(&self, id: &str, job: &str, record: &Record) -> Result<()> {
        let staging = tempfile::Builder::new()
            .prefix(".new-")
            .tempdir_in(&self.root)
            .context("Failed to create a bot folder")?;
        write_atomic_durable(&staging.path().join(JOB_FILE), job.as_bytes())?;
        write_atomic_durable(&staging.path().join(MEMORY_FILE), b"")?;
        write_record(staging.path(), record)?;
        fs::rename(staging.path(), self.dir(id)).context("Failed to save the bot")
    }

    pub fn edit(&self, id: &str, changes: Changes) -> Result<Bot> {
        self.edit_at(id, changes, now_unix_secs())
    }

    fn edit_at(&self, id: &str, changes: Changes, now: u64) -> Result<Bot> {
        changes.job.as_deref().map(check_job).transpose()?;
        let repos = changes
            .repos
            .as_deref()
            .map(unique_main_worktree_roots)
            .transpose()?;
        let _lock = self.lock()?;
        let mut record = self.record(id)?;
        if let Some(name) = changes.name {
            record.name = self.check_name(&name, Some(id))?;
        }
        if let Some(repos) = repos {
            record.set_repos(repos, now);
        }
        record.limit = changes.limit.or(record.limit);
        record.ask_first = changes.ask_first.unwrap_or(record.ask_first);
        record.trigger_wakes_per_day = changes
            .trigger_wakes_per_day
            .map(NonZeroU32::get)
            .or(record.trigger_wakes_per_day);
        record.memory_limit = changes.memory_limit.or(record.memory_limit);
        let dir = self.dir(id);
        if let Some(job) = changes.job {
            write_atomic_durable(&dir.join(JOB_FILE), job.as_bytes())?;
        }
        write_record(&dir, &record)?;
        self.load(id)
    }

    pub fn set_paused(&self, id: &str, paused: bool) -> Result<()> {
        self.save_pause(id, paused, None)
    }

    pub fn pause_because(&self, id: &str, reason: &str) -> Result<()> {
        self.save_pause(id, true, Some(reason.to_string()))
    }

    fn save_pause(&self, id: &str, paused: bool, reason: Option<String>) -> Result<()> {
        let _lock = self.lock()?;
        let mut record = self.record(id)?;
        record.paused = paused;
        record.pause_reason = reason;
        write_record(&self.dir(id), &record)
    }

    pub fn add_trigger(&self, id: &str, trigger: Trigger) -> Result<()> {
        self.change_triggers(id, |triggers| {
            triggers.push(trigger);
            Ok(())
        })
    }

    pub fn add_webhook_trigger(&self, id: &str, trigger: Trigger) -> Result<WebhookSecret> {
        let _lock = self.lock()?;
        let mut record = self.record(id)?;
        let dir = self.dir(id);
        let trigger_id = trigger.id.clone();
        let secret = bot_webhook::write_secret(&dir, &trigger_id)?;
        record.triggers.push(trigger);
        if let Err(error) = write_record(&dir, &record) {
            let _ = bot_webhook::remove(&dir, &trigger_id);
            return Err(error);
        }
        Ok(secret)
    }

    pub fn replace_webhook_secret(&self, id: &str, trigger_id: &str) -> Result<WebhookSecret> {
        let _lock = self.lock()?;
        let mut record = self.record(id)?;
        let trigger = trigger_with_id(&mut record.triggers, trigger_id)?;
        if !trigger.is_webhook() {
            bail!("Trigger '{trigger_id}' is not a webhook trigger");
        }
        bot_webhook::write_secret(&self.dir(id), trigger_id)
    }

    pub fn pause_trigger(&self, id: &str, trigger_id: &str) -> Result<()> {
        self.change_triggers(id, |triggers| {
            let trigger = trigger_with_id(triggers, trigger_id)?;
            if trigger.paused {
                bail!("Trigger '{trigger_id}' is already paused");
            }
            trigger.paused = true;
            Ok(())
        })
    }

    pub fn resume_trigger(&self, id: &str, trigger_id: &str, start: Start) -> Result<()> {
        self.change_triggers(id, |triggers| {
            let trigger = trigger_with_id(triggers, trigger_id)?;
            if !trigger.paused {
                bail!("Trigger '{trigger_id}' is not paused");
            }
            trigger.resume(start);
            Ok(())
        })
    }

    pub fn remove_trigger(&self, id: &str, trigger_id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut record = self.record(id)?;
        let was_webhook = trigger_with_id(&mut record.triggers, trigger_id)?.is_webhook();
        record.triggers.retain(|trigger| trigger.id != trigger_id);
        write_record(&self.dir(id), &record)?;
        if was_webhook {
            bot_webhook::remove(&self.dir(id), trigger_id)?;
        }
        Ok(())
    }

    fn change_triggers(
        &self,
        id: &str,
        change: impl FnOnce(&mut Vec<Trigger>) -> Result<()>,
    ) -> Result<()> {
        let _lock = self.lock()?;
        let mut record = self.record(id)?;
        change(&mut record.triggers)?;
        write_record(&self.dir(id), &record)
    }

    pub fn change_rules<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Vec<Rule>) -> Result<T>,
    ) -> Result<T> {
        let _lock = self.lock()?;
        let mut record = self.record(id)?;
        let mut rules = record.all_rules();
        let changed = change(&mut rules)?;
        record.set_rules(rules);
        write_record(&self.dir(id), &record)?;
        Ok(changed)
    }

    /// The rules of every bot together.
    pub fn all_rules(&self) -> Result<Vec<Rule>> {
        let rules = self
            .ids()?
            .iter()
            .map(|id| Ok(self.record(id)?.all_rules()))
            .collect::<Result<Vec<_>>>()?;
        Ok(rules.concat())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let dir = self.dir(id);
        fs::remove_dir_all(&dir).with_context(|| format!("Failed to delete {}", dir.display()))
    }
}

fn trigger_with_id<'t>(triggers: &'t mut [Trigger], id: &str) -> Result<&'t mut Trigger> {
    triggers
        .iter_mut()
        .find(|trigger| trigger.id == id)
        .with_context(|| format!("The bot has no trigger with the id '{id}'"))
}

fn write_record(dir: &Path, record: &Record) -> Result<()> {
    let json = serde_json::to_vec_pretty(record)?;
    write_atomic_durable(&dir.join(RECORD_FILE), &json)
}

pub(crate) fn check_job(job: &str) -> Result<()> {
    if job.trim().is_empty() {
        bail!("The job is empty");
    }
    Ok(())
}

pub(crate) fn unique_main_worktree_roots(folders: &[String]) -> Result<Vec<PathBuf>> {
    if folders.is_empty() {
        bail!("A bot needs at least one repository");
    }
    let mut seen = BTreeSet::new();
    let roots = folders
        .iter()
        .map(|folder| main_repo_root(&expand_tilde(folder)))
        .collect::<Result<Vec<_>>>()?;
    Ok(roots
        .into_iter()
        .filter(|root| seen.insert(root.clone()))
        .collect())
}

pub(crate) fn main_repo_root(path: &Path) -> Result<PathBuf> {
    let root =
        repo_root(path).with_context(|| format!("{} is not a git repository", path.display()))?;
    fs::canonicalize(&root).with_context(|| format!("Failed to resolve {}", root.display()))
}

fn repo_root(path: &Path) -> Result<PathBuf> {
    let main = git::get_main_worktree_root_in(Some(path))?;
    let superproject = Cmd::new("git")
        .args(&["rev-parse", "--show-superproject-working-tree"])
        .workdir(path)
        .run_and_capture_stdout()?;
    if superproject.is_empty() {
        return Ok(main);
    }
    // A submodule's main worktree is listed as its git directory.
    git::get_repo_root_in(Some(path))
}

fn lock_file(path: &Path) -> Result<Flock<File>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    Flock::lock(file, FlockArg::LockExclusive)
        .map_err(|(_, errno)| errno)
        .with_context(|| format!("Failed to lock {}", path.display()))
}

pub(crate) fn new_id() -> Result<String> {
    let mut bytes = [0u8; ID_BYTES];
    getrandom::fill(&mut bytes).context("Failed to generate an id")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
#[path = "bot_store_tests.rs"]
mod tests;
