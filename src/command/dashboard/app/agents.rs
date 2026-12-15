//! Agent list management, navigation, sorting, filtering, and display helpers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::style::Style;

use crate::dialog::{self, Dialog};
use crate::github::{CheckSummary, PrSummary};
use crate::multiplexer::{AgentPane, AgentStatus, RemoteAgent};

use super::DashboardTab;

use super::super::agent;
use super::super::ansi;
use super::super::grouping;
use super::super::orchestrator_list::{ListChoice, OrchestratorEntry, OrchestratorList};
use super::super::settings::save_hide_stale;
use super::super::sort::SortMode;
use super::super::spinner::SPINNER_FRAMES;
use super::App;
use crate::command::orchestrator::is_shell_command;
use crate::command::orchestrator_lifecycle;
use crate::state::StateStore;

fn kill_needs_confirm(status: Option<AgentStatus>, is_orchestrator: bool) -> bool {
    is_orchestrator || status == Some(AgentStatus::Working)
}

/// The orchestrator pane `n` will select and type into.
#[derive(Clone)]
pub struct PendingOrchestrator {
    pane_id: String,
    seen_command: Option<String>,
}

pub struct PendingApprove {
    pub pane_id: String,
    pub agent_kind: Option<String>,
    pub kind: PendingKind,
}

pub enum PendingKind {
    Text {
        reason: String,
        text: String,
    },
    Dialog(Dialog),
    MergePr {
        number: u32,
        title: String,
        text: String,
    },
}

impl PendingApprove {
    fn new(agent: &AgentPane, kind: PendingKind) -> Self {
        Self {
            pane_id: agent.pane_id.clone(),
            agent_kind: agent.agent_kind.clone(),
            kind,
        }
    }
}

fn approval_request(
    agent: &AgentPane,
    dialog: Option<Dialog>,
    was_dialog: bool,
    text: &str,
) -> Result<PendingApprove, &'static str> {
    if let Some(dialog) = dialog {
        return Ok(PendingApprove::new(agent, PendingKind::Dialog(dialog)));
    }
    if was_dialog {
        return Err("Nothing to approve: the dialog is gone");
    }
    match (agent.status, agent.waiting_reason.as_deref()) {
        (Some(AgentStatus::Waiting), Some(reason)) => Ok(PendingApprove::new(
            agent,
            PendingKind::Text {
                reason: reason.to_string(),
                text: text.to_string(),
            },
        )),
        (Some(AgentStatus::Waiting), None) => {
            Err("Waiting on a dialog, not an approval; press i to answer it")
        }
        _ => Err("Nothing to approve: the agent is not waiting for approval"),
    }
}

fn merge_request(
    agent: &AgentPane,
    pr: Option<&PrSummary>,
    dialog_open: bool,
    text: &str,
) -> Result<PendingApprove, &'static str> {
    if agent.remote.is_some() {
        return Err("Merge PR is not available for remote agents");
    }
    match (agent.status, agent.waiting_reason.as_deref()) {
        _ if dialog_open => return Err("A dialog is open; press i to answer it"),
        (Some(AgentStatus::Waiting), None) => {
            return Err("A dialog is open; press i to answer it");
        }
        (Some(AgentStatus::Done | AgentStatus::Waiting), _) => {}
        _ => return Err("Nothing to merge: the agent is not done or waiting"),
    }
    let Some(pr) = pr.filter(|pr| pr.state == "OPEN") else {
        return Err("No open PR for this branch");
    };
    Ok(PendingApprove::new(
        agent,
        PendingKind::MergePr {
            number: pr.number,
            title: pr.title.clone(),
            text: text.to_string(),
        },
    ))
}

/// Selected agent pane target for multiplexer operations.
pub(crate) struct PaneTarget {
    pub pane_id: String,
    pub window_name: String,
}

impl App {
    /// Apply name and stale filters to the cached agent list, sort, and restore selection.
    /// This is fast (in-memory only) and safe to call on every filter keystroke.
    pub fn apply_filters(&mut self) {
        self.agents = self.all_agents.clone();

        // Apply name filter if active
        if !self.filter_text.is_empty() {
            let filter_lower = self.filter_text.to_lowercase();
            let mut agents = std::mem::take(&mut self.agents);
            agents.retain(|agent| self.matches_name(agent, &filter_lower));
            self.agents = agents;
        }

        // Filter out stale agents if hide_stale is enabled
        let mut agents = std::mem::take(&mut self.agents);
        agents.retain(|agent| !self.is_hidden_stale(agent));
        self.agents = agents;

        self.sort_agents();
        self.group_agents();

        // Restore selection by pane_id to follow the item across reorders
        if let Some(ref pane_id) = self.selected_pane_id {
            if let Some(new_idx) = self.agents.iter().position(|a| &a.pane_id == pane_id) {
                self.table_state.select(Some(new_idx));
            } else {
                self.selected_pane_id = None;
                if self.agents.is_empty() {
                    self.table_state.select(None);
                } else if let Some(selected) = self.table_state.selected() {
                    if selected >= self.agents.len() {
                        self.table_state.select(Some(self.agents.len() - 1));
                    }
                    if let Some(idx) = self.table_state.selected() {
                        self.selected_pane_id = self.agents.get(idx).map(|a| a.pane_id.clone());
                    }
                }
            }
        } else if let Some(selected) = self.table_state.selected() {
            if selected >= self.agents.len() {
                self.table_state.select(if self.agents.is_empty() {
                    None
                } else {
                    Some(self.agents.len() - 1)
                });
            }
            if let Some(idx) = self.table_state.selected() {
                self.selected_pane_id = self.agents.get(idx).map(|a| a.pane_id.clone());
            }
        }

        // Fallback: if nothing is selected but agents exist, select the first one.
        // This handles the case where filtering produced zero matches (clearing selection)
        // and then results reappear.
        if self.selected_pane_id.is_none()
            && self.table_state.selected().is_none()
            && !self.agents.is_empty()
        {
            self.table_state.select(Some(0));
            self.selected_pane_id = self.agents.first().map(|a| a.pane_id.clone());
        }

        self.update_preview();
    }

