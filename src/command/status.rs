use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use serde::Serialize;
use tabled::{
    Table, Tabled,
    settings::{Padding, Style, object::Columns},
};

use crate::command::orchestrator_lifecycle;
use crate::git;
use crate::multiplexer::{AgentPane, AgentStatus, create_backend, detect_backend_strict};
use crate::remote::{self, cache::WorkspaceRecord};
use crate::state::StateStore;
use crate::state::store::ReconciledAgentReport;
use crate::util;
use crate::workflow;

#[derive(Serialize)]
struct StatusEntry {
    name: Option<String>,
    worktree: String,
    branch: String,
    project: Option<String>,
    project_path: Option<PathBuf>,
    status: String,
    elapsed_secs: Option<u64>,
    title: Option<String>,
    pane_id: String,
    workdir: PathBuf,
    agent_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    codemaxxing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    handed_off_to: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    needs_human: bool,
    session: Option<String>,
    window_name: Option<String>,
    updated_ts: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<GitInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remote: Option<RemoteStatus>,
}

impl StatusEntry {
    fn is_remote_pane(&self, pane: usize) -> bool {
        self.remote
            .as_ref()
            .is_some_and(|remote| remote.pane == pane)
    }
}

#[derive(Serialize)]
struct RemoteStatus {
    name: String,
    host: String,
    ws_id: String,
    pane: usize,
    attached: bool,
    connected: bool,
    last_seen: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ended: Option<crate::multiplexer::EndReason>,
}

#[derive(Serialize)]
struct StatusContext {
    backend: String,
    instance: String,
}

#[derive(Serialize)]
struct StatusScope {
    repository: Option<PathBuf>,
    all: bool,
    targets: Vec<String>,
}

#[derive(Serialize)]
struct StatusTargetError {
    target: String,
    code: &'static str,
    message: String,
}

#[derive(Serialize)]
struct StatusOutput {
    context: StatusContext,
    scope: StatusScope,
    state_files_total: usize,
    state_files_invalid: usize,
    state_files_invalid_unattributed: usize,
    state_files_invalid_matching_context: usize,
    state_files_matching_context: usize,
    reconciled_agent_count: usize,
    agents: Vec<StatusEntry>,
    target_errors: Vec<StatusTargetError>,
}

#[derive(Serialize, Clone)]
struct GitInfo {
    has_staged: bool,
    has_unstaged: bool,
    has_unmerged_commits: bool,
}

struct StatusRow {
    project: String,
    session: String,
    worktree: String,
    status: String,
    elapsed: String,
    git: String,
    title: String,
}

impl Tabled for StatusRow {
    const LENGTH: usize = 7;

    fn fields(&self) -> Vec<Cow<'_, str>> {
        vec![
            Cow::Borrowed(&self.project),
            Cow::Borrowed(&self.session),
            Cow::Borrowed(&self.worktree),
            Cow::Borrowed(&self.status),
            Cow::Borrowed(&self.elapsed),
            Cow::Borrowed(&self.git),
            Cow::Borrowed(&self.title),
        ]
    }

    fn headers() -> Vec<Cow<'static, str>> {
        vec![
            Cow::Borrowed("PROJECT"),
            Cow::Borrowed("SESSION"),
            Cow::Borrowed("WORKTREE"),
            Cow::Borrowed("STATUS"),
            Cow::Borrowed("ELAPSED"),
            Cow::Borrowed("GIT"),
            Cow::Borrowed("TITLE"),
        ]
    }
}

fn git_label(git: &Option<GitInfo>) -> String {
    let Some(g) = git else {
        return "-".to_string();
    };
    let mut parts = Vec::new();
    if g.has_staged {
        parts.push("staged");
    }
    if g.has_unstaged {
        parts.push("unstaged");
    }
    if g.has_unmerged_commits {
        parts.push("unmerged");
    }
    if parts.is_empty() {
        "clean".to_string()
    } else {
        parts.join(",")
    }
}

