use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::store;
use super::{AgentState, OrchestratorStateMeta, StateStore};
use crate::command::chat::is_chat_window;
use crate::multiplexer::{LivePaneInfo, Multiplexer};
use crate::workflow::{find_worktree_root, worktree_selector};

const FIRST_SUFFIX: usize = 2;

pub(super) fn allocate(preferred: &str, taken: &HashSet<String>) -> String {
    std::iter::once(preferred.to_string())
        .chain((FIRST_SUFFIX..).map(|suffix| format!("{preferred}/{suffix}")))
        .find(|candidate| !taken.contains(candidate))
        .expect("suffixes never run out")
}

fn preferred_name(selector: &str, orchestrator: Option<&OrchestratorStateMeta>) -> String {
    match (selector.split_once(':'), orchestrator) {
        (Some((project, _)), Some(meta)) => format!("{project}:{}", meta.window_name),
        _ => selector.to_string(),
    }
}

fn worktree_root(workdir: &Path) -> PathBuf {
    find_worktree_root(workdir).unwrap_or_else(|| workdir.to_path_buf())
}

pub(super) fn is_same_worktree(left: &Path, right: &Path) -> bool {
    worktree_root(left) == worktree_root(right)
}

fn selectors(workdirs: impl IntoIterator<Item = PathBuf>) -> HashMap<PathBuf, String> {
    let mut by_root: HashMap<PathBuf, String> = HashMap::new();
    workdirs
        .into_iter()
        .map(|workdir| {
            let selector = by_root
                .entry(worktree_root(&workdir))
                .or_insert_with(|| worktree_selector(&workdir))
                .clone();
            (workdir, selector)
        })
        .collect()
}

fn pane_number(pane_id: &str) -> Option<u64> {
    pane_id
        .trim_start_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .ok()
}

pub(super) struct NameScope {
    backend: String,
    instance: String,
    live_panes: HashMap<String, LivePaneInfo>,
    boot_id: Option<String>,
    pane_names: HashMap<String, String>,
    selectors: HashMap<PathBuf, String>,
}

impl NameScope {
    pub(super) fn observe(
        store: &StateStore,
        mux: &dyn Multiplexer,
        pane_names: HashMap<String, String>,
        new_workdir: Option<&Path>,
    ) -> Result<Self> {
        let (live_panes, boot_id) = mux.get_all_live_pane_info_with_boot_id(true)?;
        let mut scope = Self {
            backend: mux.name().to_string(),
            instance: mux.instance_id(),
            live_panes,
            boot_id,
            pane_names,
            selectors: HashMap::new(),
        };
        let agents = scope.live_agents(store)?;
        if new_workdir.is_none() && agents.iter().all(|agent| agent.name.is_some()) {
            return Ok(scope);
        }
        scope.selectors = selectors(
            agents
                .into_iter()
                .map(|agent| agent.workdir)
                .chain(new_workdir.map(Path::to_path_buf)),
        );
        Ok(scope)
    }

    fn live_agents(&self, store: &StateStore) -> Result<Vec<AgentState>> {
        let mut agents = store.list_all_agents()?;
        agents.retain(|agent| self.is_nameable(agent));
        Ok(agents)
    }

    fn is_nameable(&self, agent: &AgentState) -> bool {
        let key = &agent.pane_key;
        let Some(live) = self.live_panes.get(&key.pane_id) else {
            return false;
        };
        key.backend == self.backend
            && key.instance == self.instance
            && agent.remote.is_none()
            && store::is_live_agent(agent, live, self.boot_id.as_deref())
            && !is_chat_window(live.session.as_deref(), live.window.as_deref())
    }

    fn taken(&self, pane_id: &str, agents: &[AgentState]) -> HashSet<String> {
        let others = agents
            .iter()
            .filter(|agent| agent.pane_key.pane_id != pane_id)
            .flat_map(|agent| [agent.name.as_ref(), self.selectors.get(&agent.workdir)])
            .flatten();
        let live_names = self
            .pane_names
            .iter()
            .filter(|(holder, _)| holder.as_str() != pane_id)
            .map(|(_, name)| name);
        others.chain(live_names).cloned().collect()
    }

    fn allocate_among(
        &self,
        agents: &[AgentState],
        pane_id: &str,
        workdir: &Path,
        orchestrator: Option<&OrchestratorStateMeta>,
    ) -> Option<String> {
        let selector = self.selectors.get(workdir)?;
        Some(allocate(
            &preferred_name(selector, orchestrator),
            &self.taken(pane_id, agents),
        ))
    }