    fn is_hidden_stale(&self, agent: &AgentPane) -> bool {
        self.hide_stale && self.is_stale(agent)
    }

    fn matches_name(&self, agent: &AgentPane, filter_lower: &str) -> bool {
        let project = Self::extract_project_name(agent).to_lowercase();
        let (worktree, _) = agent::extract_worktree_name(
            &agent.session,
            &agent.window_name,
            self.config.window_prefix(),
            &agent.path,
        );
        let worktree = match &agent.remote {
            Some(remote) => crate::remote::agents::label(&worktree, &remote.at.remote),
            None => worktree,
        };
        project.contains(filter_lower) || worktree.to_lowercase().contains(filter_lower)
    }

    /// Put each orchestrator's agents below it, keeping the sort order inside
    /// each group.
    fn group_agents(&mut self) {
        let filter_lower = self.filter_text.to_lowercase();
        let visible = std::mem::take(&mut self.agents);
        let (agents, layout) = grouping::group(
            visible,
            &self.orchestrator_candidates,
            &self.orchestrator_windows,
            |window, header| {
                let in_scope = !self.session_only
                    || self.launch_session.as_deref() == Some(window.session.as_str());
                let named = filter_lower.is_empty()
                    || window.name.to_lowercase().contains(&filter_lower)
                    || header.is_some_and(|agent| self.matches_name(agent, &filter_lower));
                in_scope && named && !header.is_some_and(|agent| self.is_hidden_stale(agent))
            },
        );
        self.agents = agents;
        self.layout = layout;
    }

    /// Parse pane_id to a number for proper ordering.
    /// Handles tmux format (%0, %10) and numeric formats (WezTerm, kitty).
    /// Uses u64 since kitty pane IDs can exceed u32 range.
    fn parse_pane_id(pane_id: &str) -> u64 {
        pane_id
            .strip_prefix('%')
            .unwrap_or(pane_id)
            .parse()
            .unwrap_or(u64::MAX)
    }

    /// Sort agents based on the current sort mode
    fn sort_agents(&mut self) {
        let stale_threshold = self.stale_threshold_secs;
        let sleeping = &self.sleeping_pane_ids;
        let interrupted = &self.interrupted_pane_ids;

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        // Helper closure to get status priority (lower = higher priority)
        let get_priority = |agent: &AgentPane| -> u8 {
            let is_stale = crate::agent_staleness::is_stale(
                agent.activity_ts(),
                agent.status,
                now,
                stale_threshold,
                sleeping.contains(&agent.pane_id),
                interrupted.contains(&agent.pane_id),
            );

            if is_stale {
                return 4; // Stale: lowest priority
            }

            match agent.status {
                Some(AgentStatus::Waiting) => 0, // Waiting: needs input
                Some(AgentStatus::Check) => 0,
                Some(AgentStatus::Done) => 1,    // Done: needs review
                Some(AgentStatus::Working) => 2, // Working: no action needed
                None => 3,                       // Unknown/other: lowest priority
            }
        };

        // Helper closure to get activity age (lower = more recent)
        let get_activity_age = |agent: &AgentPane| -> u64 {
            agent
                .activity_ts()
                .map(|ts| now.saturating_sub(ts))
                .unwrap_or(u64::MAX)
        };

        // Helper closure to get numeric pane_id for stable ordering
        let pane_num = |agent: &AgentPane| Self::parse_pane_id(&agent.pane_id);

        // Use sort_by_cached_key for better performance (calls key fn O(N) times vs O(N log N))
        // Include pane_id as final tiebreaker for stable ordering within groups
        match self.sort_mode {
            SortMode::Priority => {
                // Sort by priority, then by elapsed time (most recent first), then by pane_id
                self.agents
                    .sort_by_cached_key(|a| (get_priority(a), get_activity_age(a), pane_num(a)));
            }
            SortMode::Project => {
                // Sort by project name first, then by status priority within each project
                self.agents.sort_by_cached_key(|a| {
                    (Self::extract_project_name(a), get_priority(a), pane_num(a))
                });
            }
            SortMode::Recency => {
                self.agents
                    .sort_by_cached_key(|a| (get_activity_age(a), pane_num(a)));
            }
            SortMode::Natural => {
                self.agents.sort_by_cached_key(pane_num);
            }
        }
    }

    pub fn cycle_sort_mode(&mut self) {
        self.sort_mode = self.sort_mode.next();
        self.sort_mode.save();
        self.apply_filters();
    }

    /// Toggle hiding stale agents
    pub fn toggle_stale_filter(&mut self) {
        self.hide_stale = !self.hide_stale;
        save_hide_stale(self.hide_stale);
        self.refresh();
    }

    pub fn select_agent(&mut self, index: usize) {
        if index >= self.agents.len() {
            return;
        }
        self.table_state.select(Some(index));
        self.selected_pane_id = self.agents.get(index).map(|agent| agent.pane_id.clone());
        self.update_preview();
    }

    pub fn next(&mut self) {
        if self.agents.is_empty() {
            return;
        }
        let i = match self.table_state.selected() {
            Some(i) => {
                if i >= self.agents.len() - 1 {
                    0
                } else {
                    i + 1
                }
            }
            None => 0,
        };
        self.select_agent(i);
    }

