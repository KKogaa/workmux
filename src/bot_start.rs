use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};

use crate::agent_identity::classify_agent_kind;
use crate::bot_news::Wake;
use crate::bot_store::{self, Bot, BotStore};
use crate::command::orchestrator::{is_command_on_path, is_shell_command};
use crate::command::set_window_status::pane_of_this_process;
use crate::issue_owner;
use crate::issue_ref::IssueRef;
use crate::multiplexer::{BotPane, Multiplexer};
use crate::shell::shell_quote;
use crate::state::{self, StateStore, TurnFrom};

// lint-allow(hardcoded-limit): one start holds the lock while it sets up a worktree, and a caller should hear back before its own command times out
const LOCK_ATTEMPTS: u32 = 120;
const LOCK_RETRY: Duration = Duration::from_millis(250); // lint-allow(hardcoded-limit): how often to look at the lock again, nothing a person would tune
// lint-allow(hardcoded-limit): a launch returns once keys are sent, so give the agent a moment to replace the shell
const START_GRACE_SECS: i64 = 60;

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub(crate) fn just_started(started: i64, now: i64) -> bool {
    now.saturating_sub(started) < START_GRACE_SECS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    Direct,
    Orchestrator,
}

impl Link {
    fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Orchestrator => "orchestrator",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [Self::Direct, Self::Orchestrator]
            .into_iter()
            .find(|link| link.as_str() == value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Worker,
    Orchestrator,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Worker => "worker",
            Self::Orchestrator => "orchestrator",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotOwner {
    pub bot_id: String,
    pub link: Link,
    pub work_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<IssueRef>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_person: bool,
}

impl BotOwner {
    pub fn of_pane(pane: &BotPane) -> Option<Self> {
        Some(Self {
            from_person: pane.asked,
            ..Self::decode(&pane.owner)?
        })
    }

    pub fn encode(&self) -> String {
        match &self.issue {
            Some(issue) => format!(
                "{}:{}:{}:{issue}",
                self.bot_id,
                self.link.as_str(),
                self.work_id
            ),
            None => format!("{}:{}:{}", self.bot_id, self.link.as_str(), self.work_id),
        }
    }

    pub fn decode(value: &str) -> Option<Self> {
        let (bot_id, rest) = value.trim().split_once(':')?;
        let (link, rest) = rest.split_once(':')?;
        let (work_id, issue) = match rest.split_once(':') {
            Some((work_id, raw_issue)) => (work_id, Some(raw_issue.parse().ok()?)),
            None => (rest, None),
        };
        if !is_id(bot_id) || !is_id(work_id) {
            return None;
        }
        Some(Self {
            bot_id: bot_id.to_string(),
            link: Link::parse(link)?,
            work_id: work_id.to_string(),
            issue,
            from_person: false,
        })
    }
}

fn is_id(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

pub struct OwnedPane {
    pub owner: BotOwner,
    pub pane: BotPane,
}

impl OwnedPane {
    pub fn kind(&self) -> Kind {
        if self.pane.orchestrator {
            Kind::Orchestrator
        } else {
            Kind::Worker
        }
    }

    pub fn runs(&self, now: i64) -> bool {
        !is_shell_command(self.pane.command.as_deref())
            || self
                .pane
                .marked_at
                .is_some_and(|started| just_started(started, now))
    }
}

pub fn has_tmux_server(mux: &dyn Multiplexer) -> Result<bool> {
    if mux.name() != "tmux" {
        return Ok(false);
    }
    match mux.is_running() {
        Err(_) if !is_command_on_path("tmux") => Ok(false),
        answer => answer,
    }
}

pub fn owned_panes(mux: &dyn Multiplexer) -> Result<Vec<OwnedPane>> {
    if !has_tmux_server(mux)? {
        return Ok(Vec::new());
    }
    mux.bot_owned_panes()?
        .into_iter()
        .map(|pane| {
            let owner = BotOwner::of_pane(&pane).with_context(|| {
                format!("The bot mark on window '{}' can't be read", pane.window)
            })?;
            Ok(OwnedPane { owner, pane })
        })
        .collect()
}

pub fn owner_of_pane(mux: &dyn Multiplexer, pane_id: &str) -> Option<BotOwner> {
    let panes = mux
        .bot_owned_panes()
        .inspect_err(|error| tracing::warn!(%error, pane_id, "could not read the pane's bot mark"))
        .ok()?;
    let pane = panes.into_iter().find(|pane| pane.pane_id == pane_id)?;
    BotOwner::of_pane(&pane)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    Person,
    Chat {
        bot_id: String,
        pane_id: String,
    },
    Work {
        owner: BotOwner,
        orchestrator: bool,
        pane_id: String,
    },
}

impl Caller {
    pub fn bot_id(&self) -> Option<&str> {
        match self {
            Self::Person => None,
            Self::Chat { bot_id, .. } => Some(bot_id),
            Self::Work { owner, .. } => Some(&owner.bot_id),
        }
    }
}

struct Marks {
    chats: HashMap<String, String>,
    work: HashMap<String, BotPane>,
}

impl Marks {
    fn read(mux: &dyn Multiplexer) -> Result<Self> {
        let chats = mux.bot_chat_panes()?;
        let work = mux.bot_owned_panes()?;
        Ok(Self {
            chats: chats
                .into_iter()
                .map(|(bot_id, chat)| (chat.pane_id, bot_id))
                .collect(),
            work: work
                .into_iter()
                .map(|pane| (pane.pane_id.clone(), pane))
                .collect(),
        })
    }

    fn is_empty(&self) -> bool {
        self.chats.is_empty() && self.work.is_empty()
    }

    fn caller_in(&self, pane_id: &str) -> Result<Caller> {
        if let Some(bot_id) = self.chats.get(pane_id) {
            return Ok(Caller::Chat {
                bot_id: bot_id.clone(),
                pane_id: pane_id.to_string(),
            });
        }
        let Some(pane) = self.work.get(pane_id) else {
            return Ok(Caller::Person);
        };
        let owner = BotOwner::of_pane(pane)
            .with_context(|| format!("The bot mark on window '{}' can't be read", pane.window))?;
        Ok(Caller::Work {
            owner,
            orchestrator: pane.orchestrator,
            pane_id: pane_id.to_string(),
        })
    }
}

pub fn caller(mux: &dyn Multiplexer) -> Result<Caller> {
    find_caller(mux).context("Can't tell whether a bot is asking, so nothing was done")
}

fn find_caller(mux: &dyn Multiplexer) -> Result<Caller> {
    if !has_tmux_server(mux)? {
        return Ok(Caller::Person);
    }
    let marks = Marks::read(mux)?;
    if marks.is_empty() {
        return Ok(Caller::Person);
    }
    let caller_in = |pane_id: Option<String>| match pane_id {
        Some(pane_id) => marks.caller_in(&pane_id),
        None => Ok(Caller::Person),
    };
    let by_process = caller_in(pane_of_this_process(mux)?)?;
    let by_variable = caller_in(mux.current_pane_id())?;
    match (by_process.bot_id(), by_variable.bot_id()) {
        (Some(process), Some(variable)) if process != variable => {
            bail!("This command runs in the window of one bot and names the window of another")
        }
        (None, Some(_)) => Ok(by_variable),
        _ => Ok(by_process),
    }
}

pub fn refuse_bots(mux: &dyn Multiplexer, action: &str) -> Result<()> {
    if caller(mux)? == Caller::Person {
        return Ok(());
    }
    bail!("Only a person can {action}. Ask them to run this in their own terminal.")
}

/// A program a bot leaves behind has no window to tell it by, and no terminal either.
pub fn refuse_detached(action: &str, terminal: io::Result<File>) -> Result<()> {
    terminal.map(drop).with_context(|| {
        format!("Only a person can {action}, in a terminal, and this command has none")
    })
}

pub struct Request<'a> {
    pub dir: &'a Path,
    pub kind: Kind,
    pub count: usize,
    pub issue: Option<&'a IssueRef>,
}

struct Granted {
    bot_id: String,
    link: Link,
    issue: Option<IssueRef>,
    from_person: bool,
}

pub struct Grant {
    owner: Option<Granted>,
    _lock: Option<Flock<File>>,
}

impl Grant {
    pub fn direct_bot(&self) -> Option<&str> {
        self.owner
            .as_ref()
            .filter(|granted| granted.link == Link::Direct)
            .map(|granted| granted.bot_id.as_str())
    }

    pub fn next_owner(&self) -> Result<Option<BotOwner>> {
        let Some(granted) = &self.owner else {
            return Ok(None);
        };
        Ok(Some(BotOwner {
            bot_id: granted.bot_id.clone(),
            link: granted.link,
            work_id: bot_store::new_id()?,
            issue: granted.issue.clone(),
            from_person: granted.from_person,
        }))
    }
}

struct Checks {
    hook_installed: fn() -> bool,
    lock_attempts: u32,
    now: fn() -> i64,
}

pub fn begin(
    mux: &dyn Multiplexer,
    store: &BotStore,
    caller: &Caller,
    request: &Request,
) -> Result<Grant> {
    let checks = Checks {
        hook_installed: crate::codemaxxing::hook_installed,
        lock_attempts: LOCK_ATTEMPTS,
        now: unix_now,
    };
    begin_with(mux, store, caller, request, &checks)
}

#[cfg(test)]
pub(crate) fn begin_single_try(
    mux: &dyn Multiplexer,
    store: &BotStore,
    caller: &Caller,
    request: &Request,
) -> Result<Grant> {
    let checks = Checks {
        hook_installed: || true,
        lock_attempts: 1,
        now: unix_now,
    };
    begin_with(mux, store, caller, request, &checks)
}

fn begin_with(
    mux: &dyn Multiplexer,
    store: &BotStore,
    caller: &Caller,
    request: &Request,
    checks: &Checks,
) -> Result<Grant> {
    let Some((bot_id, pane_id, link)) = owner_of_start(caller, request.kind) else {
        return Ok(Grant {
            owner: None,
            _lock: None,
        });
    };
    check_allowed(store, caller, request.kind, request.dir)?;
    let from_person = is_from_person(mux, store, caller);
    let (lock, issue) = match (link, request.issue) {
        (Link::Direct, _) => {
            let lock = lock_starts(&store.start_lock_file(), checks.lock_attempts)?;
            let bot_under_lock = load_bot(store, bot_id)?;
            check_direct_start(mux, &bot_under_lock, pane_id, request, checks)?;
            if let Some(issue) = request.issue {
                issue_owner::check_free(mux, store, bot_id, issue, (checks.now)())?;
            }
            (Some(lock), request.issue.cloned())
        }
        (Link::Orchestrator, Some(issue)) => {
            let lock = lock_starts(&store.start_lock_file(), checks.lock_attempts)?;
            issue_owner::check_free(mux, store, bot_id, issue, (checks.now)())?;
            (Some(lock), Some(issue.clone()))
        }
        (Link::Orchestrator, None) => (None, inherited_issue(caller)),
    };
    Ok(Grant {
        owner: Some(Granted {
            bot_id: bot_id.to_string(),
            link,
            issue,
            from_person,
        }),
        _lock: lock,
    })
}

fn is_from_person(mux: &dyn Multiplexer, store: &BotStore, caller: &Caller) -> bool {
    match caller {
        Caller::Person => false,
        Caller::Work { owner, .. } => owner.from_person,
        Caller::Chat { bot_id, pane_id } => is_chat_asked(mux, store, bot_id, pane_id)
            .inspect_err(|error| {
                tracing::warn!(%error, bot_id, "could not tell why the bot starts work");
            })
            .unwrap_or(false),
    }
}

fn is_chat_asked(
    mux: &dyn Multiplexer,
    store: &BotStore,
    bot_id: &str,
    pane_id: &str,
) -> Result<bool> {
    let state = StateStore::open_read_only_at(store.state_dir().to_path_buf());
    match state::turn_in_pane(&state, mux, pane_id)? {
        Some(TurnFrom::Person) => Ok(true),
        Some(TurnFrom::Update) => Ok(Wake::load(&store.dir(bot_id))?.last_update_asked()),
        Some(TurnFrom::Bot) | None => Ok(false),
    }
}

fn inherited_issue(caller: &Caller) -> Option<IssueRef> {
    match caller {
        Caller::Work { owner, .. } => owner.issue.clone(),
        Caller::Person | Caller::Chat { .. } => None,
    }
}

pub fn check_allowed(store: &BotStore, caller: &Caller, kind: Kind, dir: &Path) -> Result<()> {
    let Some((bot_id, _, link)) = owner_of_start(caller, kind) else {
        return Ok(());
    };
    let bot = load_bot(store, bot_id)?;
    check_repo(&bot, dir)?;
    match link {
        Link::Direct => check_not_paused(&bot),
        Link::Orchestrator => Ok(()),
    }
}

fn owner_of_start(caller: &Caller, kind: Kind) -> Option<(&str, &str, Link)> {
    match caller {
        Caller::Person => None,
        Caller::Chat { bot_id, pane_id } => Some((bot_id, pane_id, Link::Direct)),
        Caller::Work {
            owner,
            orchestrator,
            pane_id,
        } => Some((&owner.bot_id, pane_id, link_of(*orchestrator, kind))),
    }
}

fn load_bot(store: &BotStore, bot_id: &str) -> Result<Bot> {
    store
        .load(bot_id)
        .context("The bot this work belongs to can't be read, so nothing was started")
}

fn link_of(from_orchestrator: bool, kind: Kind) -> Link {
    match (from_orchestrator, kind) {
        (true, Kind::Worker) => Link::Orchestrator,
        _ => Link::Direct,
    }
}

fn check_repo(bot: &Bot, dir: &Path) -> Result<()> {
    let path = dir.to_string_lossy();
    ensure!(
        !path.contains("#(") && !path.contains("#{"),
        "tmux would expand part of the path {path}, so nothing was started"
    );
    let repo = bot_store::main_repo_root(dir)?;
    if bot.repos.contains(&repo) {
        return Ok(());
    }
    let flags: Vec<String> = bot
        .repos
        .iter()
        .chain([&repo])
        .map(|repo| format!("--repo {}", shell_quote(&repo.to_string_lossy())))
        .collect();
    bail!(
        "Bot '{}' may not work in {}, so nothing was started. A person can allow it by running:\n  workmux bot edit {} {}",
        bot.name,
        repo.display(),
        bot.id,
        flags.join(" ")
    )
}

fn check_not_paused(bot: &Bot) -> Result<()> {
    ensure!(
        !bot.paused,
        "Bot '{}' is paused, so nothing was started. A person can run: workmux bot resume {}",
        bot.name,
        bot.id
    );
    Ok(())
}

fn check_direct_start(
    mux: &dyn Multiplexer,
    bot: &Bot,
    pane_id: &str,
    request: &Request,
    checks: &Checks,
) -> Result<()> {
    check_repo(bot, request.dir)?;
    check_not_paused(bot)?;
    ensure!(
        !bot.ask_first || can_ask(mux, pane_id, checks)?,
        "Bot '{}' asks before each start, and ask first needs Claude Code with the workmux hook. Nothing was started.",
        bot.name
    );
    let running = running_directly(mux, &bot.id)
        .context("Can't tell what is running, so nothing was started")?;
    let limit = bot.limit.get();
    ensure!(
        running.len().saturating_add(request.count) <= limit,
        "Bot '{}' may have {limit} running at once. {} running now{}, and this would add {}, so nothing was started. Finished work counts until its window is closed.",
        bot.name,
        running.len(),
        named(&running),
        request.count
    );
    Ok(())
}

fn can_ask(mux: &dyn Multiplexer, pane_id: &str, checks: &Checks) -> Result<bool> {
    let panes = mux.get_all_live_pane_info_strict()?;
    let agent = panes.get(pane_id).and_then(|pane| {
        classify_agent_kind(pane.current_command.as_deref(), pane.title.as_deref())
    });
    Ok(agent.as_deref() == Some("claude") && (checks.hook_installed)())
}

fn running_directly(mux: &dyn Multiplexer, bot_id: &str) -> Result<BTreeMap<String, String>> {
    Ok(owned_panes(mux)?
        .into_iter()
        .filter(|owned| owned.owner.bot_id == bot_id && owned.owner.link == Link::Direct)
        .map(|owned| (owned.owner.work_id, owned.pane.window))
        .collect())
}

fn named(running: &BTreeMap<String, String>) -> String {
    if running.is_empty() {
        return String::new();
    }
    let windows: Vec<&str> = running.values().map(String::as_str).collect();
    format!(" ({})", windows.join(", "))
}

pub(crate) fn lock_starts(path: &Path, attempts: u32) -> Result<Flock<File>> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    }
    (0..attempts)
        .find_map(|attempt| {
            if attempt > 0 {
                std::thread::sleep(LOCK_RETRY);
            }
            try_lock(path).transpose()
        })
        .transpose()?
        .context("Another start is running, so nothing was started. Try again when it is done.")
}

fn try_lock(path: &Path) -> Result<Option<Flock<File>>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
        Ok(lock) => Ok(Some(lock)),
        Err((_, Errno::EWOULDBLOCK)) => Ok(None),
        Err((_, errno)) => Err(errno).with_context(|| format!("Failed to lock {}", path.display())),
    }
}

pub fn refuse_options(caller: &Caller, options: &[(bool, &str)]) -> Result<()> {
    if *caller == Caller::Person {
        return Ok(());
    }
    match options.iter().find(|(set, _)| *set) {
        Some((_, option)) => bail!("A bot can't start work with {option}. Leave it out."),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "bot_start_tests.rs"]
mod tests;