    pub(super) fn name_new_agent_locked(
        &self,
        store: &StateStore,
        pane_id: &str,
        workdir: &Path,
        orchestrator: Option<&OrchestratorStateMeta>,
    ) -> Result<Option<String>> {
        let agents = self.live_agents(store)?;
        Ok(self.allocate_among(&agents, pane_id, workdir, orchestrator))
    }

    fn name_for(&self, agent: &AgentState, agents: &[AgentState]) -> Option<String> {
        let pane_id = &agent.pane_key.pane_id;
        self.pane_names.get(pane_id).cloned().or_else(|| {
            self.allocate_among(agents, pane_id, &agent.workdir, agent.orchestrator.as_ref())
        })
    }

    pub(super) fn has_unnamed_agent(&self, store: &StateStore) -> Result<bool> {
        let agents = self.live_agents(store)?;
        Ok(agents.iter().any(|agent| agent.name.is_none()))
    }

    pub(super) fn name_unnamed_agents_locked(&self, store: &StateStore) -> Result<Vec<AgentState>> {
        let mut agents = self.live_agents(store)?;
        agents.sort_by_key(|agent| pane_number(&agent.pane_key.pane_id));
        for index in 0..agents.len() {
            if agents[index].name.is_some() {
                continue;
            }
            let Some(name) = self.name_for(&agents[index], &agents) else {
                continue;
            };
            agents[index].name = Some(name);
            store.upsert_agent_locked(&agents[index])?;
        }
        Ok(agents)
    }