    pub fn previous(&mut self) {
        if self.agents.is_empty() {
            return;
        }
        let i = match self.table_state.selected() {
            Some(i) => {
                if i == 0 {
                    self.agents.len() - 1
                } else {
                    i - 1
                }
            }
            None => 0,
        };
        self.select_agent(i);
    }

    /// The selected remote agent, when no local pane relays it.
    pub(crate) fn selected_detached(&self) -> Option<RemoteAgent> {
        let agent = self.agents.get(self.table_state.selected()?)?;
        if !crate::remote::agents::is_detached(agent) {
            return None;
        }
        agent.remote.clone()
    }

    /// Open a background window relaying a detached remote agent, reporting failure.
    pub(crate) fn open_detached(&mut self, remote: &RemoteAgent) {
        match crate::remote::agents::open_window(remote, false) {
            Ok(()) => self.refresh(),
            Err(err) => {
                self.status_message = Some((
                    format!("open {}: {err:#}", remote.handle),
                    std::time::Instant::now(),
                ));
            }
        }
    }

    /// Tell the user a pane action does not reach a detached remote agent.
    pub(crate) fn report_detached(&mut self, remote: &RemoteAgent) {
        self.status_message = Some((
            format!(
                "{} is not attached here; Enter attaches it",
                crate::remote::agents::label(&remote.handle, &remote.at.remote)
            ),
            std::time::Instant::now(),
        ));
    }

    pub(crate) fn selected_agent_target(&self) -> Option<PaneTarget> {
        let selected = self.table_state.selected()?;
        let agent = self.agents.get(selected)?;
        Some(PaneTarget {
            pane_id: agent.pane_id.clone(),
            window_name: agent.window_name.clone(),
        })
    }

    pub(crate) fn send_keys_to_selected_agent(&mut self, keys: &str) {
        let Some(target) = self.selected_agent_target() else {
            return;
        };

        if self.mux.requires_focus_for_input() {
            let _ = self
                .mux
                .switch_to_pane(&target.pane_id, Some(&target.window_name));
        }

        let _ = self
            .mux
            .send_keys_to_agent(&target.pane_id, keys, self.config.agent.as_deref());
    }

    fn selected_agent(&self) -> Option<&AgentPane> {
        self.table_state
            .selected()
            .and_then(|selected| self.agents.get(selected))
    }

    fn hint(&mut self, message: impl Into<String>) {
        self.status_message = Some((message.into(), std::time::Instant::now()));
    }

    fn confirm_or_hint(&mut self, request: Result<PendingApprove, &'static str>) {
        match request {
            Ok(pending) => self.pending_approve = Some(pending),
            Err(hint) => self.hint(hint),
        }
    }

    /// Ask for confirmation to approve the selected waiting agent, or say why
    /// there is nothing to approve.
    pub fn approve_selected(&mut self) {
        let Some(agent) = self.selected_agent() else {
            return;
        };
        let request = approval_request(
            agent,
            dialog::read(self.mux.as_ref(), agent),
            self.dialog_panes.contains(&agent.pane_id),
            self.config.approval.approve_text(),
        );
        self.confirm_or_hint(request);
    }

    pub fn merge_pr_selected(&mut self) {
        let Some(agent) = self.selected_agent() else {
            return;
        };
        let dialog_open = self.dialog_panes.contains(&agent.pane_id)
            || dialog::read(self.mux.as_ref(), agent).is_some();
        let request = merge_request(
            agent,
            self.get_pr_for_agent(agent),
            dialog_open,
            self.config.approval.merge_text(),
        );
        self.confirm_or_hint(request);
    }

    pub fn selected_agent_can_approve(&self) -> bool {
        self.selected_agent().is_some_and(|agent| {
            (agent.status == Some(AgentStatus::Waiting) && agent.waiting_reason.is_some())
                || self.preview_shows_dialog(agent)
        })
    }

    pub fn selected_agent_can_merge(&self) -> bool {
        self.selected_agent().is_some_and(|agent| {
            merge_request(
                agent,
                self.get_pr_for_agent(agent),
                self.dialog_panes.contains(&agent.pane_id) || self.preview_shows_dialog(agent),
                self.config.approval.merge_text(),
            )
            .is_ok()
        })
    }

    fn preview_shows_dialog(&self, agent: &AgentPane) -> bool {
        self.preview_pane_id.as_deref() == Some(agent.pane_id.as_str())
            && dialog::supports(agent)
            && self.preview.as_deref().and_then(dialog::parse).is_some()
    }

    pub fn confirm_approve(&mut self) {
        let Some(pending) = self.pending_approve.take() else {
            return;
        };
        let Some(agent) = self
            .agents
            .iter()
            .find(|agent| agent.pane_id == pending.pane_id)
        else {
            self.hint("Not sent: the agent is gone");
            return;
        };
        let dialog = dialog::read(self.mux.as_ref(), agent);
        let sent = match &pending.kind {
            PendingKind::Dialog(confirmed) => {
                if dialog.as_ref() != Some(confirmed) {
                    self.hint("Not sent: the dialog changed or closed");
                    return;
                }
                self.mux.send_key(&pending.pane_id, &confirmed.yes_key)
            }
            PendingKind::Text { text, .. } => {
                if dialog.is_some()
                    || agent.status != Some(AgentStatus::Waiting)
                    || agent.waiting_reason.is_none()
                {
                    self.hint("Not sent: the agent is no longer waiting");
                    return;
                }
                self.mux
                    .send_prompt_to_agent(&pending.pane_id, text, pending.agent_kind.as_deref())
            }
            PendingKind::MergePr { number, text, .. } => {
                let still_applies = merge_request(
                    agent,
                    self.get_pr_for_agent(agent)
                        .filter(|pr| pr.number == *number),
                    dialog.is_some() || self.dialog_panes.contains(&pending.pane_id),
                    text,
                );
                if let Err(reason) = still_applies {
                    self.hint(format!("Not sent: {reason}"));
                    return;
                }
                self.mux
                    .send_prompt_to_agent(&pending.pane_id, text, pending.agent_kind.as_deref())
            }
        };
        if let Err(error) = sent {
            self.hint(format!("Failed to send: {error}"));
        }
    }

