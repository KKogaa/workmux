mod agent_name;
pub mod run;
pub mod sent;
pub mod store;
#[cfg(test)]
pub(crate) mod test_support;
mod types;

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use tracing::warn;

use crate::agent_identity::classify_agent_kind;
use crate::bot_start::{self, BotOwner};
use crate::command::chat::is_chat_window;
use crate::multiplexer::{AgentStatus, LivePaneSnapshot, Multiplexer, OrchestratorRef, RemoteRef};
use agent_name::{NameScope, is_same_worktree};

pub use store::StateStore;
pub(crate) use store::{AgentStateCache, AgentStateSource, ResurrectionAgentState};
pub use types::{
    AgentState, GlobalSettings, LastDoneCycleState, OrchestratorStateMeta, PaneKey, RuntimeState,
    TurnFrom,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptUpdate {
    Keep,
    Set(String),
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TurnStart {
    Person,
    Update,
    Bot,
    Brief,
}

#[derive(Debug, Clone)]
pub struct RemoteUpdate {
    pub at: RemoteRef,
    pub workdir: std::path::PathBuf,
    pub status_ts: Option<u64>,
    pub title: Option<String>,
    pub agent_kind: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusTransition {
    pub pane_key: PaneKey,
    pub previous: Option<AgentStatus>,
    pub status: AgentStatus,
    pub token: String,
}

pub fn persist_agent_update(
    mux: &dyn Multiplexer,
    pane_id: &str,
    status: Option<AgentStatus>,
    title_override: Option<String>,
    agent_session_id: Option<String>,
    prompt: PromptUpdate,
    waiting_reason: Option<String>,
) -> Option<StatusTransition> {
    if status == Some(AgentStatus::Working) && mux.name() == "tmux" {
        let tmux = crate::multiplexer::TmuxBackend::for_socket(&mux.instance_id());
        if let Err(error) = tmux.wake_agent(pane_id) {
            warn!(%pane_id, %error, "failed to clear agent sleep state");
        }
    }
    persist_agent_snapshot(
        mux,
        pane_id,
        status,
        title_override,
        agent_session_id,
        prompt,
        true,
        None,
        waiting_reason,
    )
}

pub fn persist_remote_update(
    mux: &dyn Multiplexer,
    pane_id: &str,
    status: Option<AgentStatus>,
    update: RemoteUpdate,
    prompt: PromptUpdate,
) {
    persist_agent_snapshot(
        mux,
        pane_id,
        status,
        None,
        None,
        prompt,
        true,
        Some(update),
        None,
    );
}

pub fn persist_remote_registration(mux: &dyn Multiplexer, pane_id: &str, update: RemoteUpdate) {
    persist_agent_snapshot(
        mux,
        pane_id,
        None,
        None,
        None,
        PromptUpdate::Keep,
        false,
        Some(update),
        None,
    );
}

pub fn persist_agent_registration(
    mux: &dyn Multiplexer,
    pane_id: &str,
    agent_session_id: Option<String>,
    prompt: PromptUpdate,
) {
    persist_agent_snapshot(
        mux,
        pane_id,
        None,
        None,
        agent_session_id,
        prompt,
        false,
        None,
        None,
    );
}

pub fn persist_orchestrator_registration(mux: &dyn Multiplexer, pane_id: &str) {
    persist_agent_snapshot(
        mux,
        pane_id,
        None,
        None,
        None,
        PromptUpdate::Keep,
        true,
        None,
        None,
    );
}

pub fn clear_agent_status(mux: &dyn Multiplexer, pane_id: &str, clear_prompt: bool) {
    let Ok(store) = StateStore::new() else {
        return;
    };
    let pane_key = PaneKey {
        backend: mux.name().to_string(),
        instance: mux.instance_id(),
        pane_id: pane_id.to_string(),
    };
    if let Err(error) = store.clear_agent_status(&pane_key, clear_prompt) {
        warn!(%error, "failed to persist cleared agent status");
    }
}

pub fn ensure_agent_names(mux: &dyn Multiplexer) {
    if let Err(error) = name_running_agents(mux) {
        warn!(%error, "could not name the running agents");
    }
}

fn name_running_agents(mux: &dyn Multiplexer) -> anyhow::Result<()> {
    if !StateStore::open_read_only()?.has_unnamed_agent(mux.name(), &mux.instance_id())? {
        return Ok(());
    }
    ensure_agent_names_in(&StateStore::new()?, mux)
}

fn ensure_agent_names_in(store: &StateStore, mux: &dyn Multiplexer) -> anyhow::Result<()> {
    let scope = NameScope::observe(store, mux, mux.agent_names(), None)?;
    if !scope.has_unnamed_agent(store)? {
        return Ok(());
    }
    let agents = store.with_agent_lock(|store| scope.name_unnamed_agents_locked(store))?;
    for agent in agents.iter().filter(|agent| !scope.is_mirrored(agent)) {
        mirror_agent_name(mux, &agent.pane_key.pane_id, agent.name.as_deref());
    }
    Ok(())
}

fn mirror_agent_name(mux: &dyn Multiplexer, pane_id: &str, name: Option<&str>) {
    if let Some(name) = name
        && let Err(error) = mux.set_pane_agent_name(pane_id, name)
    {
        warn!(%pane_id, %error, "failed to store the agent name on its pane");
    }
}

#[derive(Default)]
struct ObservedName {
    known: Option<String>,
    mirrored: bool,
    scope: Option<NameScope>,
}

impl ObservedName {
    fn observe(
        store: &StateStore,
        mux: &dyn Multiplexer,
        pane_key: &PaneKey,
        snapshot: &LivePaneSnapshot,
        is_registering: bool,
    ) -> Self {
        let pane = &snapshot.pane;
        let stored = store.get_agent(pane_key).ok().flatten().filter(|state| {
            is_same_pane(state, pane.pid.unwrap_or(0), snapshot.boot_id.as_deref())
        });
        if stored.as_ref().is_some_and(|state| state.remote.is_some())
            || is_chat_window(pane.session.as_deref(), pane.window.as_deref())
        {
            return Self::default();
        }
        let keeps_name = !is_registering
            || stored
                .as_ref()
                .is_some_and(|state| is_same_worktree(&state.workdir, &pane.working_dir));
        let pane_names = mux.agent_names();
        let mirrored = pane_names.get(&pane_key.pane_id).cloned();
        if let Some(name) = mirrored.filter(|_| keeps_name) {
            return Self {
                known: Some(name),
                mirrored: true,
                scope: None,
            };
        }
        if let Some(name) = stored.filter(|_| keeps_name).and_then(|state| state.name) {
            return Self {
                known: Some(name),
                ..Self::default()
            };
        }
        let scope = NameScope::observe(store, mux, pane_names, Some(&pane.working_dir))
            .inspect_err(|error| warn!(%error, "failed to look up agent names"))
            .ok();
        Self {
            scope,
            ..Self::default()
        }
    }

    fn resolve_locked(
        &self,
        store: &StateStore,
        pane_id: &str,
        workdir: &std::path::Path,
        orchestrator: Option<&OrchestratorStateMeta>,
    ) -> anyhow::Result<Option<String>> {
        match &self.scope {
            Some(scope) => scope.name_new_agent_locked(store, pane_id, workdir, orchestrator),
            None => Ok(self.known.clone()),
        }
    }
}

struct ObservedPane {
    snapshot: LivePaneSnapshot,
    name: ObservedName,
    label: Option<String>,
    parent: Option<OrchestratorRef>,
    bot: Option<BotOwner>,
    codemaxxing: bool,
    orchestrator: Option<OrchestratorStateMeta>,
}

#[allow(clippy::too_many_arguments)]
fn persist_agent_snapshot(
    mux: &dyn Multiplexer,
    pane_id: &str,
    status: Option<AgentStatus>,
    title_override: Option<String>,
    agent_session_id: Option<String>,
    prompt: PromptUpdate,
    preserve_existing: bool,
    remote: Option<RemoteUpdate>,
    waiting_reason: Option<String>,
) -> Option<StatusTransition> {
    let Ok(store) = StateStore::new() else {
        return None;
    };
    persist_agent_snapshot_in(
        &store,
        mux,
        pane_id,
        status,
        title_override,
        agent_session_id,
        prompt,
        preserve_existing,
        remote,
        waiting_reason,
    )
}

#[allow(clippy::too_many_arguments)]
fn persist_agent_snapshot_in(
    store: &StateStore,
    mux: &dyn Multiplexer,
    pane_id: &str,
    status: Option<AgentStatus>,
    title_override: Option<String>,
    agent_session_id: Option<String>,
    prompt: PromptUpdate,
    preserve_existing: bool,
    remote: Option<RemoteUpdate>,
    waiting_reason: Option<String>,
) -> Option<StatusTransition> {
    let pane_key = PaneKey {
        backend: mux.name().to_string(),
        instance: mux.instance_id(),
        pane_id: pane_id.to_string(),
    };
    let observe = || {
        let Some(snapshot) = mux
            .get_live_pane_snapshot(pane_id)
            .context("failed to get live pane snapshot")?
        else {
            warn!(%pane_id, "pane not found, skipping state persist");
            return Ok(None);
        };
        let name = match &remote {
            Some(_) => ObservedName::default(),
            None => ObservedName::observe(store, mux, &pane_key, &snapshot, !preserve_existing),
        };
        Ok(Some(ObservedPane {
            snapshot,
            name,
            label: mux.pane_label(pane_id),
            parent: mux.pane_parent(pane_id),
            bot: bot_start::owner_of_pane(mux, pane_id),
            codemaxxing: mux.pane_codemaxxing(pane_id),
            orchestrator: mux.pane_orchestrator_meta(pane_id),
        }))
    };
    let result = store.update_observed_pane(&pane_key, observe, |store, observed| {
        let name = observed.name.resolve_locked(
            store,
            pane_id,
            &observed.snapshot.pane.working_dir,
            observed.orchestrator.as_ref(),
        )?;
        let unmirrored = name.clone().filter(|_| !observed.name.mirrored);
        let transition = persist_agent_snapshot_locked(
            store,
            pane_key.clone(),
            observed.snapshot,
            status,
            title_override.clone(),
            agent_session_id.clone(),
            prompt.clone(),
            preserve_existing,
            remote.clone(),
            observed.label,
            observed.parent,
            observed.bot,
            observed.codemaxxing,
            observed.orchestrator,
            waiting_reason.clone(),
            name,
        );
        Ok((transition, unmirrored))
    });
    match result {
        Ok(Some((transition, unmirrored))) => {
            mirror_agent_name(mux, pane_id, unmirrored.as_deref());
            transition
        }
        Ok(None) => None,
        Err(error) => {
            warn!(error = %format!("{error:#}"), "failed to persist agent state");
            None
        }
    }
}

pub(crate) fn record_turn_start(mux: &dyn Multiplexer, pane_id: &str, start: TurnStart) {
    if let Err(error) =
        StateStore::new().and_then(|store| record_turn_start_in(&store, mux, pane_id, start))
    {
        warn!(%pane_id, %error, "failed to save what started the bot's turn");
    }
}

fn record_turn_start_in(
    store: &StateStore,
    mux: &dyn Multiplexer,
    pane_id: &str,
    start: TurnStart,
) -> anyhow::Result<()> {
    let is_bot_chat = mux
        .bot_chat_panes()?
        .values()
        .any(|chat| chat.pane_id == pane_id);
    if !is_bot_chat {
        return Ok(());
    }
    let Some(live) = mux.get_live_pane_snapshot(pane_id)? else {
        return Ok(());
    };
    store.with_agent_lock(|store| {
        let Some(mut state) = agent_in_pane(store, mux, pane_id, &live)? else {
            return Ok(());
        };
        state.turn_from = turn_after(start, &state);
        store.upsert_agent_locked(&state)
    })
}

fn turn_after(start: TurnStart, state: &AgentState) -> Option<TurnFrom> {
    let is_busy = match state.status {
        Some(AgentStatus::Working) => true,
        Some(AgentStatus::Waiting) => state.waiting_reason.is_none(),
        _ => false,
    };
    match start {
        TurnStart::Brief => None,
        TurnStart::Update => Some(TurnFrom::Update),
        TurnStart::Bot => Some(TurnFrom::Bot),
        TurnStart::Person if is_busy => state.turn_from,
        TurnStart::Person => Some(TurnFrom::Person),
    }
}

pub(crate) fn turn_in_pane(
    store: &StateStore,
    mux: &dyn Multiplexer,
    pane_id: &str,
) -> anyhow::Result<Option<TurnFrom>> {
    let Some(live) = mux.get_live_pane_snapshot(pane_id)? else {
        return Ok(None);
    };
    let state = agent_in_pane(store, mux, pane_id, &live)?;
    Ok(state.and_then(|state| state.turn_from))
}

fn agent_in_pane(
    store: &StateStore,
    mux: &dyn Multiplexer,
    pane_id: &str,
    live: &LivePaneSnapshot,
) -> anyhow::Result<Option<AgentState>> {
    let key = PaneKey {
        backend: mux.name().to_string(),
        instance: mux.instance_id(),
        pane_id: pane_id.to_string(),
    };
    Ok(store
        .get_agent(&key)?
        .filter(|state| is_same_pane(state, live.pane.pid.unwrap_or(0), live.boot_id.as_deref())))
}

fn is_same_pane(state: &AgentState, live_pid: u32, boot_id: Option<&str>) -> bool {
    state.pane_key.backend != "tmux"
        || (state.pane_pid == live_pid
            && state
                .boot_id
                .as_deref()
                .zip(boot_id)
                .is_some_and(|(stored, current)| store::same_server_boot("tmux", stored, current)))
}

#[allow(clippy::too_many_arguments)]
fn persist_agent_snapshot_locked(
    store: &StateStore,
    pane_key: PaneKey,
    snapshot: LivePaneSnapshot,
    status: Option<AgentStatus>,
    title_override: Option<String>,
    agent_session_id: Option<String>,
    prompt: PromptUpdate,
    preserve_existing: bool,
    remote: Option<RemoteUpdate>,
    live_label: Option<String>,
    live_parent: Option<OrchestratorRef>,
    live_bot: Option<BotOwner>,
    live_codemaxxing: bool,
    live_orchestrator: Option<OrchestratorStateMeta>,
    waiting_reason: Option<String>,
    name: Option<String>,
) -> Option<StatusTransition> {
    let pane_id = &pane_key.pane_id;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let live_info = snapshot.pane;
    let boot_id = snapshot.boot_id;
    let live_pid = if pane_key.backend == "tmux" {
        let Some(live_pid) = live_info.pid else {
            warn!(%pane_id, "tmux pane PID unavailable, skipping state persist");
            return None;
        };
        if boot_id.is_none() {
            warn!(%pane_id, "tmux server identity unavailable, skipping state persist");
            return None;
        }
        live_pid
    } else {
        live_info.pid.unwrap_or(0)
    };

    if let Some(boot_id) = boot_id.as_deref()
        && let Err(error) =
            store.compact_context_locked(&pane_key.backend, &pane_key.instance, boot_id)
    {
        warn!(%error, "failed to compact historical agent state");
        return None;
    }

    let existing = preserve_existing
        .then(|| {
            store
                .get_agent(&pane_key)
                .ok()
                .flatten()
                .filter(|state| is_same_pane(state, live_pid, boot_id.as_deref()))
        })
        .flatten();

    let final_status = status.or(existing.as_ref().and_then(|e| e.status));

    let previous_status = existing.as_ref().and_then(|state| state.status);

    let transition_ts = remote
        .as_ref()
        .and_then(|update| update.status_ts)
        .filter(|_| status.is_some())
        .unwrap_or(now);

    let status_ts = match final_status {
        None => None,
        Some(_) if remote.is_some() && status.is_some() => Some(transition_ts),
        Some(_) if final_status == previous_status => {
            Some(existing.as_ref().and_then(|e| e.status_ts).unwrap_or(now))
        }
        Some(_) => Some(now),
    };

    let transition = status.filter(|status| previous_status != Some(*status));
    let status_token = match transition {
        Some(_) => Some(new_status_token()),
        None if final_status.is_some() => existing
            .as_ref()
            .and_then(|state| state.status_token.clone())
            .or_else(|| Some(new_status_token())),
        None => None,
    };

    let previous_activity_ts = existing.as_ref().and_then(AgentState::activity_ts);
    let activity_ts = resolve_activity_ts(
        preserve_existing,
        status,
        previous_status,
        previous_activity_ts,
        transition_ts,
    );

    let existing_agent_kind = existing.as_ref().and_then(|e| e.agent_kind.clone());
    let label = live_label.or_else(|| existing.as_ref().and_then(|e| e.label.clone()));
    let parent = live_parent.or_else(|| existing.as_ref().and_then(|e| e.parent.clone()));
    let bot = live_bot.or_else(|| existing.as_ref().and_then(|e| e.bot.clone()));
    let codemaxxing = live_codemaxxing || existing.as_ref().is_some_and(|e| e.codemaxxing);
    let orchestrator =
        live_orchestrator.or_else(|| existing.as_ref().and_then(|e| e.orchestrator.clone()));
    let agent_session_id = agent_session_id.or_else(|| {
        existing
            .as_ref()
            .and_then(|state| state.agent_session_id.clone())
    });

    let prompt = resolve_prompt(prompt, existing.as_ref());
    let turn_from = existing.as_ref().and_then(|state| state.turn_from);

    let waiting_reason = match status {
        Some(_) => {
            waiting_reason.or_else(|| remote.as_ref().and_then(|update| update.detail.clone()))
        }
        None => existing.as_ref().and_then(|e| e.waiting_reason.clone()),
    }
    .filter(|_| {
        matches!(
            final_status,
            Some(AgentStatus::Waiting | AgentStatus::Check)
        )
    });

    let live_title_for_classify = live_info.title.clone();

    let existing_remote = existing.as_ref().and_then(|state| state.remote.clone());
    let existing_workdir = existing.as_ref().map(|state| state.workdir.clone());

    let remote_title = remote.as_ref().and_then(|update| update.title.clone());
    let stored_title = existing.as_ref().and_then(|state| state.pane_title.clone());
    let remote_pane = remote.is_some() || existing_remote.is_some();
    let pane_title = title_override.or(remote_title).or(if remote_pane {
        stored_title.or(live_info.title)
    } else {
        live_info.title.or(stored_title)
    });

    let agent_kind = match &remote {
        Some(update) => update.agent_kind.clone().or(existing_agent_kind),
        None => merge_agent_kind(
            classify_agent_kind(
                live_info.current_command.as_deref(),
                live_title_for_classify.as_deref(),
            ),
            existing_agent_kind,
        ),
    };

    let (workdir, remote) = match remote {
        Some(update) => (update.workdir, Some(update.at)),
        None => match existing_remote {
            Some(at) => (existing_workdir.unwrap_or(live_info.working_dir), Some(at)),
            None => (live_info.working_dir, None),
        },
    };

    let state = AgentState {
        name,
        pane_key,
        workdir,
        status: final_status,
        status_ts,
        activity_ts,
        pane_title,
        pane_pid: live_pid,
        command: live_info.current_command.unwrap_or_default(),
        updated_ts: now,
        window_name: live_info.window,
        session_name: live_info.session,
        boot_id,
        agent_kind,
        label,
        parent,
        bot,
        codemaxxing,
        agent_session_id,
        prompt,
        turn_from,
        waiting_reason,
        remote,
        status_token,
        orchestrator,
    };

    if let Err(error) = store.upsert_agent_locked(&state) {
        warn!(%error, "failed to persist agent state");
        return None;
    }
    let committed = StatusTransition {
        pane_key: state.pane_key.clone(),
        previous: previous_status,
        status: transition?,
        token: state.status_token?,
    };
    let instance_id = &state.pane_key.instance;
    if let Ok(payload) = serde_json::to_value(crate::events::AgentStatusPayload {
        pane_key: state.pane_key.clone(),
        status: committed.status.name().to_string(),
        previous: committed.previous.map(|s| s.name().to_string()),
        token: committed.token.clone(),
        workdir: state.workdir.to_string_lossy().into_owned(),
        agent_kind: state.agent_kind.clone(),
        label: state.label.clone(),
        waiting_reason: state.waiting_reason.clone(),
    }) {
        crate::events::publish_best_effort(
            instance_id,
            store.base_path(),
            crate::events::EventEnvelope::new(
                crate::events::Topic::AgentStatus,
                "status-changed",
                state.boot_id.clone(),
                payload,
            ),
        );
    }
    if state.remote.is_none() {
        crate::costs::record_run_status_at_best_effort(
            store.base_path(),
            &state.workdir,
            committed.status.name(),
            state.agent_kind.as_deref().or(Some(&state.command)),
            state.label.as_deref(),
        );
        if let Some(run_id) = crate::costs::record_status_event_at_best_effort(
            store.base_path(),
            &state.workdir,
            committed.previous,
            committed.status,
        ) && let Ok(payload) = serde_json::to_value(crate::events::CostsRunsPayload {
            run_id,
            workdir: state.workdir.to_string_lossy().into_owned(),
            from: committed.previous.map(|s| s.name().to_string()),
            to: committed.status.name().to_string(),
        }) {
            crate::events::publish_best_effort(
                instance_id,
                store.base_path(),
                crate::events::EventEnvelope::new(
                    crate::events::Topic::CostsRuns,
                    "status",
                    state.boot_id.clone(),
                    payload,
                ),
            );
        }
    }
    Some(committed)
}

fn new_status_token() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes = (nanos ^ u128::from(std::process::id())).to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn resolve_prompt(update: PromptUpdate, existing: Option<&AgentState>) -> Option<String> {
    match update {
        PromptUpdate::Keep => existing.and_then(|state| state.prompt.clone()),
        PromptUpdate::Set(prompt) => Some(prompt),
        PromptUpdate::Clear => None,
    }
}

fn resolve_activity_ts(
    preserve_existing: bool,
    explicit_status: Option<AgentStatus>,
    previous_status: Option<AgentStatus>,
    previous_activity_ts: Option<u64>,
    now: u64,
) -> Option<u64> {
    if !preserve_existing
        || previous_activity_ts.is_none()
        || (explicit_status.is_some() && explicit_status != previous_status)
    {
        Some(now)
    } else {
        previous_activity_ts
    }
}

fn merge_agent_kind(new: Option<String>, existing: Option<String>) -> Option<String> {
    existing.or(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiplexer::LivePaneInfo;
    use crate::state::test_support::{default_pane_key, temp_store};
    use crate::workflow::create::tests::TestMux;

    fn snapshot(pid: u32) -> LivePaneSnapshot {
        LivePaneSnapshot {
            pane: LivePaneInfo {
                pid: Some(pid),
                current_command: Some("claude".into()),
                working_dir: "/repo".into(),
                title: None,
                session: Some("main".into()),
                window: Some("wm-parser".into()),
                session_id: None,
                window_id: None,
                window_index: None,
            },
            boot_id: Some("100:1".into()),
        }
    }

    fn report(store: &StateStore, pid: u32, status: AgentStatus) -> Option<StatusTransition> {
        persist_agent_snapshot_locked(
            store,
            default_pane_key(),
            snapshot(pid),
            Some(status),
            None,
            None,
            PromptUpdate::Keep,
            true,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
        )
    }

    fn report_with_label(store: &StateStore, live_label: Option<&str>) -> Option<StatusTransition> {
        persist_agent_snapshot_locked(
            store,
            default_pane_key(),
            snapshot(7),
            Some(AgentStatus::Working),
            None,
            None,
            PromptUpdate::Keep,
            true,
            None,
            live_label.map(str::to_string),
            None,
            None,
            false,
            None,
            None,
            None,
        )
    }

    fn stored_title_after(store: &StateStore, live_title: Option<&str>) -> Option<String> {
        let mut live = snapshot(7);
        live.pane.title = live_title.map(str::to_string);
        persist_agent_snapshot_locked(
            store,
            default_pane_key(),
            live,
            Some(AgentStatus::Working),
            None,
            None,
            PromptUpdate::Keep,
            true,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
        );
        store
            .get_agent(&default_pane_key())
            .unwrap()
            .unwrap()
            .pane_title
    }

    #[test]
    fn a_local_pane_stores_its_latest_title() {
        let (store, _dir) = temp_store();

        for (live, stored) in [
            (Some("Claude Code"), "Claude Code"),
            (Some("Fix the cache"), "Fix the cache"),
            (None, "Fix the cache"),
        ] {
            assert_eq!(stored_title_after(&store, live).as_deref(), Some(stored));
        }
    }

    fn stored_label(store: &StateStore) -> Option<String> {
        store.get_agent(&default_pane_key()).unwrap().unwrap().label
    }

    fn bot_chat(store: &StateStore, status: AgentStatus) -> TestMux {
        let mux = TestMux::default();
        mux.set_pane_bot_chat("%1", "abc123", None).unwrap();
        let live = snapshot(7).pane;
        mux.live_panes.lock().unwrap().insert("%1".into(), live);
        report(store, 7, status);
        let mut state = store.get_agent(&default_pane_key()).unwrap().unwrap();
        state.pane_key.instance = mux.instance_id();
        state.boot_id = Some("boot".into());
        store.upsert_agent(&state).unwrap();
        mux
    }

    fn chat_state(store: &StateStore, mux: &TestMux) -> AgentState {
        let key = PaneKey {
            instance: mux.instance_id(),
            ..default_pane_key()
        };
        store.get_agent(&key).unwrap().unwrap()
    }

    fn turn_after_each(
        store: &StateStore,
        mux: &TestMux,
        starts: &[TurnStart],
    ) -> Vec<Option<TurnFrom>> {
        starts
            .iter()
            .map(|start| {
                record_turn_start_in(store, mux, "%1", *start).unwrap();
                turn_in_pane(store, mux, "%1").unwrap()
            })
            .collect()
    }

    #[test]
    fn an_idle_chat_remembers_what_started_its_turn() {
        let (store, _dir) = temp_store();
        let mux = bot_chat(&store, AgentStatus::Done);

        assert_eq!(turn_in_pane(&store, &mux, "%1").unwrap(), None);
        assert_eq!(
            turn_after_each(
                &store,
                &mux,
                &[
                    TurnStart::Person,
                    TurnStart::Update,
                    TurnStart::Bot,
                    TurnStart::Brief
                ]
            ),
            [
                Some(TurnFrom::Person),
                Some(TurnFrom::Update),
                Some(TurnFrom::Bot),
                None
            ]
        );
    }

    #[test]
    fn a_message_during_a_turn_does_not_make_it_a_persons() {
        [AgentStatus::Working, AgentStatus::Waiting]
            .into_iter()
            .for_each(|busy| {
                let (store, _dir) = temp_store();
                let mux = bot_chat(&store, busy);
                assert_eq!(
                    turn_after_each(
                        &store,
                        &mux,
                        &[
                            TurnStart::Person,
                            TurnStart::Update,
                            TurnStart::Person,
                            TurnStart::Bot,
                            TurnStart::Person
                        ]
                    ),
                    [
                        None,
                        Some(TurnFrom::Update),
                        Some(TurnFrom::Update),
                        Some(TurnFrom::Bot),
                        Some(TurnFrom::Bot)
                    ]
                );
            });
    }

    #[test]
    fn an_answer_to_a_turn_that_ended_in_a_question_is_a_persons() {
        let (store, _dir) = temp_store();
        let mux = bot_chat(&store, AgentStatus::Waiting);
        turn_after_each(&store, &mux, &[TurnStart::Update]);
        let mut state = chat_state(&store, &mux);
        state.waiting_reason = Some("Shall I start the fix?".into());
        store.upsert_agent(&state).unwrap();

        assert_eq!(
            turn_after_each(&store, &mux, &[TurnStart::Person]),
            [Some(TurnFrom::Person)]
        );
    }

    #[test]
    fn only_a_bot_chat_remembers_what_started_its_turn() {
        let (store, _dir) = temp_store();
        let mux = bot_chat(&store, AgentStatus::Done);
        mux.bot_chats.lock().unwrap().clear();

        assert_eq!(turn_after_each(&store, &mux, &[TurnStart::Person]), [None]);
    }

    #[test]
    fn an_older_binary_can_still_read_a_chat_that_a_bot_wrote_to() {
        let (store, _dir) = temp_store();
        let mux = bot_chat(&store, AgentStatus::Done);
        turn_after_each(&store, &mux, &[TurnStart::Bot]);

        let saved = serde_json::to_value(chat_state(&store, &mux)).unwrap();

        assert_eq!(saved.get("turn_from"), None);
        assert_eq!(saved["turn_from_bot"], true);
    }

    #[test]
    fn a_status_report_keeps_the_turn_and_a_new_registration_forgets_it() {
        let (store, _dir) = temp_store();
        report(&store, 7, AgentStatus::Done);
        let mut state = store.get_agent(&default_pane_key()).unwrap().unwrap();
        state.turn_from = Some(TurnFrom::Person);
        store.upsert_agent(&state).unwrap();
        let turn = || {
            let state = store.get_agent(&default_pane_key()).unwrap().unwrap();
            state.turn_from
        };

        report(&store, 7, AgentStatus::Working);
        assert_eq!(turn(), Some(TurnFrom::Person));
        report(&store, 8, AgentStatus::Working);
        assert_eq!(turn(), None);
    }

    fn start_run(store: &StateStore) -> crate::costs::RunLedger {
        let ledger = crate::costs::RunLedger::at(store.base_path().to_path_buf());
        ledger
            .record_start(crate::costs::RunStartInput {
                id: Some("run-1".into()),
                project: "repo".into(),
                repo: None,
                worktree_path: "/repo".into(),
                branch: "feat/a".into(),
                handle: None,
                label: None,
                agent_command: None,
                overrides: Default::default(),
                spawned_by: None,
                bot: None,
                started_at: 100,
            })
            .unwrap();
        ledger
    }

    #[test]
    fn each_committed_status_change_appends_one_event_row() {
        let (store, dir) = temp_store();
        let ledger = start_run(&store);

        report(&store, 7, AgentStatus::Working);
        report(&store, 7, AgentStatus::Working);
        report(&store, 7, AgentStatus::Waiting);

        let events = std::fs::read_to_string(dir.path().join("run-events.jsonl")).unwrap();
        let changes: Vec<(serde_json::Value, serde_json::Value)> = events
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .map(|row| (row["from"].clone(), row["to"].clone()))
            .collect();
        assert_eq!(
            changes,
            [
                (serde_json::Value::Null, "working".into()),
                ("working".into(), "waiting".into()),
            ]
        );
        assert_eq!(
            ledger.load().unwrap()[0].last_status.as_deref(),
            Some("waiting")
        );
    }

    #[test]
    fn unwritable_events_file_does_not_block_the_status_change() {
        let (store, dir) = temp_store();
        let ledger = start_run(&store);
        std::fs::create_dir(dir.path().join("run-events.jsonl")).unwrap();

        assert!(report(&store, 7, AgentStatus::Working).is_some());

        assert_eq!(
            ledger.load().unwrap()[0].last_status.as_deref(),
            Some("working")
        );
    }

    #[test]
    fn live_label_is_stored_and_kept_when_the_option_disappears() {
        let (store, _dir) = temp_store();
        report_with_label(&store, None);
        assert_eq!(stored_label(&store), None);

        report_with_label(&store, Some("developer · sonnet/medium"));
        assert_eq!(
            stored_label(&store).as_deref(),
            Some("developer · sonnet/medium")
        );

        report_with_label(&store, None);
        assert_eq!(
            stored_label(&store).as_deref(),
            Some("developer · sonnet/medium")
        );

        report_with_label(&store, Some("reviewer"));
        assert_eq!(stored_label(&store).as_deref(), Some("reviewer"));
    }

    #[test]
    fn the_bot_mark_is_saved_and_kept_when_the_window_loses_it() {
        let (store, _dir) = temp_store();
        let mark = BotOwner::decode("abc123:direct:w1");
        let report_bot = |live_bot: Option<BotOwner>| {
            persist_agent_snapshot_locked(
                &store,
                default_pane_key(),
                snapshot(7),
                Some(AgentStatus::Working),
                None,
                None,
                PromptUpdate::Keep,
                true,
                None,
                None,
                None,
                live_bot,
                false,
                None,
                None,
                None,
            );
            let saved = store.get_agent(&default_pane_key()).unwrap().unwrap();
            saved.bot
        };

        assert!(mark.is_some());
        assert_eq!(report_bot(mark.clone()), mark);
        assert_eq!(report_bot(None), mark);
    }

    #[test]
    fn live_codemaxxing_is_stored_and_kept_when_option_disappears() {
        let (store, _dir) = temp_store();
        let report_cm = |live_cm: bool| {
            persist_agent_snapshot_locked(
                &store,
                default_pane_key(),
                snapshot(7),
                Some(AgentStatus::Working),
                None,
                None,
                PromptUpdate::Keep,
                true,
                None,
                None,
                None,
                None,
                live_cm,
                None,
                None,
                None,
            );
        };
        let stored_cm = || {
            store
                .get_agent(&default_pane_key())
                .unwrap()
                .unwrap()
                .codemaxxing
        };

        report_cm(false);
        assert!(!stored_cm());

        report_cm(true);
        assert!(stored_cm());

        report_cm(false);
        assert!(stored_cm());
    }

    fn stored_token(store: &StateStore) -> Option<String> {
        store
            .get_agent(&default_pane_key())
            .unwrap()
            .unwrap()
            .status_token
    }

    #[test]
    fn status_change_commits_one_transition_per_edge() {
        let (store, _dir) = temp_store();
        let working = report(&store, 7, AgentStatus::Working).unwrap();
        assert_eq!(working.previous, None);

        let waiting = report(&store, 7, AgentStatus::Waiting).unwrap();
        assert_eq!(waiting.previous, Some(AgentStatus::Working));
        assert_eq!(waiting.status, AgentStatus::Waiting);
        assert_ne!(waiting.token, working.token);
        assert_eq!(stored_token(&store), Some(waiting.token.clone()));

        assert_eq!(report(&store, 7, AgentStatus::Waiting), None);
        assert_eq!(stored_token(&store), Some(waiting.token.clone()));

        let done = report(&store, 7, AgentStatus::Done).unwrap();
        assert_eq!(done.previous, Some(AgentStatus::Waiting));
        assert_ne!(done.token, waiting.token);
    }

    #[test]
    fn returning_to_a_status_draws_a_new_token() {
        let (store, _dir) = temp_store();
        let first = report(&store, 7, AgentStatus::Waiting).unwrap();
        report(&store, 7, AgentStatus::Working).unwrap();
        let second = report(&store, 7, AgentStatus::Waiting).unwrap();
        assert_ne!(first.token, second.token);
    }

    #[test]
    fn recycled_pane_starts_without_previous_status() {
        let (store, _dir) = temp_store();
        let old = report(&store, 7, AgentStatus::Waiting).unwrap();
        let reused = report(&store, 8, AgentStatus::Waiting).unwrap();
        assert_eq!(reused.previous, None);
        assert_ne!(reused.token, old.token);
    }

    fn report_waiting(store: &StateStore, reason: Option<&str>) {
        persist_agent_snapshot_locked(
            store,
            default_pane_key(),
            snapshot(7),
            Some(AgentStatus::Waiting),
            None,
            None,
            PromptUpdate::Keep,
            true,
            None,
            None,
            None,
            None,
            false,
            None,
            reason.map(str::to_string),
            None,
        );
    }

    fn stored_reason(store: &StateStore) -> Option<String> {
        store
            .get_agent(&default_pane_key())
            .unwrap()
            .unwrap()
            .waiting_reason
    }

    #[test]
    fn waiting_reason_lives_only_while_waiting() {
        let (store, _dir) = temp_store();
        report_waiting(&store, Some("ship it?"));
        assert_eq!(stored_reason(&store).as_deref(), Some("ship it?"));

        persist_agent_snapshot_locked(
            &store,
            default_pane_key(),
            snapshot(7),
            None,
            Some("title".into()),
            None,
            PromptUpdate::Keep,
            true,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
        );
        assert_eq!(stored_reason(&store).as_deref(), Some("ship it?"));

        report_waiting(&store, None);
        assert_eq!(stored_reason(&store), None);

        report_waiting(&store, Some("again?"));
        report(&store, 7, AgentStatus::Working);
        assert_eq!(stored_reason(&store), None);
    }

    #[test]
    fn check_detail_clears_when_the_next_turn_starts() {
        let (store, _dir) = temp_store();
        persist_agent_snapshot_locked(
            &store,
            default_pane_key(),
            snapshot(7),
            Some(AgentStatus::Check),
            None,
            None,
            PromptUpdate::Keep,
            true,
            None,
            None,
            None,
            None,
            false,
            None,
            Some("Usage limit reached for 5 hour".to_string()),
            None,
        );
        assert_eq!(
            stored_reason(&store).as_deref(),
            Some("Usage limit reached for 5 hour")
        );

        report(&store, 7, AgentStatus::Working);
        assert_eq!(stored_reason(&store), None);
    }

    #[test]
    fn metadata_and_registration_writes_commit_no_transition() {
        let (store, _dir) = temp_store();
        report(&store, 7, AgentStatus::Waiting).unwrap();
        let token = stored_token(&store);
        let title_only = persist_agent_snapshot_locked(
            &store,
            default_pane_key(),
            snapshot(7),
            None,
            Some("title".into()),
            None,
            PromptUpdate::Keep,
            true,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
        );
        assert_eq!(title_only, None);
        assert_eq!(stored_token(&store), token);

        let registration = persist_agent_snapshot_locked(
            &store,
            default_pane_key(),
            snapshot(7),
            None,
            None,
            None,
            PromptUpdate::Clear,
            false,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
        );
        assert_eq!(registration, None);
        assert_eq!(stored_token(&store), None);
    }

    #[test]
    fn clear_drops_the_transition_token() {
        let (store, _dir) = temp_store();
        report(&store, 7, AgentStatus::Waiting).unwrap();
        store
            .clear_agent_status(&default_pane_key(), false)
            .unwrap();
        assert_eq!(stored_token(&store), None);
        let after = report(&store, 7, AgentStatus::Done);
        assert_eq!(after.map(|t| t.previous), Some(None));
    }

    #[test]
    fn registration_starts_activity_without_status() {
        assert_eq!(
            resolve_activity_ts(false, None, Some(AgentStatus::Done), Some(10), 20),
            Some(20)
        );
    }

    #[test]
    fn first_status_starts_new_activity() {
        assert_eq!(
            resolve_activity_ts(true, Some(AgentStatus::Working), None, Some(10), 20),
            Some(20)
        );
    }

    #[test]
    fn status_transition_starts_new_activity() {
        assert_eq!(
            resolve_activity_ts(
                true,
                Some(AgentStatus::Done),
                Some(AgentStatus::Working),
                Some(10),
                20,
            ),
            Some(20)
        );
    }

    #[test]
    fn repeated_status_preserves_activity() {
        assert_eq!(
            resolve_activity_ts(
                true,
                Some(AgentStatus::Working),
                Some(AgentStatus::Working),
                Some(10),
                20,
            ),
            Some(10)
        );
    }

    #[test]
    fn metadata_update_preserves_activity() {
        assert_eq!(
            resolve_activity_ts(true, None, None, Some(10), 20),
            Some(10)
        );
    }

    fn state_with_prompt(prompt: &str) -> AgentState {
        serde_json::from_value(serde_json::json!({
            "pane_key": {"backend": "tmux", "instance": "default", "pane_id": "%1"},
            "workdir": "/repo",
            "status": "working",
            "status_ts": 1,
            "pane_title": null,
            "pane_pid": 1,
            "command": "claude",
            "updated_ts": 1,
            "prompt": prompt,
        }))
        .unwrap()
    }

    #[test]
    fn prompt_survives_prompt_less_writes() {
        let existing = state_with_prompt("fix the bug");
        assert_eq!(
            resolve_prompt(PromptUpdate::Keep, Some(&existing)),
            Some("fix the bug".to_string())
        );
        assert_eq!(
            resolve_prompt(PromptUpdate::Set("next".into()), Some(&existing)),
            Some("next".to_string())
        );
        assert_eq!(resolve_prompt(PromptUpdate::Clear, Some(&existing)), None);
    }

    #[test]
    fn prompt_is_not_inherited_without_matching_state() {
        assert_eq!(resolve_prompt(PromptUpdate::Keep, None), None);
    }

    #[test]
    fn merge_keeps_existing_when_new_is_none() {
        let merged = merge_agent_kind(None, Some("claude".into()));
        assert_eq!(merged, Some("claude".into()));
    }

    #[test]
    fn merge_preserves_existing_against_drift() {
        let merged = merge_agent_kind(Some("vibe".into()), Some("claude".into()));
        assert_eq!(merged, Some("claude".into()));
    }

    #[test]
    fn merge_returns_none_when_both_none() {
        assert_eq!(merge_agent_kind(None, None), None);
    }

    #[test]
    fn merge_classifies_when_existing_is_none() {
        let merged = merge_agent_kind(Some("claude".into()), None);
        assert_eq!(merged, Some("claude".into()));
    }
}
