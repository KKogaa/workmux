//! What the Bots tab does to a chat bot's triggers: the same changes `workmux bot trigger` makes,
//! off the UI thread.

use std::collections::HashMap;

use anyhow::Result;

use super::App;
use super::bot_form::BotPopup;
use super::types::AppEvent;
use crate::bot_start::refuse_bots;
use crate::bot_store::BotStore;
use crate::bot_trigger::Start;
use crate::command::bot_loop;
use crate::command::dashboard::bot_triggers::TriggerRow;
use crate::costs::ledger::{RunLedger, now_unix_secs};
use crate::multiplexer::Multiplexer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerJob {
    Pause,
    Resume,
    Remove,
    /// Starts the bot's updates, without which none of its triggers is watched.
    StartUpdates,
}

impl TriggerJob {
    /// What the row says while the job runs.
    pub fn note(self) -> &'static str {
        match self {
            Self::Pause => "pausing...",
            Self::Resume => "resuming...",
            Self::Remove => "removing...",
            Self::StartUpdates => "starting...",
        }
    }

    pub fn failure(self) -> &'static str {
        match self {
            Self::Pause => "Couldn't pause it",
            Self::Resume => "Couldn't resume it",
            Self::Remove => "Couldn't remove it",
            Self::StartUpdates => "Couldn't start the updates",
        }
    }

    pub fn retry_key(self) -> &'static str {
        match self {
            Self::Pause => "p",
            Self::Resume | Self::StartUpdates => "r",
            Self::Remove => "D",
        }
    }

    fn done(self) -> &'static str {
        match self {
            Self::Pause => "Paused",
            Self::Resume => "Resumed",
            Self::Remove => "Removed",
            Self::StartUpdates => "Started updates for",
        }
    }
}

/// Changes one trigger of a bot. Returns what is still wrong after a change that was made.
pub type ControlTrigger =
    fn(&dyn Multiplexer, &str, &str, TriggerJob) -> Result<Option<&'static str>>;

/// A trigger, by its bot's id and its own.
pub type TriggerKey = (String, String);

/// The jobs running on triggers and the ones that failed.
#[derive(Default)]
pub struct TriggerJobs {
    /// The job and the words for its trigger's event.
    pub busy: HashMap<TriggerKey, (TriggerJob, String)>,
    pub failed: HashMap<TriggerKey, (TriggerJob, String)>,
}

pub(super) fn control_trigger(
    mux: &dyn Multiplexer,
    bot_id: &str,
    trigger_id: &str,
    job: TriggerJob,
) -> Result<Option<&'static str>> {
    refuse_bots(mux, "change bots")?;
    let store = BotStore::new(&crate::xdg::state_dir()?);
    let ledger = RunLedger::open_default()?;
    run_job(mux, &store, &ledger, bot_id, trigger_id, job)
}

fn run_job(
    mux: &dyn Multiplexer,
    store: &BotStore,
    ledger: &RunLedger,
    bot_id: &str,
    trigger_id: &str,
    job: TriggerJob,
) -> Result<Option<&'static str>> {
    match job {
        TriggerJob::Pause => store.pause_trigger(bot_id, trigger_id)?,
        TriggerJob::Resume => {
            let start = Start::now(ledger, now_unix_secs())?;
            store.resume_trigger(bot_id, trigger_id, start)?;
            return Ok(bot_loop::ensure_or_notice(mux, store, bot_id));
        }
        TriggerJob::Remove => store.remove_trigger(bot_id, trigger_id)?,
        TriggerJob::StartUpdates => {
            if let Some(notice) = bot_loop::ensure_or_notice(mux, store, bot_id) {
                anyhow::bail!(notice);
            }
        }
    }
    Ok(None)
}

impl App {
    /// The opened chat bot's id and the trigger selected on its page.
    fn selected_trigger(&self) -> Option<(String, TriggerRow)> {
        let selected = self.bots.page()?.selected.as_deref()?;
        let mut rows = self.bots.page_triggers().iter();
        let row = rows.find(|row| row.id == selected)?;
        Some((self.bots.opened.clone()?, row.clone()))
    }