fn spans_projects(unscoped: bool, entries: &[StatusEntry]) -> bool {
    unscoped
        || entries
            .iter()
            .any(|e| e.project_path != entries[0].project_path)
}

fn sessions_match_projects(entries: &[StatusEntry]) -> bool {
    entries.iter().all(|e| e.session == e.project)
}

fn worktree_cell(entry: &StatusEntry) -> String {
    if let Some(remote) = &entry.remote {
        let label = remote::agents::label(&entry.worktree, &remote.name);
        return with_branch(label, &entry.worktree, &entry.branch);
    }
    let handle = entry
        .name
        .as_deref()
        .map_or(entry.worktree.as_str(), workflow::bare_agent_name);
    with_branch(handle.to_string(), handle, &entry.branch)
}

fn with_branch(label: String, handle: &str, branch: &str) -> String {
    if branch == handle {
        return label;
    }
    format!("{label} ({branch})")
}

fn status_label(status: Option<AgentStatus>) -> String {
    match status {
        Some(AgentStatus::Working) => "working".to_string(),
        Some(AgentStatus::Waiting) => "waiting".to_string(),
        Some(AgentStatus::Check) => "check".to_string(),
        Some(AgentStatus::Done) => "done".to_string(),
        None => "-".to_string(),
    }
}

fn optional_name(name: &str) -> Option<String> {
    (!name.is_empty()).then(|| name.to_string())
}

fn normalized_branch(branch: String) -> String {
    if branch.is_empty() {
        "(detached)".to_string()
    } else {
        branch
    }
}

fn status_entry(
    agent: &AgentPane,
    worktree: String,
    branch: String,
    (project, project_path): (Option<String>, Option<PathBuf>),
    now: u64,
    git: Option<GitInfo>,
) -> StatusEntry {
    StatusEntry {
        name: agent.name.clone(),
        worktree,
        branch,
        project,
        project_path,
        status: status_label(agent.status),
        elapsed_secs: agent.status_ts.map(|ts| now.saturating_sub(ts)),
        title: agent
            .pane_title
            .clone()
            .filter(|t| !crate::agent_display::is_injected_pane_title(t, &[])),
        pane_id: agent.pane_id.clone(),
        workdir: agent.path.clone(),
        agent_kind: agent.agent_kind.clone(),
        label: agent.label.clone(),
        codemaxxing: agent.codemaxxing,
        reason: agent
            .waiting_reason
            .clone()
            .filter(|_| agent.status == Some(AgentStatus::Waiting)),
        detail: agent
            .waiting_reason
            .clone()
            .filter(|_| agent.status == Some(AgentStatus::Check)),
        handed_off_to: None,
        needs_human: false,
        session: optional_name(&agent.session),
        window_name: optional_name(&agent.window_name),
        updated_ts: agent.updated_ts,
        git,
        remote: None,
    }
}

fn mark_failovers(entries: &mut [StatusEntry], mux: &dyn crate::multiplexer::Multiplexer) {
    if entries.is_empty() {
        return;
    }
    let (ledger, boot) = crate::failover::ledger_for_display(mux);
    apply_ledger(entries, &ledger, boot.as_deref());
}

fn apply_ledger(entries: &mut [StatusEntry], ledger: &crate::failover::Ledger, boot: Option<&str>) {
    for entry in entries {
        if let Some(link) = ledger.handed_off_pane(&entry.pane_id, boot) {
            entry.status = crate::failover::HANDED_OFF.to_string();
            entry.handed_off_to = Some(link.to_handle.clone());
            entry.detail = None;
        } else if ledger.needs_human(&entry.pane_id, boot) {
            entry.needs_human = true;
        }
    }
}

fn remote_entry(agent: &AgentPane, record: &WorkspaceRecord, now: u64) -> StatusEntry {
    let project = record
        .project_root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    StatusEntry {
        remote: agent.remote.as_ref().map(|remote| RemoteStatus {
            name: remote.at.remote.clone(),
            host: remote.host.clone(),
            ws_id: remote.at.ws_id.clone(),
            pane: remote.at.pane,
            attached: remote.attached,
            connected: remote.connected,
            last_seen: remote.last_seen,
            ended: remote.ended,
        }),
        ..status_entry(
            agent,
            record.handle.clone(),
            record.branch.clone(),
            (project, Some(record.project_root.clone())),
            now,
            None,
        )
    }
}

