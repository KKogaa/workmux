//! Orders the agents view into orchestrator groups.
//!
//! `Layout` keeps the agent list flat: headings are extra display rows placed
//! before an agent index, so selection and navigation only ever see agents.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::command::orchestrator::{is_orchestrator_window, is_shell_command, pane_number};
use crate::multiplexer::{AgentPane, LivePaneInfo};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestratorWindow {
    pub id: Option<String>,
    pub name: String,
    pub session: String,
    pub panes: Vec<String>,
    pub running: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heading {
    Exited(String),
    NotReporting(String),
    NoOrchestrator,
    Recoverable(usize),
}

impl Heading {
    pub fn text(&self) -> String {
        match self {
            Heading::Exited(name) => format!("── {name} (exited) ──"),
            Heading::NotReporting(name) => format!("── {name} (not reporting yet) ──"),
            Heading::NoOrchestrator => "── No orchestrator ──".to_string(),
            Heading::Recoverable(count) => format!("── Recoverable ({count}) ──"),
        }
    }
}

#[derive(Debug, Default)]
pub struct Layout {
    /// Each heading is drawn before the agent at its index, in order.
    pub headings: Vec<(usize, Heading)>,
    /// Panes of the agent rows that head a group.
    pub headers: HashSet<String>,
    /// Panes of the agent rows drawn below their orchestrator.
    pub members: HashSet<String>,
}

impl Layout {
    pub fn display_index(&self, agent: usize) -> usize {
        agent
            + self
                .headings
                .iter()
                .filter(|(before, _)| *before <= agent)
                .count()
    }

    /// The agent drawn on a display row, or `None` for a heading.
    pub fn agent_at(&self, display: usize, agents: usize) -> Option<usize> {
        (0..agents).find(|agent| self.display_index(*agent) == display)
    }

    pub fn display_len(&self, agents: usize) -> usize {
        agents + self.headings.len()
    }
}

/// Windows that are orchestrators: marked with an id, or named like one and
/// running an agent. Oldest first.
pub fn orchestrator_windows(
    live_panes: &HashMap<String, LivePaneInfo>,
    ids_by_window: &HashMap<String, String>,
    base: &str,
) -> Vec<OrchestratorWindow> {
    let mut panes: Vec<(&String, &LivePaneInfo)> = live_panes.iter().collect();
    panes.sort_by_key(|(pane_id, _)| (pane_number(pane_id), pane_id.as_str()));

    let mut windows: Vec<OrchestratorWindow> = Vec::new();
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for (pane_id, info) in panes {
        let Some(name) = info.window.as_deref() else {
            continue;
        };
        let id = info
            .window_id
            .as_ref()
            .and_then(|window| ids_by_window.get(window));
        if id.is_none() && !is_orchestrator_window(name, base) {
            continue;
        }
        let session = info.session.clone().unwrap_or_default();
        let key = info.window_id.clone().unwrap_or_else(|| name.to_string());
        let index = *seen.entry((session.clone(), key)).or_insert_with(|| {
            windows.push(OrchestratorWindow {
                id: id.cloned(),
                name: name.to_string(),
                session,
                panes: Vec::new(),
                running: false,
            });
            windows.len() - 1
        });
        windows[index].panes.push(pane_id.clone());
        windows[index].running |= !is_shell_command(info.current_command.as_deref());
    }
    windows.retain(|window| window.running || window.id.is_some());
    windows
}

struct Group {
    header: Option<AgentPane>,
    members: Vec<AgentPane>,
}

impl Group {
    /// A pane of the orchestrator window itself: the header row, whose visible
    /// copy replaces the unfiltered one, or a split pane listed below it.
    fn add_own_pane(&mut self, agent: AgentPane) {
        if self
            .header
            .as_ref()
            .is_some_and(|header| header.pane_id == agent.pane_id)
        {
            self.header = Some(agent);
            return;
        }
        self.members.push(agent);
    }
}

#[derive(Default)]
struct Grouped {
    agents: Vec<AgentPane>,
    layout: Layout,
}

impl Grouped {
    fn window_group(
        &mut self,
        window: &OrchestratorWindow,
        group: Group,
        keeps_empty: impl Fn(&OrchestratorWindow, Option<&AgentPane>) -> bool,
    ) {
        let listed_empty = window.running && keeps_empty(window, group.header.as_ref());
        if group.members.is_empty() && !listed_empty {
            return;
        }
        match group.header {
            Some(header) => {
                self.layout.headers.insert(header.pane_id.clone());
                self.agents.push(header);
            }
            None if window.running => self.heading(Heading::NotReporting(window.name.clone())),
            None => self.heading(Heading::Exited(window.name.clone())),
        }
        self.members(group.members);
    }

    fn heading(&mut self, heading: Heading) {
        self.layout.headings.push((self.agents.len(), heading));
    }

    fn orphan_groups(&mut self, orphans: BTreeMap<String, (String, Vec<AgentPane>)>) {
        for (name, members) in orphans.into_values() {
            self.heading(Heading::Exited(name));
            self.members(members);
        }
    }

    fn members(&mut self, members: Vec<AgentPane>) {
        self.layout
            .members
            .extend(members.iter().map(|agent| agent.pane_id.clone()));
        self.agents.extend(members);
    }
}

/// The visible agents, split by the orchestrator that lists them.
#[derive(Default)]
struct Split {
    groups: Vec<Group>,
    /// Agents of parents that are gone, keyed by id to keep their start order.
    orphans: BTreeMap<String, (String, Vec<AgentPane>)>,
    unowned: Vec<AgentPane>,
}

fn header_of(window: &OrchestratorWindow, candidates: &[AgentPane]) -> Option<AgentPane> {
    if !window.running {
        return None;
    }
    candidates
        .iter()
        .filter(|agent| window.panes.contains(&agent.pane_id))
        .min_by_key(|agent| pane_number(&agent.pane_id))
        .cloned()
}

fn split(
    visible: Vec<AgentPane>,
    candidates: &[AgentPane],
    windows: &[OrchestratorWindow],
) -> Split {
    let window_of: HashMap<&str, usize> = windows
        .iter()
        .enumerate()
        .flat_map(|(index, window)| window.panes.iter().map(move |p| (p.as_str(), index)))
        .collect();
    let window_by_id: HashMap<&str, usize> = windows
        .iter()
        .enumerate()
        .filter_map(|(index, window)| Some((window.id.as_deref()?, index)))
        .collect();

    let mut split = Split {
        groups: windows
            .iter()
            .map(|window| Group {
                header: header_of(window, candidates),
                members: Vec::new(),
            })
            .collect(),
        ..Split::default()
    };
    for agent in visible {
        if let Some(&index) = window_of.get(agent.pane_id.as_str()) {
            split.groups[index].add_own_pane(agent);
            continue;
        }
        let Some(parent) = agent.parent.clone() else {
            split.unowned.push(agent);
            continue;
        };
        if let Some(&index) = window_by_id.get(parent.id.as_str()) {
            split.groups[index].members.push(agent);
            continue;
        }
        split
            .orphans
            .entry(parent.id)
            .or_insert_with(|| (parent.name, Vec::new()))
            .1
            .push(agent);
    }
    split
}

/// Reorder `visible` (already sorted and filtered) into groups, keeping the
/// sort order inside each one. `candidates` are the unfiltered rows a group
/// header can come from, so a header outlives the filters while its group has
/// agents. `keeps_empty` decides whether a group without agents is listed.
pub fn group(
    visible: Vec<AgentPane>,
    candidates: &[AgentPane],
    windows: &[OrchestratorWindow],
    keeps_empty: impl Fn(&OrchestratorWindow, Option<&AgentPane>) -> bool,
) -> (Vec<AgentPane>, Layout) {
    let split = split(visible, candidates, windows);
    let mut out = Grouped::default();
    for (window, group) in windows.iter().zip(split.groups) {
        out.window_group(window, group, &keeps_empty);
    }
    out.orphan_groups(split.orphans);
    let grouped = !out.agents.is_empty() || !out.layout.headings.is_empty();
    if grouped && !split.unowned.is_empty() {
        out.heading(Heading::NoOrchestrator);
    }
    out.agents.extend(split.unowned);
    (out.agents, out.layout)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::multiplexer::OrchestratorRef;

    fn agent(pane_id: &str, parent: Option<(&str, &str)>) -> AgentPane {
        AgentPane {
            waiting_reason: None,
            label: None,
            parent: parent.map(|(id, name)| OrchestratorRef {
                id: id.to_string(),
                name: name.to_string(),
            }),
            codemaxxing: false,
            session: "main".to_string(),
            window_name: format!("wm-{pane_id}"),
            pane_id: pane_id.to_string(),
            window_id: String::new(),
            window_index: None,
            path: PathBuf::from("/code"),
            pane_title: None,
            status: None,
            status_ts: None,
            activity_ts: None,
            updated_ts: None,
            window_cmd: None,
            agent_command: None,
            agent_kind: None,
            prompt: None,
            remote: None,
        }
    }

    fn window(id: &str, name: &str, pane: &str, running: bool) -> OrchestratorWindow {
        OrchestratorWindow {
            id: Some(id.to_string()),
            name: name.to_string(),
            session: "main".to_string(),
            panes: vec![pane.to_string()],
            running,
        }
    }

    fn rows(agents: &[AgentPane], layout: &Layout) -> Vec<String> {
        (0..layout.display_len(agents.len()))
            .map(|display| match layout.agent_at(display, agents.len()) {
                Some(index) => {
                    let pane = &agents[index].pane_id;
                    let indent = if layout.members.contains(pane) {
                        "  "
                    } else {
                        ""
                    };
                    format!("{indent}{pane}")
                }
                None => layout
                    .headings
                    .iter()
                    .enumerate()
                    .find(|(position, (before, _))| before + position == display)
                    .map(|(_, (_, heading))| heading.text())
                    .unwrap_or_default(),
            })
            .collect()
    }

    fn grouped(visible: Vec<AgentPane>, windows: &[OrchestratorWindow]) -> Vec<String> {
        let candidates = visible.clone();
        let (agents, layout) = group(visible, &candidates, windows, |_, _| true);
        rows(&agents, &layout)
    }

    #[test]
    fn each_orchestrator_is_followed_by_exactly_its_own_agents_in_sort_order() {
        let windows = [
            window("a", "orchestrator", "%1", true),
            window("b", "orchestrator-2", "%2", true),
        ];
        let a = Some(("a", "orchestrator"));
        let b = Some(("b", "orchestrator-2"));
        let visible = vec![
            agent("%13", b),
            agent("%12", a),
            agent("%2", None),
            agent("%20", None),
            agent("%11", b),
            agent("%1", None),
            agent("%10", a),
        ];

        assert_eq!(
            grouped(visible, &windows),
            [
                "%1",
                "  %12",
                "  %10",
                "%2",
                "  %13",
                "  %11",
                "── No orchestrator ──",
                "%20",
            ]
        );
    }

    #[test]
    fn without_orchestrators_the_list_is_unchanged() {
        let visible = vec![agent("%3", None), agent("%2", None)];
        assert_eq!(grouped(visible, &[]), ["%3", "%2"]);
    }

    #[test]
    fn exited_and_unreported_orchestrators_get_headings() {
        let windows = [
            window("a", "orchestrator-docs", "%1", false),
            window("b", "orchestrator", "%2", true),
        ];
        let visible = vec![
            agent("%10", Some(("a", "orchestrator-docs"))),
            agent("%11", Some(("gone", "orchestrator-3"))),
        ];

        assert_eq!(
            grouped(visible, &windows),
            [
                "── orchestrator-docs (exited) ──",
                "  %10",
                "── orchestrator (not reporting yet) ──",
                "── orchestrator-3 (exited) ──",
                "  %11",
            ]
        );
    }

    #[test]
    fn a_filtered_orchestrator_row_returns_while_it_has_agents() {
        let windows = [
            window("a", "orchestrator", "%1", true),
            window("b", "orchestrator-2", "%2", true),
        ];
        let candidates = [agent("%1", None), agent("%2", None)];
        let visible = vec![agent("%10", Some(("a", "orchestrator")))];

        let (agents, layout) = group(visible, &candidates, &windows, |_, _| false);

        assert_eq!(rows(&agents, &layout), ["%1", "  %10"]);
    }

    #[test]
    fn a_rejected_orchestrator_stays_listed_only_while_it_has_agents() {
        let windows = [
            window("a", "orchestrator", "%1", true),
            window("b", "orchestrator-2", "%2", true),
        ];
        let candidates = [agent("%1", None), agent("%2", None)];

        let (agents, layout) = group(
            vec![agent("%5", Some(("a", "orchestrator")))],
            &candidates,
            &windows,
            |_, _| false,
        );

        assert_eq!(rows(&agents, &layout), ["%1", "  %5"]);
    }

    #[test]
    fn marked_and_named_windows_are_orchestrators() {
        let live = |window: &str, window_id: &str, command: &str| LivePaneInfo {
            pid: None,
            current_command: Some(command.to_string()),
            working_dir: PathBuf::from("/code"),
            title: None,
            session: Some("main".to_string()),
            window: Some(window.to_string()),
            session_id: None,
            window_id: Some(window_id.to_string()),
            window_index: None,
        };
        let panes = HashMap::from([
            ("%1".to_string(), live("orchestrator", "@1", "claude")),
            ("%2".to_string(), live("orchestrator-2", "@2", "zsh")),
            ("%3".to_string(), live("renamed", "@3", "zsh")),
            ("%4".to_string(), live("wm-feature", "@4", "claude")),
            ("%5".to_string(), live("orchestrator", "@1", "zsh")),
        ]);
        let ids = HashMap::from([("@3".to_string(), "c".to_string())]);

        let windows = orchestrator_windows(&panes, &ids, "orchestrator");

        let found: Vec<_> = windows
            .iter()
            .map(|w| (w.name.as_str(), w.panes.len(), w.running))
            .collect();
        assert_eq!(found, [("orchestrator", 2, true), ("renamed", 1, false)]);
    }
}