    pub(super) fn pause_selected_trigger(&mut self) {
        if let Some((bot_id, row)) = self.selected_trigger()
            && !row.paused
        {
            self.spawn_trigger_job(bot_id, row.id, row.event, TriggerJob::Pause);
        }
    }

    pub(super) fn resume_selected_trigger(&mut self) {
        let Some((bot_id, row)) = self.selected_trigger() else {
            return;
        };
        let job = if row.paused {
            TriggerJob::Resume
        } else if row.retry {
            TriggerJob::StartUpdates
        } else {
            return;
        };
        self.spawn_trigger_job(bot_id, row.id, row.event, job);
    }

    pub(super) fn ask_remove_trigger(&mut self) {
        let Some((bot_id, row)) = self.selected_trigger() else {
            return;
        };
        if self
            .bots
            .trigger_jobs
            .busy
            .contains_key(&(bot_id.clone(), row.id.clone()))
        {
            return;
        }
        self.bots.popup = Some(BotPopup::ConfirmRemoveTrigger {
            bot_id,
            trigger_id: row.id,
            event: row.event,
            projects: row.projects,
            count: row.count,
        });
    }

    /// Runs `job` on a trigger, unless one is running on it.
    pub(super) fn spawn_trigger_job(
        &mut self,
        bot_id: String,
        trigger_id: String,
        event: String,
        job: TriggerJob,
    ) {
        let key = (bot_id.clone(), trigger_id.clone());
        if self.bots.trigger_jobs.busy.contains_key(&key) {
            return;
        }
        self.bots.trigger_jobs.failed.remove(&key);
        self.bots.trigger_jobs.busy.insert(key, (job, event));

        let control = self.bots.control_trigger;
        let mux = self.mux.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = control(mux.as_ref(), &bot_id, &trigger_id, job);
            let result = result.map_err(|error| format!("{error:#}"));
            let _ = tx.send(AppEvent::TriggerJob(bot_id, trigger_id, result));
        });
    }

    pub(super) fn apply_trigger_job(
        &mut self,
        bot_id: String,
        trigger_id: String,
        result: Result<Option<&'static str>, String>,
    ) {
        let key = (bot_id, trigger_id);
        let Some((job, event)) = self.bots.trigger_jobs.busy.remove(&key) else {
            return;
        };
        let event = lower_first(&event);
        match result {
            Ok(notice) => {
                let done = format!("{}: {event}", job.done());
                match notice {
                    Some(notice) => self.say(format!("{done}. {notice}")),
                    None => self.say(done),
                }
            }
            Err(reason) if self.shows_trigger(&key) => {
                self.bots.trigger_jobs.failed.insert(key, (job, reason));
            }
            Err(reason) => self.say(format!("{} ({event}): {reason}", job.failure())),
        }
        self.request_bots();
    }

    /// The page open now lists this trigger.
    fn shows_trigger(&self, (bot_id, trigger_id): &TriggerKey) -> bool {
        self.bots.page().is_some()
            && self.bots.opened.as_ref() == Some(bot_id)
            && self
                .bots
                .page_triggers()
                .iter()
                .any(|row| row.id == *trigger_id)
    }
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_lowercase);
    first.chain(chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot_trigger::tests::trigger;
    use crate::command::bot::tests::store_with_bot;
    use crate::workflow::create::tests::TestMux;

    #[test]
    fn a_job_changes_the_saved_bot_as_the_command_does() {
        let (temp, store, bot) = store_with_bot();
        let ledger = RunLedger::at(temp.path().join("runs"));
        store.add_trigger(&bot.id, trigger("t1", 5)).unwrap();
        let mux = TestMux {
            other_multiplexer: Some("wezterm"),
            ..TestMux::default()
        };
        let run = |job| run_job(&mux, &store, &ledger, &bot.id, "t1", job);
        let saved = || store.list().unwrap().bots.remove(0).triggers;

        run(TriggerJob::Pause).unwrap();
        assert!(saved()[0].paused);
        run(TriggerJob::Resume).unwrap();
        assert!(!saved()[0].paused);
        assert!(run(TriggerJob::Resume).is_err());
        run(TriggerJob::Remove).unwrap();
        assert!(saved().is_empty());
    }
}
