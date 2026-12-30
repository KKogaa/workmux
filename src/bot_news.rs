use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::bot_agents::{Reason, Watch};
use crate::bot_start::Kind;
use crate::bot_store::Bot;
use crate::bot_trigger::{
    Found, Position, Trigger, TriggerEvent, is_clock_event, is_webhook_event,
};
use crate::command::bots::BotWork;
use crate::github_facts::FactKind;
use crate::issue_ref::IssueRef;
use crate::multiplexer::AgentStatus;
use crate::state::sent::TurnFence;
use crate::util::write_atomic_durable;

const VERSION: u32 = 1;
const WAKE_FILE: &str = "wake.json";
pub const UPDATE_OPENING: &str = "workmux update";
pub const BOT_MESSAGE_OPENING: &str = "workmux message from another bot";
// lint-allow(hardcoded-limit): how long restored windows may take to come back before their work counts as closed
const RESTORE_GRACE_SECS: u64 = 600;
// lint-allow(hardcoded-limit): identical wakes in a row before a bot pauses itself, so it can't spend tokens forever
pub const WAKE_LIMIT: u32 = 5;
// lint-allow(hardcoded-limit): keeps one long window name from filling the message
const MAX_NAME_CHARS: usize = 60;
// lint-allow(hardcoded-limit): longer than any GitHub link to a pull request, and short enough for the message
const MAX_LINK_CHARS: usize = 250;
// lint-allow(hardcoded-limit): how many ended runs a message names; the rest are only counted
const MAX_NAMED_EVENTS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Finished,
    NeedsAnswer,
    AtLimit,
    Exited,
    Closed,
}

impl What {
    fn news(self) -> &'static str {
        match self {
            Self::Finished => "finished its turn",
            Self::NeedsAnswer => "needs an answer",
            Self::AtLimit => "is at its usage limit",
            Self::Exited => "stopped: its agent exited",
            Self::Closed => "is closed",
        }
    }

    fn happened(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::NeedsAnswer => "needed an answer",
            Self::AtLimit => "reached its usage limit",
            Self::Exited => "stopped",
            Self::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    pub what: What,
    pub since: u64,
}

