use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::agent_setup::{StatusCheck, claude};
use crate::command::set_window_status::HookInput;
use crate::config::{self, DenyRule};
use crate::git;
use crate::multiplexer::{AgentPane, Multiplexer};
use crate::state::StateStore;

mod bot_buttons;
pub(crate) mod bot_guard;
pub mod deny;
mod folder_search;
pub(crate) mod shell_text;

pub const HOOK_ALLOW_JSON: &str = r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#;

pub const HOOK_MISSING_HINT: &str = "Claude live switch needs the workmux hook: run workmux setup --hooks, then restart running agents once";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookGate {
    pub auto_approve: bool,
    pub guarded: bool,
}

pub fn gate_for_pane(mux: &dyn Multiplexer, pane_id: &str, cwd: &Path) -> HookGate {
    let auto_approve = enabled_for_pane(mux, pane_id, cwd);
    HookGate {
        auto_approve,
        guarded: auto_approve || mux.pane_codemaxxing(pane_id),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookAnswer {
    pub json: String,
    pub denial: Option<String>,
}

pub(crate) fn hook_response(
    gate: HookGate,
    hook: Option<&HookInput>,
    cwd: &Path,
    rules: impl FnOnce() -> Result<Vec<DenyRule>>,
) -> Option<HookAnswer> {
    if !gate.guarded {
        return None;
    }
    let permission_request = hook.and_then(HookInput::event) == Some("PermissionRequest");
    if let Some(reason) = refusal_reason(hook, cwd, rules) {
        return Some(deny_answer(
            permission_request,
            format!("workmux deny: {reason}"),
        ));
    }
    (permission_request && gate.auto_approve).then(|| HookAnswer {
        json: HOOK_ALLOW_JSON.to_string(),
        denial: None,
    })
}

pub fn check_command(cwd: &Path, command: &str) -> Option<String> {
    if !cwd.is_dir() {
        return Some(format!(
            "invalid-config: cwd is not a directory: {}",
            cwd.display()
        ));
    }
    if command.trim().is_empty() {
        return Some("unreadable-request".to_string());
    }
    let input = serde_json::json!({ "command": command });
    refusal_reason_for_tool("Bash", &input, cwd, || deny::rules_for(cwd))
}

fn refusal_reason(
    hook: Option<&HookInput>,
    cwd: &Path,
    rules: impl FnOnce() -> Result<Vec<DenyRule>>,
) -> Option<String> {
    let Some((tool, input)) = hook.and_then(HookInput::tool_call) else {
        return Some("unreadable-request".to_string());
    };
    refusal_reason_for_tool(tool, input, cwd, rules)
}

fn refusal_reason_for_tool(
    tool: &str,
    input: &serde_json::Value,
    cwd: &Path,
    rules: impl FnOnce() -> Result<Vec<DenyRule>>,
) -> Option<String> {
    let verdict = rules().and_then(|rules| {
        if let Some(rule) = deny::matching_rule(&rules, tool, input)? {
            return Ok(Some(rule));
        }
        let command = input.get("command").and_then(serde_json::Value::as_str);
        if let Some(command) = command
            && deny::pushes_current_branch(command)
            && (deny::moves_before_push(command) || on_default_branch(cwd)?)
        {
            return Ok(Some("git-push-default-branch".to_string()));
        }
        Ok(None)
    });
    verdict.unwrap_or_else(|error| Some(format!("invalid-config: {error:#}")))
}

fn on_default_branch(cwd: &Path) -> Result<bool> {
    let current = git::get_current_branch_in(cwd)?;
    let default = git::get_default_branch_in(Some(cwd)).ok();
    let is_default =
        |name: &str| deny::FALLBACK_BRANCHES.contains(&name) || default.as_deref() == Some(name);
    Ok(is_default(&current) || git::get_push_branch_in(cwd).is_some_and(|name| is_default(&name)))
}

fn deny_answer(permission_request: bool, message: String) -> HookAnswer {
    let specific = if permission_request {
        serde_json::json!({
            "hookEventName": "PermissionRequest",
            "decision": {"behavior": "deny", "message": message},
        })
    } else {
        serde_json::json!({
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": message,
        })
    };
    HookAnswer {
        json: serde_json::json!({"hookSpecificOutput": specific, "systemMessage": message})
            .to_string(),
        denial: Some(message),
    }
}

pub fn hook_installed() -> bool {
    matches!(claude::check(), Ok(StatusCheck::Installed))
}

pub fn enabled_for_dir(dir: &Path) -> bool {
    config::global_codemaxxing_enabled() || config::project_codemaxxing_enabled(dir)
}

pub fn supported_on(mux: &dyn Multiplexer) -> bool {
    mux.name() == "tmux"
}

pub fn orchestrator_default(mux: &dyn Multiplexer, dir: &Path) -> bool {
    orchestrator_gate(mux, || enabled_for_dir(dir))
}

fn orchestrator_gate(mux: &dyn Multiplexer, dir_enabled: impl FnOnce() -> bool) -> bool {
    supported_on(mux) && dir_enabled()
}

pub fn enabled_for_pane(mux: &dyn Multiplexer, pane_id: &str, cwd: &Path) -> bool {
    pane_gate(mux, pane_id, || enabled_for_dir(cwd))
}

fn pane_gate(mux: &dyn Multiplexer, pane_id: &str, dir_enabled: impl FnOnce() -> bool) -> bool {
    if !supported_on(mux) || mux.pane_is_chat(pane_id) {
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
    Project(PathBuf),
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

    #[test]
    fn a_new_orchestrator_follows_the_project_only_where_the_switch_works() {
        use crate::multiplexer::{BackendType, create_backend};

        let tmux = TestMux::default();
        assert!(orchestrator_gate(&tmux, || true));
        assert!(!orchestrator_gate(&tmux, || false));
        for backend in [BackendType::Kitty, BackendType::WezTerm, BackendType::Rex] {
            let mux = create_backend(backend);
            assert!(!orchestrator_gate(mux.as_ref(), || true), "{}", mux.name());
        }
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

    const ON: HookGate = HookGate {
        auto_approve: true,
        guarded: true,
    };
    const BYPASS: HookGate = HookGate {
        auto_approve: false,
        guarded: true,
    };
    const OFF: HookGate = HookGate {
        auto_approve: false,
        guarded: false,
    };

    fn call(event: &str, command: &str) -> HookInput {
        serde_json::from_value(serde_json::json!({
            "hook_event_name": event,
            "tool_name": "Bash",
            "tool_input": {"command": command},
        }))
        .unwrap()
    }

    fn answer(gate: HookGate, hook: Option<&HookInput>) -> Option<HookAnswer> {
        hook_response(gate, hook, Path::new("/nowhere"), || {
            Ok(deny::default_rules(&["main".to_string()]))
        })
    }

    fn json_of(answer: Option<HookAnswer>) -> serde_json::Value {
        serde_json::from_str(&answer.unwrap().json).unwrap()
    }

    #[test]
    fn unmatched_permission_requests_are_allowed_only_under_codemaxxing() {
        let hook = call("PermissionRequest", "cargo test");
        assert_eq!(answer(ON, Some(&hook)).unwrap().json, HOOK_ALLOW_JSON);
        assert_eq!(answer(BYPASS, Some(&hook)), None);
        assert_eq!(answer(OFF, Some(&hook)), None);
        assert_eq!(answer(ON, Some(&call("PreToolUse", "cargo test"))), None);
    }

    #[test]
    fn matched_calls_are_denied_with_the_rule_name() {
        let request = call("PermissionRequest", "npm publish");
        let value = json_of(answer(ON, Some(&request)));
        let decision = &value["hookSpecificOutput"]["decision"];
        assert_eq!(decision["behavior"], "deny");
        assert_eq!(decision["message"], "workmux deny: npm-publish");
        assert_eq!(value["systemMessage"], "workmux deny: npm-publish");

        let pre = call("PreToolUse", "npm publish");
        let value = json_of(answer(BYPASS, Some(&pre)));
        assert_eq!(value["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(answer(OFF, Some(&pre)), None);
    }

    #[test]
    fn a_pane_launched_with_the_skip_flag_is_guarded() {
        let mux = owned_mux();
        mux.set_pane_codemaxxing("%1", true).unwrap();
        assert!(gate_for_pane(&mux, "%1", Path::new("/nowhere")).guarded);
    }

    #[test]
    fn a_bare_push_to_an_upstream_default_branch_is_denied() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&["remote", "add", "origin", "."]);
        git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
        git(&["checkout", "-q", "-b", "feat/x"]);
        assert!(!on_default_branch(dir.path()).unwrap());
        git(&["config", "push.default", "upstream"]);
        git(&["branch", "-q", "--set-upstream-to=origin/main"]);
        assert!(on_default_branch(dir.path()).unwrap());
    }

    #[test]
    fn unchecked_calls_are_denied() {
        let denial = |answer: Option<HookAnswer>| answer.unwrap().denial.unwrap();
        assert_eq!(denial(answer(ON, None)), "workmux deny: unreadable-request");
        let hook = call("PermissionRequest", "ls");
        let broken = hook_response(ON, Some(&hook), Path::new("/nowhere"), || {
            anyhow::bail!("deny rule 'x' has no pattern")
        });
        assert_eq!(
            denial(broken),
            "workmux deny: invalid-config: deny rule 'x' has no pattern"
        );
    }

    #[test]
    fn check_command_allows_safe_commands_refuses_denied_and_never_runs_them() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(dir.path())
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "init"]);

        let marker = dir.path().join("must-not-exist");
        let touch = format!("touch {}", marker.display());
        assert_eq!(check_command(dir.path(), &touch), None);
        assert!(!marker.exists());

        assert_eq!(
            check_command(dir.path(), "git push --force origin feat/x").as_deref(),
            Some("git-force-push")
        );
        assert_eq!(
            check_command(dir.path(), "git push origin main").as_deref(),
            Some("git-push-default-branch")
        );
        assert_eq!(
            check_command(dir.path(), "git push").as_deref(),
            Some("git-push-default-branch")
        );
        assert_eq!(check_command(dir.path(), "git push origin feat/x"), None);

        git(&["checkout", "-q", "-b", "feat/x"]);
        assert_eq!(check_command(dir.path(), "git push"), None);
        assert_eq!(
            check_command(dir.path(), "cd ../other && git push").as_deref(),
            Some("git-push-default-branch")
        );
    }

    #[test]
    fn check_command_applies_repo_rules_and_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q", "-b", "feat/x"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(init.success());

        let config = dir.path().join(".workmux.yaml");
        std::fs::write(
            &config,
            "codemaxxing:\n  deny:\n    - name: no-deploy\n      pattern: deploy-it\n",
        )
        .unwrap();
        assert_eq!(
            check_command(dir.path(), "bash deploy-it").as_deref(),
            Some("no-deploy")
        );
        assert_eq!(check_command(dir.path(), "echo ok"), None);

        std::fs::write(&config, "codemaxxing:\n  deny:\n").unwrap();
        assert!(
            check_command(dir.path(), "echo ok")
                .is_some_and(|reason| reason.starts_with("invalid-config:"))
        );

        assert_eq!(
            check_command(dir.path(), "   ").as_deref(),
            Some("unreadable-request")
        );
        let missing = dir.path().join("does-not-exist");
        assert!(
            check_command(&missing, "echo ok")
                .is_some_and(|reason| reason.starts_with("invalid-config:"))
        );
    }

    #[test]
    fn check_command_uses_read_env_file_shell_analysis() {
        let dir = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q", "-b", "feat/x"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(init.success());

        assert_eq!(
            check_command(dir.path(), "jq -r '.environment' a.json"),
            None
        );
        assert_eq!(
            check_command(dir.path(), "cat .env").as_deref(),
            Some("read-env-file")
        );
    }

    #[test]
    fn pane_gate_never_approves_for_the_chat() {
        let mux = owned_mux();
        assert!(pane_gate(&mux, "%1", || true));
        mux.set_pane_chat("%1", None).unwrap();
        assert!(!pane_gate(&mux, "%1", || true));
    }

    #[test]
    fn pane_gate_never_approves_for_a_bot_chat() {
        let mux = owned_mux();
        mux.set_pane_bot_chat("%1", "0123456789ab", None).unwrap();
        assert!(!pane_gate(&mux, "%1", || true));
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
