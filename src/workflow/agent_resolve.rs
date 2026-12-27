use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::agent_error::{AgentError, AgentErrorKind};
use crate::git;
use crate::multiplexer::{AgentPane, Multiplexer};
use crate::remote::cache::WorkspaceRecord;
use crate::state::StateStore;
use crate::util::{canon_or_self, owning_worktree};

enum AgentSelector {
    Local(String),
    Qualified { project: String, handle: String },
}

impl AgentSelector {
    fn parse(s: &str) -> Self {
        if let Some((project, handle)) = s.split_once(':')
            && !project.is_empty()
            && !handle.is_empty()
        {
            return Self::Qualified {
                project: project.to_string(),
                handle: handle.to_string(),
            };
        }
        Self::Local(s.to_string())
    }
}

pub fn find_worktree_root(path: &Path) -> Option<PathBuf> {
    let mut current = path;
    loop {
        if current.join(".git").exists() {
            return Some(current.to_path_buf());
        }
        current = current.parent()?;
    }
}

#[derive(Default)]
pub struct NamedAgents {
    pub local: Vec<AgentPane>,
    pub attached: Vec<AgentPane>,
}

pub fn load_named_agents(mux: &dyn Multiplexer) -> Result<NamedAgents> {
    crate::state::ensure_agent_names(mux);
    let agents = StateStore::new().and_then(|store| store.load_all_reconciled_agents(mux))?;
    let (local, attached) = crate::state::store::split_remote(agents);
    Ok(NamedAgents { local, attached })
}

pub fn resolve_target_agents_from_snapshot(
    target: &str,
    agent_panes: &[AgentPane],
) -> Result<(PathBuf, Vec<AgentPane>)> {
    match resolve_worktree_agents_from_snapshot(target, agent_panes) {
        Err(error) if is_not_found(&error) => resolve_agent_from_snapshot(target, agent_panes)
            .map(|(path, agent)| (path, vec![agent])),
        resolved => resolved,
    }
}

pub fn resolve_worktree_agents_from_snapshot(
    name: &str,
    agent_panes: &[AgentPane],
) -> Result<(PathBuf, Vec<AgentPane>)> {
    match AgentSelector::parse(name) {
        AgentSelector::Qualified { project, handle } => {
            resolve_global_agents(agent_panes, &handle, Some(&project))
        }
        AgentSelector::Local(local_name) => {
            let in_git_repo = git::get_repo_root_if_present()?.is_some();
            let local_result = if in_git_repo {
                match git::find_worktree(&local_name) {
                    Ok((worktree_path, _branch)) => {
                        let paths = git::list_worktrees_with_main_in(None)?.canonical_paths();
                        Some(Ok(resolve_local_agents(
                            agent_panes,
                            &worktree_path,
                            &paths,
                        )))
                    }
                    Err(e) if e.downcast_ref::<git::WorktreeNotFound>().is_some() => None,
                    Err(e) => Some(Err(e)),
                }
            } else {
                None
            };

            match local_result {
                Some(Ok(result)) => Ok(result),
                Some(Err(e)) => Err(e),
                None => resolve_global_agents(agent_panes, &local_name, None),
            }
        }
    }
}

fn resolve_local_agents(
    agent_panes: &[AgentPane],
    worktree_path: &Path,
    worktree_paths: &[PathBuf],
) -> (PathBuf, Vec<AgentPane>) {
    let matching = match_agents_to_worktree(agent_panes, worktree_path, worktree_paths)
        .into_iter()
        .cloned()
        .collect();
    (worktree_path.to_path_buf(), matching)
}

pub struct AgentProject {
    name: Option<String>,
    parent_name: Option<String>,
}

impl AgentProject {
    pub fn for_worktree(root: &Path) -> Self {
        Self {
            name: git::project_identity(root).0,
            parent_name: root
                .parent()
                .and_then(|p| p.file_name())
                .map(|name| name.to_string_lossy().into_owned()),
        }
    }

    fn matches(&self, qualifier: &str) -> bool {
        self.name.as_deref() == Some(qualifier) || self.parent_name.as_deref() == Some(qualifier)
    }

    pub fn selector(&self, handle: &str) -> Option<String> {
        self.name
            .as_ref()
            .or(self.parent_name.as_ref())
            .map(|name| format!("{name}:{handle}"))
    }
}

