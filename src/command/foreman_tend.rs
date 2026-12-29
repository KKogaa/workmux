use anyhow::{Context, Result};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::command::foreman_breaker;
use crate::command::foreman_policy::{
    Cycle, Idle, OrchestratorSpec, OrchestratorState, format_launch_tag, log,
};
use crate::command::foreman_store::{Action, InFlight, Record, State, Store, now};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tend {
    Unanswered,
    KillIdle,
    KillIdleAndRevive,
}

impl Cycle<'_> {
    pub fn repoint_restored(&self, record: &mut Record) -> Result<()> {
        let running = self.host.running()?;
        let loop_id = record.loop_id.clone();
        for flight in &mut record.in_flight {
            let Some(live) = running.iter().find(|live| {
                live.window == flight.window && live.loop_id.as_deref() == Some(loop_id.as_str())
            }) else {
                continue;
            };
            let restored = self.server_restarted_since(flight);
            if live.pane_id != flight.pane_id && self.host.state(flight)? == OrchestratorState::Gone
            {
                if let Some(id) = &flight.orchestrator_id {
                    self.host.relink(&live.pane_id, id)?;
                }
                flight.pane_id = live.pane_id.clone();
                flight.death_counted = false;
            }
            if restored {
                flight.restored_at = Some(now()?);
            }
        }
        Ok(())
    }

    fn server_restarted_since(&self, flight: &InFlight) -> bool {
        let since = flight.restored_at.as_ref().unwrap_or(&flight.started_at);
        let started = OffsetDateTime::parse(since, &Rfc3339);
        match (self.host.server_started_at(), started) {
            (Ok(server), Ok(flight)) => server > flight.unix_timestamp(),
            (Err(error), _) => {
                tracing::warn!(%error, "failed to read the tmux server start time");
                false
            }
            (_, Err(_)) => false,
        }
    }

    pub fn tend(
        &self,
        store: &Store,
        record: &mut Record,
        tend: Tend,
        spec: &OrchestratorSpec,
    ) -> Result<()> {
        if let Err(error) = self.kill_idle(store, record, tend) {
            tracing::warn!(%error, "failed to kill idle foreman orchestrators");
        }
        if let Err(error) = self.prune(record) {
            tracing::warn!(%error, "failed to prune foreman orchestrators");
        }
        foreman_breaker::trip(store, record, &self.breaker, self.codemaxxing_on)?;
        if tend == Tend::KillIdleAndRevive {
            for flight in record.in_flight.clone() {
                self.revive(store, record, &flight, spec)?;
            }
        }
        store.save(record)
    }

    fn kill_idle(&self, store: &Store, record: &mut Record, tend: Tend) -> Result<()> {
        let idle = self.host.idle(self.idle_after.as_secs())?;
        let stuck: Vec<InFlight> = record
            .in_flight
            .iter()
            .filter(|flight| !foreman_breaker::is_parked(record, &flight.item))
            .filter(|flight| idle.iter().any(|idle| is_idle_flight(record, flight, idle)))
            .cloned()
            .collect();
        for flight in stuck {
            self.host.close(&flight, &record.loop_id)?;
            self.host.release(&flight);
            if tend == Tend::Unanswered {
                keep_in_flight_uncounted(record, &flight);
            } else {
                record.in_flight.retain(|other| other != &flight);
                foreman_breaker::failed(record, &flight.item, "idle");
            }
            log(store, record, Action::Killed, Some(flight.item), "idle")?;
        }
        Ok(())
    }

    fn prune(&self, record: &Record) -> Result<()> {
        let Some(prune_after) = self.host.prune_after() else {
            return Ok(());
        };
        let leftovers = self.host.idle(prune_after)?.into_iter().filter(|idle| {
            idle.loop_id.as_deref() == Some(record.loop_id.as_str())
                && !record.in_flight.iter().any(|flight| {
                    flight.window == idle.window
                        && !foreman_breaker::is_parked(record, &flight.item)
                })
        });
        for idle in leftovers {
            let orchestrator = InFlight {
                window: idle.window,
                pane_id: idle.pane_id,
                ..InFlight::default()
            };
            self.host.close(&orchestrator, &record.loop_id)?;
        }
        Ok(())
    }

    fn revive(
        &self,
        store: &Store,
        record: &mut Record,
        flight: &InFlight,
        spec: &OrchestratorSpec,
    ) -> Result<()> {
        let item = flight.item.clone();
        if record.state != State::Running || foreman_breaker::is_parked(record, &item) {
            return Ok(());
        }
        match self.host.state(flight) {
            Ok(OrchestratorState::Gone) => {}
            Ok(_) => return Ok(()),
            Err(error) => {
                tracing::warn!(item, %error, "failed to check the foreman orchestrator");
                return Ok(());
            }
        }
        let Some(position) = record.in_flight.iter().position(|other| other == flight) else {
            return Ok(());
        };
        if self.server_restarted_since(flight) {
            keep_in_flight_uncounted(record, flight);
        }
        if !record.in_flight[position].death_counted {
            record.in_flight[position].death_counted = true;
            foreman_breaker::failed(record, &item, "orchestrator gone");
            foreman_breaker::trip(store, record, &self.breaker, self.codemaxxing_on)?;
        }
        if let Err(error) = self.host.close(flight, &record.loop_id) {
            tracing::warn!(item, %error, "failed to close the dead foreman orchestrator");
            return store.save(record);
        }
        if record.state != State::Running
            || foreman_breaker::parks_instead_of_dispatch(store, record, &self.breaker, &item)?
        {
            return store.save(record);
        }
        match self.held_by_cap(record) {
            Ok(None) => {}
            Ok(Some(_)) => return store.save(record),
            Err(error) => {
                tracing::warn!(item, %error, "failed to check the foreman cap");
                return store.save(record);
            }
        }
        let _claim = match self.host.claim(&record.loop_id, &item) {
            Ok(claim) => claim,
            Err(error) => {
                let reason = format!("refused: {error:#}");
                return log(store, record, Action::Idle, Some(item), &reason);
            }
        };
        store.save(record)?;
        let launched =
            write_resume_prompt(store, record.cycle, position, flight).and_then(|prompt_file| {
                self.host.dispatch(
                    record.cycle,
                    &record.repo,
                    &record.loop_id,
                    &prompt_file,
                    flight.orchestrator_id.as_deref(),
                    spec,
                )
            });
        match launched {
            Ok(launched) => {
                let started_at = now()?;
                let reason = match format_launch_tag(
                    launched.harness.as_deref(),
                    launched.model.as_deref(),
                    launched.effort.as_deref(),
                ) {
                    Some(tag) => format!("orchestrator gone [{tag}]"),
                    None => "orchestrator gone".to_string(),
                };
                let revived = &mut record.in_flight[position];
                revived.window = launched.window;
                revived.pane_id = launched.pane_id;
                revived.orchestrator_id = launched.orchestrator_id;
                revived.harness = launched.harness;
                revived.model = launched.model;
                revived.effort = launched.effort;
                revived.started_at = started_at;
                revived.restored_at = None;
                revived.launched_cycle = record.cycle;
                revived.death_counted = false;
                log(store, record, Action::Revived, Some(item), &reason)
            }
            Err(error) => {
                let reason = format!("revive failed: {error:#}");
                foreman_breaker::failed(record, &item, &reason);
                log(store, record, Action::Idle, Some(item.clone()), &reason)?;
                foreman_breaker::parks_instead_of_dispatch(store, record, &self.breaker, &item)?;
                foreman_breaker::trip(store, record, &self.breaker, self.codemaxxing_on)
            }
        }
    }
}

fn keep_in_flight_uncounted(record: &mut Record, flight: &InFlight) {
    record
        .in_flight
        .iter_mut()
        .filter(|other| *other == flight)
        .for_each(|other| other.death_counted = true);
}

fn is_idle_flight(record: &Record, flight: &InFlight, idle: &Idle) -> bool {
    idle.window == flight.window && idle.loop_id.as_deref() == Some(record.loop_id.as_str())
}

fn write_resume_prompt(
    store: &Store,
    cycle: u64,
    position: usize,
    flight: &InFlight,
) -> Result<std::path::PathBuf> {
    let original = match &flight.prompt_file {
        Some(file) => std::fs::read_to_string(file)
            .with_context(|| format!("Failed to read {}", file.display()))?,
        None => String::new(),
    };
    let prompt = format!(
        "You are resuming {}: the orchestrator that had it stopped before finishing. \
         Its workers keep running, so check `workmux status`, the branches and the pull \
         requests before you start anything new.\n\n{original}",
        flight.item
    );
    let file = store.dir().join(format!("revive-{cycle}-{position}.md"));
    std::fs::write(&file, prompt).with_context(|| format!("Failed to write {}", file.display()))?;
    Ok(file)
}
