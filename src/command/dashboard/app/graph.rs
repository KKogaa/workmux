use std::collections::HashSet;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::multiplexer::AgentPane;
use crate::util::format_compact_age;

use super::super::graph::{self, Child, NodeId, RootKind, Row, Tree, first_task, keep_selection};
use super::super::ui::clean_pane_title;
use super::{App, DashboardTab};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphCommand {
    Next,
    Previous,
    PageDown,
    PageUp,
    First,
    Last,
    Fold,
    Unfold,
    FoldAll,
    UnfoldAll,
    Open,
    ToggleTree,
    ShowAll,
    ToggleFinished,
    Retry,
}

#[derive(Debug, Default)]
pub struct GraphState {
    pub tree: Option<Tree>,
    pub selected: Option<NodeId>,
    pub folded: HashSet<NodeId>,
    pub only: Option<NodeId>,
    pub hide_ended: bool,
    pub save_show_ended: Option<fn(bool)>,
    pub offset: usize,
    pub page: usize,
}

impl GraphState {
    pub fn rows(&self) -> Vec<Row> {
        self.tree
            .as_ref()
            .map(|tree| tree.rows(&self.folded, self.only.as_ref()))
            .unwrap_or_default()
    }

    fn ids(&self, rows: &[Row]) -> Vec<NodeId> {
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        rows.iter().map(|row| tree.id(*row)).collect()
    }