    /// Whether the selected row is an orchestrator's header row.
    pub fn selected_is_orchestrator(&self) -> bool {
        self.selected_agent()
            .is_some_and(|agent| self.layout.headers.contains(&agent.pane_id))
    }

    /// Kill the selected agent's pane, or the whole window of an orchestrator.
    /// Shows a confirmation popup for orchestrators and working agents.
    pub fn kill_selected(&mut self) {
        let is_orchestrator = self.selected_is_orchestrator();
        let Some(agent) = self.selected_agent() else {
            return;
        };
        let pane_id = agent.pane_id.clone();
        if kill_needs_confirm(agent.status, is_orchestrator) {
            self.pending_kill_pane_id = Some(pane_id);
        } else {
            self.do_kill(&pane_id);
        }
    }

    /// Execute the pending kill confirmation.
    pub fn confirm_kill(&mut self) {
        if let Some(pane_id) = self.pending_kill_pane_id.take() {
            self.do_kill(&pane_id);
        }
    }

    /// Kill a pane and remove it from the agent list.
    fn do_kill(&mut self, pane_id: &str) {
        if self.layout.headers.contains(pane_id) {
            match self.kill_orchestrator(pane_id) {
                Ok(_) => self.refresh_after_kill(),
                Err(error) => self.hint(format!("Failed to kill orchestrator: {error:#}")),
            }
            return;
        }
        if let Some(agent) = self.all_agents.iter().find(|a| a.pane_id == pane_id)
            && agent.remote.is_none()
        {
            crate::costs::record_run_end_best_effort(
                &agent.path,
                agent.status.map(AgentStatus::name),
            );
        }
        let _ = self.mux.kill_pane(pane_id);

        // Remove from local lists immediately for responsive UI
        self.forget_panes(&[pane_id.to_string()]);
        self.refresh_after_kill();
    }

    /// Kill the orchestrators idle for longer than `orchestrator.prune_after`.
    pub(super) fn prune_idle_orchestrators(&mut self, now: u64) {
        let Some(prune_after) = self.config.orchestrator.prune_after() else {
            return;
        };
        let ids = self.mux.orchestrator_window_ids();
        // Without the window-to-orchestrator map (non-tmux backends) a busy
        // worker can't be tied to its orchestrator, so nothing is pruned.
        if ids.is_empty() {
            return;
        }
        let base = self.config.orchestrator.window_name();
        let candidates = |active_pane: Option<&str>| -> Vec<String> {
            orchestrator_lifecycle::prune_candidates(
                &self.all_agents,
                &ids,
                base,
                now,
                prune_after,
                active_pane,
            )
            .into_iter()
            .map(|agent| agent.pane_id.clone())
            .collect()
        };
        if candidates(None).is_empty() {
            return;
        }
        let active_pane = self.mux.active_pane_id();
        for pane_id in candidates(active_pane.as_deref()) {
            match self.kill_orchestrator(&pane_id) {
                Ok(window) => self.hint(format!("Pruned idle orchestrator {window}")),
                Err(error) => self.hint(format!("Failed to prune orchestrator: {error:#}")),
            }
        }
    }

    /// Close an orchestrator window and drop its rows, returning its name.
    fn kill_orchestrator(&mut self, pane_id: &str) -> anyhow::Result<String> {
        let panes: Vec<String> = self
            .orchestrator_windows
            .iter()
            .find(|window| window.panes.iter().any(|pane| pane == pane_id))
            .map(|window| window.panes.clone())
            .unwrap_or_else(|| vec![pane_id.to_string()]);
        let window = orchestrator_lifecycle::kill(self.mux.as_ref(), &StateStore::new()?, pane_id)?;
        self.forget_panes(&panes);
        Ok(window)
    }

    fn forget_panes(&mut self, panes: &[String]) {
        self.all_agents.retain(|a| !panes.contains(&a.pane_id));
        self.orchestrator_candidates
            .retain(|a| !panes.contains(&a.pane_id));
        for window in &mut self.orchestrator_windows {
            window.panes.retain(|pane| !panes.contains(pane));
        }
        self.orchestrator_windows
            .retain(|window| !window.panes.is_empty());
    }

    fn refresh_after_kill(&mut self) {
        // Force preview refresh for new selection
        self.preview_pane_id = None;
        self.apply_filters();
    }

    /// Send a key to the selected agent's pane
    pub fn send_key_to_selected(&self, key: &str) {
        if let Some(selected) = self.table_state.selected()
            && let Some(agent) = self.agents.get(selected)
        {
            let _ = self.mux.send_key(&agent.pane_id, key);
        }
    }

    /// Paste text to the selected agent's pane.
    pub fn paste_text_to_selected(&self, text: &str) {
        if let Some(selected) = self.table_state.selected()
            && let Some(agent) = self.agents.get(selected)
        {
            let _ = self.mux.paste_text(&agent.pane_id, text);
        }
    }

    pub fn format_duration(&self, secs: u64) -> String {
        agent::format_duration(secs)
    }

