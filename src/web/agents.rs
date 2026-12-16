use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::Serialize;

use crate::agent_display::{extract_project_name, extract_worktree_name};
use crate::agent_staleness::is_stale;
use crate::command::agent_scope::retain_workmux_agents;
use crate::command::capture::capture_output;
use crate::config::Config;
use crate::dialog::{self, Dialog};
use crate::multiplexer::{
    AgentPane, AgentStatus, Multiplexer, create_backend, detect_backend_strict,
};
use crate::remote;
use crate::state::StateStore;

#[derive(Serialize, Clone)]
pub struct AgentListResponse {
    pub generated_at: u64,
    pub agents: Vec<AgentCard>,
}

#[derive(Serialize, Clone)]
pub struct AgentCard {
    pub pane_id: String,
    pub project: String,
    pub worktree: String,
    pub session: String,
    pub window_name: String,
    pub agent_kind: Option<String>,
    pub status: &'static str,
    pub stale: bool,
    pub elapsed_secs: Option<u64>,
    pub title: Option<String>,
    pub waiting_reason: Option<String>,
    pub codemaxxing: bool,
    pub remote_name: Option<String>,
    pub can_send_keys: bool,
}

#[derive(Serialize, Clone)]
pub struct AgentOutputResponse {
    pub pane_id: String,
    pub status: &'static str,
    pub waiting_reason: Option<String>,
    pub output: String,
    pub dialog: Option<DialogInfo>,
}

#[derive(Serialize, Clone)]
pub struct DialogInfo {
    pub question: String,
    pub detail: Vec<String>,
    pub yes_key: String,
}

impl From<Dialog> for DialogInfo {
    fn from(dialog: Dialog) -> Self {
        Self {
            question: dialog.question,
            detail: dialog.detail,
            yes_key: dialog.yes_key,
        }
    }
}

impl AgentListResponse {
    pub fn without_clock(&self) -> Self {
        let mut list = self.clone();
        list.generated_at = 0;
        list.agents.iter_mut().for_each(|a| a.elapsed_secs = None);
        list
    }
}

pub trait AgentSource: Send + Sync {
    fn list(&self) -> Result<AgentListResponse>;

    fn output(&self, pane_id: &str, lines: u16) -> Result<Option<AgentOutputResponse>>;
}

pub struct LiveAgents {
    config: Config,
}

impl LiveAgents {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    fn load(&self, mux: &dyn Multiplexer) -> Result<Vec<AgentPane>> {
        let mut report = StateStore::open_read_only()?.load_reconciled_agent_report(mux)?;
        let mut agents = std::mem::take(&mut report.agents);
        retain_workmux_agents(&self.config, mux, &mut agents);
        dialog::overlay(&mut agents, mux);

        let mut records = remote::cache::all();
        records.retain(|record| !record.cleanup_pending());
        let observations = remote::agents::observations(&self.config, &records, true);
        agents.extend(remote::agents::rows(
            &records,
            &report.remote_agents,
            &observations,
            &remote::agents::hosts(&self.config),
            now_secs(),
        ));
        Ok(agents)
    }
}

impl AgentSource for LiveAgents {
    fn list(&self) -> Result<AgentListResponse> {
        let mux = create_backend(detect_backend_strict()?);
        let agents = self.load(mux.as_ref())?;
        let now = now_secs();
        Ok(AgentListResponse {
            generated_at: now,
            agents: cards(&agents, &self.config, now),
        })
    }

    fn output(&self, pane_id: &str, lines: u16) -> Result<Option<AgentOutputResponse>> {
        let mux = create_backend(detect_backend_strict()?);
        let agents = self.load(mux.as_ref())?;
        let Some(agent) = listed(&agents, pane_id) else {
            return Ok(None);
        };
        let output = capture_output(mux.as_ref(), pane_id, lines)?;
        Ok(Some(AgentOutputResponse {
            pane_id: agent.pane_id.clone(),
            status: status_name(agent.status),
            waiting_reason: agent.waiting_reason.clone(),
            output: collapse_blank_runs(&output, self.config.web.max_blank_lines()),
            dialog: dialog::read(mux.as_ref(), agent).map(DialogInfo::from),
        }))
    }
}

fn listed<'a>(agents: &'a [AgentPane], pane_id: &str) -> Option<&'a AgentPane> {
    agents.iter().find(|agent| agent.pane_id == pane_id)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn status_name(status: Option<AgentStatus>) -> &'static str {
    match status {
        Some(AgentStatus::Working) => "working",
        Some(AgentStatus::Waiting) => "waiting",
        Some(AgentStatus::Check) => "check",
        Some(AgentStatus::Done) => "done",
        None => "unknown",
    }
}

