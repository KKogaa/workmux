use std::ops::Range;

use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

use crate::github::{CheckState, CheckSummary, PrSummary};
use crate::multiplexer::{AgentPane, AgentStatus};
use crate::util::format_compact_age;

use super::super::super::app::App;
use super::super::super::graph::layout::Density;
use super::super::super::graph::{Child, NodeId, Root, RootKind};
use super::super::super::run_history::EndedRun;
use super::shape::{Shape, hub_state, legend, live};
use super::{count, cut};

const NAME_PREFIX: &str = "orchestrator-";
const LEGEND_GAP: usize = 3;

pub fn short_name(name: &str) -> &str {
    name.strip_prefix(NAME_PREFIX)
        .filter(|rest| !rest.is_empty())
        .unwrap_or(name)
}

pub struct State {
    pub mark: &'static str,
    pub color: Color,
    pub words: String,
    pub words_style: Style,
    pub needs_you: bool,
}

fn with_age(word: &str, since: Option<u64>, now: u64) -> String {
    match since {
        Some(since) => format!("{word} {}", format_compact_age(now.saturating_sub(since))),
        None => word.to_string(),
    }
}

impl State {
    pub fn name_column(&self, x: u16) -> u16 {
        if self.mark.is_empty() { x + 2 } else { x + 4 }
    }
}

pub fn agent_state(app: &App, agent: &AgentPane, now: u64) -> State {
    let (shape, color) = live(app, agent);
    if app.is_stale(agent) {
        return State {
            mark: Shape::Idle.mark(),
            color,
            words: with_age("stale", agent.activity_ts(), now),
            words_style: Style::default().fg(color),
            needs_you: false,
        };
    }
    let needs_you = matches!(shape, Shape::Waiting | Shape::Check);
    let words_style = match shape {
        Shape::Idle => Style::default().fg(app.palette.text),
        _ if needs_you => Style::default().fg(color).add_modifier(Modifier::BOLD),
        _ => Style::default().fg(color),
    };
    State {
        mark: shape.mark(),
        color,
        words: with_age(shape.word(), agent.status_ts, now),
        words_style,
        needs_you,
    }
}

pub fn root_state(app: &App, root: &Root, now: u64) -> State {
    if let Some(agent) = &root.agent {
        return agent_state(app, agent, now);
    }
    let (shape, color) = hub_state(app, root);
    let words = match root.kind {
        RootKind::Live => "not reporting".to_string(),
        RootKind::Ended => with_age(Shape::Ended.word(), root.ended_at, now),
        RootKind::NoOrchestrator => count(root.child_count(), "agent"),
    };
    State {
        mark: shape.map_or("", Shape::mark),
        color,
        words,
        words_style: Style::default().fg(app.palette.text),
        needs_you: false,
    }
}

pub fn ran(run: &EndedRun) -> String {
    with_age("ran", Some(run.started_at), run.ended_at)
}

pub fn pr_text(pr: &PrSummary, checks: Option<&CheckState>, density: Density) -> String {
    let is_short = density == Density::Rows;
    let word = match (pr.state.as_str(), checks) {
        ("MERGED", _) => "merged".to_string(),
        ("CLOSED", _) => "closed".to_string(),
        (_, Some(CheckState::Failure { .. })) if is_short => "fail".to_string(),
        (_, Some(CheckState::Failure { passed, total })) if total.saturating_sub(*passed) == 1 => {
            "1 check failing".to_string()
        }
        (_, Some(CheckState::Failure { .. })) => "checks failing".to_string(),
        _ if pr.is_draft => "draft".to_string(),
        (_, Some(CheckState::Pending { .. })) if is_short => "runs".to_string(),
        (_, Some(CheckState::Pending { .. })) => "checks running".to_string(),
        (_, Some(CheckState::Success)) if is_short => "pass".to_string(),
        (_, Some(CheckState::Success)) => "checks pass".to_string(),
        (_, None) => return format!("#{}", pr.number),
    };
    format!("#{} {word}", pr.number)
}

pub fn pr_or_role(app: &App, child: Child, density: Density) -> (String, Style) {
    let (pr, checks, role) = match child {
        Child::Running(child) => (
            app.get_pr_for_agent(&child.agent),
            app.get_checks_for_agent(&child.agent),
            app.row_meta
                .get(&child.agent.pane_id)
                .and_then(|meta| meta.role.clone()),
        ),
        Child::Ended(run) => {
            let pr = run
                .repo
                .as_ref()
                .and_then(|repo| app.pr_statuses().get(repo)?.get(&run.branch));
            (pr, None, run.role.clone())
        }
    };
    let Some(pr) = pr else {
        let dimmed = Style::default().fg(app.palette.dimmed);
        return (role.unwrap_or_default(), dimmed);
    };
    let checks = pr
        .checks
        .as_ref()
        .or(checks.map(|summary: &CheckSummary| &summary.state));
    let is_open = !matches!(pr.state.as_str(), "MERGED" | "CLOSED");
    let is_failing = is_open && matches!(checks, Some(CheckState::Failure { .. }));
    let color = match is_failing {
        true => app.palette.danger,
        false => app.palette.text,
    };
    (pr_text(pr, checks, density), Style::default().fg(color))
}

pub fn lifeline(start: u64, end: Option<u64>, from: u64, now: u64, width: u16) -> Range<u16> {
    let whole = now.saturating_sub(from).max(1) as f64;
    let cell = |at: u64| {
        let part = at.clamp(from, now.max(from)) - from;
        (part as f64 / whole * f64::from(width)).round() as u16
    };
    let first = cell(start).min(width.saturating_sub(1));
    let last = end.map_or(width, cell);
    first..last.max(first + 1)
}