    pub fn is_stale(&self, agent: &AgentPane) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        crate::agent_staleness::is_stale(
            agent.activity_ts(),
            agent.status,
            now,
            self.stale_threshold_secs,
            self.sleeping_pane_ids.contains(&agent.pane_id),
            self.interrupted_pane_ids.contains(&agent.pane_id),
        )
    }

    pub fn get_elapsed(&self, agent: &AgentPane) -> Option<u64> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        agent::elapsed_secs(agent.status_ts, now)
    }

    pub fn get_status_display(&self, agent: &AgentPane) -> Vec<(String, Style)> {
        let is_stale = self.is_stale(agent);

        let idle = orchestrator_lifecycle::is_idle(agent, self.config.orchestrator.window_name());

        // Map status enum to icon and color
        let (icon, base_color, is_working) = match agent.status {
            _ if idle => (self.config.status_icons.idle(), self.palette.dimmed, false),
            Some(AgentStatus::Working) => {
                (self.config.status_icons.working(), self.palette.info, true)
            }
            Some(AgentStatus::Waiting) => (
                self.config.status_icons.waiting(),
                self.palette.accent,
                false,
            ),
            Some(AgentStatus::Check) => (
                self.config.status_icons.check(),
                self.palette.warning,
                false,
            ),
            Some(AgentStatus::Done) => {
                (self.config.status_icons.done(), self.palette.success, false)
            }
            None => ("", self.palette.text, false),
        };

        let base_style = Style::default().fg(base_color);
        let mut spans = ansi::parse_tmux_styles(icon, base_style);
        let disconnected = agent
            .remote
            .as_ref()
            .is_some_and(|remote| !remote.connected);

        if disconnected {
            // The last status the remote reported, which may have moved on.
            let dimmed = Style::default().fg(self.palette.dimmed);
            for span in &mut spans {
                span.1 = dimmed;
            }
        } else if is_stale {
            // Override all styling for stale agents
            let dimmed = Style::default().fg(self.palette.dimmed);
            for span in &mut spans {
                span.1 = dimmed;
            }
            spans.push((" \u{f051b}".to_string(), dimmed));
        } else if is_working {
            // Add animated spinner when agent is working
            let spinner = SPINNER_FRAMES[self.spinner_frame as usize];
            spans.push((format!(" {}", spinner), base_style));
        }

        spans
    }

    /// Extract the worktree name from an agent.
    /// Returns (worktree_name, is_main) where is_main indicates if this is the main worktree.
    pub fn extract_worktree_name(&self, agent_pane: &AgentPane) -> (String, bool) {
        let (name, is_main) = agent::extract_worktree_name(
            &agent_pane.session,
            &agent_pane.window_name,
            self.config.window_prefix(),
            &agent_pane.path,
        );
        match &agent_pane.remote {
            Some(remote) => (
                crate::remote::agents::label(&name, &remote.at.remote),
                is_main,
            ),
            None => (name, is_main),
        }
    }

    pub fn extract_project_name(agent_pane: &AgentPane) -> String {
        agent::extract_project_name(&agent_pane.path)
    }

    /// Get PR info for an agent by looking up its branch in PR statuses
    pub fn get_pr_for_agent(&self, agent: &AgentPane) -> Option<&PrSummary> {
        let repo_root = self.repo_keys.get(&agent.path)?;
        let git_status = self.git_statuses.get(&agent.path)?;
        let branch = git_status.branch.as_ref()?;
        // Don't show PRs for main/master - you merge INTO main, not FROM it
        if branch == "main" || branch == "master" {
            return None;
        }
        self.pr_statuses.get(repo_root)?.get(branch)
    }

    pub fn get_checks_for_agent(&self, agent: &AgentPane) -> Option<&CheckSummary> {
        let repo_root = self.repo_keys.get(&agent.path)?;
        let branch = self.git_statuses.get(&agent.path)?.branch.as_ref()?;
        self.check_statuses
            .get(repo_root)?
            .get(branch)
            .filter(|summary| summary.should_display_for_branch(branch))
    }

    pub fn get_checks_for_worktree(
        &self,
        worktree: &crate::workflow::types::WorktreeInfo,
    ) -> Option<&CheckSummary> {
        self.check_statuses
            .get(&worktree.repo_key)?
            .get(&worktree.branch)
            .filter(|summary| summary.should_display_for_branch(&worktree.branch))
    }

    /// Whether a PR fetch is currently in progress
    pub fn is_pr_fetching(&self) -> bool {
        self.is_pr_fetching.load(Ordering::Relaxed)
    }

    /// Whether any agent has a matching PR or GitHub checks.
    pub fn has_any_github_status(&self) -> bool {
        self.agents.iter().any(|agent| {
            self.get_pr_for_agent(agent).is_some() || self.get_checks_for_agent(agent).is_some()
        })
    }

    /// Get PR statuses for caching
    pub fn pr_statuses(&self) -> &HashMap<PathBuf, HashMap<String, PrSummary>> {
        &self.pr_statuses
    }

    pub fn check_statuses(&self) -> &HashMap<PathBuf, HashMap<String, CheckSummary>> {
        &self.check_statuses
    }

    /// Open the PR associated with the selected agent or worktree in the browser.
    pub fn open_pr_for_selected(&mut self) {
        self.open_pr_url(|url| url.to_string());
    }

    /// Open the PR checks page for the selected agent or worktree in the browser.
    pub fn open_pr_checks_for_selected(&mut self) {
        self.open_pr_url(|url| format!("{url}/checks"));
    }

    /// Open a URL derived from the selected item's PR URL.
    fn open_pr_url(&mut self, make_url: impl FnOnce(&str) -> String) {
        let pr = match self.active_tab {
            DashboardTab::Agents => self
                .table_state
                .selected()
                .and_then(|i| self.agents.get(i))
                .and_then(|agent| self.get_pr_for_agent(agent))
                .cloned(),
            DashboardTab::Worktrees => self
                .worktree_table_state
                .selected()
                .and_then(|i| self.worktrees.get(i))
                .and_then(|wt| wt.pr_info.clone()),
            DashboardTab::Usage => None,
            DashboardTab::Costs => None,
        };

        match pr {
            Some(ref pr) if pr.url.is_some() => {
                let url = make_url(pr.url.as_ref().unwrap());
                if let Err(e) = open_url(&url) {
                    self.status_message = Some((
                        format!("Failed to open browser: {e}"),
                        std::time::Instant::now(),
                    ));
                }
            }
            Some(_) => {
                self.status_message = Some((
                    "PR URL not available yet".to_string(),
                    std::time::Instant::now(),
                ));
            }
            None => {
                self.status_message = Some((
                    "No PR found for selected item".to_string(),
                    std::time::Instant::now(),
                ));
            }
        }
    }

    /// Open the remote servers guide and retire the tip. When no browser
    /// opens, the tip stays and the footer shows the address instead. Does
    /// nothing unless the tip is on screen.
    pub fn open_remote_guide(&mut self) {
        if super::super::mouse::visible_remote_tip_footer(self).is_none() {
            return;
        }
        let url = crate::tips::REMOTE_GUIDE_URL;
        let message = match open_url(url) {
            Ok(()) => {
                self.show_remote_tip = false;
                crate::tips::dismiss_remote_tip();
                format!("Opened {url}")
            }
            Err(e) => format!("Failed to open browser: {e}. Guide: {url}"),
        };
        self.status_message = Some((message, std::time::Instant::now()));
    }

    /// Count this session toward the remote servers tip's view limit the
    /// first time the footer draws it.
    pub fn note_remote_tip_drawn(&mut self) {
        if !self.remote_tip_counted {
            self.remote_tip_counted = true;
            crate::tips::record_remote_tip_view();
        }
    }

    /// Hide the remote servers tip for good. Does nothing unless the tip is
    /// on screen.
    pub fn dismiss_remote_tip(&mut self) {
        if super::super::mouse::visible_remote_tip_footer(self).is_none() {
            return;
        }
        self.show_remote_tip = false;
        crate::tips::dismiss_remote_tip();
        self.status_message = Some((
            format!(
                "Remote servers tip hidden. Guide: {}",
                crate::tips::REMOTE_GUIDE_URL
            ),
            std::time::Instant::now(),
        ));
    }

    pub fn trigger_orchestrator(&mut self) {
        use crate::command::orchestrator::{find_running_orchestrators, label_selection};

        let running = find_running_orchestrators(
            self.mux.as_ref(),
            self.config.orchestrator.window_name(),
            self.launch_session.as_deref(),
        )
        .unwrap_or_default();
        if running.is_empty() {
            self.open_orchestrator_picker();
            return;
        }

        let entries = running
            .into_iter()
            .map(|orchestrator| OrchestratorEntry {
                selection: self
                    .mux
                    .pane_label(&orchestrator.pane_id)
                    .as_deref()
                    .and_then(label_selection)
                    .map(str::to_string),
                pane_id: orchestrator.pane_id,
                window_name: orchestrator.window_name,
                dir: orchestrator.dir,
            })
            .collect();
        self.pending_orchestrator_list = Some(OrchestratorList::new(entries));
    }

    fn open_orchestrator_picker(&mut self) {
        self.pending_orchestrator_picker = Some(
            super::super::orchestrator_picker::OrchestratorPicker::from_config(
                &self.config.orchestrator,
            ),
        );
    }

    pub fn handle_orchestrator_list_key(&mut self, key: crossterm::event::KeyEvent) {
        use crossterm::event::KeyCode;

        let Some(ref mut list) = self.pending_orchestrator_list else {
            return;
        };

        match key.code {
            KeyCode::Down | KeyCode::Char('j') => list.move_down(),
            KeyCode::Up | KeyCode::Char('k') => list.move_up(),
            KeyCode::Esc | KeyCode::Char('q') => self.pending_orchestrator_list = None,
            KeyCode::Enter => {
                let choice = list.choice();
                self.pending_orchestrator_list = None;
                self.choose_orchestrator(choice);
            }
            _ => {}
        }
    }

    fn choose_orchestrator(&mut self, choice: ListChoice) {
        match choice {
            ListChoice::New => self.open_orchestrator_picker(),
            ListChoice::Existing(entry) => {
                self.status_message = Some((
                    format!("Selected running orchestrator ({})", entry.window_name),
                    std::time::Instant::now(),
                ));
                self.select_orchestrator(entry.pane_id);
            }
        }
    }

    pub fn handle_orchestrator_picker_key(&mut self, key: crossterm::event::KeyEvent) {
        use super::super::orchestrator_picker::{PickerOutcome, PickerStep};
        use crossterm::event::KeyCode;

        let Some(ref mut picker) = self.pending_orchestrator_picker else {
            return;
        };

        let outcome = match key.code {
            KeyCode::Esc => picker.cancel(),
            KeyCode::Enter => picker.confirm(),
            KeyCode::Tab => {
                picker.toggle_codemaxxing();
                PickerOutcome::Pending
            }
            KeyCode::Down => {
                picker.move_down();
                PickerOutcome::Pending
            }
            KeyCode::Up => {
                picker.move_up();
                PickerOutcome::Pending
            }
            KeyCode::Char('j') if picker.step != PickerStep::Model => {
                picker.move_down();
                PickerOutcome::Pending
            }
            KeyCode::Char('k') if picker.step != PickerStep::Model => {
                picker.move_up();
                PickerOutcome::Pending
            }
            KeyCode::Backspace => {
                picker.pop_char();
                PickerOutcome::Pending
            }
            KeyCode::Char(c) => {
                picker.push_char(c);
                PickerOutcome::Pending
            }
            _ => PickerOutcome::Pending,
        };

        match outcome {
            PickerOutcome::Pending => {}
            PickerOutcome::Cancelled => {
                self.pending_orchestrator_picker = None;
            }
            PickerOutcome::Confirmed(selection) => {
                self.pending_orchestrator_picker = None;
                self.launch_orchestrator(selection);
            }
        }
    }

    fn launch_orchestrator(
        &mut self,
        selection: crate::command::orchestrator::OrchestratorSelection,
    ) {
        use crate::command::orchestrator::{
            OrchestratorLaunchOutcome, find_running_orchestrators, next_window_name,
            start_orchestrator,
        };

        let Some(dir) = self
            .current_worktree
            .clone()
            .or_else(|| std::env::current_dir().ok())
        else {
            self.status_message = Some((
                "Failed to start orchestrator: could not determine working directory".to_string(),
                std::time::Instant::now(),
            ));
            return;
        };

        let base = self.config.orchestrator.window_name();
        let started =
            find_running_orchestrators(self.mux.as_ref(), base, self.launch_session.as_deref())
                .and_then(|running| {
                    start_orchestrator(
                        self.mux.as_ref(),
                        &self.config.orchestrator,
                        &selection,
                        &next_window_name(&running, base),
                        &dir,
                        self.launch_session.as_deref(),
                        false,
                    )
                });
        match started {
            Ok(OrchestratorLaunchOutcome::Started {
                pane_id,
                window_name,
                ..
            }) => {
                self.status_message = Some((
                    format!(
                        "Started orchestrator ({} / {}) in {}",
                        selection.harness, selection.model, window_name
                    ),
                    std::time::Instant::now(),
                ));
                self.select_orchestrator(pane_id);
            }
            Err(err) => {
                self.status_message = Some((
                    format!("Failed to start orchestrator: {err}"),
                    std::time::Instant::now(),
                ));
            }
        }
    }

    fn select_orchestrator(&mut self, pane_id: String) {
        self.filter_text.clear();
        self.select_tab(DashboardTab::Agents);
        self.pending_orchestrator = Some(PendingOrchestrator {
            pane_id,
            seen_command: None,
        });
        self.refresh();
    }

    /// Select the pane awaited by `n` and type into it once it is listed.
    ///
    /// A new harness is listed only after its first hook, if it has one, so the
    /// pane is registered here once the same non-shell command is seen twice.
    /// One sighting could be a command run by the shell while it starts.
    pub(crate) fn resolve_pending_orchestrator(&mut self) {
        let Some(pending) = self.pending_orchestrator.clone() else {
            return;
        };
        if let Some(index) = self
            .agents
            .iter()
            .position(|a| a.pane_id == pending.pane_id)
        {
            self.pending_orchestrator = None;
            self.select_agent(index);
            self.input_mode = true;
            return;
        }
        if self.all_agents.iter().any(|a| a.pane_id == pending.pane_id) {
            self.hide_stale = false;
            self.apply_filters();
            return;
        }
        let Some(pane) = self.live_panes.get(&pending.pane_id) else {
            return;
        };
        if self.session_only && pane.session.as_deref() != self.launch_session.as_deref() {
            self.session_only = false;
        }
        let (command, register) = harness_sighting(
            pane.current_command.as_deref(),
            pending.seen_command.as_deref(),
        );
        if register {
            crate::state::persist_agent_registration(
                self.mux.as_ref(),
                &pending.pane_id,
                None,
                crate::state::PromptUpdate::Clear,
            );
        }
        self.pending_orchestrator = Some(PendingOrchestrator {
            seen_command: command,
            ..pending
        });
    }
}

