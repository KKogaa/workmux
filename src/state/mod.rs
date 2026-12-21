//! Filesystem-based state storage for workmux agents.
//!
//! This module provides persistent state storage that works across all
//! terminal multiplexer backends (tmux, WezTerm, Zellij).

pub mod run;
pub mod sent;
pub mod store;
#[cfg(test)]
pub(crate) mod test_support;
mod types;

use std::time::{SystemTime, UNIX_EPOCH};

use tracing::warn;

use crate::agent_identity::classify_agent_kind;
use crate::multiplexer::{AgentStatus, LivePaneSnapshot, Multiplexer, OrchestratorRef, RemoteRef};

pub use store::StateStore;
pub(crate) use store::{AgentStateCache, AgentStateSource, ResurrectionAgentState};
pub use types::{
    AgentState, GlobalSettings, LastDoneCycleState, OrchestratorStateMeta, PaneKey, RuntimeState,
};

/// How a state write changes the agent's latest user prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptUpdate {
    /// Preserve the stored prompt.
    Keep,
    /// Replace the stored prompt.
    Set(String),
    /// Remove the stored prompt.
    Clear,
}

/// What a local attach pane's state takes from its remote agent.
#[derive(Debug, Clone)]
pub struct RemoteUpdate {
    pub at: RemoteRef,
    /// Display path of the remote workspace.
    pub workdir: std::path::PathBuf,
    /// The node's status timestamp, on the laptop clock.
    pub status_ts: Option<u64>,
    pub title: Option<String>,
    pub agent_kind: Option<String>,
    pub detail: Option<String>,
}

/// A status change committed to the state store by one write.
///
/// Produced only when an explicit status differs from the status stored for
/// the same agent incarnation, or is the first status that incarnation
/// reports. Concurrent identical reports therefore yield one transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusTransition {
    pub pane_key: PaneKey,
    /// Status stored for the same agent incarnation before the write.
    pub previous: Option<AgentStatus>,
    pub status: AgentStatus,
    /// Token stored with the new status; see [`AgentState::status_token`].
    pub token: String,
}

/// Persist an agent state update to the StateStore.
///
/// For tmux, merges state from the same pane process and server lifecycle so
/// partial updates don't wipe other fields. Other backends merge by pane key:
/// - If `status` is Some, updates the agent's status. If None, preserves existing.
/// - If `title_override` is Some, uses it. If None, preserves existing stored title,
///   falling back to the live pane title.
/// - If `agent_session_id` is Some, uses it. If None, preserves the existing binding.
/// - `prompt` keeps, replaces or removes the stored prompt.
///
/// Logs warnings on failure without propagating errors (best-effort persistence).
/// Returns the status transition the write committed, if any.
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

/// Persist the state of a local pane relaying a remote agent. `status`
/// `None` keeps the stored status, as for [`persist_agent_update`].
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

/// Register a local pane relaying a remote workspace pane, with no status.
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

/// Register a live agent pane without assigning it an activity status.
///
/// Registration snapshots only live pane data, preventing state from an
/// unrelated agent process in the same pane from leaking into this record. A
/// hook-provided session ID binds later pane-less events to this registration.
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

/// Persist a just-launched orchestrator so it survives a crash that happens
/// before its first status hook.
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