fn remote_entries(
    config: &crate::config::Config,
    records: &[WorkspaceRecord],
    observations: &HashMap<String, remote::observe::Observation>,
    attached: &[AgentPane],
    now: u64,
) -> Vec<StatusEntry> {
    let hosts = remote::agents::hosts(config);
    records
        .iter()
        .flat_map(|record| {
            remote::agents::rows(
                std::slice::from_ref(record),
                attached,
                observations,
                &hosts,
                now,
            )
            .into_iter()
            .map(|agent| remote_entry(&agent, record, now))
            .collect::<Vec<_>>()
        })
        .collect()
}

fn compute_git_info(wt_path: &std::path::Path, branch: &str) -> Result<GitInfo> {
    let has_staged = git::has_staged_changes(wt_path)?;
    let has_unstaged = git::has_unstaged_changes(wt_path)?;
    let main = git::get_default_branch_in(Some(wt_path))?;
    let base = git::get_merge_base_in(Some(wt_path), &main)?;
    Ok(GitInfo {
        has_staged,
        has_unstaged,
        has_unmerged_commits: branch != base && !git::is_ancestor_in(wt_path, "HEAD", &base),
    })
}

pub fn run(worktrees: &[String], json: bool, all: bool, show_git: bool) -> Result<()> {
    let mux = create_backend(detect_backend_strict()?);
    crate::state::ensure_agent_names(mux.as_ref());
    let store = StateStore::open_read_only()?;
    let mut report = match store.load_reconciled_agent_report(mux.as_ref()) {
        Ok(report) => report,
        Err(error)
            if !worktrees.is_empty()
                && worktrees
                    .iter()
                    .all(|name| remote::agents::find_target(name).is_some()) =>
        {
            tracing::debug!(%error, "status: no local agents");
            ReconciledAgentReport {
                backend: mux.name().to_string(),
                ..Default::default()
            }
        }
        Err(error) => return Err(error),
    };
    let mut agent_panes = std::mem::take(&mut report.agents);
    crate::command::agent_scope::retain_workmux_agents(
        &crate::config::Config::load(None).unwrap_or_default(),
        mux.as_ref(),
        &mut agent_panes,
    );
    crate::dialog::overlay(&mut agent_panes, mux.as_ref());
    let attached = std::mem::take(&mut report.remote_agents);
    let invalid_state_failures =
        report.state_files_invalid_matching_context + report.state_files_invalid_unattributed;
    if invalid_state_failures > 0 {
        return Err(anyhow!(
            "{} invalid agent state file(s) for {} instance {} or with unattributable filenames; inspect the workmux agents state directory",
            invalid_state_failures,
            report.backend,
            report.instance
        ));
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let config = crate::config::Config::load(None).unwrap_or_default();
    let in_repo = git::get_repo_root_if_present()?.is_some();
    let remote_scope = if worktrees.is_empty() && !all && in_repo {
        remote::cache::for_project(&git::get_main_worktree_root()?)
    } else {
        remote::cache::all()
    };
    let observations = remote::agents::observations(&config, &remote_scope, true);
    let idle_panes: HashSet<String> = agent_panes
        .iter()
        .filter(|agent| orchestrator_lifecycle::is_idle(agent, config.orchestrator.window_name()))
        .map(|agent| agent.pane_id.clone())
        .collect();

    let reconciled_agent_count = agent_panes.len();
    let mut entries: Vec<StatusEntry> = Vec::new();
    let mut target_errors = Vec::new();
    let mut remote_records = Vec::new();
    let repository;

    if worktrees.is_empty() {
        if !all && git::get_repo_root_if_present()?.is_some() {
            let listing = git::list_worktrees_with_main_in(None)?;
            let worktree_paths = listing.canonical_paths();
            let all_worktrees = listing.worktrees;
            let main_root = git::get_main_worktree_root()?;
            remote_records = remote::cache::for_project(&main_root);
            remote_records.retain(|record| !record.cleanup_pending());
            repository = Some(main_root);
            let has_scoped_agents = all_worktrees.iter().any(|(wt_path, _)| {
                !workflow::match_agents_to_worktree(&agent_panes, wt_path, &worktree_paths)
                    .is_empty()
            });
            let merge_base = if show_git && has_scoped_agents {
                let main = git::get_default_branch()?;
                Some(git::get_merge_base(&main)?)
            } else {
                None
            };

            for (wt_path, branch) in &all_worktrees {
                let matching =
                    workflow::match_agents_to_worktree(&agent_panes, wt_path, &worktree_paths);
                if matching.is_empty() {
                    continue;
                }
                let worktree_name = wt_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("unknown")
                    .to_string();
                let git_info = if show_git {
                    Some(GitInfo {
                        has_staged: git::has_staged_changes(wt_path)?,
                        has_unstaged: git::has_unstaged_changes(wt_path)?,
                        has_unmerged_commits: merge_base.as_deref().is_some_and(|base| {
                            branch != base && !git::is_ancestor_in(wt_path, "HEAD", base)
                        }),
                    })
                } else {
                    None
                };

                entries.extend(matching.into_iter().map(|agent| {
                    status_entry(
                        agent,
                        worktree_name.clone(),
                        branch.clone(),
                        git::project_identity(&agent.path),
                        now,
                        git_info.clone(),
                    )
                }));
            }
        } else {
            repository = None;
            remote_records = remote::cache::all();
            remote_records.retain(|record| !record.cleanup_pending());
            for agent in &agent_panes {
                let worktree_path =
                    workflow::find_worktree_root(&agent.path).unwrap_or_else(|| agent.path.clone());
                let worktree_name = worktree_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("unknown")
                    .to_string();
                let branch = match git::get_branch_for_worktree(&worktree_path) {
                    Ok(branch) => normalized_branch(branch),
                    Err(error) if show_git => return Err(error),
                    Err(_) => worktree_name.clone(),
                };
                let git_info = if show_git {
                    Some(compute_git_info(&worktree_path, &branch)?)
                } else {
                    None
                };
                entries.push(status_entry(
                    agent,
                    worktree_name,
                    branch,
                    git::project_identity(&agent.path),
                    now,
                    git_info,
                ));
            }
        }
    } else {
        repository = if git::get_repo_root_if_present()?.is_some() {
            Some(git::get_main_worktree_root()?)
        } else {
            None
        };
        for name in worktrees {
            if let Some(record) = remote::agents::find_target(name) {
                remote_records.push(record);
                continue;
            }
            if let Some((record, pane)) = remote::agents::find_pane(name, &attached) {
                let rows = remote_entries(&config, &[record], &observations, &attached, now);
                entries.extend(rows.into_iter().filter(|entry| entry.is_remote_pane(pane)));
                continue;
            }
            let (wt_path, matching) =
                match workflow::resolve_target_agents_from_snapshot(name, &agent_panes) {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        target_errors.push(StatusTargetError {
                            target: name.clone(),
                            code: "target_resolution_failed",
                            message: error.to_string(),
                        });
                        continue;
                    }
                };
            if matching.is_empty() {
                continue;
            }
            let worktree_name = wt_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("unknown")
                .to_string();
            let branch = match git::get_branch_for_worktree(&wt_path) {
                Ok(branch) => branch,
                Err(error) if show_git => return Err(error),
                Err(_) => worktree_name.clone(),
            };
            let git_info = if show_git {
                Some(compute_git_info(&wt_path, &branch)?)
            } else {
                None
            };

            entries.extend(matching.iter().map(|agent| {
                status_entry(
                    agent,
                    worktree_name.clone(),
                    branch.clone(),
                    git::project_identity(&agent.path),
                    now,
                    git_info.clone(),
                )
            }));
        }
    }

    mark_failovers(&mut entries, mux.as_ref());
    entries.extend(remote_entries(
        &config,
        &remote_records,
        &observations,
        &attached,
        now,
    ));

    let target_failure_count = target_errors.len();
    if json {
        let output = StatusOutput {
            context: StatusContext {
                backend: report.backend,
                instance: report.instance,
            },
            scope: StatusScope {
                repository,
                all,
                targets: worktrees.to_vec(),
            },
            state_files_total: report.state_files_total,
            state_files_invalid: report.state_files_invalid,
            state_files_invalid_unattributed: report.state_files_invalid_unattributed,
            state_files_invalid_matching_context: report.state_files_invalid_matching_context,
            state_files_matching_context: report.state_files_matching_context,
            reconciled_agent_count,
            agents: entries,
            target_errors,
        };
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        for error in &target_errors {
            eprintln!("{}: {}", error.target, error.message);
        }

        if entries.is_empty() && target_errors.is_empty() {
            if report.state_files_total > 0 && report.state_files_matching_context == 0 {
                eprintln!(
                    "{} agent state file(s) exist, but none match {} instance {}",
                    report.state_files_total, report.backend, report.instance
                );
            } else if reconciled_agent_count > 0 {
                eprintln!(
                    "{reconciled_agent_count} tracked agent(s) exist outside the requested scope"
                );
            }
            println!("No active agents");
        } else if !entries.is_empty() {
            let rows: Vec<StatusRow> = entries
                .iter()
                .map(|e| {
                    let status = match &e.remote {
                        Some(remote) if !remote.connected => {
                            format!("{} (disconnected)", e.status)
                        }
                        Some(RemoteStatus {
                            ended: Some(reason),
                            ..
                        }) => reason.label().to_string(),
                        None if idle_panes.contains(&e.pane_id) => "idle".to_string(),
                        _ => e.status.clone(),
                    };
                    let status = if e.codemaxxing {
                        format!("{status} ⚡")
                    } else {
                        status
                    };
                    StatusRow {
                        project: e.project.clone().unwrap_or("-".to_string()),
                        session: e.session.clone().unwrap_or("-".to_string()),
                        worktree: worktree_cell(e),
                        status,
                        elapsed: e
                            .elapsed_secs
                            .map(util::format_elapsed_secs)
                            .unwrap_or("-".to_string()),
                        git: git_label(&e.git),
                        title: e
                            .handed_off_to
                            .as_ref()
                            .map(|to| format!("handed off to {to}"))
                            .or_else(|| e.reason.clone())
                            .or_else(|| e.detail.clone())
                            .or_else(|| e.title.clone())
                            .unwrap_or("-".to_string()),
                    }
                })
                .collect();

            let mut table = Table::new(rows);
            table
                .with(Style::blank())
                .modify(Columns::new(..), Padding::new(0, 1, 0, 0));
            let mut hidden_columns = Vec::new();
            if !spans_projects(repository.is_none(), &entries) {
                hidden_columns.extend(["PROJECT", "SESSION"]);
            } else if sessions_match_projects(&entries) {
                hidden_columns.push("SESSION");
            }
            if !show_git {
                hidden_columns.push("GIT");
            }
            for column in hidden_columns {
                table.with(tabled::settings::Remove::column(
                    tabled::settings::location::ByColumnName::new(column),
                ));
            }
            println!("{table}");
        }
    }

    if target_failure_count > 0 {
        return Err(anyhow!(
            "failed to resolve {target_failure_count} status target(s)"
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_info_fails_for_non_repository_path() {
        let dir = tempfile::tempdir().unwrap();

        assert!(compute_git_info(dir.path(), "feature").is_err());
    }

    #[test]
    fn git_info_uses_detached_workspace_head_instead_of_trailing_bookmark() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let workspace = dir.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        let git = |path: &std::path::Path, args: &[&str]| {
            crate::cmd::Cmd::new("git")
                .workdir(path)
                .args(args)
                .run()
                .unwrap();
        };
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "user.name", "Test"]);
        git(&root, &["config", "user.email", "test@example.com"]);
        git(
            &root,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
        );
        git(&root, &["branch", "feature"]);
        git(
            &root,
            &["worktree", "add", "--detach", workspace.to_str().unwrap()],
        );
        git(
            &root,
            &["config", "workmux.worktree.workspace.bookmark", "feature"],
        );

        assert_eq!(git::get_branch_for_worktree(&workspace).unwrap(), "feature");
        assert!(
            !compute_git_info(&workspace, "feature")
                .unwrap()
                .has_unmerged_commits
        );
        git(
            &workspace,
            &[
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                "work",
            ],
        );
        assert!(
            compute_git_info(&workspace, "feature")
                .unwrap()
                .has_unmerged_commits
        );
    }

    fn entry(project_path: &str) -> StatusEntry {
        StatusEntry {
            name: None,
            label: None,
            codemaxxing: false,
            reason: None,
            detail: None,
            handed_off_to: None,
            needs_human: false,
            worktree: "wt".to_string(),
            branch: "wt".to_string(),
            project: None,
            project_path: Some(PathBuf::from(project_path)),
            status: "done".to_string(),
            elapsed_secs: None,
            title: None,
            pane_id: "%1".to_string(),
            workdir: PathBuf::from(project_path),
            agent_kind: None,
            session: None,
            window_name: None,
            updated_ts: None,
            git: None,
            remote: None,
        }
    }

    #[test]
    fn reason_is_serialized_only_when_present() {
        let without = serde_json::to_value(entry("/a")).unwrap();
        assert!(without.get("reason").is_none());

        let with = serde_json::to_value(StatusEntry {
            reason: Some("⏸ Approval needed: ship it?".to_string()),
            ..entry("/a")
        })
        .unwrap();
        assert_eq!(with["reason"], "⏸ Approval needed: ship it?");
    }

    #[test]
    fn a_handed_off_pane_shows_the_worker_that_took_over() {
        let ledger = crate::failover::Ledger {
            links: vec![crate::failover::Link {
                item: "feat-x".to_string(),
                chain: "c".to_string(),
                hop: 1,
                boot: Some("b".to_string()),
                from_pane: "%1".to_string(),
                from_handle: "feat-x".to_string(),
                from_path: PathBuf::from("/w/feat-x"),
                from_harness: Some("claude".to_string()),
                to_pane: "%5".to_string(),
                to_handle: "feat-x-2".to_string(),
                to_branch: None,
                at: "2026-12-20T00:00:00Z".to_string(),
            }],
            ..Default::default()
        };
        let mut handed = entry("/p");
        handed.pane_id = "%1".to_string();
        handed.status = "check".to_string();
        handed.detail = Some("Usage limit".to_string());
        let mut other = entry("/p");
        other.pane_id = "%9".to_string();
        let mut entries = [handed, other];
        apply_ledger(&mut entries, &ledger, Some("b"));
        assert_eq!(entries[0].status, "handed-off");
        let mut after_restart = [entry("/p")];
        after_restart[0].pane_id = "%1".to_string();
        apply_ledger(&mut after_restart, &ledger, Some("other"));
        assert_ne!(after_restart[0].status, "handed-off");
        let json = serde_json::to_value(&entries[0]).unwrap();
        assert_eq!(json["status"], "handed-off");
        assert_eq!(json["handed_off_to"], "feat-x-2");
        assert!(json.get("detail").is_none());
        assert_ne!(entries[1].status, "handed-off");
        assert!(entries[1].handed_off_to.is_none());
    }

    #[test]
    fn check_detail_is_serialized_only_when_present() {
        let without = serde_json::to_value(entry("/a")).unwrap();
        assert!(without.get("detail").is_none());

        let with = serde_json::to_value(StatusEntry {
            status: "check".to_string(),
            detail: Some("Usage limit reached for 5 hour".to_string()),
            handed_off_to: None,
            needs_human: false,
            ..entry("/a")
        })
        .unwrap();
        assert_eq!(with["status"], "check");
        assert_eq!(with["detail"], "Usage limit reached for 5 hour");
    }

    #[test]
    fn label_is_serialized_only_when_present() {
        let without = serde_json::to_value(entry("/a")).unwrap();
        assert!(without.get("label").is_none());

        let with = serde_json::to_value(StatusEntry {
            label: Some("developer · sonnet/medium".to_string()),
            ..entry("/a")
        })
        .unwrap();
        assert_eq!(with["label"], "developer · sonnet/medium");
    }

    #[test]
    fn name_is_always_in_the_json() {
        let unnamed = serde_json::to_value(entry("/a")).unwrap();
        assert_eq!(unnamed["name"], serde_json::Value::Null);

        let named = serde_json::to_value(StatusEntry {
            name: Some("shop:orchestrator-fixes".to_string()),
            ..entry("/a")
        })
        .unwrap();
        assert_eq!(named["name"], "shop:orchestrator-fixes");
    }

    #[test]
    fn the_worktree_cell_shows_the_agent_name_and_branch() {
        let cell = |name: Option<&str>, worktree: &str, branch: &str| {
            worktree_cell(&StatusEntry {
                name: name.map(str::to_string),
                worktree: worktree.to_string(),
                branch: branch.to_string(),
                ..entry("/a")
            })
        };
        assert_eq!(
            cell(Some("shop:orchestrator-fixes"), "shop", "main"),
            "orchestrator-fixes (main)"
        );
        assert_eq!(cell(Some("shop:feat-x"), "feat-x", "feat-x"), "feat-x");
        assert_eq!(
            cell(Some("shop:feat-x"), "feat-x", "feat/x"),
            "feat-x (feat/x)"
        );
        assert_eq!(
            cell(Some("shop:feat-x/2"), "feat-x", "feat-x"),
            "feat-x/2 (feat-x)"
        );
        assert_eq!(cell(None, "feat-x", "feat/x"), "feat-x (feat/x)");
    }

    #[test]
    fn spans_projects_only_when_unscoped_or_mixed() {
        let same = [entry("/a"), entry("/a")];
        let mixed = [entry("/a"), entry("/b")];

        assert!(!spans_projects(false, &same));
        assert!(spans_projects(true, &same));
        assert!(spans_projects(false, &mixed));
    }

    #[test]
    fn sessions_match_projects_requires_every_entry_to_match() {
        let named = |project: &str, session: &str| StatusEntry {
            project: Some(project.to_string()),
            session: Some(session.to_string()),
            ..entry(project)
        };

        assert!(sessions_match_projects(&[named("a", "a"), named("b", "b")]));
        assert!(!sessions_match_projects(&[
            named("a", "a"),
            named("b", "generic")
        ]));
    }

    #[test]
    fn status_entry_drops_injected_wm_v_title() {
        let agent = AgentPane {
            name: None,
            session: "proj".to_string(),
            window_name: "feat-168".to_string(),
            pane_id: "%1".to_string(),
            window_id: String::new(),
            window_index: None,
            path: PathBuf::from("/tmp/proj"),
            pane_title: Some("for _wm_v in ; do; case".to_string()),
            status: Some(AgentStatus::Working),
            status_ts: None,
            activity_ts: None,
            updated_ts: Some(0),
            window_cmd: None,
            agent_command: None,
            agent_kind: None,
            label: None,
            codemaxxing: false,
            prompt: None,
            waiting_reason: None,
            parent: None,
            remote: None,
        };
        let entry = status_entry(
            &agent,
            "feat-168".to_string(),
            "feat/168".to_string(),
            (Some("proj".to_string()), None),
            100,
            None,
        );
        assert!(entry.title.is_none());
        let json = serde_json::to_value(&entry).unwrap();
        assert!(json["title"].is_null());
    }
}
