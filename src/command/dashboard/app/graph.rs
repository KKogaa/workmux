use std::collections::HashSet;
use std::ops::Range;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::dialog::{self, Dialog};
use crate::multiplexer::{AgentPane, AgentStatus};
use crate::util::format_compact_age;

use super::super::graph::layout::{Density, Layout, Options, Place, Split, layout};
use super::super::graph::{
    self, Child, NodeId, ORCHESTRATOR_ROLE, Root, RootKind, Row, RowNode, Tree, View, first_task,
    keep_selection,
};
use super::super::ui::clean_pane_title;
use super::{App, DashboardTab};

const UNDRAWN_WIDTH: u16 = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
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
    ToggleDetails,
    ToggleFinished,
    Retry,
    Cards,
    Rows,
    NextWaiting,
    Select(NodeId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterEdit {
    Start,
    Push(char),
    Pop,
    Accept,
    Clear,
}

#[derive(Debug, Default)]
pub struct GraphState {
    pub tree: Option<Tree>,
    pub selected: Option<NodeId>,
    pub folded: HashSet<NodeId>,
    pub open_stacks: HashSet<NodeId>,
    pub only: Option<NodeId>,
    pub filter: String,
    pub filter_active: bool,
    pub details: bool,
    pub dialog: Option<(String, Dialog)>,
    pub matched: Option<HashSet<NodeId>>,
    pub hide_ended: bool,
    pub save_show_ended: Option<fn(bool)>,
    pub density: Density,
    pub save_density: Option<fn(Density)>,
    pub layout: Layout,
    pub offset: isize,
    pub view: (u16, u16),
}

#[derive(PartialEq)]
struct Shown {
    folded: HashSet<NodeId>,
    open_stacks: HashSet<NodeId>,
    only: Option<NodeId>,
    matched: Option<HashSet<NodeId>>,
    hide_ended: bool,
    density: Density,
}

impl GraphState {
    fn selectable(&self) -> impl Iterator<Item = &Place> {
        self.layout
            .places
            .iter()
            .filter(|place| self.is_match(&place.id))
    }

    pub fn is_match(&self, id: &NodeId) -> bool {
        self.matched
            .as_ref()
            .is_none_or(|matched| matched.contains(id))
    }

    pub fn rows(&self) -> Vec<Row> {
        self.selectable().map(|place| place.row).collect()
    }

    pub fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.selectable().position(|place| &place.id == selected)
    }

    pub fn selected_place(&self) -> Option<&Place> {
        self.selectable().nth(self.selected_index()?)
    }

    pub fn selected_row(&self) -> Option<Row> {
        self.selected_place().map(|place| place.row)
    }

    fn relayout(&mut self, split: Split) {
        let Some(tree) = &self.tree else {
            return;
        };
        let lines = tree.lines(&View {
            folded: &self.folded,
            open: &self.open_stacks,
            only: self.only.as_ref(),
            matched: self.matched.as_ref(),
        });
        let width = match self.view {
            (0, _) => UNDRAWN_WIDTH,
            (width, _) => width,
        };
        let options = Options {
            width,
            density: self.density,
            split,
        };
        self.layout = layout(tree, &lines, options);
    }

    fn shown(&self) -> Shown {
        Shown {
            folded: self.folded.clone(),
            open_stacks: self.open_stacks.clone(),
            only: self.only.clone(),
            matched: self.matched.clone(),
            hide_ended: self.hide_ended,
            density: self.density,
        }
    }

    pub fn arrange(&mut self) {
        self.relayout(Split::Choose);
        self.reveal();
    }

    pub fn fit(&mut self, width: u16, height: u16) {
        let (old_width, old_height) = std::mem::replace(&mut self.view, (width, height));
        if old_width != width {
            self.arrange();
        } else if old_height != height {
            self.reveal();
        }
    }

    pub fn replace(&mut self, tree: Tree, matched: Option<HashSet<NodeId>>) {
        let places = &self.layout.places;
        let before: Vec<(NodeId, Option<NodeId>)> = places
            .iter()
            .map(|place| {
                let parent = place.parent.map(|parent| places[parent].id.clone());
                (place.id.clone(), parent)
            })
            .collect();
        let was_at = self.selected_place().map(|place| place.y);
        let exists = |id: &NodeId| tree.roots.iter().any(|root| &root.id == id);
        let had_only = self.only.is_some();
        self.only = self.only.take().filter(exists);
        let choose = places.is_empty() || (had_only && self.only.is_none());

        let ended_row = self
            .tree
            .as_ref()
            .zip(self.selected.as_ref())
            .filter(|(_, selected)| tree.parent_id(selected).is_none())
            .and_then(|(old, selected)| tree.ended_row_for(old, selected));
        let stack = ended_row.as_ref().and_then(|run| tree.parent_id(run));
        self.open_stacks.extend(stack);
        self.tree = Some(tree);
        self.matched = matched;
        let drawn = std::mem::take(&mut self.layout);
        self.relayout(match choose {
            true => Split::Choose,
            false => Split::Keep(&drawn),
        });

        let after: Vec<NodeId> = self.selectable().map(|place| place.id.clone()).collect();
        let selected = match &self.selected {
            Some(selected) if self.matched.is_some() && after.is_empty() => Some(selected.clone()),
            Some(selected) => ended_row
                .clone()
                .filter(|ended| after.contains(ended))
                .or_else(|| keep_selection(&before, selected, &after)),
            None => after.first().cloned(),
        };
        let was_selected = std::mem::replace(&mut self.selected, selected);
        if let (Some(was_at), Some(place)) = (was_at, self.selected_place()) {
            self.offset += place.y as isize - was_at as isize;
        }
        if self.selected != was_selected && self.selected != ended_row {
            self.reveal();
        }
    }

    fn set_matched(&mut self, matched: Option<HashSet<NodeId>>) {
        let was_filtered = self.matched.is_some();
        self.matched = matched;
        self.relayout(Split::Choose);
        if self.matched.is_some() && self.selected_index().is_none() {
            let first = self.selectable().next().map(|place| place.id.clone());
            self.selected = first.or_else(|| self.selected.take());
        } else if was_filtered {
            self.leave_folded_child();
        }
        self.reveal();
    }

    fn above(&self, id: &NodeId) -> impl Iterator<Item = NodeId> {
        let tree = self.tree.as_ref();
        let parent = move |id: &NodeId| tree?.parent_id(id);
        std::iter::successors(parent(id), move |id| parent(id))
    }

    fn select_above(&mut self) {
        let above = self.selected.as_ref().and_then(|selected| {
            self.above(selected)
                .find(|id| self.is_match(id) && self.layout.of(id).is_some())
        });
        self.selected = above.or_else(|| self.selected.take());
    }

    fn leave_folded_child(&mut self) {
        if self.selected_index().is_none() {
            self.select_above();
        }
    }

    fn select_index(&mut self, index: usize) {
        let id = self
            .selectable()
            .take(index.saturating_add(1))
            .last()
            .map(|place| place.id.clone());
        self.selected = id.or_else(|| self.selected.take());
    }

    fn step(&mut self, down: bool, by: usize) {
        let index = self.selected_index().unwrap_or(0);
        self.select_index(match down {
            true => index + by,
            false => index.saturating_sub(by),
        });
    }

    fn page(&self) -> usize {
        let row = match self.density {
            Density::Cards => 3,
            Density::Rows => 1,
        };
        usize::from(self.view.1 / row).max(1)
    }

    fn root_of(&self, row: Row) -> Option<&Root> {
        self.tree.as_ref()?.roots.get(row.root)
    }

    fn fold(&mut self) {
        let Some(place) = self.selected_place().cloned() else {
            return;
        };
        if self.matched.is_some() {
            self.select_above();
            return;
        }
        let has_rows = self.layout.places.iter().any(|other| {
            other
                .parent
                .is_some_and(|parent| self.layout.places[parent].id == place.id)
        });
        let done = match &place.id {
            NodeId::EndedStack(_) => self.open_stacks.remove(&place.id),
            NodeId::Run(_) => {
                self.select_above();
                self.selected
                    .as_ref()
                    .is_some_and(|stack| self.open_stacks.remove(stack))
            }
            _ => has_rows && self.folded.insert(place.id.clone()),
        };
        if !done {
            self.select_above();
        }
    }

    fn unfold(&mut self) {
        let Some(place) = self.selected_place().cloned() else {
            return;
        };
        let opened = self.matched.is_none()
            && match &place.id {
                NodeId::EndedStack(_) => self.open_stacks.insert(place.id.clone()),
                id => self.folded.remove(id),
            };
        let next = self.selected_index().map_or(0, |index| index + 1);
        let is_below = self
            .selectable()
            .nth(next)
            .and_then(|next| self.above(&next.id).next())
            .is_some_and(|parent| parent == place.id);
        if !opened && is_below {
            self.step(true, 1);
        }
    }

    fn fold_all(&mut self) {
        if self.matched.is_some() {
            return;
        }
        let root = self
            .selected_row()
            .and_then(|row| self.root_of(row))
            .map(|root| root.id.clone());
        let Some(tree) = &self.tree else {
            return;
        };
        let parents = tree.roots.iter().filter(|root| root.child_count() > 0);
        self.folded.extend(parents.map(|root| root.id.clone()));
        self.selected = root;
    }

    fn unfold_all(&mut self) {
        if self.matched.is_none() {
            self.folded.clear();
        }
    }

    fn toggle(&mut self, id: &NodeId) {
        if self.matched.is_some() {
            return;
        }
        let shut = match id {
            NodeId::EndedStack(_) => &mut self.open_stacks,
            _ => &mut self.folded,
        };
        if !shut.remove(id) {
            shut.insert(id.clone());
        }
    }

    fn select(&mut self, id: NodeId) {
        if self.layout.of(&id).is_none() || !self.is_match(&id) {
            return;
        }
        if matches!(id, NodeId::EndedStack(_)) {
            self.toggle(&id);
        }
        self.selected = Some(id);
    }

    fn toggle_tree(&mut self) {
        self.only = match &self.only {
            Some(_) => None,
            None => self
                .selected_row()
                .and_then(|row| self.root_of(row))
                .map(|root| root.id.clone()),
        };
    }

    fn set_density(&mut self, density: Density) {
        if self.density == density {
            return;
        }
        self.density = density;
        if let Some(save) = self.save_density {
            save(density);
        }
    }

    fn waiting(&self, is_stale: impl Fn(&AgentPane) -> bool) -> Vec<NodeId> {
        let mut waiting: Vec<(u64, NodeId)> = self
            .shown_roots()
            .flat_map(|root| {
                let agents = root.children.iter().map(|child| {
                    let id = NodeId::Agent(child.agent.pane_id.clone());
                    (&child.agent, id)
                });
                root.agent
                    .iter()
                    .map(|agent| (agent, root.id.clone()))
                    .chain(agents)
            })
            .filter(|(agent, _)| agent.status == Some(AgentStatus::Waiting) && !is_stale(agent))
            .filter(|(_, id)| self.is_match(id))
            .map(|(agent, id)| (agent.status_ts.unwrap_or(u64::MAX), id))
            .collect();
        waiting.sort_by_key(|(since, _)| *since);
        waiting.into_iter().map(|(_, id)| id).collect()
    }

    fn select_next(&mut self, waiting: Vec<NodeId>) {
        let current = waiting
            .iter()
            .position(|id| Some(id) == self.selected.as_ref());
        let next = current.map_or(0, |index| (index + 1) % waiting.len());
        let Some(id) = waiting.into_iter().nth(next) else {
            return;
        };
        let above: HashSet<NodeId> = self.above(&id).collect();
        self.selected = Some(id);
        if self.matched.is_none() && !self.folded.is_disjoint(&above) {
            self.folded.retain(|folded| !above.contains(folded));
            self.relayout(Split::Choose);
        }
        self.center();
    }

    fn center(&mut self) {
        let was = self.offset;
        self.reveal();
        let Some(place) = self.selected_place().filter(|_| self.offset != was) else {
            return;
        };
        let middle = place.y as isize + place.height as isize / 2;
        self.offset = middle - self.view.1 as isize / 2;
        self.reveal();
    }

    fn reveal(&mut self) {
        let total = self.layout.height as isize;
        let height = self.view.1 as isize;
        let last = (total - height).max(0);
        self.offset = self.offset.clamp(0, last);
        let Some(place) = self.selected_place() else {
            return;
        };
        let (top, bottom) = (place.y as isize, place.bottom() as isize);
        let low = bottom + isize::from(bottom < total) - height;
        self.offset = self.offset.max(low).min((top - 1).max(0)).clamp(0, last);
    }

    pub fn edges(&self) -> (bool, bool) {
        let last = self.offset + self.view.1 as isize - 1;
        let is_selected = |line: isize| {
            self.selected_place()
                .is_some_and(|place| (place.y as isize..place.bottom() as isize).contains(&line))
        };
        (
            self.offset > 0 && !is_selected(self.offset),
            last + 1 < self.layout.height as isize && !is_selected(last),
        )
    }

    pub fn at(&self, column: u16, line: u16) -> Option<&NodeId> {
        let (above, below) = self.edges();
        if (above && line == 0) || (below && line + 1 == self.view.1) || line >= self.view.1 {
            return None;
        }
        let y = u16::try_from(self.offset + line as isize).ok()?;
        self.layout.at(column, y).map(|place| &place.id)
    }

    fn shown_roots(&self) -> impl Iterator<Item = &Root> {
        self.tree
            .iter()
            .flat_map(|tree| &tree.roots)
            .filter(|root| self.only.as_ref().is_none_or(|only| &root.id == only))
    }

    pub fn orchestrators_in(&self, lines: &Range<isize>) -> impl Iterator<Item = &AgentPane> {
        self.shown_roots()
            .filter(|root| self.is_match(&root.id) && self.is_drawn_in(&root.id, lines))
            .filter_map(|root| root.agent.as_ref())
    }

    pub fn agents_in(&self, lines: &Range<isize>) -> impl Iterator<Item = &AgentPane> {
        self.shown_roots()
            .flat_map(|root| &root.children)
            .map(|child| &child.agent)
            .filter(|agent| {
                let id = NodeId::Agent(agent.pane_id.clone());
                self.is_match(&id) && self.is_drawn_in(&id, lines)
            })
    }

    fn is_drawn_in(&self, id: &NodeId, lines: &Range<isize>) -> bool {
        let itself_or_its_fold = std::iter::once(id.clone())
            .chain(self.above(id))
            .find_map(|id| self.layout.of(&id));
        itself_or_its_fold.is_some_and(|place| lines.contains(&(place.link() as isize)))
    }

    fn focus_pane(&mut self, pane_id: &str) {
        let Some(tree) = &self.tree else {
            return;
        };
        let Some(row) = tree.find_pane(pane_id) else {
            return;
        };
        let root = &tree.roots[row.root];
        let id = tree.id(row);
        self.only = (root.kind != RootKind::NoOrchestrator).then(|| root.id.clone());
        let above: HashSet<NodeId> = self.above(&id).chain([id.clone()]).collect();
        self.folded.retain(|folded| !above.contains(folded));
        self.selected = Some(id);
        self.filter.clear();
        self.filter_active = false;
        self.matched = None;
        self.offset = 0;
        self.arrange();
    }
}

