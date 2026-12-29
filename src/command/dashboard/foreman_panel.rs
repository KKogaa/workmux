use std::path::PathBuf;

use anyhow::Result;

use crate::command::foreman;
use crate::command::foreman_state::ForemanState;
use crate::command::foreman_store::Store;

#[derive(Clone)]
pub struct ForemanTarget {
    pub repo: PathBuf,
    #[cfg_attr(not(test), expect(dead_code))]
    pub name: String,
    pub store: Store,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForemanJob {
    Start { objective: Option<String> },
    Pause,
    Resume,
    Stop,
    Unpark(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    Start,
    Pause,
    Resume,
    Stop,
}

pub type ForemanResult = Result<String, String>;

pub type ForemanPerform = fn(&ForemanJob, &ForemanTarget) -> Result<String>;

pub fn offers_for(state: &ForemanState) -> Vec<Offer> {
    match state {
        ForemanState::Running | ForemanState::OutsideWindow => vec![Offer::Pause, Offer::Stop],
        ForemanState::PausedByPolicy { .. } => vec![Offer::Pause, Offer::Resume, Offer::Stop],
        ForemanState::Paused => vec![Offer::Resume, Offer::Stop],
        ForemanState::Stopping => Vec::new(),
        ForemanState::Stopped | ForemanState::Dead => vec![Offer::Start],
    }
}

pub fn perform(job: &ForemanJob, target: &ForemanTarget) -> Result<String> {
    let ForemanTarget { repo, store, .. } = target;
    match job {
        ForemanJob::Start { objective } => foreman::run_start(store, repo, objective.clone()),
        ForemanJob::Pause => foreman::pause(store),
        ForemanJob::Resume => foreman::resume(store),
        ForemanJob::Stop => foreman::request_stop(store).map(|()| "foreman stopping".to_string()),
        ForemanJob::Unpark(item) => foreman::unpark_item(store, repo, item),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_offers_its_own_controls() {
        let until = || ForemanState::PausedByPolicy {
            until: "9999-01-01T00:00:00Z".into(),
        };
        assert_eq!(
            offers_for(&ForemanState::Running),
            [Offer::Pause, Offer::Stop]
        );
        assert_eq!(
            offers_for(&ForemanState::OutsideWindow),
            [Offer::Pause, Offer::Stop]
        );
        assert_eq!(
            offers_for(&until()),
            [Offer::Pause, Offer::Resume, Offer::Stop]
        );
        assert_eq!(
            offers_for(&ForemanState::Paused),
            [Offer::Resume, Offer::Stop]
        );
        assert_eq!(offers_for(&ForemanState::Stopping), []);
        assert_eq!(offers_for(&ForemanState::Stopped), [Offer::Start]);
        assert_eq!(offers_for(&ForemanState::Dead), [Offer::Start]);
    }
}
