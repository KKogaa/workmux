use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::command::foreman;
use crate::command::foreman_policy;
use crate::command::foreman_store::{Decision, InFlight, Record, State, Store, Window};
use crate::web::nesting::ItemView;

const DECISIONS: usize = 20;

#[derive(Serialize)]
pub struct ForemanView {
    loop_id: String,
    repo: PathBuf,
    state: State,
    loop_alive: bool,
    sleeping: bool,
    cycle: u64,
    window: Option<Window>,
    in_flight: Vec<InFlight>,
    pub items: Vec<ItemView>,
    parked: Vec<String>,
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

fn records(state_dir: &Path) -> Result<Vec<Result<(Store, Record)>>> {
    Ok(Store::all(state_dir)?
        .into_iter()
        .filter_map(|store| match store.load() {
            Ok(record) => record.map(|record| Ok((store, record))),
            Err(error) => Some(Err(error)),
        })
        .collect())
}

fn view((store, record): (Store, Record)) -> Result<ForemanView> {
    let mut decisions = store.decisions()?;
    decisions.drain(..decisions.len().saturating_sub(DECISIONS));
    Ok(ForemanView {
        loop_alive: store.loop_alive()?,
        sleeping: record
            .paused_until
            .as_ref()
            .is_some_and(foreman_policy::sleeping),
        loop_id: record.loop_id,
        repo: record.repo,
        state: record.state,
        cycle: record.cycle,
        window: record.window,
        in_flight: record.in_flight,
        items: Vec::new(),
        parked: record.parked,
        decisions,
    })
}

impl ForemanView {
    pub fn in_flight(&self) -> &[InFlight] {
        &self.in_flight
    }
}

pub struct Listing {
    pub foremen: Vec<ForemanView>,
    pub warnings: Vec<String>,
}

fn newest_per_repo(found: Vec<(Store, Record)>) -> (Vec<(Store, Record)>, Vec<String>) {
    let mut shown: Vec<(Store, Record)> = Vec::new();
    let mut warnings = Vec::new();
    for mut entry in found {
        let Some(slot) = shown
            .iter()
            .position(|(_, record)| record.repo == entry.1.repo)
        else {
            shown.push(entry);
            continue;
        };
        if entry.1.updated_at > shown[slot].1.updated_at {
            std::mem::swap(&mut entry, &mut shown[slot]);
        }
        warnings.push(ignored(&entry.0, &shown[slot].0, &shown[slot].1));
    }
    (shown, warnings)
}

fn ignored(older: &Store, newer: &Store, record: &Record) -> String {
    let name = |store: &Store| {
        store
            .dir()
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    format!(
        "{} also records a foreman for {}; showing {}, which is newer",
        name(older),
        record.repo.display(),
        name(newer)
    )
}

pub fn list(state_dir: &Path) -> Result<Listing> {
    let found = records(state_dir)?
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
    let (shown, warnings) = newest_per_repo(found);
    let foremen = shown.into_iter().map(view).collect::<Result<_>>()?;
    Ok(Listing { foremen, warnings })
}

pub fn places(state_dir: &Path) -> Result<Vec<(PathBuf, Option<String>)>> {
    Ok(records(state_dir)?
        .into_iter()
        .flatten()
        .map(|(_, record)| {
            let session = record.window.and_then(|window| window.session);
            (record.repo, session)
        })
        .collect())
}

pub fn control(state_dir: &Path, control: Control, target: Target) -> Result<Outcome> {
    let (readable, unreadable): (Vec<_>, Vec<_>) =
        records(state_dir)?.into_iter().partition(Result::is_ok);
    let mut found: Vec<_> = readable
        .into_iter()
        .flatten()
        .filter(|(_, record)| {
            target
                .loop_id
                .as_ref()
                .is_none_or(|id| *id == record.loop_id)
        })
        .collect();
    let named = target.loop_id.is_some() && !found.is_empty();
    if let Some(Err(error)) = unreadable.into_iter().next()
        && !named
    {
        return Err(error);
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