fn directory_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub fn worktree_selector(path: &Path) -> String {
    let root = find_worktree_root(path);
    let handle = directory_name(root.as_deref().unwrap_or(path));
    root.and_then(|root| AgentProject::for_worktree(&root).selector(&handle))
        .unwrap_or_else(|| format!("{handle}:{handle}"))
}

pub fn bare_agent_name(name: &str) -> &str {
    name.split_once(':').map_or(name, |(_, bare)| bare)
}

fn agent_root(agent: &AgentPane) -> PathBuf {
    find_worktree_root(&agent.path).unwrap_or_else(|| agent.path.clone())
}

fn is_not_found(error: &anyhow::Error) -> bool {
    crate::agent_error::kind_of(error) == Some(AgentErrorKind::NotFound)
}

fn resolve_global_agents(
    agent_panes: &[AgentPane],
    handle: &str,
    project: Option<&str>,
) -> Result<(PathBuf, Vec<AgentPane>)> {
    let mut by_root: HashMap<PathBuf, Vec<&AgentPane>> = HashMap::new();

    for agent in agent_panes {
        let wt_root = agent_root(agent);

        let root_name = wt_root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        if root_name != handle {
            continue;
        }

        by_root.entry(wt_root).or_default().push(agent);
    }

    let projects: HashMap<PathBuf, AgentProject> = if project.is_some() || by_root.len() > 1 {
        by_root
            .keys()
            .map(|root| (root.clone(), AgentProject::for_worktree(root)))
            .collect()
    } else {
        HashMap::new()
    };
    if let Some(qualifier) = project {
        by_root.retain(|root, _| projects[root].matches(qualifier));
    }

    match by_root.len() {
        0 => Err(AgentError::error(
            AgentErrorKind::NotFound,
            format!(
                "No agent found matching '{}'",
                format_selector(handle, project)
            ),
        )),
        1 => {
            let (root, agents) = by_root.into_iter().next().unwrap();
            Ok((root, agents.into_iter().cloned().collect()))
        }
        _ => {
            let mut options: Vec<String> = by_root
                .iter()
                .map(|(root, agents)| {
                    let selector = projects[root]
                        .selector(handle)
                        .unwrap_or_else(|| handle.to_string());
                    format!(
                        "{selector} ({}): {}",
                        root.display(),
                        addresses(agents.iter().copied()).join(", ")
                    )
                })
                .collect();
            options.sort();
            Err(AgentError::error(
                AgentErrorKind::AmbiguousTarget,
                format!(
                    "Ambiguous agent name '{}'. Found in multiple worktrees:\n  {}\n\nTarget one agent by name or pane ID, use a unique 'project:handle' selector, or run from the intended repository with a plain handle.",
                    format_selector(handle, project),
                    options.join("\n  ")
                ),
            ))
        }
    }
}

fn format_selector(handle: &str, project: Option<&str>) -> String {
    match project {
        Some(proj) => format!("{}:{}", proj, handle),
        None => handle.to_string(),
    }
}

pub fn resolve_worktree_agent(name: &str, mux: &dyn Multiplexer) -> Result<(PathBuf, AgentPane)> {
    resolve_agent_from_snapshot(name, &load_named_agents(mux)?.local)
}

pub fn resolve_agent_from_snapshot(
    name: &str,
    agent_panes: &[AgentPane],
) -> Result<(PathBuf, AgentPane)> {
    if let Some(resolved) = resolve_exact_agent(name, agent_panes)? {
        return Ok(resolved);
    }
    match resolve_worktree_agents_from_snapshot(name, agent_panes) {
        Ok((path, agents)) => Ok((path, only_agent(name, agents)?)),
        Err(error) if is_not_found(&error) => {
            let agent = agent_by_bare_name(name, agent_panes)?.ok_or(error)?;
            Ok((agent_root(agent), agent.clone()))
        }
        Err(error) => Err(error),
    }
}

pub fn resolve_exact_agent(
    name: &str,
    agent_panes: &[AgentPane],
) -> Result<Option<(PathBuf, AgentPane)>> {
    let agent = match agent_panes.iter().find(|agent| agent.pane_id == name) {
        Some(agent) => Some(agent),
        None => agent_by_full_name(name, agent_panes)?,
    };
    Ok(agent.map(|agent| (agent_root(agent), agent.clone())))
}