pub fn need_you(app: &App) -> Option<String> {
    let waiting = app.graph_waiting();
    let selected = app.graph.selected.as_ref();
    let at = waiting.iter().position(|id| Some(id) == selected);
    let all = waiting.len();
    (all > 0).then(|| match at {
        Some(at) => format!("◆ {} of {all} need you", at + 1),
        None => format!("◆ {all} need you"),
    })
}

fn running_ids(root: &Root) -> impl Iterator<Item = NodeId> {
    root.children
        .iter()
        .map(|child| NodeId::Agent(child.agent.pane_id.clone()))
}

fn counts(app: &App) -> Vec<String> {
    let graph = &app.graph;
    let Some(tree) = &graph.tree else {
        return Vec::new();
    };
    let running = |roots: &[&Root]| roots.iter().map(|root| root.children.len()).sum::<usize>();
    let (shown, others): (Vec<&Root>, Vec<&Root>) = tree
        .roots
        .iter()
        .partition(|root| graph.only.as_ref().is_none_or(|only| only == &root.id));
    let agents = running(&shown);
    if let Some(matched) = &graph.matched {
        let matching = shown
            .iter()
            .flat_map(|root| running_ids(root))
            .filter(|id| matched.contains(id))
            .count();
        let ended = shown
            .iter()
            .flat_map(|root| &root.ended)
            .filter(|run| matched.contains(&NodeId::Run(run.id.clone())))
            .count();
        let of = format!("{matching} of {} match", count(agents, "agent"));
        let ended = (ended > 0).then(|| format!("{ended} ended"));
        return std::iter::once(of).chain(ended).collect();
    }
    if graph.only.is_some() {
        let rest = (!others.is_empty()).then(|| {
            let agents = count(running(&others), "agent");
            format!("{agents} in {}", count(others.len(), "other tree"))
        });
        return std::iter::once(count(agents, "agent"))
            .chain(rest)
            .collect();
    }
    let orchestrators = shown
        .iter()
        .filter(|root| root.kind != RootKind::NoOrchestrator)
        .count();
    vec![count(orchestrators, "orchestrator"), count(agents, "agent")]
}

pub fn header(app: &App, width: usize) -> Line<'static> {
    let text = Style::default().fg(app.palette.text);
    let dimmed = Style::default().fg(app.palette.dimmed);
    let waiting = Style::default()
        .fg(app.palette.accent)
        .add_modifier(Modifier::BOLD);
    let need_you = need_you(app).filter(|_| app.graph.matched.is_none());
    let need_you =
        need_you.map(|words| vec![Span::styled(words, waiting), Span::styled(" (n)", dimmed)]);
    let counts = counts(app)
        .into_iter()
        .map(|words| vec![Span::styled(words, text)]);
    let room = width.saturating_sub(1);
    let mut used = 1;
    let parts = need_you
        .into_iter()
        .chain(counts)
        .enumerate()
        .map(|(index, part)| {
            let joiner = (index > 0).then(|| Span::styled(" · ", text));
            joiner.into_iter().chain(part).collect::<Vec<Span>>()
        })
        .take_while(|part| {
            used += part.iter().map(Span::width).sum::<usize>();
            used <= room
        });
    let left: Vec<Span> = std::iter::once(Span::raw(" "))
        .chain(parts.flatten())
        .collect();

    let shapes = legend(app)
        .enumerate()
        .flat_map(|(index, (mark, word, style))| {
            let gap = if index > 0 { "  " } else { "" };
            [
                Span::styled(format!("{gap}{mark}"), style.add_modifier(Modifier::BOLD)),
                Span::styled(format!(" {word}"), dimmed),
            ]
        });
    let shapes: Vec<Span> = shapes.collect();
    let taken: usize = left.iter().chain(&shapes).map(Span::width).sum();
    let gap = room.saturating_sub(taken);
    if gap <= LEGEND_GAP {
        return Line::from(left);
    }
    left.into_iter()
        .chain([Span::raw(" ".repeat(gap))])
        .chain(shapes)
        .collect()
}

pub fn needs<'a>(
    app: &App,
    agents: impl Iterator<Item = &'a AgentPane> + Clone,
) -> impl Iterator<Item = Span<'static>> {
    let kinds = [
        (AgentStatus::Waiting, Shape::Waiting),
        (AgentStatus::Check, Shape::Check),
    ];
    kinds
        .map(|(status, shape)| {
            let number = agents
                .clone()
                .filter(|agent| agent.status == Some(status) && !app.is_stale(agent))
                .count();
            let style = Style::default()
                .fg(shape.color(app))
                .add_modifier(Modifier::BOLD);
            (number > 0).then(|| Span::styled(format!("{number} {}", shape.word()), style))
        })
        .into_iter()
        .flatten()
}

pub fn edge(app: &App, agents: usize, hidden: &[&AgentPane], side: &str) -> Line<'static> {
    let text = Style::default().fg(app.palette.text);
    let words = match agents {
        0 => format!(" more {side}"),
        agents => format!(" {} {side}", count(agents, "agent")),
    };
    let needs = needs(app, hidden.iter().copied());
    std::iter::once(Span::styled(words, text))
        .chain(needs.flat_map(|need| [Span::styled(" · ", text), need]))
        .collect()
}

pub fn name_with_hidden(name: &str, hidden: usize, width: usize) -> String {
    let suffix = match hidden {
        0 => String::new(),
        hidden => format!(" +{hidden}"),
    };
    let name = cut(name, width.saturating_sub(suffix.len()));
    format!("{name}{suffix}")
}