/// Clear an agent's persisted status without deleting its state record.
///
/// An explicit clear is not a status transition, so the pane identity and
/// metadata (PID, command, title, agent session, kind) are preserved. Only the
/// status fields are reset for the exact pane key, so other panes and other
/// multiplexer instances keep their stored status.
///
/// `clear_prompt` also removes the stored prompt.
///
/// Logs warnings on failure without propagating errors (best-effort
/// persistence).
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
    let pane_key = PaneKey {
        backend: mux.name().to_string(),
        instance: mux.instance_id(),
        pane_id: pane_id.to_string(),
    };
    let result = (|| -> anyhow::Result<Option<StatusTransition>> {
        // Persistence is best-effort: unrelated writers must not keep a hook
        // retrying forever, and rejected snapshots must never be applied.
        const MAX_SNAPSHOT_ATTEMPTS: usize = 3;
        for _ in 0..MAX_SNAPSHOT_ATTEMPTS {
            let (expected_revision, expected_boot) = store.pane_revision(&pane_key)?;
            let snapshot = match mux.get_live_pane_snapshot(pane_id) {
                Ok(Some(snapshot)) => snapshot,
                Ok(None) => {
                    warn!(%pane_id, "pane not found, skipping state persist");
                    return Ok(None);
                }
                Err(error) => {
                    warn!(%error, "failed to get live pane snapshot, skipping state persist");
                    return Ok(None);
                }
            };
            // `None` means the pane file revision or compacted server boot changed:
            // retry. `Some(None)` is a committed write without a transition.
            if let Some(transition) = store.with_pane_revision(
                &pane_key,
                expected_revision.as_ref(),
                expected_boot.as_deref(),
                |store| {
                    Ok(persist_agent_snapshot_locked(
                        store,
                        pane_key.clone(),
                        snapshot,
                        status,
                        title_override.clone(),
                        agent_session_id.clone(),
                        prompt.clone(),
                        preserve_existing,
                        remote.clone(),
                        mux.pane_label(pane_id),
                        mux.pane_parent(pane_id),
                        mux.pane_codemaxxing(pane_id),
                        mux.pane_orchestrator_meta(pane_id),
                        waiting_reason.clone(),
                    ))
                },
            )? {
                return Ok(transition);
            }
        }
        warn!(%pane_id, "agent state changed during every snapshot attempt, skipping state persist");
        Ok(None)
    })();
    result.unwrap_or_else(|error| {
        warn!(%error, "failed to persist agent state");
        None
    })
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
    live_codemaxxing: bool,
    live_orchestrator: Option<OrchestratorStateMeta>,
    waiting_reason: Option<String>,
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

    // tmux pane PIDs and server lifecycles form a stable process identity.
    // Other backends retain their established pane-key merge behavior.
    let existing = preserve_existing
        .then(|| {
            store.get_agent(&pane_key).ok().flatten().filter(|state| {
                pane_key.backend != "tmux"
                    || (state.pane_pid == live_pid
                        && state
                            .boot_id
                            .as_deref()
                            .zip(boot_id.as_deref())
                            .is_some_and(|(stored, current)| {
                                store::same_server_boot("tmux", stored, current)
                            }))
            })
        })
        .flatten();

    // Resolve status: explicit update wins, otherwise preserve existing
    let final_status = status.or(existing.as_ref().and_then(|e| e.status));

    let previous_status = existing.as_ref().and_then(|state| state.status);

    // A remote agent's transitions happened on the node, at its timestamp.
    let transition_ts = remote
        .as_ref()
        .and_then(|update| update.status_ts)
        .filter(|_| status.is_some())
        .unwrap_or(now);

    // Preserve existing status_ts if status hasn't changed (avoids resetting timer)
    let status_ts = match final_status {
        None => None,
        Some(_) if remote.is_some() && status.is_some() => Some(transition_ts),
        Some(_) if final_status == previous_status => {
            Some(existing.as_ref().and_then(|e| e.status_ts).unwrap_or(now))
        }
        Some(_) => Some(now),
    };

    // An explicit status opens a new transition when it changes the status
    // of this incarnation or is the incarnation's first report.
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

    // Capture existing agent_kind before `existing` is consumed below.
    let existing_agent_kind = existing.as_ref().and_then(|e| e.agent_kind.clone());
    let label = live_label.or_else(|| existing.as_ref().and_then(|e| e.label.clone()));
    let parent = live_parent.or_else(|| existing.as_ref().and_then(|e| e.parent.clone()));
    let codemaxxing = live_codemaxxing || existing.as_ref().is_some_and(|e| e.codemaxxing);
    let orchestrator =
        live_orchestrator.or_else(|| existing.as_ref().and_then(|e| e.orchestrator.clone()));
    let agent_session_id = agent_session_id.or_else(|| {
        existing
            .as_ref()
            .and_then(|state| state.agent_session_id.clone())
    });

    let prompt = resolve_prompt(prompt, existing.as_ref());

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

    // Snapshot the live title for classification before the resolved
    // `pane_title` consumes `live_info.title`.
    let live_title_for_classify = live_info.title.clone();

    let existing_remote = existing.as_ref().and_then(|state| state.remote.clone());
    let existing_workdir = existing.as_ref().map(|state| state.workdir.clone());

    // Resolve title: explicit override wins, then existing stored title, then live
    let remote_title = remote.as_ref().and_then(|update| update.title.clone());
    let pane_title = title_override
        .or(remote_title)
        .or_else(|| existing.as_ref().and_then(|state| state.pane_title.clone()))
        .or(live_info.title);

    // Classify the agent kind once and lock it in. The classifier sees the
    // *live* title (not the merged `pane_title` above, which prefers the
    // stored value): a stale stored title would otherwise re-confirm the
    // previous identity even after the foreground command has changed.
    // Reconcile clears entries when it observes a foreground command change.
    // This path does not use the command as process identity because a status
    // hook can temporarily become the pane's foreground command.
    let agent_kind = match &remote {
        // The pane's foreground is the relay; the node knows the agent.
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
        codemaxxing,
        agent_session_id,
        prompt,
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
    // A token only needs to differ from earlier ones for the same pane; the
    // clock keeps it unique if the system RNG is unavailable.
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        bytes = (nanos ^ u128::from(std::process::id())).to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `existing` is already limited to the same agent process, so a kept prompt
/// never crosses into a new agent in a reused pane.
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

/// Merge a freshly classified agent kind with the previously cached one.
///
/// Locks in the first definitive answer: once `existing` is `Some(_)`, that
/// value is preserved. This guards against title drift (a non-agent process
/// printing a substring like "Vibe" or "◇" into the pane title and stealing
/// the cached identity). Pane reuse is handled separately by reconcile,
/// which removes the stored entry when `pane_current_command` changes.
fn merge_agent_kind(new: Option<String>, existing: Option<String>) -> Option<String> {
    existing.or(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiplexer::LivePaneInfo;
    use crate::state::test_support::{default_pane_key, temp_store};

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
            false,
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
            false,
            None,
            None,
        )
    }

    fn stored_label(store: &StateStore) -> Option<String> {
        store.get_agent(&default_pane_key()).unwrap().unwrap().label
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
                live_cm,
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

        // A repeated report keeps the transition and its token.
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
            false,
            None,
            reason.map(str::to_string),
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

        // A metadata write keeps the question while the agent still waits.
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
            false,
            None,
            None,
        );
        assert_eq!(stored_reason(&store).as_deref(), Some("ship it?"));

        // A permission prompt records waiting without a question.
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
            false,
            None,
            Some("Usage limit reached for 5 hour".to_string()),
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
            false,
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
            false,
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
        // Registration and pane reuse pass no existing state.
        assert_eq!(resolve_prompt(PromptUpdate::Keep, None), None);
    }

    #[test]
    fn merge_keeps_existing_when_new_is_none() {
        let merged = merge_agent_kind(None, Some("claude".into()));
        assert_eq!(merged, Some("claude".into()));
    }

    #[test]
    fn merge_preserves_existing_against_drift() {
        // Existing was correctly classified; a later tick whose title drifted
        // into another agent's fingerprint must not overwrite it.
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