    pub fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.ids(&self.rows()).iter().position(|id| id == selected)
    }

    pub fn selected_row(&self) -> Option<Row> {
        let index = self.selected_index()?;
        self.rows().get(index).copied()
    }

    pub fn replace(&mut self, tree: Tree) {
        let rows = self.rows();
        let before: Vec<(NodeId, Option<NodeId>)> = self
            .tree
            .as_ref()
            .map(|old| {
                rows.iter()
                    .map(|row| {
                        let parent = row.child.map(|_| old.roots[row.root].id.clone());
                        (old.id(*row), parent)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let was_at = self.selected_index();

        if let Some(only) = &self.only
            && !tree.roots.iter().any(|root| &root.id == only)
        {
            self.only = None;
        }
        let ended_row = self
            .tree
            .as_ref()
            .zip(self.selected.as_ref())
            .and_then(|(old, selected)| tree.ended_row_for(old, selected));
        self.tree = Some(tree);
        let after = self.ids(&self.rows());
        self.selected = match &self.selected {
            Some(selected) => ended_row
                .filter(|ended| !after.contains(selected) && after.contains(ended))
                .or_else(|| keep_selection(&before, selected, &after)),
            None => after.first().cloned(),
        };
        if let (Some(was_at), Some(now_at)) = (was_at, self.selected_index()) {
            self.offset = (self.offset + now_at).saturating_sub(was_at);
        }
    }

    fn select_index(&mut self, index: usize) {
        let ids = self.ids(&self.rows());
        let last = ids.len().saturating_sub(1);
        if let Some(id) = ids.get(index.min(last)) {
            self.selected = Some(id.clone());
        }
    }

    fn step(&mut self, down: bool, by: usize) {
        let index = self.selected_index().unwrap_or(0);
        let next = if down {
            index + by
        } else {
            index.saturating_sub(by)
        };
        self.select_index(next);
    }

    fn selected_node(&self) -> Option<(NodeId, usize, bool)> {
        let row = self.selected_row()?;
        let root = &self.tree.as_ref()?.roots[row.root];
        Some((root.id.clone(), root.child_count(), row.child.is_some()))
    }

    fn fold(&mut self) {
        let Some((root, children, is_child)) = self.selected_node() else {
            return;
        };
        if is_child {
            self.selected = Some(root);
        } else if children > 0 {
            self.folded.insert(root);
        }
    }

    fn unfold(&mut self) {
        let Some((root, children, is_child)) = self.selected_node() else {
            return;
        };
        if !is_child && !self.folded.remove(&root) && children > 0 {
            self.step(true, 1);
        }
    }

    fn fold_all(&mut self) {
        let root = self.selected_node().map(|(root, _, _)| root);
        let Some(tree) = &self.tree else {
            return;
        };
        let parents = tree.roots.iter().filter(|root| root.child_count() > 0);
        self.folded.extend(parents.map(|root| root.id.clone()));
        self.selected = root;
    }

    fn toggle_fold(&mut self, id: NodeId) {
        if self.folded.remove(&id) {
            return;
        }
        self.folded.insert(id);
    }

    fn toggle_tree(&mut self) {
        self.only = match &self.only {
            Some(_) => None,
            None => self.selected_node().map(|(root, _, _)| root),
        };
    }

    fn focus_pane(&mut self, pane_id: &str) {
        let Some(tree) = &self.tree else {
            return;
        };
        let Some(row) = tree.find_pane(pane_id) else {
            return;
        };
        let root = &tree.roots[row.root];
        self.only = (root.kind != RootKind::NoOrchestrator).then(|| root.id.clone());
        self.selected = Some(tree.id(row));
        self.folded.remove(&root.id);
        self.offset = 0;
    }
}

impl App {
    pub(super) fn rebuild_graph(&mut self) {
        let mut tree = graph::build(
            self.all_agents.clone(),
            &self.orchestrator_candidates,
            &self.orchestrator_windows,
            |agent| {
                (
                    self.extract_worktree_name(agent).0,
                    Self::extract_project_name(agent),
                )
            },
            |window| {
                !self.session_only
                    || self.launch_session.as_deref() == Some(window.session.as_str())
            },
        );
        let runs = self.runs_cache.index();
        tree.set_open_runs(|agent| runs.open_run(&agent.path).map(str::to_string));
        if !self.graph.hide_ended {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            tree.add_ended(self.runs_cache.history(), &self.orchestrator_windows, now);
        }
        tree.date_ended_roots(self.runs_cache.history());
        self.graph.replace(tree);
    }

    pub fn ledger_error(&self) -> Option<&str> {
        self.runs_cache.error()
    }

    fn retry_ledger(&mut self) {
        if self.ledger_error().is_none() {
            return;
        }
        self.runs_cache.invalidate();
        self.refresh_row_meta();
        self.rebuild_graph();
    }

    pub fn orchestrator_codemaxxing(&self, window_id: &str) -> bool {
        self.codemaxxing_orchestrators.contains(window_id)
    }

    pub fn graph_task(&self, agent: &AgentPane) -> String {
        let title = clean_pane_title(agent.pane_title.as_deref());
        let branch = self
            .git_statuses
            .get(&agent.path)
            .and_then(|status| status.branch.as_deref());
        first_task([
            Some(title.as_str()),
            self.get_pr_for_agent(agent).map(|pr| pr.title.as_str()),
            agent.prompt.as_deref(),
            branch,
        ])
    }

    pub fn graph_command(&mut self, command: GraphCommand) {
        let graph = &mut self.graph;
        match command {
            GraphCommand::Next => graph.step(true, 1),
            GraphCommand::Previous => graph.step(false, 1),
            GraphCommand::PageDown => graph.step(true, graph.page.max(1)),
            GraphCommand::PageUp => graph.step(false, graph.page.max(1)),
            GraphCommand::First => graph.select_index(0),
            GraphCommand::Last => graph.select_index(usize::MAX),
            GraphCommand::Fold => graph.fold(),
            GraphCommand::Unfold => graph.unfold(),
            GraphCommand::FoldAll => graph.fold_all(),
            GraphCommand::UnfoldAll => graph.folded.clear(),
            GraphCommand::ToggleTree => graph.toggle_tree(),
            GraphCommand::ShowAll => graph.only = None,
            GraphCommand::Open => self.open_from_graph(),
            GraphCommand::ToggleFinished => {
                graph.hide_ended = !graph.hide_ended;
                if let Some(save) = graph.save_show_ended {
                    save(!graph.hide_ended);
                }
                self.rebuild_graph();
            }
            GraphCommand::Retry => self.retry_ledger(),
        }
    }

    fn open_from_graph(&mut self) {
        let (Some(row), Some(tree)) = (self.graph.selected_row(), &self.graph.tree) else {
            return;
        };
        let root = &tree.roots[row.root];
        if root.kind == RootKind::NoOrchestrator && row.child.is_none() {
            self.graph.toggle_fold(NodeId::NoOrchestrator);
            return;
        }
        let Some(pane_id) = tree.agent(row).map(|agent| agent.pane_id.clone()) else {
            let (name, ended_at) = match row.child.map(|child| root.child(child)) {
                Some(Child::Ended(run)) => (&run.name, Some(run.ended_at)),
                _ => (&root.name, root.ended_at),
            };
            let state = match (ended_at, root.kind) {
                (Some(ended_at), _) => {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let age = format_compact_age(now.saturating_sub(ended_at));
                    format!("ended {age} ago")
                }
                (None, RootKind::Ended) => "ended".to_string(),
                _ => "is not reporting yet".to_string(),
            };
            let message = format!("{name} {state}. Nothing to open.");
            self.status_message = Some((message, Instant::now()));
            return;
        };
        if !self.filter_text.is_empty() {
            self.filter_text.clear();
            self.apply_filters();
        }
        if let Some(index) = self
            .agents
            .iter()
            .position(|agent| agent.pane_id == pane_id)
        {
            self.select_tab(DashboardTab::Agents);
            self.select_agent(index);
        }
    }

    pub fn view_in_graph(&mut self) {
        let Some(pane_id) = self
            .table_state
            .selected()
            .and_then(|index| self.agents.get(index))
            .map(|agent| agent.pane_id.clone())
        else {
            return;
        };
        self.select_tab(DashboardTab::Graph);
        self.graph.focus_pane(&pane_id);
    }
}

#[cfg(test)]
#[path = "graph_tests.rs"]
mod tests;