fn priority(status: Option<AgentStatus>, stale: bool) -> u8 {
    if stale {
        return 4;
    }
    match status {
        Some(AgentStatus::Waiting | AgentStatus::Check) => 0,
        Some(AgentStatus::Done) => 1,
        Some(AgentStatus::Working) => 2,
        None => 3,
    }
}

fn numeric_pane_order(pane_id: &str) -> (u64, &str) {
    let number = pane_id.strip_prefix('%').unwrap_or(pane_id).parse();
    (number.unwrap_or(u64::MAX), pane_id)
}

fn cards(agents: &[AgentPane], config: &Config, now: u64) -> Vec<AgentCard> {
    let stale_after = config.stale_after_secs();
    let mut keyed: Vec<_> = agents
        .iter()
        .map(|agent| {
            let stale = is_stale(
                agent.activity_ts(),
                agent.status,
                now,
                stale_after,
                false,
                false,
            );
            let age = agent
                .activity_ts()
                .map_or(u64::MAX, |ts| now.saturating_sub(ts));
            let key = (
                priority(agent.status, stale),
                age,
                numeric_pane_order(&agent.pane_id),
            );
            (key, card(agent, config, stale, now))
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|(_, card)| card).collect()
}

fn card(agent: &AgentPane, config: &Config, stale: bool, now: u64) -> AgentCard {
    let (project, worktree) = match &agent.remote {
        Some(remote) => (
            remote
                .project_root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            remote.handle.clone(),
        ),
        None => (
            extract_project_name(&agent.path),
            extract_worktree_name(
                &agent.session,
                &agent.window_name,
                config.window_prefix(),
                &agent.path,
            )
            .0,
        ),
    };
    AgentCard {
        pane_id: agent.pane_id.clone(),
        project,
        worktree,
        session: agent.session.clone(),
        window_name: agent.window_name.clone(),
        agent_kind: agent.agent_kind.clone(),
        status: status_name(agent.status),
        stale,
        elapsed_secs: agent.status_ts.map(|ts| now.saturating_sub(ts)),
        title: agent.pane_title.clone(),
        waiting_reason: agent.waiting_reason.clone(),
        codemaxxing: agent.codemaxxing,
        remote_name: agent.remote.as_ref().map(|r| r.at.remote.clone()),
        can_send_keys: agent.remote.as_ref().is_none_or(|r| r.attached),
    }
}

fn collapse_blank_runs(text: &str, max_run: usize) -> String {
    let mut blanks = 0;
    let mut kept = String::with_capacity(text.len());
    for line in text.lines() {
        blanks = if line.trim().is_empty() {
            blanks + 1
        } else {
            0
        };
        if blanks <= max_run {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(pane_id: &str, status: Option<&str>, ts: u64) -> AgentPane {
        serde_json::from_value(serde_json::json!({
            "session": "main",
            "window_name": "wm-feature",
            "pane_id": pane_id,
            "path": "/code/app__worktrees/feature",
            "status": status,
            "status_ts": ts,
        }))
        .unwrap()
    }

    #[test]
    fn sorts_waiting_first_then_recency_then_pane_id() {
        let now = 100_000;
        let agents = [
            agent("%1", None, 0),
            agent("%2", None, now),
            agent("%3", Some("working"), now),
            agent("%4", Some("done"), now),
            agent("%5", Some("waiting"), now - 50),
            agent("%10", Some("check"), now - 5),
            agent("%9", Some("waiting"), now - 5),
        ];

        let ids: Vec<_> = cards(&agents, &Config::default(), now)
            .into_iter()
            .map(|c| c.pane_id)
            .collect();

        assert_eq!(ids, ["%9", "%10", "%5", "%4", "%3", "%2", "%1"]);
    }

    #[test]
    fn only_listed_panes_are_readable() {
        let agents = [agent("%1", Some("working"), 0)];

        assert!(listed(&agents, "%1").is_some());
        assert!(listed(&agents, "%2").is_none());
    }

    #[test]
    fn clock_alone_does_not_change_the_list_version() {
        let version = |now| {
            let list = AgentListResponse {
                generated_at: now,
                agents: cards(&[agent("%1", Some("working"), 90)], &Config::default(), now),
            };
            serde_json::to_string(&list.without_clock()).unwrap()
        };

        assert_eq!(version(100), version(160));
    }

    #[test]
    fn card_names_the_project_and_worktree() {
        let card = &cards(&[agent("%1", Some("working"), 90)], &Config::default(), 100)[0];

        assert_eq!(
            (card.project.as_str(), card.worktree.as_str()),
            ("app", "feature")
        );
        assert_eq!((card.status, card.elapsed_secs), ("working", Some(10)));
        assert!(card.can_send_keys);
    }

    #[test]
    fn collapses_long_blank_runs() {
        assert_eq!(collapse_blank_runs("a\n\n\n\n\n  \nb\n", 2), "a\n\n\nb\n");
    }
}
