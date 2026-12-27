pub mod layout;

use std::collections::{HashMap, HashSet};

use crate::multiplexer::{AgentPane, OrchestratorRef};

use super::grouping::{self, OrchestratorWindow};
use super::row_meta::RunsIndex;
use super::run_history::{EndedRun, RunHistory};

// lint-allow(hardcoded-limit): the story fixes how long an ended agent with no live orchestrator stays listed
pub const ENDED_KEPT_SECS: u64 = 24 * 60 * 60;

pub const ORCHESTRATOR_ROLE: &str = "orch";

// lint-allow(hardcoded-limit): the approved design draws deeper agents at the third level
const MAX_LEVEL: u8 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodeId {
    Orchestrator(String),
    Agent(String),
    Run(String),
    EndedStack(String),
    NoOrchestrator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    Live,
    Ended,
    NoOrchestrator,
}

#[derive(Debug, Clone)]
pub struct Named {
    pub name: String,
    pub project: String,
    pub agent: AgentPane,
    pub open_run_id: Option<String>,
    pub parent_pane: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nested {
    pub child: usize,
    pub parent: Option<usize>,
    pub level: u8,
    pub number: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
pub enum Child<'a> {
    Running(&'a Named),
    Ended(&'a EndedRun),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Running(usize),
    Ended(usize),
}

#[derive(Debug, Clone, Copy)]
struct Spawned {
    slot: Slot,
    number: Option<usize>,
    sibling: Option<usize>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Spawns {
    pub count: usize,
    pub first: Option<u64>,
    pub last: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Root {
    pub id: NodeId,
    pub kind: RootKind,
    pub name: String,
    pub project: String,
    pub window_id: Option<String>,
    pub agent: Option<AgentPane>,
    pub children: Vec<Named>,
    pub ended: Vec<EndedRun>,
    pub ended_at: Option<u64>,
    pub spawns: Spawns,
    order: Vec<Spawned>,
}

#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub roots: Vec<Root>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowNode {
    Root,
    Ended,
    Child(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub root: usize,
    pub node: RowNode,
}

impl Row {
    pub fn child(self) -> Option<usize> {
        match self.node {
            RowNode::Child(child) => Some(child),
            RowNode::Root | RowNode::Ended => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub row: Row,
    pub level: u8,
    pub hidden: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct View<'a> {
    pub folded: &'a HashSet<NodeId>,
    pub open: &'a HashSet<NodeId>,
    pub only: Option<&'a NodeId>,
    pub matched: Option<&'a HashSet<NodeId>>,
}

pub fn attach_open_parents(
    agents: &mut [AgentPane],
    windows: &[OrchestratorWindow],
    runs: &RunsIndex,
    history: &RunHistory,
) -> HashMap<String, String> {
    let in_window: HashSet<&str> = windows
        .iter()
        .flat_map(|window| window.panes.iter().map(String::as_str))
        .collect();
    let mut pane_of_run: HashMap<&str, Option<String>> = HashMap::new();
    agents.iter().for_each(|agent| {
        if let Some(run) = runs.open_run(&agent.path) {
            pane_of_run
                .entry(run)
                .and_modify(|pane| *pane = None)
                .or_insert_with(|| Some(agent.pane_id.clone()));
        }
    });
    let parent_of = |agent: &AgentPane| history.open_parents.get(runs.open_run(&agent.path)?);
    let links: HashMap<String, String> = agents
        .iter()
        .filter_map(|agent| {
            let parent = pane_of_run.get(parent_of(agent)?.id.as_str())?.as_ref()?;
            (!in_window.contains(parent.as_str())).then(|| (agent.pane_id.clone(), parent.clone()))
        })
        .collect();

    agents
        .iter_mut()
        .filter(|agent| agent.parent.is_none() && !links.contains_key(&agent.pane_id))
        .for_each(|agent| {
            let Some(parent) = parent_of(agent) else {
                return;
            };
            let name = parent.handle.clone();
            let id = windows
                .iter()
                .find(|window| window.name == name)
                .and_then(|window| window.id.clone())
                .unwrap_or_else(|| format!("name:{name}"));
            agent.parent = Some(OrchestratorRef { id, name });
        });

    let owners: HashMap<String, OrchestratorRef> = agents
        .iter()
        .filter_map(|agent| Some((agent.pane_id.clone(), agent.parent.clone()?)))
        .collect();
    agents
        .iter_mut()
        .filter(|agent| agent.parent.is_none())
        .for_each(|agent| {
            let mut seen = HashSet::from([&agent.pane_id]);
            agent.parent =
                std::iter::successors(links.get(&agent.pane_id), |pane| links.get(*pane))
                    .take_while(|pane| seen.insert(*pane))
                    .find_map(|pane| owners.get(pane))
                    .cloned();
        });
    links
}

pub fn build(
    agents: Vec<AgentPane>,
    candidates: &[AgentPane],
    windows: &[OrchestratorWindow],
    describe: impl Fn(&AgentPane) -> (String, String),
    lists_empty: impl Fn(&OrchestratorWindow) -> bool,
) -> Tree {
    let split = grouping::split(agents, candidates, windows);
    let named = |mut members: Vec<AgentPane>| {
        members.sort_by(|a, b| a.pane_id.cmp(&b.pane_id));
        let mut named: Vec<Named> = members
            .into_iter()
            .map(|agent| {
                let (name, project) = describe(&agent);
                Named {
                    name,
                    project,
                    agent,
                    open_run_id: None,
                    parent_pane: None,
                }
            })
            .collect();
        named.sort_by_cached_key(|child| child.name.to_lowercase());
        named
    };

    let mut live = Vec::new();
    let mut ended = Vec::new();
    for (window, group) in windows.iter().zip(split.by_window) {
        let listed_empty = window.running && lists_empty(window);
        if group.members.is_empty() && !listed_empty {
            continue;
        }
        let key = window
            .id
            .clone()
            .unwrap_or_else(|| format!("{}:{}", window.session, window.name));
        let root = Root {
            id: NodeId::Orchestrator(key),
            kind: if window.running {
                RootKind::Live
            } else {
                RootKind::Ended
            },
            name: window.name.clone(),
            project: group
                .header
                .as_ref()
                .map(|agent| describe(agent).1)
                .unwrap_or_default(),
            window_id: window.id.clone(),
            agent: group.header,
            children: named(group.members),
            ended: Vec::new(),
            ended_at: None,
            spawns: Spawns::default(),
            order: Vec::new(),
        };
        if window.running {
            live.push(root);
        } else {
            ended.push(root);
        }
    }
    ended.extend(
        split
            .orphans_by_parent
            .into_iter()
            .map(|(id, (name, members))| Root {
                id: NodeId::Orchestrator(id.clone()),
                kind: RootKind::Ended,
                name,
                project: String::new(),
                window_id: Some(id),
                agent: None,
                children: named(members),
                ended: Vec::new(),
                ended_at: None,
                spawns: Spawns::default(),
                order: Vec::new(),
            }),
    );
    live.sort_by_cached_key(|root| (root.project.to_lowercase(), root.name.to_lowercase()));
    ended.sort_by_cached_key(|root| root.name.to_lowercase());

    let mut roots = live;
    roots.extend(ended);
    if !split.unowned.is_empty() {
        roots.push(Root {
            id: NodeId::NoOrchestrator,
            kind: RootKind::NoOrchestrator,
            name: "No orchestrator".to_string(),
            project: String::new(),
            window_id: None,
            agent: None,
            children: named(split.unowned),
            ended: Vec::new(),
            ended_at: None,
            spawns: Spawns::default(),
            order: Vec::new(),
        });
    }
    let mut tree = Tree { roots };
    tree.order_by_start(|_| None);
    tree
}

impl Tree {
    pub fn add_ended(&mut self, history: &RunHistory, windows: &[OrchestratorWindow], now: u64) {
        history
            .ended
            .iter()
            .for_each(|run| self.add_run(run, windows, now));
        self.roots.sort_by_cached_key(|root| match root.kind {
            RootKind::Live => (0, root.project.to_lowercase(), root.name.to_lowercase()),
            RootKind::Ended => (1, String::new(), root.name.to_lowercase()),
            RootKind::NoOrchestrator => (2, String::new(), String::new()),
        });
        self.order_by_start(|_| None);
    }

    /// Gives an orchestrator with no project the one all its agents share. It leaves the order alone.
    pub fn label_projects(&mut self) {
        self.roots
            .iter_mut()
            .filter(|root| root.kind != RootKind::NoOrchestrator && root.project.is_empty())
            .for_each(|root| root.project = root.shared_project().unwrap_or_default());
    }

    pub fn date_ended_roots(&mut self, history: &RunHistory) {
        self.roots
            .iter_mut()
            .filter(|root| root.kind == RootKind::Ended)
            .for_each(|root| root.ended_at = history.ended_by_handle.get(&root.name).copied());
    }

    fn add_run(&mut self, run: &EndedRun, windows: &[OrchestratorWindow], now: u64) {
        let spawner = run.spawned_by.as_ref();
        let live = spawner.is_some_and(|by| {
            windows
                .iter()
                .any(|window| window.running && window.id.as_deref() == Some(by.id.as_str()))
        });
        if !live && now.saturating_sub(run.ended_at) > ENDED_KEPT_SECS {
            return;
        }
        let name = spawner.map(|by| &by.name).or(run.parent_name.as_ref());
        let position = self
            .roots
            .iter()
            .position(|root| root.takes(spawner, name))
            .or_else(|| {
                let id = run.parent_run_id.as_deref()?;
                self.roots
                    .iter()
                    .position(|root| root.child_of_run(id).is_some())
            });
        let owned_by_another_session = live && position.is_none();
        let index = match position {
            Some(index) => index,
            None if owned_by_another_session => return,
            None => {
                self.roots.push(Root::for_ended_run(spawner, name));
                self.roots.len() - 1
            }
        };
        self.roots[index].ended.push(run.clone());
    }

    /// Puts every orchestrator's agents, running and ended, in the order they started.
    pub fn order_by_start(&mut self, started: impl Fn(&AgentPane) -> Option<u64>) {
        self.roots
            .iter_mut()
            .for_each(|root| root.order_by_start(&started));
    }

    pub fn nest(&mut self, links: &HashMap<String, String>) {
        self.roots.iter_mut().for_each(|root| root.nest(links));
    }

    /// Drops ended agents, leaving the spawn numbers of the others as they were.
    pub fn hide_ended(&mut self) {
        self.roots.iter_mut().for_each(|root| {
            root.order
                .retain(|spawned| matches!(spawned.slot, Slot::Running(_)));
            root.ended.clear();
        });
        self.roots
            .retain(|root| root.kind == RootKind::Live || !root.children.is_empty());
    }

    pub fn set_open_runs(&mut self, open_run: impl Fn(&AgentPane) -> Option<String>) {
        self.roots
            .iter_mut()
            .flat_map(|root| root.children.iter_mut())
            .for_each(|child| child.open_run_id = open_run(&child.agent));
    }

    pub fn ended_row_for(&self, old: &Tree, selected: &NodeId) -> Option<NodeId> {
        let NodeId::Agent(pane_id) = selected else {
            return None;
        };
        let run = old
            .roots
            .iter()
            .flat_map(|root| &root.children)
            .find(|child| &child.agent.pane_id == pane_id)?
            .open_run_id
            .as_ref()?;
        Some(NodeId::Run(run.clone()))
    }

    pub fn id(&self, row: Row) -> NodeId {
        let root = &self.roots[row.root];
        match row.node {
            RowNode::Child(child) => root.child_id(child),
            RowNode::Ended => root.stack_id(),
            RowNode::Root => root.id.clone(),
        }
    }

    pub fn agent(&self, row: Row) -> Option<&AgentPane> {
        let root = &self.roots[row.root];
        match row.node {
            RowNode::Child(child) => match root.child(child) {
                Child::Running(child) => Some(&child.agent),
                Child::Ended(_) => None,
            },
            RowNode::Ended => None,
            RowNode::Root => root.agent.as_ref(),
        }
    }

    pub fn matching(&self, text: &str, fields: impl Fn(Row) -> Vec<String>) -> HashSet<NodeId> {
        let needle = text.to_lowercase();
        self.roots
            .iter()
            .enumerate()
            .flat_map(|(root, node)| {
                std::iter::once(RowNode::Root)
                    .chain((0..node.child_count()).map(RowNode::Child))
                    .map(move |node| Row { root, node })
            })
            .filter(|row| {
                fields(*row)
                    .iter()
                    .any(|field| field.to_lowercase().contains(&needle))
            })
            .map(|row| self.id(row))
            .collect()
    }

    pub fn lines(&self, view: &View) -> Vec<Line> {
        self.roots
            .iter()
            .enumerate()
            .filter(|(_, root)| view.only.is_none_or(|only| &root.id == only))
            .flat_map(|(index, root)| root.lines(index, view))
            .collect()
    }

    pub fn parent_id(&self, id: &NodeId) -> Option<NodeId> {
        self.roots.iter().find_map(|root| root.parent_id(id))
    }

    pub fn find_pane(&self, pane_id: &str) -> Option<Row> {
        self.roots.iter().enumerate().find_map(|(root, node)| {
            if node
                .agent
                .as_ref()
                .is_some_and(|agent| agent.pane_id == pane_id)
            {
                return Some(Row {
                    root,
                    node: RowNode::Root,
                });
            }
            let child = (0..node.child_count()).position(|child| {
                matches!(node.child(child), Child::Running(child) if child.agent.pane_id == pane_id)
            })?;
            Some(Row {
                root,
                node: RowNode::Child(child),
            })
        })
    }
}

impl Root {
    fn shared_project(&self) -> Option<String> {
        let mut projects = (self.children.iter().map(|child| &child.project))
            .chain(self.ended.iter().map(|run| &run.project));
        let first = projects.next()?;
        projects
            .all(|project| project == first)
            .then(|| first.clone())
    }

    fn takes(&self, spawner: Option<&OrchestratorRef>, name: Option<&String>) -> bool {
        if let Some(by) = spawner {
            return self.id == NodeId::Orchestrator(by.id.clone());
        }
        match name {
            Some(name) => self.kind != RootKind::NoOrchestrator && &self.name == name,
            None => self.kind == RootKind::NoOrchestrator,
        }
    }

    fn for_ended_run(spawner: Option<&OrchestratorRef>, name: Option<&String>) -> Self {
        let (id, kind, label) = match name {
            Some(name) => (
                NodeId::Orchestrator(
                    spawner.map_or_else(|| format!("name:{name}"), |by| by.id.clone()),
                ),
                RootKind::Ended,
                name.clone(),
            ),
            None => (
                NodeId::NoOrchestrator,
                RootKind::NoOrchestrator,
                "No orchestrator".to_string(),
            ),
        };
        Self {
            id,
            kind,
            name: label,
            project: String::new(),
            window_id: spawner.map(|by| by.id.clone()),
            agent: None,
            children: Vec::new(),
            ended: Vec::new(),
            ended_at: None,
            spawns: Spawns::default(),
            order: Vec::new(),
        }
    }

    fn order_by_start(&mut self, started: impl Fn(&AgentPane) -> Option<u64>) {
        let numbered = self.kind != RootKind::NoOrchestrator;
        let running = self.children.iter().enumerate().map(|(index, child)| {
            let start = numbered.then(|| started(&child.agent)).flatten();
            (start, child.name.to_lowercase(), Slot::Running(index))
        });
        let ended = self.ended.iter().enumerate().map(|(index, run)| {
            let start = Some(run.started_at).filter(|start| numbered && *start > 0);
            (start, run.name.to_lowercase(), Slot::Ended(index))
        });
        let mut entries: Vec<_> = running.chain(ended).collect();
        if numbered {
            entries.sort_by_cached_key(|(start, name, _)| (start.is_none(), *start, name.clone()));
        }
        let starts = entries.iter().filter_map(|(start, _, _)| *start);
        self.spawns = Spawns {
            count: entries.len(),
            first: starts.clone().min(),
            last: starts.max(),
        };
        self.order = entries
            .into_iter()
            .zip(1..)
            .map(|((start, _, slot), place)| Spawned {
                slot,
                number: start.map(|_| place),
                sibling: None,
            })
            .collect();
        self.number_siblings();
    }

    fn nest(&mut self, links: &HashMap<String, String>) {
        let panes: HashSet<String> = self
            .children
            .iter()
            .map(|child| child.agent.pane_id.clone())
            .collect();
        self.children.iter_mut().for_each(|child| {
            child.parent_pane = links
                .get(&child.agent.pane_id)
                .filter(|parent| panes.contains(*parent))
                .cloned();
        });
        self.number_siblings();
    }

    fn number_siblings(&mut self) {
        let children = &self.children;
        let mut places: HashMap<Option<&str>, usize> = HashMap::new();
        self.order.iter_mut().for_each(|spawned| {
            let parent = match spawned.slot {
                Slot::Running(child) => children[child].parent_pane.as_deref(),
                Slot::Ended(_) => None,
            };
            let place = places.entry(parent).or_default();
            *place += 1;
            spawned.sibling = spawned.number.map(|_| *place);
        });
    }

    fn child_of_run(&self, run_id: &str) -> Option<usize> {
        (0..self.child_count()).find(|index| {
            matches!(self.child(*index), Child::Running(child) if child.open_run_id.as_deref() == Some(run_id))
        })
    }

    pub fn parent_of(&self, index: usize) -> Option<usize> {
        match self.child(index) {
            Child::Running(child) => {
                let pane = child.parent_pane.as_deref()?;
                (0..self.child_count()).find(|other| {
                    matches!(self.child(*other), Child::Running(other) if other.agent.pane_id == pane)
                })
            }
            Child::Ended(run) => self.child_of_run(run.parent_run_id.as_deref()?),
        }
    }

    pub fn nested(&self) -> Vec<Nested> {
        let parents: Vec<Option<usize>> = (0..self.child_count())
            .map(|index| match self.child(index) {
                Child::Running(_) => self.parent_of(index),
                Child::Ended(_) => None,
            })
            .collect();
        let mut seen = HashSet::new();
        let mut nested = Vec::new();
        let tops = (0..parents.len()).filter(|index| parents[*index].is_none());
        tops.chain(0..parents.len()).for_each(|index| {
            let top = Nested {
                child: index,
                parent: None,
                level: 1,
                number: self.order[index].sibling,
            };
            self.descend(top, &parents, &mut seen, &mut nested);
        });
        nested
    }

    fn descend(
        &self,
        node: Nested,
        parents: &[Option<usize>],
        seen: &mut HashSet<usize>,
        nested: &mut Vec<Nested>,
    ) {
        if !seen.insert(node.child) {
            return;
        }
        nested.push(node);
        (0..parents.len())
            .filter(|index| parents[*index] == Some(node.child))
            .for_each(|index| {
                let under = Nested {
                    child: index,
                    parent: Some(node.child),
                    level: (node.level + 1).min(MAX_LEVEL),
                    number: self.order[index].sibling,
                };
                self.descend(under, parents, seen, nested);
            });
    }

    pub fn stack_id(&self) -> NodeId {
        NodeId::EndedStack(match &self.id {
            NodeId::Orchestrator(key) => key.clone(),
            _ => String::new(),
        })
    }

    fn child_id(&self, index: usize) -> NodeId {
        match self.child(index) {
            Child::Running(child) => NodeId::Agent(child.agent.pane_id.clone()),
            Child::Ended(run) => NodeId::Run(run.id.clone()),
        }
    }

    fn parent_id(&self, id: &NodeId) -> Option<NodeId> {
        if *id == self.stack_id() {
            return Some(self.id.clone());
        }
        let node = self
            .nested()
            .into_iter()
            .find(|node| self.child_id(node.child) == *id)?;
        Some(match (self.child(node.child), node.parent) {
            (Child::Ended(_), _) => self.stack_id(),
            (_, Some(parent)) => self.child_id(parent),
            (_, None) => self.id.clone(),
        })
    }

    fn lines(&self, root: usize, view: &View) -> Vec<Line> {
        let line = |node, level, hidden| Line {
            row: Row { root, node },
            level,
            hidden,
        };
        let is_match = |child: usize| {
            view.matched
                .is_some_and(|matched| matched.contains(&self.child_id(child)))
        };
        let folded = view.folded.contains(&self.id) && !(0..self.child_count()).any(is_match);
        if folded {
            return vec![line(RowNode::Root, 0, self.child_count())];
        }

        let nested = self.nested();
        let parents: HashMap<usize, usize> = nested
            .iter()
            .filter_map(|node| Some((node.child, node.parent?)))
            .collect();
        let above = |child: usize| {
            std::iter::successors(parents.get(&child), |parent| parents.get(parent)).copied()
        };
        let (ended, running): (Vec<Nested>, Vec<Nested>) = nested
            .iter()
            .partition(|node| matches!(self.child(node.child), Child::Ended(_)));
        let opened: HashSet<usize> = running
            .iter()
            .filter(|node| is_match(node.child))
            .flat_map(|node| above(node.child))
            .collect();
        let is_folded =
            |child: usize| !opened.contains(&child) && view.folded.contains(&self.child_id(child));

        let stack_open =
            view.open.contains(&self.stack_id()) || ended.iter().any(|node| is_match(node.child));
        let stack = (!ended.is_empty()).then(|| line(RowNode::Ended, 1, 0));
        let ended = ended
            .iter()
            .filter(|_| stack_open)
            .map(|node| line(RowNode::Child(node.child), 2, 0));
        let running = running
            .iter()
            .filter(|node| !above(node.child).any(is_folded))
            .map(|node| {
                let hidden = running
                    .iter()
                    .filter(|_| is_folded(node.child))
                    .filter(|other| above(other.child).any(|parent| parent == node.child))
                    .count();
                line(RowNode::Child(node.child), node.level, hidden)
            });
        std::iter::once(line(RowNode::Root, 0, 0))
            .chain(stack)
            .chain(ended)
            .chain(running)
            .collect()
    }

    pub fn child_count(&self) -> usize {
        self.order.len()
    }

    pub fn child(&self, index: usize) -> Child<'_> {
        match self.order[index].slot {
            Slot::Running(child) => Child::Running(&self.children[child]),
            Slot::Ended(run) => Child::Ended(&self.ended[run]),
        }
    }

    /// The agent's place among everything its orchestrator spawned, from 1.
    pub fn number(&self, index: usize) -> Option<usize> {
        self.order[index].number
    }

    pub fn sibling_number(&self, index: usize) -> Option<usize> {
        self.order[index].sibling
    }
}

pub fn keep_selection(
    before: &[(NodeId, Option<NodeId>)],
    selected: &NodeId,
    after: &[NodeId],
) -> Option<NodeId> {
    let present: HashSet<&NodeId> = after.iter().collect();
    if present.contains(selected) {
        return Some(selected.clone());
    }
    let position = before.iter().position(|(id, _)| id == selected);
    let near = position.and_then(|position| {
        let parent = &before[position].1;
        let sibling =
            |(id, other): &&(NodeId, Option<NodeId>)| other == parent && present.contains(id);
        before[position + 1..]
            .iter()
            .find(sibling)
            .or_else(|| before[..position].iter().rev().find(sibling))
            .map(|(id, _)| id.clone())
            .or_else(|| keep_selection(before, parent.as_ref()?, after))
    });
    near.or_else(|| after.first().cloned())
}

pub fn first_task<'a>(candidates: impl IntoIterator<Item = Option<&'a str>>) -> String {
    candidates
        .into_iter()
        .flatten()
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::costs::RunRecord;
    use crate::multiplexer::AgentStatus;

    pub(super) fn agent(pane_id: &str, name: &str, parent: Option<(&str, &str)>) -> AgentPane {
        AgentPane {
            name: None,
            session: "acme".to_string(),
            window_name: name.to_string(),
            pane_id: pane_id.to_string(),
            window_id: pane_id.replace('%', "@"),
            window_index: Some(1),
            path: "/repo/acme".into(),
            pane_title: None,
            status: Some(AgentStatus::Working),
            status_ts: None,
            activity_ts: None,
            updated_ts: None,
            window_cmd: None,
            agent_command: None,
            agent_kind: None,
            label: None,
            codemaxxing: false,
            prompt: None,
            waiting_reason: None,
            parent: parent.map(|(id, name)| OrchestratorRef {
                id: id.to_string(),
                name: name.to_string(),
            }),
            remote: None,
        }
    }

    pub(super) fn window(id: &str, name: &str, pane: &str, running: bool) -> OrchestratorWindow {
        OrchestratorWindow {
            id: Some(id.to_string()),
            name: name.to_string(),
            session: "acme".to_string(),
            panes: vec![pane.to_string()],
            running,
        }
    }

    pub(super) fn tree(agents: Vec<AgentPane>, windows: &[OrchestratorWindow]) -> Tree {
        let candidates = agents.clone();
        build(
            agents,
            &candidates,
            windows,
            |agent| {
                let project = agent.path.file_name().unwrap().to_string_lossy();
                (agent.window_name.clone(), project.into_owned())
            },
            |_| true,
        )
    }

    fn drawn(tree: &Tree, folded: &HashSet<NodeId>, only: Option<&NodeId>) -> Vec<String> {
        let open = tree.roots.iter().map(Root::stack_id).collect();
        shown(tree, folded, &open, only, None)
    }

    fn shown(
        tree: &Tree,
        folded: &HashSet<NodeId>,
        open: &HashSet<NodeId>,
        only: Option<&NodeId>,
        matched: Option<&HashSet<NodeId>>,
    ) -> Vec<String> {
        let view = View {
            folded,
            open,
            only,
            matched,
        };
        tree.lines(&view)
            .into_iter()
            .map(|line| {
                let root = &tree.roots[line.row.root];
                let indent = "- ".repeat(usize::from(line.level));
                match line.row.node {
                    RowNode::Child(child) => match root.child(child) {
                        Child::Running(child) => format!("{indent}{}", child.name),
                        Child::Ended(run) => format!("{indent}{} ended", run.name),
                    },
                    RowNode::Ended => format!("{indent}{} ended", root.ended.len()),
                    RowNode::Root => root.name.clone(),
                }
            })
            .collect()
    }

    fn fleet() -> (Vec<AgentPane>, Vec<OrchestratorWindow>) {
        let fleet = Some(("o1", "fleet-main"));
        let gone = Some(("o9", "mobile-orch"));
        let mut far = agent("%3", "review-206", fleet);
        far.path = "/repo/other".into();
        let mut shop = agent("%5", "webapp-orch", None);
        shop.path = "/repo/webapp".into();
        let agents = vec![
            agent("%9", "scratch", None),
            agent("%1", "fleet-main", None),
            far,
            agent("%4", "handoff", gone),
            agent("%2", "design", fleet),
            shop,
        ];
        let windows = vec![
            window("o2", "webapp-orch", "%5", true),
            window("o3", "quiet-orch", "%7", true),
            window("o1", "fleet-main", "%1", true),
        ];
        (agents, windows)
    }

    #[test]
    fn agents_sit_under_who_spawned_them_in_a_fixed_order() {
        let (agents, windows) = fleet();
        let tree = tree(agents, &windows);

        assert_eq!(
            drawn(&tree, &HashSet::new(), None),
            [
                "quiet-orch",
                "fleet-main",
                "- design",
                "- review-206",
                "webapp-orch",
                "mobile-orch",
                "- handoff",
                "No orchestrator",
                "- scratch",
            ]
        );
        let kinds: Vec<_> = tree.roots.iter().map(|root| root.kind).collect();
        assert_eq!(
            kinds,
            [
                RootKind::Live,
                RootKind::Live,
                RootKind::Live,
                RootKind::Ended,
                RootKind::NoOrchestrator
            ]
        );
        assert!(tree.roots[0].agent.is_none());
    }

    #[test]
    fn a_change_of_status_does_not_move_rows() {
        let (mut agents, windows) = fleet();
        let before = drawn(&tree(agents.clone(), &windows), &HashSet::new(), None);
        for agent in &mut agents {
            agent.status = Some(AgentStatus::Waiting);
        }
        agents.reverse();

        let after = drawn(&tree(agents, &windows), &HashSet::new(), None);

        assert_eq!(after, before);
    }

    #[test]
    fn an_empty_orchestrator_out_of_scope_is_left_out_though_its_pane_is_live() {
        let windows = [window("o1", "fleet-main", "%1", true)];
        let agents = vec![agent("%1", "fleet-main", None)];
        let tree = build(
            Vec::new(),
            &agents,
            &windows,
            |agent| (agent.window_name.clone(), String::new()),
            |_| false,
        );

        assert!(tree.roots.is_empty());
    }

    #[test]
    fn a_dead_window_with_nothing_under_it_is_left_out() {
        let windows = [window("o1", "fleet-main", "%1", false)];
        assert!(tree(Vec::new(), &windows).roots.is_empty());

        let child = agent("%2", "design", Some(("o1", "fleet-main")));
        let tree = tree(vec![child], &windows);

        assert_eq!(tree.roots[0].kind, RootKind::Ended);
        assert_eq!(tree.roots[0].children.len(), 1);
    }

    #[test]
    fn a_fold_hides_children_that_can_still_be_found_by_pane() {
        let (agents, windows) = fleet();
        let tree = tree(agents, &windows);
        let fleet = tree.roots[1].id.clone();

        let folded = HashSet::from([fleet.clone()]);

        assert_eq!(drawn(&tree, &folded, Some(&fleet)), ["fleet-main"]);
        assert_eq!(
            tree.find_pane("%2"),
            Some(Row {
                root: 1,
                node: RowNode::Child(0)
            })
        );
        assert_eq!(
            tree.find_pane("%1"),
            Some(Row {
                root: 1,
                node: RowNode::Root
            })
        );
    }

    fn with_ended() -> Tree {
        let (agents, windows) = fleet();
        let mut tree = tree(agents, &windows);
        let fleet = Some(("o1", "fleet-main"));
        let history = RunHistory {
            ended: vec![ended_run("old", fleet, 5), ended_run("new", fleet, 9)],
            ..RunHistory::default()
        };
        tree.add_ended(&history, &windows, 10);
        tree
    }

    fn ids(names: &[&str], id: fn(String) -> NodeId) -> HashSet<NodeId> {
        names.iter().map(|name| id(name.to_string())).collect()
    }

    #[test]
    fn ended_agents_are_one_line_until_it_is_opened() {
        let tree = with_ended();
        let only = NodeId::Orchestrator("o1".to_string());
        let lines = |open: &HashSet<NodeId>| shown(&tree, &HashSet::new(), open, Some(&only), None);

        assert_eq!(
            lines(&HashSet::new()),
            ["fleet-main", "- 2 ended", "- design", "- review-206"]
        );
        assert_eq!(
            lines(&ids(&["o1"], NodeId::EndedStack)),
            [
                "fleet-main",
                "- 2 ended",
                "- - new ended",
                "- - old ended",
                "- design",
                "- review-206"
            ]
        );
    }

    #[test]
    fn a_match_shows_through_a_fold_and_a_closed_line_of_ended_agents() {
        let tree = with_ended();
        let only = NodeId::Orchestrator("o1".to_string());
        let folded = HashSet::from([only.clone()]);
        let matching = |matched: &HashSet<NodeId>| {
            shown(&tree, &folded, &HashSet::new(), Some(&only), Some(matched))
        };

        assert_eq!(
            matching(&ids(&["%2"], NodeId::Agent)),
            ["fleet-main", "- 2 ended", "- design", "- review-206"]
        );
        let with_run = matching(&ids(&["new"], NodeId::Run));
        assert_eq!(with_run[..3], ["fleet-main", "- 2 ended", "- - new ended"]);
    }

    #[test]
    fn a_folded_agent_hides_and_counts_the_agents_it_started() {
        let lead = Some(("@1", "lead"));
        let (tree, _) = nested_tree(
            vec![
                agent("%1", "lead", None),
                worker("%2", "a", lead),
                worker("%3", "b", lead),
                worker("%4", "c", None),
            ],
            &[
                run("ra", "a", None, None),
                run("rb", "b", Some("ra"), None),
                run("rc", "c", Some("rb"), None),
            ],
        );
        let folded = ids(&["%2"], NodeId::Agent);

        assert_eq!(
            drawn(&tree, &HashSet::new(), None),
            ["lead", "- a", "- - b", "- - - c"]
        );
        assert_eq!(drawn(&tree, &folded, None), ["lead", "- a"]);
        let lines = tree.lines(&View {
            folded: &folded,
            open: &HashSet::new(),
            only: None,
            matched: None,
        });
        assert_eq!(lines[1].hidden, 2);
    }

    #[test]
    fn every_node_knows_what_it_hangs_from() {
        let tree = with_ended();
        let root = NodeId::Orchestrator("o1".to_string());
        let stack = NodeId::EndedStack("o1".to_string());
        let parent = |id| tree.parent_id(&id);

        assert_eq!(parent(NodeId::Run("old".to_string())), Some(stack.clone()));
        assert_eq!(parent(stack), Some(root.clone()));
        assert_eq!(parent(NodeId::Agent("%2".to_string())), Some(root.clone()));
        assert_eq!(parent(root), None);
        assert_eq!(parent(NodeId::Agent("%404".to_string())), None);
    }

    #[test]
    fn selection_moves_to_the_next_sibling_then_the_previous_then_the_parent() {
        let id = |name: &str| NodeId::Agent(name.to_string());
        let root = NodeId::Orchestrator("o".to_string());
        let before = [
            (root.clone(), None),
            (id("a"), Some(root.clone())),
            (id("b"), Some(root.clone())),
            (id("c"), Some(root.clone())),
        ];
        let after = |names: &[&str]| {
            let mut ids = vec![root.clone()];
            ids.extend(names.iter().map(|name| id(name)));
            ids
        };

        let kept = |names: &[&str]| keep_selection(&before, &id("b"), &after(names));

        assert_eq!(kept(&["new", "a", "b", "c"]), Some(id("b")));
        assert_eq!(kept(&["a", "c"]), Some(id("c")));
        assert_eq!(kept(&["a"]), Some(id("a")));
        assert_eq!(kept(&[]), Some(root.clone()));
    }

    #[test]
    fn the_task_is_the_first_candidate_that_says_anything() {
        let chain = |title, pr, prompt| first_task([title, pr, prompt, Some("fix-branch")]);

        assert_eq!(
            chain(Some("Ship  the\ngraph"), Some("pr"), None),
            "Ship the graph"
        );
        assert_eq!(chain(Some("  "), Some("feat: retry"), None), "feat: retry");
        assert_eq!(chain(None, None, Some("Do the thing")), "Do the thing");
        assert_eq!(chain(None, None, None), "fix-branch");
    }

    pub(super) fn ended_run(id: &str, spawner: Option<(&str, &str)>, ended_at: u64) -> EndedRun {
        EndedRun {
            id: id.to_string(),
            name: id.to_string(),
            project: "acme".to_string(),
            repo: None,
            branch: format!("feat/{id}"),
            task: String::new(),
            role: None,
            model: None,
            effort: None,
            last_status: None,
            started_at: 0,
            ended_at,
            spawned_by: spawner.map(|(id, name)| OrchestratorRef {
                id: id.to_string(),
                name: name.to_string(),
            }),
            parent_name: None,
            parent_run_id: None,
        }
    }

    fn run(id: &str, handle: &str, parent: Option<&str>, ended_at: Option<u64>) -> RunRecord {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "project": "acme",
            "worktree_path": format!("/wt/{handle}"),
            "branch": format!("feat/{handle}"),
            "handle": handle,
            "agent": "developer",
            "parent_run_id": parent,
            "started_at": 1,
            "ended_at": ended_at,
        }))
        .unwrap()
    }

    fn worker(pane_id: &str, name: &str, parent: Option<(&str, &str)>) -> AgentPane {
        let mut agent = agent(pane_id, name, parent);
        agent.path = format!("/wt/{name}").into();
        agent
    }

    fn nested_tree(mut agents: Vec<AgentPane>, records: &[RunRecord]) -> (Tree, Vec<AgentPane>) {
        let windows = [window("@1", "lead", "%1", true)];
        let runs = RunsIndex::from_records(records);
        let history = RunHistory::from_records(records);
        let links = attach_open_parents(&mut agents, &windows, &runs, &history);
        let mut tree = tree(agents.clone(), &windows);
        tree.set_open_runs(|agent| runs.open_run(&agent.path).map(str::to_string));
        tree.add_ended(&history, &windows, 10);
        tree.order_by_start(|agent| runs.started_at(&agent.path));
        tree.nest(&links);
        (tree, agents)
    }

    fn places(root: &Root) -> Vec<(String, u8, Option<usize>)> {
        root.nested()
            .into_iter()
            .map(|node| {
                let name = match root.child(node.child) {
                    Child::Running(child) => child.name.clone(),
                    Child::Ended(run) => format!("{} ended", run.name),
                };
                (name, node.level, node.number)
            })
            .collect()
    }

    fn place(name: &str, level: u8, number: usize) -> (String, u8, Option<usize>) {
        (name.to_string(), level, Some(number))
    }

    #[test]
    fn agents_started_by_agents_nest_under_them_down_to_the_third_level() {
        let lead = Some(("@1", "lead"));
        let (tree, agents) = nested_tree(
            vec![
                agent("%1", "lead", None),
                worker("%2", "a", lead),
                worker("%3", "b", lead),
                worker("%4", "c", None),
                worker("%5", "d", None),
                worker("%6", "e", lead),
            ],
            &[
                run("ra", "a", None, None),
                run("rb", "b", Some("ra"), None),
                run("rc", "c", Some("rb"), None),
                run("rd", "d", Some("rc"), None),
                run("re", "e", None, None),
            ],
        );

        assert_eq!(tree.roots.len(), 1);
        assert_eq!(
            places(&tree.roots[0]),
            [
                place("a", 1, 1),
                place("b", 2, 1),
                place("c", 3, 1),
                place("d", 3, 1),
                place("e", 1, 2),
            ]
        );
        assert_eq!(agents[4].parent.as_ref().unwrap().id, "@1");
        assert_eq!(tree.roots[0].child_count(), 5);
        assert_eq!(tree.roots[0].number(4), Some(5));
    }

    #[test]
    fn an_unowned_agent_keeps_its_children_without_an_orchestrator() {
        let (tree, _) = nested_tree(
            vec![worker("%2", "a", None), worker("%3", "b", None)],
            &[run("ra", "a", None, None), run("rb", "b", Some("ra"), None)],
        );

        let unowned = tree.roots.last().unwrap();
        assert_eq!(unowned.id, NodeId::NoOrchestrator);
        assert_eq!(unowned.parent_of(1), Some(0));
    }

    #[test]
    fn a_ring_of_parents_ends_and_lists_every_agent_once() {
        let (tree, agents) = nested_tree(
            vec![worker("%2", "a", None), worker("%3", "b", None)],
            &[
                run("ra", "a", Some("rb"), None),
                run("rb", "b", Some("ra"), None),
            ],
        );

        assert!(agents.iter().all(|agent| agent.parent.is_none()));
        assert_eq!(tree.roots.last().unwrap().nested().len(), 2);
    }

    #[test]
    fn a_run_shared_by_two_panes_is_nobodys_parent() {
        let (tree, _) = nested_tree(
            vec![
                worker("%2", "a", None),
                worker("%3", "a", None),
                worker("%4", "b", None),
            ],
            &[run("ra", "a", None, None), run("rb", "b", Some("ra"), None)],
        );

        assert!(
            tree.roots.iter().all(|root| {
                (0..root.child_count()).all(|index| root.parent_of(index).is_none())
            })
        );
    }

    #[test]
    fn ended_runs_of_a_running_agent_stay_in_its_tree() {
        let (tree, _) = nested_tree(
            vec![
                agent("%1", "lead", None),
                worker("%2", "a", Some(("@1", "lead"))),
            ],
            &[
                run("ra", "a", None, None),
                run("rb", "b", Some("ra"), Some(5)),
            ],
        );

        assert_eq!(tree.roots.len(), 1);
        assert_eq!(
            places(&tree.roots[0]),
            [place("a", 1, 1), place("b ended", 1, 2)]
        );
        assert_eq!(tree.roots[0].parent_of(1), Some(0));
    }

    #[test]
    fn an_agent_in_the_orchestrators_checkout_takes_none_of_its_ended_runs() {
        let mut stray = worker("%2", "stray", None);
        stray.path = "/wt/lead".into();
        let (tree, _) = nested_tree(
            vec![worker("%1", "lead", None), stray],
            &[
                run("rl", "lead", None, None),
                run("rb", "b", Some("rl"), Some(5)),
            ],
        );

        assert_eq!(tree.roots[0].name, "lead");
        assert_eq!(tree.roots[0].ended.len(), 1);
    }

    #[test]
    fn a_parent_that_ended_leaves_no_link() {
        let (tree, _) = nested_tree(
            vec![worker("%3", "b", None)],
            &[
                run("ra", "a", None, Some(5)),
                run("rb", "b", Some("ra"), None),
            ],
        );

        assert!(
            tree.roots.iter().all(|root| {
                (0..root.child_count()).all(|index| root.parent_of(index).is_none())
            })
        );
    }

    #[test]
    fn ended_runs_outlive_a_day_only_under_a_live_orchestrator() {
        let windows = [window("@1", "lead", "%1", true)];
        let running_windows = [
            window("@1", "lead", "%1", true),
            window("@8", "other-session", "%8", true),
        ];
        let mut tree = tree(
            vec![
                agent("%1", "lead", None),
                agent("%2", "running", Some(("@1", "lead"))),
            ],
            &windows,
        );
        let now = 10 * ENDED_KEPT_SECS;
        let day_ago = now - ENDED_KEPT_SECS;
        let mut by_parent = ended_run("by-parent", None, day_ago);
        by_parent.parent_name = Some("lead".to_string());
        let history = RunHistory {
            ended: vec![
                ended_run("fresh", Some(("@7", "gone")), now),
                by_parent,
                ended_run("alone", None, day_ago),
                ended_run("expired", Some(("@7", "gone")), day_ago - 1),
                ended_run("stale-alone", None, day_ago - 1),
                ended_run("ancient", Some(("@1", "lead")), 1),
                ended_run("elsewhere", Some(("@8", "other-session")), 1),
            ],
            ended_by_handle: HashMap::from([("gone".to_string(), now - 5)]),
            ..RunHistory::default()
        };

        tree.add_ended(&history, &running_windows, now);
        tree.date_ended_roots(&history);

        assert_eq!(
            drawn(&tree, &HashSet::new(), None),
            [
                "lead",
                "- 2 ended",
                "- - ancient ended",
                "- - by-parent ended",
                "- running",
                "gone",
                "- 1 ended",
                "- - fresh ended",
                "No orchestrator",
                "- 1 ended",
                "- - alone ended",
            ]
        );
        assert_eq!(tree.roots[1].ended_at, Some(now - 5));
    }

    #[test]
    fn an_orchestrator_takes_the_project_all_its_agents_share() {
        let gone = Some(("o9", "gone"));
        let mut tree = tree(
            vec![agent("%1", "design", gone), agent("%2", "docs", gone)],
            &[],
        );

        tree.label_projects();

        assert_eq!(tree.roots[0].project, "acme");
    }

    #[test]
    fn an_orchestrator_of_mixed_projects_has_none() {
        let gone = Some(("o9", "gone"));
        let mut far = agent("%2", "docs", gone);
        far.path = "/repo/other".into();
        let mut tree = tree(vec![agent("%1", "design", gone), far], &[]);

        tree.label_projects();

        assert_eq!(tree.roots[0].project, "");
    }

    #[test]
    fn an_orchestrator_whose_agents_have_no_project_has_none() {
        let windows = [window("o1", "quiet", "%7", true)];
        let gone = Some(("o9", "gone"));
        let mut tree = build(
            vec![agent("%1", "design", gone)],
            &[],
            &windows,
            |agent| (agent.window_name.clone(), String::new()),
            |_| true,
        );

        tree.label_projects();

        assert!(tree.roots.iter().all(|root| root.project.is_empty()));
    }
}
