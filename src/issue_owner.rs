use std::fs::File;

use anyhow::{Result, anyhow, bail};
use nix::fcntl::Flock;

use crate::bot_start;
use crate::bot_store::BotStore;
use crate::command::bots::{self, Windows, WorkStatus};
use crate::issue_ref::IssueRef;
use crate::multiplexer::Multiplexer;

// lint-allow(hardcoded-limit): foreman holds its own record lock, so wait briefly instead of blocking pause/stop
const FOREMAN_LOCK_ATTEMPTS: u32 = 8;

pub struct Claim {
    _lock: Option<Flock<File>>,
}

impl Claim {
    #[cfg(test)]
    pub(crate) fn empty() -> Self {
        Self { _lock: None }
    }
}

pub fn check_free(
    mux: &dyn Multiplexer,
    store: &BotStore,
    asker: &str,
    issue: &IssueRef,
    now: i64,
) -> Result<()> {
    check_chat_bots(mux, store, asker, issue, now)?;
    check_foremen(mux, store, asker, issue, now)
}

fn check_chat_bots(
    mux: &dyn Multiplexer,
    store: &BotStore,
    asker: &str,
    issue: &IssueRef,
    now: i64,
) -> Result<()> {
    let owned = bot_start::owned_panes(mux).map_err(|error| {
        anyhow!("Can't tell who owns {issue}: {error:#}, so nothing was started.")
    })?;
    for pane in owned {
        if pane.owner.bot_id == asker || pane.owner.issue.as_ref() != Some(issue) || !pane.runs(now)
        {
            continue;
        }
        let name = store
            .load(&pane.owner.bot_id)
            .map(|bot| bot.name)
            .unwrap_or_else(|_| pane.owner.bot_id.clone());
        bail!(
            "{issue} already belongs to bot '{name}' (window {}), so nothing was started.",
            pane.pane.window
        );
    }
    Ok(())
}

fn check_foremen(
    mux: &dyn Multiplexer,
    store: &BotStore,
    asker: &str,
    issue: &IssueRef,
    now: i64,
) -> Result<()> {
    let windows = Windows::borrowing(mux).at(now);
    let found = bots::foremen(store.state_dir(), &windows).map_err(|error| {
        anyhow!("Can't tell who owns {issue}: {error:#}, so nothing was started.")
    })?;
    let matching = found
        .bots
        .iter()
        .filter(|foreman| foreman.id != asker)
        .flat_map(|foreman| foreman.work.iter().map(move |work| (foreman, work)))
        .filter(|(_, work)| work.item.parse::<IssueRef>().ok().as_ref() == Some(issue));
    let mut unknown_foreman: Option<&str> = None;
    for (foreman, work) in matching {
        match work.status {
            WorkStatus::Alive => {
                bail!(
                    "{issue} already belongs to foreman '{}' (window {}), so nothing was started.",
                    foreman.name,
                    work.window
                );
            }
            WorkStatus::Gone => {}
            WorkStatus::Unknown => {
                unknown_foreman.get_or_insert(foreman.name.as_str());
            }
        }
    }
    if let Some(name) = unknown_foreman {
        bail!(
            "Can't tell whether foreman '{name}' is still working on {issue}, so nothing was started."
        );
    }
    if let Some(damaged) = found.damaged.first() {
        bail!(
            "Can't tell who owns {issue}: damaged foreman in {}: {}, so nothing was started.",
            damaged.dir.display(),
            damaged.error
        );
    }
    Ok(())
}

pub fn claim_for_foreman(
    mux: &dyn Multiplexer,
    store: &BotStore,
    loop_id: &str,
    item: &str,
) -> Result<Claim> {
    if item.starts_with("ci:") || item.starts_with("alert:") {
        return Ok(Claim { _lock: None });
    }
    let issue: IssueRef = item.parse()?;
    let lock = bot_start::lock_starts(&store.start_lock_file(), FOREMAN_LOCK_ATTEMPTS)?;
    check_free(mux, store, loop_id, &issue, bot_start::unix_now())?;
    Ok(Claim { _lock: Some(lock) })
}

#[cfg(test)]
#[path = "issue_owner_tests.rs"]
mod tests;