/// The pane's command unless it is a shell, and whether it was already seen.
fn harness_sighting(current: Option<&str>, seen: Option<&str>) -> (Option<String>, bool) {
    let command = current.filter(|command| !is_shell_command(Some(command)));
    let register = command.is_some() && command == seen;
    (command.map(str::to_string), register)
}

/// Open `url` in the default browser.
fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(not(target_os = "macos"))]
    let cmd = "xdg-open";

    std::process::Command::new(cmd).arg(url).spawn().map(|_| ())
}

pub(super) fn retain_session(agents: &mut Vec<AgentPane>, session: Option<&str>) {
    agents.retain(|agent| session.is_some_and(|session| agent.session == session));
}

#[cfg(test)]
mod tests {
    use super::{
        PendingKind, approval_request, harness_sighting, kill_needs_confirm, merge_request,
    };
    use crate::dialog::Dialog;
    use crate::github::PrSummary;
    use crate::multiplexer::{AgentPane, AgentStatus};

    fn agent(status: Option<AgentStatus>, reason: Option<&str>) -> AgentPane {
        AgentPane {
            parent: None,
            label: None,
            codemaxxing: false,
            session: String::new(),
            window_name: "w".to_string(),
            pane_id: "%1".to_string(),
            window_id: String::new(),
            window_index: None,
            path: std::path::PathBuf::from("/tmp"),
            pane_title: None,
            status,
            status_ts: None,
            activity_ts: None,
            updated_ts: None,
            window_cmd: None,
            agent_command: None,
            agent_kind: Some("claude".to_string()),
            prompt: None,
            waiting_reason: reason.map(str::to_string),
            remote: None,
        }
    }