impl App {
    pub(super) fn rebuild_graph(&mut self) {
        let mut agents = self.all_agents.clone();
        let links = graph::attach_open_parents(
            &mut agents,
            &self.orchestrator_windows,
            self.runs_cache.index(),
            self.runs_cache.history(),
        );
        let mut tree = graph::build(
            agents,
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
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        tree.add_ended(self.runs_cache.history(), &self.orchestrator_windows, now);
        tree.date_ended_roots(self.runs_cache.history());
        tree.order_by_start(|agent| self.run_started.get(&agent.pane_id).copied());
        tree.nest(&links);
        tree.label_projects();
        if self.graph.hide_ended {
            tree.hide_ended();
        }
        let matched = self.graph_matches(&tree);
        self.graph.replace(tree, matched);
    }

    fn graph_matches(&self, tree: &Tree) -> Option<HashSet<NodeId>> {
        (!self.graph.filter.is_empty())
            .then(|| tree.matching(&self.graph.filter, |row| self.graph_fields(tree, row)))
    }

    fn graph_fields(&self, tree: &Tree, row: Row) -> Vec<String> {
        let root = &tree.roots[row.root];
        let task = |agent: Option<&AgentPane>| {
            agent
                .map(|agent| self.graph_task(agent))
                .unwrap_or_default()
        };
        match row.child().map(|child| root.child(child)) {
            Some(Child::Running(child)) => vec![
                child.name.clone(),
                self.row_meta
                    .get(&child.agent.pane_id)
                    .and_then(|meta| meta.role.clone())
                    .unwrap_or_default(),
                child.project.clone(),
                task(Some(&child.agent)),
            ],
            Some(Child::Ended(run)) => vec![
                run.name.clone(),
                run.role.clone().unwrap_or_default(),
                run.project.clone(),
                run.task.clone(),
            ],
            None if root.kind == RootKind::NoOrchestrator => Vec::new(),
            None => vec![
                root.name.clone(),
                ORCHESTRATOR_ROLE.to_string(),
                root.project.clone(),
                task(root.agent.as_ref()),
            ],
        }
    }

    pub fn graph_filter(&mut self, edit: FilterEdit) {
        match edit {
            FilterEdit::Start => {
                self.graph.filter_active = true;
                return;
            }
            FilterEdit::Accept => {
                self.graph.filter_active = false;
                return;
            }
            FilterEdit::Push(c) => self.graph.filter.push(c),
            FilterEdit::Pop => {
                self.graph.filter.pop();
            }
            FilterEdit::Clear => {
                self.graph.filter_active = false;
                self.graph.filter.clear();
            }
        }
        let tree = self.graph.tree.as_ref();
        let matched = tree.and_then(|tree| self.graph_matches(tree));
        self.graph.set_matched(matched);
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

    pub fn graph_waiting(&self) -> Vec<NodeId> {
        self.graph.waiting(|agent| self.is_stale(agent))
    }

    pub fn graph_command(&mut self, command: GraphCommand) {
        let before = self.graph.shown();
        let graph = &mut self.graph;
        match command {
            GraphCommand::Next => graph.step(true, 1),
            GraphCommand::Previous => graph.step(false, 1),
            GraphCommand::PageDown => graph.step(true, graph.page()),
            GraphCommand::PageUp => graph.step(false, graph.page()),
            GraphCommand::First => graph.select_index(0),
            GraphCommand::Last => graph.select_index(usize::MAX),
            GraphCommand::Fold => graph.fold(),
            GraphCommand::Unfold => graph.unfold(),
            GraphCommand::FoldAll => graph.fold_all(),
            GraphCommand::UnfoldAll => graph.unfold_all(),
            GraphCommand::ToggleTree => graph.toggle_tree(),
            GraphCommand::ToggleDetails => graph.details = !graph.details,
            GraphCommand::ShowAll if graph.details => graph.details = false,
            GraphCommand::ShowAll if !graph.filter.is_empty() => {
                self.graph_filter(FilterEdit::Clear)
            }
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
            GraphCommand::Cards => graph.set_density(Density::Cards),
            GraphCommand::Rows => graph.set_density(Density::Rows),
            GraphCommand::NextWaiting => {
                let waiting = self.graph_waiting();
                self.graph.select_next(waiting);
            }
            GraphCommand::Select(id) => graph.select(id),
        }
        if self.graph.shown() != before {
            self.graph.arrange();
        } else {
            self.graph.reveal();
        }
        if self.active_tab == DashboardTab::Graph {
            self.read_graph_dialog();
        }
    }

    pub(super) fn read_graph_dialog(&mut self) {
        self.graph.dialog = self.graph_dialog();
    }

    fn graph_dialog(&self) -> Option<(String, Dialog)> {
        if !self.graph.details {
            return None;
        }
        let tree = self.graph.tree.as_ref()?;
        let agent = tree.agent(self.graph.selected_row()?)?;
        if agent.status != Some(AgentStatus::Waiting) || !dialog::supports(agent) {
            return None;
        }
        let question = dialog::read(self.mux.as_ref(), agent)?;
        Some((agent.pane_id.clone(), question))
    }

    fn open_from_graph(&mut self) {
        let (Some(row), Some(tree)) = (self.graph.selected_row(), &self.graph.tree) else {
            return;
        };
        let root = &tree.roots[row.root];
        let is_toggle = match row.node {
            RowNode::Ended => true,
            RowNode::Root => root.kind == RootKind::NoOrchestrator,
            RowNode::Child(_) => false,
        };
        if is_toggle {
            let id = tree.id(row);
            self.graph.toggle(&id);
            return;
        }
        let Some(pane_id) = tree.agent(row).map(|agent| agent.pane_id.clone()) else {
            let (name, ended_at) = match row.child().map(|child| root.child(child)) {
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
        self.open_agent_pane(&pane_id);
    }

    pub(super) fn open_agent_pane(&mut self, pane_id: &str) -> bool {
        if !self.filter_text.is_empty() {
            self.filter_text.clear();
            self.apply_filters();
        }
        let Some(index) = self
            .agents
            .iter()
            .position(|agent| agent.pane_id == pane_id)
        else {
            return false;
        };
        self.select_tab(DashboardTab::Agents);
        self.select_agent(index);
        true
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
