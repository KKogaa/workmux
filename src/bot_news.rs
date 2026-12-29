use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::bot_start::Kind;
use crate::command::bots::BotWork;
use crate::issue_ref::IssueRef;
use crate::multiplexer::AgentStatus;
use crate::util::write_atomic_durable;

const VERSION: u32 = 1;
const WAKE_FILE: &str = "wake.json";
pub const UPDATE_OPENING: &str = "workmux update";
// lint-allow(hardcoded-limit): how long restored windows may take to come back before their work counts as closed
const RESTORE_GRACE_SECS: u64 = 600;
// lint-allow(hardcoded-limit): identical wakes in a row before a bot pauses itself, so it can't spend tokens forever
pub const WAKE_LIMIT: u32 = 5;
// lint-allow(hardcoded-limit): keeps one long window name from filling the message
const MAX_NAME_CHARS: usize = 60;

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
        }
    }

    fn see(&mut self, work: &BotWork, server: &str) {
        self.window.clone_from(&work.window);
        self.server = server.to_string();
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
pub struct Sending {
    pub at: u64,
    pub pane_id: String,
    pub facts: Facts,
    pub maybe_typed: bool,
}

pub struct View<'a> {
    pub works: &'a [BotWork],
    pub server: &'a str,
    pub now: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wake {
    v: u32,
    works: BTreeMap<String, Seen>,
    sending: Option<Sending>,
    was_paused: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    last_update_asked: bool,
}

impl Default for Wake {
    fn default() -> Self {
        Self {
            v: VERSION,
            works: BTreeMap::new(),
            sending: None,
            was_paused: false,
            last_update_asked: false,
        }
    }
}

impl Wake {
    pub fn load(bot_dir: &Path) -> Result<Self> {
        let path = bot_dir.join(WAKE_FILE);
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
        }
        self.was_paused = paused;
    }

    pub fn observe(&mut self, view: &View) {
        let own = || view.works.iter().filter(|work| !work.through_orchestrator);
        for work in own() {
            self.works
                .entry(work.id.clone())
                .or_insert_with(|| Seen::new(work, view.server))
                .see(work, view.server);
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

    pub fn message(&self, facts: &Facts) -> String {
        let lines: String = self
            .lines(facts)
            .iter()
            .map(|line| format!("- {line}\n"))
            .collect();
        format!(
            "{UPDATE_OPENING}, sent by workmux and not by a person:\n{lines}Look at each one and go on with what you were asked to do."
        )
    }

    pub fn stuck(&self, facts: &Facts) -> Option<String> {
        facts
            .iter()
            .find_map(|(id, fact)| self.works.get(id)?.stuck(fact))
    }

    pub fn start_sending(&mut self, at: u64, pane_id: &str, facts: Facts) {
        self.sending = Some(Sending {
            at,
            pane_id: pane_id.to_string(),
            facts,
            maybe_typed: false,
        });
    }

    pub fn maybe_typed(&mut self) {
        if let Some(sending) = &mut self.sending {
            sending.maybe_typed = true;
        }
    }

    pub fn delivered(&mut self) {
        let facts = self.sending.take().map(|sending| sending.facts);
        for (id, fact) in facts.into_iter().flatten() {
            if let Some(seen) = self.works.get_mut(&id) {
                seen.told(fact);
            }
        }
        self.works.retain(|_, seen| {
            seen.now != Some(Outcome::undated(What::Closed)) || seen.news().is_some()
        });
    }

    pub fn not_delivered(&mut self) {
        self.sending = None;
    }
}

fn clean_name(name: &str) -> String {
    name.chars()
        .take(MAX_NAME_CHARS)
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
