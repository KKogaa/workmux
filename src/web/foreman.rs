//! The foreman card: what each foreman is doing, and its pause, resume and stop.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::foreman;
use crate::command::foreman_store::{Decision, Record, State, Store, Window};

const DECISIONS: usize = 20;

#[derive(Serialize)]
pub struct ForemanView {
    loop_id: String,
    repo: PathBuf,
    state: State,
    loop_alive: bool,
    cycle: u64,
    window: Option<Window>,
    in_flight: Value,
    parked: Value,
    decisions: Vec<Decision>,
}

#[derive(Clone, Copy)]
pub enum Control {
    Pause,
    Resume,
    Stop,
}

impl Control {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "pause" => Some(Self::Pause),
            "resume" => Some(Self::Resume),
            "stop" => Some(Self::Stop),
            _ => None,
        }
    }

    fn apply(self, store: &Store) -> Result<String> {
        match self {
            Self::Pause => foreman::pause(store),
            Self::Resume => foreman::resume(store),
            // Not the CLI's `stop`, which also waits for the loop to exit.
            Self::Stop => foreman::request_stop(store).map(|()| "foreman stopping".to_string()),
        }
    }
}

pub enum Outcome {
    Done(String),
    NoForeman,
    Ambiguous,
    Refused(anyhow::Error),
}

#[derive(Default, Deserialize)]
pub struct Target {
    loop_id: Option<String>,
}

fn records(state_dir: &Path) -> Result<Vec<(Store, Record)>> {
    Store::all(state_dir)?
        .into_iter()
        .filter_map(|store| match store.load() {
            Ok(record) => record.map(|record| Ok((store, record))),
            Err(error) => Some(Err(error)),
        })
        .collect()
}

fn view(store: &Store, record: Record) -> Result<ForemanView> {
    // Read by name so that a field the record does not have yet is an empty list.
    let fields = serde_json::to_value(&record)?;
    let items = |name: &str| {
        fields
            .get(name)
            .cloned()
            .unwrap_or(Value::Array(Vec::new()))
    };
    let (in_flight, parked) = (items("in_flight"), items("parked"));
    let mut decisions = store.decisions()?;
    decisions.drain(..decisions.len().saturating_sub(DECISIONS));
    Ok(ForemanView {
        loop_alive: store.loop_alive()?,
        loop_id: record.loop_id,
        repo: record.repo,
        state: record.state,
        cycle: record.cycle,
        window: record.window,
        in_flight,
        parked,
        decisions,
    })
}

pub fn list(state_dir: &Path) -> Result<Vec<ForemanView>> {
    records(state_dir)?
        .into_iter()
        .map(|(store, record)| view(&store, record))
        .collect()
}

/// Apply `control` to the foreman that `target` names, or to the only one.
pub fn control(state_dir: &Path, control: Control, target: Target) -> Result<Outcome> {
    let mut found = records(state_dir)?;
    if let Some(loop_id) = target.loop_id {
        found.retain(|(_, record)| record.loop_id == loop_id);
    }
    if found.len() > 1 {
        return Ok(Outcome::Ambiguous);
    }
    let Some((store, _)) = found.pop() else {
        return Ok(Outcome::NoForeman);
    };
    Ok(control
        .apply(&store)
        .map_or_else(Outcome::Refused, Outcome::Done))
}