    pub(super) fn is_mirrored(&self, agent: &AgentState) -> bool {
        self.pane_names.get(&agent.pane_key.pane_id) == agent.name.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiplexer::AgentStatus;
    use crate::state::test_support::{temp_store, tmux_pane_key};
    use crate::state::{PaneKey, PromptUpdate, ensure_agent_names_in, persist_agent_snapshot_in};
    use crate::test_support::{init_repo, run_git};
    use crate::workflow::create::tests::TestMux;

    fn taken(names: &[&str]) -> HashSet<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_name_is_suffixed_only_when_it_is_taken() {
        assert_eq!(allocate("p:x", &taken(&["p:y"])), "p:x");
        assert_eq!(allocate("p:x", &taken(&["p:x"])), "p:x/2");
        assert_eq!(allocate("p:x", &taken(&["p:x", "p:x/2"])), "p:x/3");
        assert_eq!(allocate("p:x", &taken(&["p:x", "p:x/3"])), "p:x/2");
    }

    struct Fleet {
        store: StateStore,
        mux: TestMux,
        repo: PathBuf,
        _state: tempfile::TempDir,
        _root: tempfile::TempDir,
    }

    impl Fleet {
        fn new() -> Self {
            let (store, state) = temp_store();
            let root = tempfile::tempdir().unwrap();
            let repo = root.path().join("shop");
            std::fs::create_dir_all(&repo).unwrap();
            init_repo(&repo);
            Self {
                store,
                mux: TestMux::default(),
                repo,
                _state: state,
                _root: root,
            }
        }

        fn worktree(&self, branch: &str) -> PathBuf {
            let path = self.repo.with_file_name(branch);
            run_git(
                &self.repo,
                &["worktree", "add", "-b", branch, path.to_str().unwrap()],
            );
            path
        }

        fn key(&self, pane_id: &str) -> PaneKey {
            PaneKey {
                instance: self.mux.instance_id(),
                ..tmux_pane_key(pane_id)
            }
        }

        fn open_pane(&self, pane_id: &str, pid: u32, workdir: &Path) {
            let live = LivePaneInfo {
                pid: Some(pid),
                current_command: Some("claude".into()),
                working_dir: workdir.to_path_buf(),
                title: None,
                session: Some("main".into()),
                window: Some("wm".into()),
                session_id: None,
                window_id: None,
                window_index: None,
            };
            self.mux
                .live_panes
                .lock()
                .unwrap()
                .insert(pane_id.into(), live);
        }

        fn open_bot_chat(&self, pane_id: &str, pid: u32, workdir: &Path) {
            self.open_pane(pane_id, pid, workdir);
            let mut panes = self.mux.live_panes.lock().unwrap();
            let live = panes.get_mut(pane_id).unwrap();
            live.session = Some("workmux-bots".into());
            live.window = Some("bot-0123456789ab".into());
        }

        fn report(&self, pane_id: &str, preserve_existing: bool) -> Option<String> {
            persist_agent_snapshot_in(
                &self.store,
                &self.mux,
                pane_id,
                Some(AgentStatus::Working),
                None,
                None,
                PromptUpdate::Keep,
                preserve_existing,
                None,
                None,
            );
            self.state(pane_id).name
        }

        fn start(&self, pane_id: &str, pid: u32, workdir: &Path) -> Option<String> {
            self.open_pane(pane_id, pid, workdir);
            self.report(pane_id, false)
        }

        fn start_orchestrator(&self, pane_id: &str, pid: u32, window: &str) -> Option<String> {
            self.mux.orchestrator_meta.lock().unwrap().insert(
                pane_id.into(),
                OrchestratorStateMeta {
                    harness: "claude".into(),
                    model: "opus".into(),
                    effort: None,
                    window_name: window.into(),
                    codemaxxing: false,
                    foreman_loop: None,
                },
            );
            self.start(pane_id, pid, &self.repo)
        }

        fn exit(&self, pane_id: &str) {
            self.mux.live_panes.lock().unwrap().remove(pane_id);
            self.mux.agent_names.lock().unwrap().remove(pane_id);
        }

        fn state(&self, pane_id: &str) -> AgentState {
            self.store.get_agent(&self.key(pane_id)).unwrap().unwrap()
        }

        fn forget_name(&self, pane_id: &str) {
            self.mux.agent_names.lock().unwrap().remove(pane_id);
            self.drop_stored_name(pane_id);
        }

        fn drop_stored_name(&self, pane_id: &str) {
            let state = AgentState {
                name: None,
                ..self.state(pane_id)
            };
            self.store.upsert_agent(&state).unwrap();
        }
    }

    #[test]
    fn orchestrators_of_one_repo_are_named_after_their_windows() {
        let fleet = Fleet::new();
        let first = fleet.start_orchestrator("%1", 1, "orchestrator-ui");
        let second = fleet.start_orchestrator("%2", 2, "orchestrator-deps");
        assert_eq!(first.as_deref(), Some("shop:orchestrator-ui"));
        assert_eq!(second.as_deref(), Some("shop:orchestrator-deps"));
        assert_eq!(fleet.mux.agent_names()["%2"], "shop:orchestrator-deps");
    }

    #[test]
    fn a_bot_chat_is_not_named() {
        let fleet = Fleet::new();
        fleet.open_bot_chat("%1", 1, &fleet.repo);
        assert_eq!(fleet.report("%1", false), None);
    }

    #[test]
    fn a_name_survives_other_agents_and_every_rewrite_of_its_state() {
        let fleet = Fleet::new();
        let worktree = fleet.worktree("feat-x");
        let named = |name: &str| Some(name.to_string());

        assert_eq!(fleet.start("%1", 1, &worktree), named("shop:feat-x"));
        assert_eq!(fleet.start("%2", 2, &worktree), named("shop:feat-x/2"));
        assert_eq!(fleet.report("%1", true), named("shop:feat-x"));

        fleet.exit("%1");
        assert_eq!(fleet.report("%2", true), named("shop:feat-x/2"));
        assert_eq!(fleet.report("%2", false), named("shop:feat-x/2"));
        assert_eq!(fleet.start("%3", 3, &worktree), named("shop:feat-x/3"));

        fleet.mux.agent_names.lock().unwrap().remove("%2");
        assert_eq!(fleet.report("%2", false), named("shop:feat-x/2"));
        assert_eq!(fleet.mux.agent_names()["%2"], "shop:feat-x/2");

        fleet.drop_stored_name("%2");
        assert_eq!(fleet.report("%2", true), named("shop:feat-x/2"));

        fleet.store.delete_agent(&fleet.key("%2")).unwrap();
        assert_eq!(fleet.report("%2", true), named("shop:feat-x/2"));
    }

    #[test]
    fn a_name_survives_a_worktree_rename() {
        let fleet = Fleet::new();
        let old = fleet.worktree("feat-x");
        fleet.start("%1", 1, &old);
        let new = fleet.repo.with_file_name("renamed");
        run_git(
            &fleet.repo,
            &[
                "worktree",
                "move",
                old.to_str().unwrap(),
                new.to_str().unwrap(),
            ],
        );
        fleet.open_pane("%1", 1, &new);
        assert_eq!(fleet.report("%1", true).as_deref(), Some("shop:feat-x"));
    }

    #[test]
    fn a_new_agent_in_a_reused_pane_is_named_after_its_own_worktree() {
        let fleet = Fleet::new();
        let worktree = fleet.worktree("feat-x");
        let nested = worktree.join("src");
        std::fs::create_dir_all(&nested).unwrap();
        fleet.start("%1", 1, &fleet.repo);
        fleet.start("%2", 2, &fleet.repo);

        assert_eq!(
            fleet.start("%2", 2, &fleet.repo).as_deref(),
            Some("shop:shop/2")
        );
        assert_eq!(
            fleet.start("%2", 2, &worktree).as_deref(),
            Some("shop:feat-x")
        );
        assert_eq!(fleet.mux.agent_names()["%2"], "shop:feat-x");
        assert_eq!(
            fleet.start("%2", 2, &nested).as_deref(),
            Some("shop:feat-x")
        );
    }

    #[test]
    fn worktrees_are_looked_up_only_when_an_agent_needs_a_name() {
        let fleet = Fleet::new();
        fleet.start("%1", 1, &fleet.repo);
        let looked_up = || {
            NameScope::observe(&fleet.store, &fleet.mux, fleet.mux.agent_names(), None)
                .unwrap()
                .selectors
                .len()
        };
        assert_eq!(looked_up(), 0);
        fleet.forget_name("%1");
        assert_eq!(looked_up(), 1);
    }

    #[test]
    fn a_pane_id_reused_after_a_server_restart_starts_without_the_old_name() {
        let fleet = Fleet::new();
        let (old, new) = (fleet.worktree("old"), fleet.worktree("new"));
        fleet.start("%1", 1, &old);
        let state = AgentState {
            boot_id: Some("previous".into()),
            ..fleet.state("%1")
        };
        fleet.store.upsert_agent(&state).unwrap();
        fleet.exit("%1");

        assert_eq!(fleet.start("%1", 1, &new).as_deref(), Some("shop:new"));
    }

    #[test]
    fn running_agents_are_named_once_without_touching_their_status() {
        let fleet = Fleet::new();
        let worktree = fleet.worktree("feat-x");
        fleet.start_orchestrator("%10", 10, "orchestrator-ui");
        fleet.start("%9", 9, &worktree);
        fleet.forget_name("%10");
        fleet.forget_name("%9");
        let before = fleet.state("%9");

        ensure_agent_names_in(&fleet.store, &fleet.mux).unwrap();

        let after = fleet.state("%9");
        assert_eq!(after.name.as_deref(), Some("shop:feat-x"));
        assert_eq!(fleet.mux.agent_names()["%9"], "shop:feat-x");
        assert_eq!(
            fleet.state("%10").name.as_deref(),
            Some("shop:orchestrator-ui")
        );
        let unnamed = AgentState {
            name: None,
            ..after.clone()
        };
        assert_eq!(
            serde_json::to_value(unnamed).unwrap(),
            serde_json::to_value(before).unwrap()
        );

        ensure_agent_names_in(&fleet.store, &fleet.mux).unwrap();
        assert_eq!(
            serde_json::to_value(fleet.state("%9")).unwrap(),
            serde_json::to_value(after).unwrap()
        );
    }

    #[test]
    fn an_unnamed_agent_keeps_the_address_of_its_worktree() {
        let fleet = Fleet::new();
        let worktree = fleet.worktree("feat-x");
        fleet.start("%1", 1, &worktree);
        fleet.forget_name("%1");

        assert_eq!(
            fleet.start("%2", 2, &worktree).as_deref(),
            Some("shop:feat-x/2")
        );
    }

    #[test]
    fn a_remote_agent_is_named_after_its_workspace() {
        let fleet = Fleet::new();
        fleet.start("%1", 1, &fleet.repo);
        let state = AgentState {
            remote: Some(crate::multiplexer::RemoteRef {
                remote: "box".into(),
                ws_id: "w1".into(),
                ex_id: "x1".into(),
                pane: 2,
            }),
            ..fleet.state("%1")
        };
        let pane = state.to_agent_pane(String::new(), String::new());
        assert_eq!(pane.name.as_deref(), Some("%remote-w1-2"));
    }
}