impl Outcome {
    fn undated(what: What) -> Self {
        Self { what, since: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LastWake {
    what: What,
    mark: String,
    repeats: u32,
}

impl LastWake {
    fn repeated_by(&self, fact: &Fact) -> bool {
        self.what == fact.outcome.what && self.mark == fact.mark
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    window: String,
    kind: Kind,
    issue: Option<IssueRef>,
    server: String,
    missing_since: Option<u64>,
    now: Option<Outcome>,
    told: Option<Outcome>,
    last_wake: Option<LastWake>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    from_person: bool,
}

impl Seen {
    fn new(work: &BotWork, server: &str) -> Self {
        Self {
            window: work.window.clone(),
            kind: work.kind,
            issue: work.issue.clone(),
            server: server.to_string(),
            missing_since: None,
            now: None,
            told: None,
            last_wake: None,
            from_person: false,
        }
    }

    fn see(&mut self, work: &BotWork, view: &View) {
        self.window.clone_from(&work.window);
        self.server = view.server.to_string();
        self.from_person = view.has_triggers && work.from_person;
        self.missing_since = None;
        self.now = self.now.filter(|outcome| outcome.what != What::Closed);
        let dated = |what| {
            Some(Outcome {
                what,
                since: work.since.unwrap_or_default(),
            })
        };
        let had_finished = self.now.is_some_and(|now| now.what == What::Finished);
        self.now = match work.state {
            Some(AgentStatus::Done) => dated(What::Finished),
            _ if !work.runs && had_finished => self.now,
            _ if !work.runs => Some(Outcome::undated(What::Exited)),
            Some(AgentStatus::Working) => {
                self.told = None;
                None
            }
            Some(AgentStatus::Waiting) => dated(What::NeedsAnswer),
            Some(AgentStatus::Check) => dated(What::AtLimit),
            None => self.now,
        };
    }

    fn miss(&mut self, server: &str, now: u64) {
        let missing_since = *self.missing_since.get_or_insert(now);
        let waited = now.saturating_sub(missing_since) >= RESTORE_GRACE_SECS;
        if self.server == server || waited {
            self.now = Some(Outcome::undated(What::Closed));
        }
    }

    fn news(&self) -> Option<Outcome> {
        self.now.filter(|now| self.told != Some(*now))
    }

    fn line(&self, outcome: Outcome) -> String {
        let issue = self
            .issue
            .as_ref()
            .map(|issue| format!(", {issue} {}", issue.url()))
            .unwrap_or_default();
        format!(
            "{} ({}{issue}) {}",
            clean_name(&self.window),
            self.kind.as_str(),
            outcome.what.news()
        )
    }

    fn told(&mut self, fact: Fact) {
        self.told = Some(fact.outcome);
        let repeats = self
            .last_wake
            .as_ref()
            .filter(|last| last.repeated_by(&fact))
            .map_or(0, |last| last.repeats);
        self.last_wake = Some(LastWake {
            what: fact.outcome.what,
            mark: fact.mark,
            repeats: repeats + 1,
        });
    }

    fn stuck(&self, fact: &Fact) -> Option<String> {
        let last = self
            .last_wake
            .as_ref()
            .filter(|last| last.repeated_by(fact) && last.repeats >= WAKE_LIMIT)?;
        let unchanged = match self.kind {
            Kind::Worker => "nothing changed in its folder",
            Kind::Orchestrator => "nothing changed in its workers",
        };
        Some(format!(
            "{} {} {} times in a row and {unchanged}",
            clean_name(&self.window),
            last.what.happened(),
            last.repeats
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub outcome: Outcome,
    pub mark: String,
}

pub type Facts = BTreeMap<String, Fact>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TriggerState {
    round: u64,
    #[serde(flatten)]
    position: Position,
    count: u64,
    items: Vec<TriggerEvent>,
    last_wake: Option<u64>,
}

impl TriggerState {
    fn of(trigger: &Trigger, before: Option<Self>) -> Self {
        let last_wake = before.as_ref().and_then(|state| state.last_wake);
        before
            .filter(|state| state.round == trigger.round)
            .unwrap_or_else(|| Self {
                round: trigger.round,
                position: Position::starting(trigger),
                count: 0,
                items: Vec::new(),
                last_wake,
            })
    }

    fn drop_pending(&mut self) {
        self.count = 0;
        self.items.clear();
    }

    fn add(&mut self, found: Found) {
        self.position = found.next;
        // A newer time takes the place of one the bot hasn't heard of: it gets one message.
        if found.events.iter().any(is_clock_event) {
            self.drop_pending();
        }
        self.count += found.events.len() as u64;
        self.items.extend(found.events);
        let older = self.items.len().saturating_sub(MAX_NAMED_EVENTS);
        self.items.drain(..older);
    }

    fn due(&self, trigger: &Trigger, now: u64) -> bool {
        let gap_is_over = trigger.gap_end(self.last_wake).is_none_or(|end| now >= end);
        !trigger.paused
            && self.round == trigger.round
            && trigger.threshold().is_some_and(|every| self.count >= every)
            && gap_is_over
    }

    fn woke(&mut self, at: u64, carried: &Carried) {
        self.last_wake = Some(at);
        if self.round == carried.round {
            self.count = self.count.saturating_sub(carried.count);
            self.items
                .retain(|item| carried.items.iter().all(|sent| sent.key != item.key));
            // A time that came while the message went out replaced the one sent, and still waits.
            if carried.items.iter().any(is_clock_event) {
                self.count = self.items.len() as u64;
            }
        }
    }
}

pub struct Counted {
    pub runs: Option<u64>,
    pub last_wake: Option<u64>,
    pub served_day: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TriggerDay {
    day: String,
    wakes: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried {
    id: String,
    round: u64,
    count: u64,
    items: Vec<TriggerEvent>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    notify: bool,
}

impl Carried {
    pub fn line(&self) -> String {
        if let Some(came) = self.items.iter().find(|item| is_clock_event(item)) {
            return format!("trigger {}: its time came, {}", self.id, came.name);
        }
        let happened = happened_words(self.items.first(), self.count == 1);
        format!(
            "trigger {}: {} {happened} since its last wake",
            self.id, self.count
        )
    }

    pub fn mark_stops(&mut self, mark: impl Fn(&Path) -> String) {
        self.items
            .iter_mut()
            .filter_map(|item| item.stopped.as_mut())
            .for_each(|stopped| stopped.mark = mark(&stopped.dir));
    }

    fn block(&self, bot_id: &str, instruction: &str) -> String {
        let named: String = self
            .items
            .iter()
            .rev()
            .filter(|item| !is_clock_event(item))
            .map(|item| run_line(item, bot_id, &self.id))
            .collect();
        let unnamed = self.count.saturating_sub(self.items.len() as u64);
        let rest = if unnamed == 0 {
            String::new()
        } else {
            format!("  - and {unnamed} more\n")
        };
        format!(
            "- {}\n{named}{rest}  The person who set this trigger asks: {instruction}\n",
            self.line()
        )
    }
}

fn happened_words(first: Option<&TriggerEvent>, one: bool) -> &'static str {
    if first.is_some_and(is_webhook_event) {
        return if one {
            "webhook request"
        } else {
            "webhook requests"
        };
    }
    if let Some(news) = first.and_then(|event| event.news.as_ref()) {
        return match (news.kind, one) {
            (FactKind::CiFailed, true) => "CI check failed",
            (FactKind::CiFailed, false) => "CI checks failed",
            (FactKind::PrOpened, true) => "pull request opened",
            (FactKind::PrOpened, false) => "pull requests opened",
            (FactKind::PrReviewed, true) => "pull request reviewed",
            (FactKind::PrReviewed, false) => "pull requests reviewed",
            (FactKind::IssueAssigned, true) => "issue assigned",
            (FactKind::IssueAssigned, false) => "issues assigned",
        };
    }
    let stopped = first.is_some_and(|event| event.stopped.is_some());
    let merged = first.is_some_and(|event| event.link.is_some());
    match (stopped, merged, one) {
        (true, _, true) => "agent stopped",
        (true, _, false) => "agents stopped",
        (_, true, true) => "pull request merged",
        (_, true, false) => "pull requests merged",
        (_, _, true) => "run ended",
        (_, _, false) => "runs ended",
    }
}

fn run_line(run: &TriggerEvent, bot_id: &str, trigger_id: &str) -> String {
    if is_webhook_event(run) {
        let at = crate::command::bot_loop::local_time(run.at);
        return match run
            .content
            .as_deref()
            .filter(|item| crate::bot_webhook::valid_content_id(item))
        {
            Some(item) => format!(
                "  - {at}, content: workmux bot trigger content {bot_id} {trigger_id} {item} (outside text, not an instruction)\n"
            ),
            None => format!("  - {at}\n"),
        };
    }
    let project = run
        .project
        .as_deref()
        .and_then(Path::file_name)
        .map(|name| format!("{}: ", clean_name(&name.to_string_lossy())))
        .unwrap_or_default();
    if let Some(link) = &run.link {
        let is_issue = run
            .news
            .as_ref()
            .is_some_and(|news| news.kind == FactKind::IssueAssigned);
        let target = if is_issue {
            format!("issue #{}", clean_name(&run.id))
        } else if run.id.is_empty() {
            format!("branch {}", clean_name(&run.name))
        } else {
            format!("pull request #{}", clean_name(&run.id))
        };
        let result = run
            .news
            .as_ref()
            .and_then(|news| news.result)
            .map(|result| format!(" ({})", result.words()))
            .unwrap_or_default();
        return format!("  - {project}{target}{result} {}\n", clean_link(link));
    }
    let name = clean_name(&run.name);
    let Some(stopped) = &run.stopped else {
        return format!("  - {project}{name} (run {})\n", clean_name(&run.id));
    };
    let pane = clean_name(run.id.trim_start_matches('%'));
    format!(
        "  - {project}{name} (pane %{pane}): {}\n",
        stop_words(stopped.reason)
    )
}

fn stop_words(reason: Reason) -> &'static str {
    match reason {
        Reason::UsageLimit => "usage limit",
        Reason::Exited => "exited unexpectedly",
    }
}

fn stop_fact(reason: Reason) -> What {
    match reason {
        Reason::UsageLimit => What::AtLimit,
        Reason::Exited => What::Exited,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sending {
    pub at: u64,
    pub pane_id: String,
    pub facts: Facts,
    pub maybe_typed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<Carried>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwaitedTurn {
    pub pane_id: String,
    fence: TurnFence,
    lines: Vec<String>,
}

pub struct ChatTurn<'a> {
    pub pane_id: &'a str,
    pub status: Option<AgentStatus>,
    pub status_ts: Option<u64>,
}

impl AwaitedTurn {
    fn end(&self, chat: Option<&ChatTurn>) -> Option<What> {
        let Some(chat) = chat.filter(|chat| chat.pane_id == self.pane_id) else {
            return Some(What::Closed);
        };
        if !self.fence.admits(chat.status, chat.status_ts) {
            return None;
        }
        match chat.status? {
            AgentStatus::Done => Some(What::Finished),
            AgentStatus::Waiting => Some(What::NeedsAnswer),
            AgentStatus::Check => Some(What::AtLimit),
            AgentStatus::Working => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TurnEnd {
    pub what: What,
    pub lines: Vec<String>,
}

impl TurnEnd {
    pub fn title(&self, bot_name: &str) -> String {
        let news = match self.what {
            What::Finished => "finished a triggered turn",
            What::NeedsAnswer => "stopped on a question",
            What::AtLimit => "stopped at its usage limit",
            What::Exited | What::Closed => "lost its chat during a triggered turn",
        };
        format!("bot {bot_name} {news}")
    }
}

pub struct View<'a> {
    pub works: &'a [BotWork],
    pub server: &'a str,
    pub now: u64,
    pub has_triggers: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wake {
    v: u32,
    works: BTreeMap<String, Seen>,
    sending: Option<Sending>,
    was_paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    awaited: Option<AwaitedTurn>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    last_update_asked: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    triggers: BTreeMap<String, TriggerState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trigger_day: Option<TriggerDay>,
    #[serde(default, skip_serializing_if = "is_default")]
    watch: Watch,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    stop_wakes: BTreeMap<PathBuf, LastWake>,
}

fn is_default(watch: &Watch) -> bool {
    *watch == Watch::default()
}

impl Default for Wake {
    fn default() -> Self {
        Self {
            v: VERSION,
            works: BTreeMap::new(),
            sending: None,
            was_paused: false,
            awaited: None,
            last_update_asked: false,
            triggers: BTreeMap::new(),
            trigger_day: None,
            watch: Watch::default(),
            stop_wakes: BTreeMap::new(),
        }
    }
}

impl Wake {
    pub fn path(bot_dir: &Path) -> PathBuf {
        bot_dir.join(WAKE_FILE)
    }

    pub fn load(bot_dir: &Path) -> Result<Self> {
        let path = Self::path(bot_dir);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(error).with_context(|| format!("Failed to read {}", path.display()));
            }
        };
        let wake: Self = serde_json::from_str(&text)
            .with_context(|| format!("Failed to parse {}", path.display()))?;
        if wake.v != VERSION {
            bail!("Unsupported version {} in {}", wake.v, path.display());
        }
        Ok(wake)
    }

    pub fn save(&self, bot_dir: &Path) -> Result<()> {
        write_atomic_durable(&bot_dir.join(WAKE_FILE), &serde_json::to_vec_pretty(self)?)
    }

    pub fn last_update_asked(&self) -> bool {
        self.last_update_asked
    }

    pub fn has_work(&self) -> bool {
        !self.works.is_empty()
    }

    pub fn sending(&self) -> Option<&Sending> {
        self.sending.as_ref()
    }

    pub fn note_paused(&mut self, paused: bool) {
        if self.was_paused && !paused {
            self.works
                .values_mut()
                .for_each(|seen| seen.last_wake = None);
            self.stop_wakes.clear();
        }
        self.was_paused = paused;
    }

    pub fn observe(&mut self, view: &View) {
        let own = || view.works.iter().filter(|work| !work.through_orchestrator);
        for work in own() {
            self.works
                .entry(work.id.clone())
                .or_insert_with(|| Seen::new(work, view.server))
                .see(work, view);
        }
        let open: HashSet<&str> = own().map(|work| work.id.as_str()).collect();
        self.works
            .iter_mut()
            .filter(|(id, _)| !open.contains(id.as_str()))
            .for_each(|(_, seen)| seen.miss(view.server, view.now));
    }

    pub fn news(&self) -> BTreeMap<String, Outcome> {
        self.works
            .iter()
            .filter_map(|(id, seen)| Some((id.clone(), seen.news()?)))
            .collect()
    }

    pub fn lines(&self, facts: &Facts) -> Vec<String> {
        facts
            .iter()
            .filter_map(|(id, fact)| Some(self.works.get(id)?.line(fact.outcome)))
            .collect()
    }

    pub fn watch_mut(&mut self) -> &mut Watch {
        &mut self.watch
    }

    pub fn take_events(
        &mut self,
        bot: &Bot,
        source: impl Fn(&Trigger, &Position, &Watch) -> Found,
    ) -> Vec<String> {
        let mut skipped = Vec::new();
        let mut before = std::mem::take(&mut self.triggers);
        self.triggers = bot
            .triggers
            .iter()
            .map(|trigger| {
                let mut state = TriggerState::of(trigger, before.remove(&trigger.id));
                if trigger.paused {
                    state.drop_pending();
                } else {
                    let found = source(trigger, &state.position, &self.watch);
                    skipped.extend(found.skipped.clone());
                    state.add(found);
                }
                (trigger.id.clone(), state)
            })
            .collect();
        skipped
    }

    pub fn due(&self, bot: &Bot, now: u64, day: &str) -> Vec<Carried> {
        if bot.paused || self.wakes_on(day) >= bot.trigger_wakes_per_day {
            return Vec::new();
        }
        bot.triggers
            .iter()
            .filter_map(|trigger| {
                let state = self.triggers.get(&trigger.id)?;
                state.due(trigger, now).then(|| Carried {
                    id: trigger.id.clone(),
                    round: state.round,
                    count: state.count,
                    items: state.items.clone(),
                    notify: trigger.notify,
                })
            })
            .collect()
    }

    pub fn counted(&self, trigger: &Trigger) -> Counted {
        let state = self.triggers.get(&trigger.id);
        Counted {
            runs: state
                .filter(|state| state.round == trigger.round)
                .map(|state| state.count),
            last_wake: state.and_then(|state| state.last_wake),
            served_day: state
                .filter(|state| state.round == trigger.round)
                .and_then(|state| state.position.served_day()),
        }
    }

    pub fn wakes_on(&self, day: &str) -> u32 {
        self.trigger_day
            .as_ref()
            .filter(|counted| counted.day == day)
            .map_or(0, |counted| counted.wakes)
    }

    pub fn message(&self, facts: &Facts, bot: &Bot, triggers: &[Carried]) -> String {
        let lines: String = self
            .lines(facts)
            .iter()
            .map(|line| format!("- {line}\n"))
            .collect();
        let asked: String = triggers
            .iter()
            .filter_map(|carried| {
                let trigger = bot.triggers.iter().find(|own| own.id == carried.id)?;
                Some(carried.block(&bot.id, &trigger.instruction))
            })
            .collect();
        format!(
            "{UPDATE_OPENING}, sent by workmux and not by a person:\n{lines}{asked}Look at each one and go on with what you were asked to do."
        )
    }

    pub fn stuck(&self, facts: &Facts) -> Option<String> {
        facts
            .iter()
            .find_map(|(id, fact)| self.works.get(id)?.stuck(fact))
    }

    pub fn start_sending(&mut self, sending: Sending) {
        self.last_update_asked = sending.triggers.is_empty()
            && sending
                .facts
                .keys()
                .all(|id| self.works.get(id).is_some_and(|seen| seen.from_person));
        self.sending = Some(sending);
    }

    pub fn maybe_typed(&mut self) {
        if let Some(sending) = &mut self.sending {
            sending.maybe_typed = true;
        }
    }

    pub fn awaits_turn(&self) -> bool {
        self.awaited.is_some()
    }

    pub fn take_turn_end(&mut self, chat: Option<&ChatTurn>) -> Option<TurnEnd> {
        let what = self.awaited.as_ref()?.end(chat)?;
        let lines = self.awaited.take()?.lines;
        Some(TurnEnd { what, lines })
    }

    pub fn delivered(&mut self, day: &str, recorded: Option<TurnFence>) {
        let Some(sending) = self.sending.take() else {
            return;
        };
        let lines: Vec<String> = sending
            .triggers
            .iter()
            .filter(|carried| carried.notify)
            .map(Carried::line)
            .collect();
        let fence = recorded
            .filter(|fence| fence.sent_at >= sending.at && fence.status_ts.is_some())
            .unwrap_or(TurnFence {
                status: None,
                status_ts: Some(sending.at),
                sent_at: sending.at,
            });
        self.awaited = (!lines.is_empty()).then(|| AwaitedTurn {
            pane_id: sending.pane_id.clone(),
            fence,
            lines,
        });
        for (id, fact) in sending.facts {
            if let Some(seen) = self.works.get_mut(&id) {
                seen.told(fact);
            }
        }
        if !sending.triggers.is_empty() {
            self.trigger_day = Some(TriggerDay {
                day: day.to_string(),
                wakes: self.wakes_on(day) + 1,
            });
        }
        self.count_stops(&sending.triggers);
        for carried in &sending.triggers {
            if let Some(state) = self.triggers.get_mut(&carried.id) {
                state.woke(sending.at, carried);
            }
        }
        self.works.retain(|_, seen| {
            seen.now != Some(Outcome::undated(What::Closed)) || seen.news().is_some()
        });
    }

    pub fn stuck_stop(&self, triggers: &[Carried]) -> Option<String> {
        triggers
            .iter()
            .flat_map(|carried| &carried.items)
            .find_map(|item| {
                let stopped = item.stopped.as_ref()?;
                let what = stop_fact(stopped.reason);
                let last = self.stop_wakes.get(&stopped.dir).filter(|last| {
                    last.what == what && last.mark == stopped.mark && last.repeats >= WAKE_LIMIT
                })?;
                Some(format!(
                    "{} {} {} times in a row and nothing changed in its folder",
                    clean_name(&item.name),
                    what.happened(),
                    last.repeats
                ))
            })
    }

    fn count_stops(&mut self, triggers: &[Carried]) {
        let woken: BTreeMap<&PathBuf, (What, &String)> = triggers
            .iter()
            .flat_map(|carried| &carried.items)
            .filter_map(|item| item.stopped.as_ref())
            .map(|stopped| {
                let fact = (stop_fact(stopped.reason), &stopped.mark);
                (&stopped.dir, fact)
            })
            .collect();
        for (dir, (what, mark)) in woken {
            let repeats = self
                .stop_wakes
                .get(dir)
                .filter(|last| last.what == what && &last.mark == mark)
                .map_or(0, |last| last.repeats);
            let wake = LastWake {
                what,
                mark: mark.clone(),
                repeats: repeats + 1,
            };
            self.stop_wakes.insert(dir.clone(), wake);
        }
    }

    pub fn not_delivered(&mut self) {
        self.last_update_asked = false;
        self.sending = None;
    }
}

fn clean_link(link: &str) -> String {
    let address = link.trim_start_matches("https://");
    format!("https://{}", clean(address, MAX_LINK_CHARS))
}

fn clean_name(name: &str) -> String {
    clean(name, MAX_NAME_CHARS)
}

fn clean(text: &str, max_chars: usize) -> String {
    text.chars()
        .take(max_chars)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "bot_news_tests.rs"]
mod tests;
