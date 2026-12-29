use serde::Serialize;

use crate::command::foreman_policy::sleeping;
use crate::command::foreman_store::{Record, State};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ForemanState {
    Running,
    Paused,
    OutsideWindow,
    PausedByPolicy {
        #[serde(rename = "paused_until")]
        until: String,
    },
    Stopping,
    Stopped,
    Dead,
}

impl std::fmt::Display for ForemanState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Running => f.write_str("running"),
            Self::Paused => f.write_str("paused"),
            Self::OutsideWindow => f.write_str("outside window"),
            Self::PausedByPolicy { until } => write!(f, "paused by policy until {until}"),
            Self::Stopping => f.write_str("stopping"),
            Self::Stopped => f.write_str("stopped"),
            Self::Dead => f.write_str("dead"),
        }
    }
}

pub fn state(record: &Record, loop_alive: bool) -> ForemanState {
    match record.state {
        State::Stopped if loop_alive => return ForemanState::Stopping,
        State::Stopped => return ForemanState::Stopped,
        _ if !loop_alive => return ForemanState::Dead,
        State::Paused => return ForemanState::Paused,
        State::Running => {}
    }
    if let Some(pause) = record.paused_until.as_ref().filter(|pause| sleeping(pause)) {
        return ForemanState::PausedByPolicy {
            until: pause.until.clone(),
        };
    }
    match record.logged_window_opening {
        Some(_) => ForemanState::OutsideWindow,
        None => ForemanState::Running,
    }
}