    fn pr(state: &str) -> PrSummary {
        PrSummary {
            number: 13,
            title: "feat: thing".to_string(),
            state: state.to_string(),
            is_draft: false,
            checks: None,
            check_meta: None,
            url: None,
            closing_issues: Vec::new(),
        }
    }

    fn dialog() -> Dialog {
        crate::dialog::parse(crate::dialog::tests::AGY_DIALOG).unwrap()
    }

    #[test]
    fn kill_confirms_every_orchestrator_and_only_working_agents() {
        use AgentStatus::{Done, Waiting, Working};
        for status in [None, Some(Done), Some(Waiting), Some(Working)] {
            assert!(kill_needs_confirm(status, true));
            assert_eq!(kill_needs_confirm(status, false), status == Some(Working));
        }
    }

    #[test]
    fn approve_confirms_a_waiting_agent_with_a_reason() {
        let pending = approval_request(
            &agent(Some(AgentStatus::Waiting), Some("ship it?")),
            None,
            false,
            "approved, go ahead",
        )
        .ok()
        .unwrap();
        assert_eq!(pending.pane_id, "%1");
        assert_eq!(pending.agent_kind.as_deref(), Some("claude"));
        assert!(matches!(
            pending.kind,
            PendingKind::Text { reason, text }
                if reason == "ship it?" && text == "approved, go ahead"
        ));
    }