fn agent_by_full_name<'a>(
    name: &str,
    agent_panes: &'a [AgentPane],
) -> Result<Option<&'a AgentPane>> {
    let has_name = |agent: &&AgentPane| agent.name.as_deref() == Some(name);
    let Some(named) = agent_panes.iter().find(has_name) else {
        return Ok(None);
    };
    let root = agent_root(named);
    let in_other_worktree = |agent: &&AgentPane| {
        let other = agent_root(agent);
        other != root
            && directory_name(&other) == bare_agent_name(name)
            && worktree_selector(&other) == name
    };
    let candidates: Vec<&AgentPane> = agent_panes
        .iter()
        .filter(|agent| has_name(agent) || in_other_worktree(agent))
        .collect();
    if candidates.len() > 1 {
        return Err(ambiguous(name, candidates));
    }
    Ok(Some(named))
}

fn agent_by_bare_name<'a>(
    name: &str,
    agent_panes: &'a [AgentPane],
) -> Result<Option<&'a AgentPane>> {
    let matching: Vec<&AgentPane> = agent_panes
        .iter()
        .filter(|agent| agent.name.as_deref().map(bare_agent_name) == Some(name))
        .collect();
    if matching.len() > 1 {
        return Err(ambiguous(name, matching));
    }
    Ok(matching.first().copied())
}

pub fn only_agent(name: &str, agents: Vec<AgentPane>) -> Result<AgentPane> {
    match <[AgentPane; 1]>::try_from(agents) {
        Ok([agent]) => Ok(agent),
        Err(agents) if agents.is_empty() => Err(AgentError::error(
            AgentErrorKind::NotFound,
            format!("No agent running in worktree '{name}'"),
        )),
        Err(agents) => Err(ambiguous(name, &agents)),
    }
}

pub fn ambiguous<'a>(name: &str, agents: impl IntoIterator<Item = &'a AgentPane>) -> anyhow::Error {
    ambiguous_among(name, &addresses(agents))
}

pub fn ambiguous_among(name: &str, addresses: &[String]) -> anyhow::Error {
    AgentError::error(
        AgentErrorKind::AmbiguousTarget,
        format!(
            "'{name}' has {} agents; target one by name or pane ID: {}",
            addresses.len(),
            addresses.join(", ")
        ),
    )
}

fn addresses<'a>(agents: impl IntoIterator<Item = &'a AgentPane>) -> Vec<String> {
    agents.into_iter().map(address).collect()
}

fn address(agent: &AgentPane) -> String {
    match &agent.name {
        Some(name) if *name != agent.pane_id => format!("{name} ({})", agent.pane_id),
        _ => agent.pane_id.clone(),
    }
}

pub enum AgentTarget {
    Local(AgentPane),
    Remote {
        record: WorkspaceRecord,
        pane: Option<usize>,
    },
}

pub fn resolve_agent_target(name: &str, mux: &dyn Multiplexer) -> Result<AgentTarget> {
    if let Some(record) = crate::remote::agents::find_target(name) {
        return Ok(AgentTarget::Remote { record, pane: None });
    }
    let NamedAgents { local, attached } = load_named_agents(mux)?;
    if let Some((record, pane)) = crate::remote::agents::find_pane(name, &attached) {
        return Ok(AgentTarget::Remote {
            record,
            pane: Some(pane),
        });
    }
    let (_path, agent) = resolve_agent_from_snapshot(name, &local)?;
    Ok(AgentTarget::Local(agent))
}

