use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::agent_setup::{StatusCheck, claude};
use crate::config;
use crate::git;
use crate::multiplexer::{AgentPane, Multiplexer};
use crate::state::StateStore;

pub const HOOK_ALLOW_JSON: &str = r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#;

pub const HOOK_MISSING_HINT: &str = "Claude live switch needs the workmux hook: run workmux setup --hooks, then restart running agents once";

pub fn hook_response(enabled: bool) -> Option<String> {
    enabled.then(|| HOOK_ALLOW_JSON.to_string())
}

pub fn hook_installed() -> bool {
    matches!(claude::check(), Ok(StatusCheck::Installed))
}

pub fn enabled_for_dir(dir: &Path) -> bool {
    config::global_codemaxxing_enabled() || config::project_codemaxxing_enabled(dir)
}

/// Whether the permission hook may auto-approve in `pane_id`. Fails closed:
/// only panes of workmux-owned tmux windows can ever be approved.
pub fn enabled_for_pane(mux: &dyn Multiplexer, pane_id: &str, cwd: &Path) -> bool {
    pane_gate(mux, pane_id, || enabled_for_dir(cwd))
}

fn pane_gate(mux: &dyn Multiplexer, pane_id: &str, dir_enabled: impl FnOnce() -> bool) -> bool {
    if mux.name() != "tmux" {
        return false;
    }
    let own_orchestrator = mux.pane_orchestrator_id(pane_id);
    if !mux.pane_has_workmux_token(pane_id) && own_orchestrator.is_none() {
        return false;
    }
    if dir_enabled() {
        return true;
    }
    let ids = mux.codemaxxing_orchestrator_ids();
    own_orchestrator.is_some_and(|id| ids.contains(&id))
        || mux
            .pane_parent(pane_id)
            .is_some_and(|parent| ids.contains(&parent.id))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Global,
    /// Main worktree root of the project.
    Project(PathBuf),
    /// Orchestrator id.
    Orchestrator(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentOutcome {
    Live,
    AlreadyOn,
    RestartToApply { harness: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Window name and what happens to its agent.
    pub entries: Vec<(String, AgentOutcome)>,
}

impl ApplyReport {
    fn names(&self, wanted: impl Fn(&AgentOutcome) -> bool) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|(_, outcome)| wanted(outcome))
            .map(|(name, _)| name.as_str())
            .collect()
    }

    pub fn summary(&self) -> String {
        let live = self.names(|o| *o == AgentOutcome::Live).len();
        let already = self.names(|o| *o == AgentOutcome::AlreadyOn).len();
        let restart = self
            .names(|o| matches!(o, AgentOutcome::RestartToApply { .. }))
            .len();
        format!("{live} live, {already} already on, {restart} restart to apply")
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let live = self.names(|o| *o == AgentOutcome::Live);
        if !live.is_empty() {
            lines.push(format!("live: {}", live.join(", ")));
        }
        let already = self.names(|o| *o == AgentOutcome::AlreadyOn);
        if !already.is_empty() {
            lines.push(format!("already on: {}", already.join(", ")));
        }
        let restart: Vec<String> = self
            .entries
            .iter()
            .filter_map(|(name, outcome)| match outcome {
                AgentOutcome::RestartToApply { harness } => Some(format!("{name} ({harness})")),
                _ => None,
            })
            .collect();
        if !restart.is_empty() {
            lines.push(format!("restart to apply: {}", restart.join(", ")));
        }
        lines
    }
}

pub fn classify(
    agents: &[AgentPane],
    scope: &Scope,
    hook_installed: bool,
    main_root_of: impl Fn(&Path) -> Option<PathBuf>,
    in_orchestrator: impl Fn(&AgentPane, &str) -> bool,
) -> ApplyReport {
    let entries = agents
        .iter()
        .filter(|agent| match scope {
            Scope::Global => true,
            Scope::Project(root) => main_root_of(&agent.path).as_ref() == Some(root),
            Scope::Orchestrator(id) => in_orchestrator(agent, id),
        })
        .map(|agent| {
            let kind = agent.agent_kind.as_deref();
            let outcome = if agent.codemaxxing {
                AgentOutcome::AlreadyOn
            } else if kind == Some("claude") && hook_installed {
                AgentOutcome::Live
            } else {
                AgentOutcome::RestartToApply {
                    harness: kind.unwrap_or("unknown").to_string(),
                }
            };
            (agent.window_name.clone(), outcome)
        })
        .collect();
    ApplyReport { entries }
}

pub fn main_root_of(path: &Path) -> Option<PathBuf> {
    git::get_main_worktree_root_in(Some(path))
        .ok()
        .and_then(|root| root.canonicalize().ok())
}

pub fn report(mux: &dyn Multiplexer, scope: Scope) -> Result<ApplyReport> {
    let agents = StateStore::new()?.load_reconciled_agents(mux)?;
    Ok(classify(
        &agents,
        &scope,
        hook_installed(),
        main_root_of,
        |agent, id| {
            agent.parent.as_ref().is_some_and(|p| p.id == id)
                || mux.pane_orchestrator_id(&agent.pane_id).as_deref() == Some(id)
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::create::tests::TestMux;

    fn agent(
        window: &str,
        pane: &str,
        path: &str,
        kind: &str,
        flagged: bool,
        parent: Option<&str>,
    ) -> AgentPane {
        serde_json::from_value(serde_json::json!({
            "session": "s",
            "window_name": window,
            "pane_id": pane,
            "path": path,
            "agent_kind": kind,
            "codemaxxing": flagged,
            "parent": parent.map(|id| serde_json::json!({"id": id, "name": "orch"})),
        }))
        .unwrap()
    }

    fn roots(path: &Path) -> Option<PathBuf> {
        path.starts_with("/repo-a")
            .then(|| PathBuf::from("/repo-a"))
    }

    fn by_orch(agent: &AgentPane, id: &str) -> bool {
        agent.parent.as_ref().is_some_and(|p| p.id == id) || agent.pane_id == "%orch"
    }

    #[test]
    fn classify_labels_each_agent_in_scope() {
        let agents = vec![
            agent("wm-claude", "%1", "/repo-a/wt", "claude", false, Some("o1")),
            agent("wm-flagged", "%2", "/repo-a/wt2", "claude", true, None),
            agent("wm-agy", "%3", "/repo-a/wt3", "agy", false, None),
            agent("wm-other", "%4", "/repo-b/wt", "claude", false, None),
            agent("orch", "%orch", "/repo-b", "claude", false, None),
        ];
        let project = classify(
            &agents,
            &Scope::Project("/repo-a".into()),
            true,
            roots,
            by_orch,
        );
        assert_eq!(
            project.entries,
            vec![
                ("wm-claude".to_string(), AgentOutcome::Live),
                ("wm-flagged".to_string(), AgentOutcome::AlreadyOn),
                (
                    "wm-agy".to_string(),
                    AgentOutcome::RestartToApply {
                        harness: "agy".into()
                    }
                ),
            ]
        );
        assert_eq!(
            project.summary(),
            "1 live, 1 already on, 1 restart to apply"
        );

        let no_hook = classify(
            &agents,
            &Scope::Project("/repo-a".into()),
            false,
            roots,
            by_orch,
        );
        assert_eq!(
            no_hook.entries[0].1,
            AgentOutcome::RestartToApply {
                harness: "claude".into()
            }
        );

        let orch = classify(
            &agents,
            &Scope::Orchestrator("o1".into()),
            true,
            roots,
            by_orch,
        );
        let names: Vec<_> = orch.entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["wm-claude", "orch"]);

        let global = classify(&agents, &Scope::Global, true, roots, by_orch);
        assert_eq!(global.entries.len(), 5);
        assert!(
            global
                .lines()
                .iter()
                .any(|l| l.starts_with("restart to apply: wm-agy (agy)"))
        );
    }

    fn owned_mux() -> TestMux {
        let mux = TestMux::default();
        mux.owned_panes.lock().unwrap().insert("%1".into());
        mux
    }

    #[test]
    fn hook_answer_is_exact_allow_json_or_nothing() {
        assert_eq!(hook_response(true).as_deref(), Some(HOOK_ALLOW_JSON));
        assert_eq!(hook_response(false), None);
        let value: serde_json::Value = serde_json::from_str(HOOK_ALLOW_JSON).unwrap();
        assert_eq!(value["hookSpecificOutput"]["decision"]["behavior"], "allow");
    }

    #[test]
    fn pane_gate_follows_orchestrator_and_parent_and_fails_closed() {
        let mux = owned_mux();
        assert!(!pane_gate(&mux, "%1", || false));
        assert!(pane_gate(&mux, "%1", || true));

        mux.set_window_orchestrator_id("%1", "o-own").unwrap();
        mux.orchestrator_codemaxxing
            .lock()
            .unwrap()
            .insert("o-own".into());
        assert!(pane_gate(&mux, "%1", || false));
        mux.orchestrator_codemaxxing.lock().unwrap().clear();
        assert!(!pane_gate(&mux, "%1", || false));

        let mux = owned_mux();
        mux.set_window_parent(
            "%1",
            &crate::multiplexer::OrchestratorRef {
                id: "o-par".into(),
                name: "p".into(),
            },
        )
        .unwrap();
        assert!(!pane_gate(&mux, "%1", || false));
        mux.orchestrator_codemaxxing
            .lock()
            .unwrap()
            .insert("o-par".into());
        assert!(pane_gate(&mux, "%1", || false));

        assert!(!pane_gate(&mux, "%unowned", || true));
    }
}