    #[test]
    fn approve_answers_a_dialog_on_screen() {
        let pending = approval_request(
            &agent(Some(AgentStatus::Waiting), None),
            Some(dialog()),
            false,
            "ok",
        )
        .ok()
        .unwrap();
        assert!(matches!(pending.kind, PendingKind::Dialog(found) if found == dialog()));
    }

    #[test]
    fn approve_hints_instead_on_dialogs_and_non_waiting_agents() {
        let unknown = approval_request(&agent(Some(AgentStatus::Waiting), None), None, false, "ok");
        assert!(unknown.err().unwrap().contains("press i"));
        let gone = approval_request(
            &agent(Some(AgentStatus::Waiting), Some("touch x")),
            None,
            true,
            "ok",
        );
        assert!(gone.err().unwrap().contains("dialog is gone"));
        for status in [None, Some(AgentStatus::Working), Some(AgentStatus::Done)] {
            let result = approval_request(&agent(status, Some("stale?")), None, false, "ok");
            assert!(result.err().unwrap().contains("Nothing to approve"));
        }
    }

    #[test]
    fn merge_needs_an_open_pr_and_a_done_or_asking_agent() {
        let open = pr("OPEN");
        for (status, reason) in [
            (AgentStatus::Done, None),
            (AgentStatus::Waiting, Some("merge?")),
        ] {
            let pending = merge_request(&agent(Some(status), reason), Some(&open), false, "merge")
                .ok()
                .unwrap();
            assert!(matches!(
                pending.kind,
                PendingKind::MergePr { number: 13, text, .. } if text == "merge"
            ));
        }
        let done = agent(Some(AgentStatus::Done), None);
        for pr in [None, Some(&pr("MERGED"))] {
            let result = merge_request(&done, pr, false, "merge");
            assert!(result.err().unwrap().contains("No open PR"));
        }
        let working = agent(Some(AgentStatus::Working), None);
        assert!(merge_request(&working, Some(&open), false, "merge").is_err());
    }

    #[test]
    fn merge_never_types_into_a_dialog() {
        let open = pr("OPEN");
        for (agent, dialog_open) in [
            (agent(Some(AgentStatus::Done), None), true),
            (agent(Some(AgentStatus::Waiting), Some("touch x")), true),
            (agent(Some(AgentStatus::Waiting), None), false),
        ] {
            let result = merge_request(&agent, Some(&open), dialog_open, "merge");
            assert!(result.err().unwrap().contains("dialog"));
        }
    }

    #[test]
    fn orchestrator_is_registered_on_the_second_sighting_of_a_harness() {
        let claude = Some("claude".to_string());
        assert_eq!(harness_sighting(Some("zsh"), None), (None, false));
        assert_eq!(harness_sighting(Some("zsh"), Some("zsh")), (None, false));
        assert_eq!(harness_sighting(None, None), (None, false));
        assert_eq!(
            harness_sighting(Some("claude"), None),
            (claude.clone(), false)
        );
        assert_eq!(
            harness_sighting(Some("claude"), Some("git")),
            (claude.clone(), false)
        );
        assert_eq!(
            harness_sighting(Some("claude"), Some("claude")),
            (claude, true)
        );
    }

    #[test]
    fn retain_session_keeps_matching_session_only() {
        let mut a1 = agent(None, None);
        a1.pane_id = "%1".to_string();
        a1.session = "alpha".to_string();
        let mut a2 = agent(None, None);
        a2.pane_id = "%2".to_string();
        a2.session = "alpha".to_string();
        let mut a3 = agent(None, None);
        a3.pane_id = "%3".to_string();
        a3.session = "beta".to_string();
        let mut agents = vec![a1, a2, a3];

        super::retain_session(&mut agents, Some("alpha"));

        let ids: Vec<&str> = agents.iter().map(|a| a.pane_id.as_str()).collect();
        assert_eq!(ids, vec!["%1", "%2"]);
    }

    #[test]
    fn retain_session_without_session_identity_keeps_none() {
        let mut a1 = agent(None, None);
        a1.session = "alpha".to_string();
        let mut agents = vec![a1];

        super::retain_session(&mut agents, None);

        assert!(agents.is_empty());
    }
}