pub fn match_agents_to_worktree<'a>(
    agents: &'a [AgentPane],
    worktree_path: &Path,
    worktree_paths: &[PathBuf],
) -> Vec<&'a AgentPane> {
    let canon_wt = canon_or_self(worktree_path);
    agents
        .iter()
        .filter(|a| {
            let canon_agent = canon_or_self(&a.path);
            owning_worktree(&canon_agent, worktree_paths) == Some(&canon_wt)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{init_repo, run_git};

    fn agent_at(path: &Path, pane_id: &str) -> AgentPane {
        serde_json::from_value(serde_json::json!({
            "session": "test",
            "window_name": "wm-feature",
            "pane_id": pane_id,
            "path": path,
        }))
        .unwrap()
    }

    fn linked_worktree(repo: &Path, root: &Path) -> AgentPane {
        std::fs::create_dir_all(repo).unwrap();
        init_repo(repo);
        run_git(
            repo,
            &["worktree", "add", "-b", "feature", root.to_str().unwrap()],
        );
        let cwd = root.join("src");
        std::fs::create_dir(&cwd).unwrap();
        agent_at(&cwd, "%1")
    }

    #[test]
    fn nested_agents_belong_only_to_the_deepest_worktree() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let nested = repo.join("worktrees/feature");
        let child = linked_worktree(&repo, &nested);
        let deeper = nested.join("worktrees/deeper");
        run_git(
            &repo,
            &["worktree", "add", "-b", "deeper", deeper.to_str().unwrap()],
        );
        let paths = git::list_worktrees_with_main_in(Some(&repo))
            .unwrap()
            .canonical_paths();
        let agents = [
            agent_at(&repo, "%0"),
            child.clone(),
            agent_at(&deeper, "%2"),
        ];
        for (root, expected) in [(&repo, 0), (&nested, 1), (&deeper, 2)] {
            assert_eq!(
                match_agents_to_worktree(&agents, root, &paths),
                vec![&agents[expected]]
            );
            assert_eq!(
                resolve_local_agents(&agents, root, &paths).1,
                vec![agents[expected].clone()]
            );
        }
        assert!(match_agents_to_worktree(&[child], &repo, &paths).is_empty());

        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&nested, &alias).unwrap();
        let aliased_agent = agent_at(&alias.join("src"), "%3");
        assert_eq!(
            match_agents_to_worktree(std::slice::from_ref(&aliased_agent), &nested, &paths),
            vec![&aliased_agent]
        );
        assert!(match_agents_to_worktree(&[aliased_agent], &repo, &paths).is_empty());
    }

    #[test]
    fn qualified_selectors_use_git_project_identity_across_layouts() {
        for layout in ["quiver__worktrees", "quiver/.worktrees", "custom", "quiver"] {
            let temp = tempfile::tempdir().unwrap();
            let repo = temp.path().join("quiver");
            let root = temp.path().join(layout).join("feature");
            let agent = linked_worktree(&repo, &root);
            let panes = [agent.clone(), agent_at(&root, "%2")];
            let (resolved, matched) =
                resolve_worktree_agents_from_snapshot("quiver:feature", &panes).unwrap();
            assert_eq!(resolved, root);
            assert_eq!(matched, panes);

            let project = AgentProject::for_worktree(&root);
            assert_eq!(
                project.selector("feature").as_deref(),
                Some("quiver:feature")
            );
            assert_eq!(
                git::project_identity(&agent.path).0.as_deref(),
                Some("quiver")
            );
            let alias = format!(
                "{}:feature",
                root.parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
            );
            assert_eq!(
                resolve_worktree_agents_from_snapshot(&alias, &panes)
                    .unwrap()
                    .0,
                root
            );
            assert_eq!(
                resolve_global_agents(&panes, "feature", None).unwrap().0,
                root
            );
            assert_eq!(
                resolve_worktree_agents_from_snapshot("wrong:feature", &panes)
                    .unwrap_err()
                    .to_string(),
                "No agent found matching 'wrong:feature'"
            );
        }
    }

    #[test]
    fn one_agent_targets_need_a_pane_id_when_a_worktree_has_several() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("quiver__worktrees/feature");
        let first = linked_worktree(&temp.path().join("quiver"), &root);
        let second = agent_at(&root, "%2");
        let panes = [first.clone(), second.clone()];

        let error = resolve_agent_from_snapshot("quiver:feature", &panes).unwrap_err();
        assert_eq!(
            crate::agent_error::kind_of(&error),
            Some(AgentErrorKind::AmbiguousTarget)
        );
        assert_eq!(
            error.to_string(),
            "'quiver:feature' has 2 agents; target one by name or pane ID: %1, %2"
        );

        let (resolved, agent) = resolve_agent_from_snapshot("%2", &panes).unwrap();
        assert_eq!((resolved, agent), (root.clone(), second));
        let (resolved, agent) =
            resolve_agent_from_snapshot("quiver:feature", std::slice::from_ref(&first)).unwrap();
        assert_eq!((resolved, agent), (root, first));

        for target in ["%9", "quiver:other"] {
            let error = resolve_agent_from_snapshot(target, &panes).unwrap_err();
            assert_eq!(
                crate::agent_error::kind_of(&error),
                Some(AgentErrorKind::NotFound),
                "{target}"
            );
        }
        let error = only_agent("feature", Vec::new()).unwrap_err();
        assert_eq!(error.to_string(), "No agent running in worktree 'feature'");
    }

    fn named(agent: AgentPane, pane_id: &str, name: &str) -> AgentPane {
        AgentPane {
            pane_id: pane_id.to_string(),
            name: Some(name.to_string()),
            ..agent
        }
    }

    fn resolved_pane(target: &str, panes: &[AgentPane]) -> String {
        resolve_agent_from_snapshot(target, panes)
            .unwrap()
            .1
            .pane_id
    }

    fn ambiguity(target: &str, panes: &[AgentPane]) -> String {
        let error = resolve_agent_from_snapshot(target, panes).unwrap_err();
        assert_eq!(
            crate::agent_error::kind_of(&error),
            Some(AgentErrorKind::AmbiguousTarget)
        );
        error.to_string()
    }

    #[test]
    fn each_orchestrator_of_a_repo_is_reached_by_its_own_name() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("encaja");
        std::fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let panes = [
            named(agent_at(&repo, ""), "%559", "encaja:orchestrator-ui"),
            named(agent_at(&repo, ""), "%601", "encaja:orchestrator-deps"),
        ];

        for target in ["encaja:orchestrator-ui", "orchestrator-ui", "%559"] {
            assert_eq!(resolved_pane(target, &panes), "%559", "{target}");
            let (root, listed) = resolve_target_agents_from_snapshot(target, &panes).unwrap();
            assert_eq!((root, listed), (repo.clone(), vec![panes[0].clone()]));
        }
        assert_eq!(resolved_pane("encaja:orchestrator-deps", &panes), "%601");

        assert_eq!(
            ambiguity("encaja:encaja", &panes),
            "'encaja:encaja' has 2 agents; target one by name or pane ID: \
             encaja:orchestrator-ui (%559), encaja:orchestrator-deps (%601)"
        );
        let (_, listed) = resolve_target_agents_from_snapshot("encaja:encaja", &panes).unwrap();
        assert_eq!(listed, panes);
    }

    #[test]
    fn a_name_that_is_also_another_worktree_is_ambiguous() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        let worker = linked_worktree(&repo, &temp.path().join("trees/feature"));
        let orchestrator = named(agent_at(&repo, ""), "%1", "shop:feature");
        let panes = [orchestrator, named(worker, "%2", "shop:feature/2")];

        assert_eq!(
            ambiguity("shop:feature", &panes),
            "'shop:feature' has 2 agents; target one by name or pane ID: \
             shop:feature (%1), shop:feature/2 (%2)"
        );
        assert_eq!(resolved_pane("shop:feature/2", &panes), "%2");
    }

    #[test]
    fn the_first_agent_of_a_worktree_keeps_its_address() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("trees/feature");
        let first = linked_worktree(&temp.path().join("shop"), &root);
        let panes = [
            named(first, "%1", "shop:feature"),
            named(agent_at(&root, ""), "%2", "shop:feature/2"),
        ];
        assert_eq!(resolved_pane("shop:feature", &panes), "%1");
        assert_eq!(resolved_pane("shop:feature/2", &panes), "%2");
        assert_eq!(resolved_pane("feature/2", &panes), "%2");
    }

    #[test]
    fn a_name_held_by_two_agents_is_ambiguous() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("shop");
        let panes = [
            named(agent_at(&repo, ""), "%1", "shop:lead"),
            named(agent_at(&repo, ""), "%2", "shop:lead"),
        ];
        assert_eq!(
            ambiguity("shop:lead", &panes),
            "'shop:lead' has 2 agents; target one by name or pane ID: \
             shop:lead (%1), shop:lead (%2)"
        );
        assert_eq!(resolved_pane("%2", &panes), "%2");
    }

    #[test]
    fn a_bare_name_used_in_two_projects_is_ambiguous() {
        let temp = tempfile::tempdir().unwrap();
        let panes = [
            named(
                agent_at(&temp.path().join("alpha"), ""),
                "%1",
                "alpha:orchestrator",
            ),
            named(
                agent_at(&temp.path().join("beta"), ""),
                "%2",
                "beta:orchestrator",
            ),
        ];
        assert_eq!(
            ambiguity("orchestrator", &panes),
            "'orchestrator' has 2 agents; target one by name or pane ID: \
             alpha:orchestrator (%1), beta:orchestrator (%2)"
        );
    }

    #[test]
    fn main_worktree_uses_its_own_project_name() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("quiver");
        std::fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let panes = [agent_at(&repo, "%1")];
        assert_eq!(
            resolve_worktree_agents_from_snapshot("quiver:quiver", &panes)
                .unwrap()
                .0,
            repo
        );
    }

    #[test]
    fn ambiguity_suggestions_use_project_names_and_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let alpha = temp.path().join("alpha/.worktrees/feature");
        let beta = temp.path().join("beta/.worktrees/feature");
        let panes = [
            linked_worktree(&temp.path().join("alpha"), &alpha),
            linked_worktree(&temp.path().join("beta"), &beta),
        ];
        let error = resolve_global_agents(&panes, "feature", None)
            .unwrap_err()
            .to_string();
        for (selector, root) in [("alpha:feature", alpha), ("beta:feature", beta)] {
            assert!(error.contains(selector), "{error}");
            assert_eq!(
                resolve_worktree_agents_from_snapshot(selector, &panes)
                    .unwrap()
                    .0,
                root
            );
        }
        assert!(!error.contains(".worktrees:feature"), "{error}");
        assert!(
            resolve_worktree_agents_from_snapshot(".worktrees:feature", &panes)
                .unwrap_err()
                .to_string()
                .contains("Ambiguous")
        );
    }

    #[test]
    fn alias_collision_cannot_silently_select_an_agent() {
        let temp = tempfile::tempdir().unwrap();
        let panes = [
            linked_worktree(
                &temp.path().join("alpha"),
                &temp.path().join("beta/feature"),
            ),
            linked_worktree(
                &temp.path().join("other/beta"),
                &temp.path().join("other/trees/feature"),
            ),
        ];
        let error = resolve_worktree_agents_from_snapshot("beta:feature", &panes)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Ambiguous agent name 'beta:feature'"),
            "{error}"
        );
        assert!(error.contains("alpha:feature"), "{error}");
    }

    #[test]
    fn duplicate_project_names_report_distinct_paths() {
        let temp = tempfile::tempdir().unwrap();
        let roots = [
            temp.path().join("one/trees/feature"),
            temp.path().join("two/trees/feature"),
        ];
        let panes = [
            linked_worktree(&temp.path().join("one/quiver"), &roots[0]),
            linked_worktree(&temp.path().join("two/quiver"), &roots[1]),
        ];
        let error = resolve_worktree_agents_from_snapshot("quiver:feature", &panes)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Ambiguous"), "{error}");
        for root in roots {
            assert!(
                error.contains(&format!("quiver:feature ({})", root.display())),
                "{error}"
            );
        }
        assert!(
            error.contains("run from the intended repository"),
            "{error}"
        );
    }

    #[test]
    fn git_identity_failure_preserves_parent_alias() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("custom/feature");
        std::fs::create_dir_all(&root).unwrap();
        let panes = [agent_at(&root, "%1")];
        assert_eq!(git::project_identity(&root), (None, None));
        assert_eq!(
            AgentProject::for_worktree(&root)
                .selector("feature")
                .as_deref(),
            Some("custom:feature")
        );
        assert_eq!(
            resolve_worktree_agents_from_snapshot("custom:feature", &panes)
                .unwrap()
                .0,
            root
        );
    }

    #[test]
    fn bare_repository_identity_matches_status() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let root = temp.path().join("trees/feature");
        linked_worktree(&source, &root);
        let bare = temp.path().join(".bare");
        run_git(
            temp.path(),
            &[
                "clone",
                "--bare",
                source.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        let linked = temp.path().join("bare-trees/feature");
        run_git(
            &bare,
            &["worktree", "add", linked.to_str().unwrap(), "feature"],
        );
        let panes = [agent_at(&linked, "%1")];
        assert_eq!(git::project_identity(&linked).0.as_deref(), Some(".bare"));
        assert_eq!(
            resolve_worktree_agents_from_snapshot(".bare:feature", &panes)
                .unwrap()
                .0,
            linked
        );
    }
}
