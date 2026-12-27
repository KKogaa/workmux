mod paint;
mod shape;
mod text;

pub use shape::{SPAWN_ORDER, legend};

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::multiplexer::{AgentPane, AgentStatus};
use crate::util::{format_compact_age, format_elapsed_secs};

use super::super::actions::Action;
use super::super::app::{App, GraphCommand};
use super::super::graph::layout::Density;
use super::super::graph::{Child, Named, NodeId, Root, RootKind, RowNode};
use super::super::layout::FOOTER_HELP_WIDTH;
use super::super::run_history::EndedRun;
use super::super::spinner::SPINNER_FRAMES;
use super::dashboard::{footer_cmd, render_pinned_footer};

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 10;
const DETAILS_HEIGHT: u16 = 6;
const DETAILS_FROM_HEIGHT: u16 = 14;
const GAP_FROM_HEIGHT: u16 = 27;
fn cut(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let mut used = 0;
    let mut out: String = text
        .chars()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used < width
        })
        .collect();
    if width > 0 {
        out.push('…');
    }
    out
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

struct Areas {
    header: Rect,
    error: Rect,
    graph: Rect,
    details: Rect,
}

fn areas(app: &App, area: Rect) -> Areas {
    let details = match area.height < DETAILS_FROM_HEIGHT {
        true => 0,
        false => DETAILS_HEIGHT,
    };
    let error = u16::from(app.ledger_error().is_some());
    let gap = u16::from(area.height >= GAP_FROM_HEIGHT);
    let [header, error, _, graph, details] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(error),
        Constraint::Length(gap),
        Constraint::Min(0),
        Constraint::Length(details),
    ])
    .areas(area);
    Areas {
        header,
        error,
        graph,
        details,
    }
}

pub(super) fn render_graph(f: &mut Frame, app: &mut App, area: Rect) {
    let pane = f.area();
    let text = Style::default().fg(app.palette.text);
    if pane.width < MIN_WIDTH || pane.height < MIN_HEIGHT {
        let lines = vec![
            Line::styled(format!("Graph needs {MIN_WIDTH}x{MIN_HEIGHT}."), text),
            Line::styled(
                format!("This pane is {}x{}.", pane.width, pane.height),
                text,
            ),
        ];
        f.render_widget(Paragraph::new(lines), area);
        return;
    }
    if let Some(message) = message(app, area.height) {
        f.render_widget(Paragraph::new(message), area);
        return;
    }

    let areas = areas(app, area);
    app.graph.fit(areas.graph.width, areas.graph.height);
    let header = text::header(app, areas.header.width.into());
    f.render_widget(Paragraph::new(header), areas.header);
    if let Some(error) = ledger_error_line(app) {
        f.render_widget(Paragraph::new(error), areas.error);
    }
    paint::paint(app, &app.graph.layout, areas.graph, f.buffer_mut());
    if areas.details.height > 0 {
        render_details(f, app, areas.details);
    }
}

fn message(app: &App, height: u16) -> Option<Vec<Line<'static>>> {
    let text = Style::default().fg(app.palette.text);
    let dimmed = Style::default().fg(app.palette.dimmed);
    let Some(tree) = &app.graph.tree else {
        let spinner = SPINNER_FRAMES[app.spinner_frame as usize];
        return Some(vec![Line::styled(
            format!("Loading agents... {spinner}"),
            text,
        )]);
    };
    let lines = if tree.roots.is_empty() {
        empty_message(app)
    } else if app.graph.matched.is_some() && app.graph.rows().is_empty() {
        let words = format!("No agent matches \"{}\".", app.graph.filter);
        vec![Line::styled(words, dimmed)]
    } else {
        return None;
    };
    let lines: Vec<Line> = lines.into_iter().chain(ledger_error_line(app)).collect();
    let above = usize::from(height).saturating_sub(lines.len()) / 2;
    Some(
        std::iter::repeat_n(Line::default(), above)
            .chain(lines.into_iter().map(Line::centered))
            .collect(),
    )
}

fn empty_message(app: &App) -> Vec<Line<'static>> {
    let text = Style::default().fg(app.palette.text);
    let title = |words| Line::styled(words, text.add_modifier(Modifier::BOLD));
    if app.graph.hide_ended {
        return vec![title("No agents are running. f shows ended ones.")];
    }
    if app.ledger_error().is_some() {
        return vec![title("No agents are running.")];
    }
    vec![
        title("No agents are running and none ended in the last 24 hours."),
        Line::styled("Agents appear here when an orchestrator starts them.", text),
        Line::styled("Press n in the Agents tab to start one.", text),
    ]
}

pub fn click(app: &App, area: Rect, column: u16, row: u16) -> Option<GraphCommand> {
    if message(app, area.height).is_some() {
        return None;
    }
    let areas = areas(app, area);
    if row == areas.header.y {
        let words = text::need_you(app).filter(|_| app.graph.matched.is_none())?;
        let start = areas.header.x + 1;
        return (start..start + words.width() as u16)
            .contains(&column)
            .then_some(GraphCommand::NextWaiting);
    }
    let line = row.checked_sub(areas.graph.y)?;
    let column = column.checked_sub(areas.graph.x)?;
    let id = app.graph.at(column, line)?;
    Some(GraphCommand::Select(id.clone()))
}

fn ledger_error_line(app: &App) -> Option<Line<'static>> {
    app.ledger_error().map(|reason| {
        Line::styled(
            format!(" Ended agents not shown: cannot read runs.jsonl ({reason}). r retries"),
            Style::default().fg(app.palette.danger),
        )
    })
}

fn count(number: usize, noun: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}

fn render_details(f: &mut Frame, app: &App, area: Rect) {
    let (Some(tree), Some(row), Some(index)) = (
        &app.graph.tree,
        app.graph.selected_row(),
        app.graph.selected_index(),
    ) else {
        return;
    };
    let root = &tree.roots[row.root];
    let (name, lines) = match row.node {
        RowNode::Child(child) => child_panel(app, root, child),
        RowNode::Root => (&root.name, root_details(app, root)),
        RowNode::Ended => (&root.name, stack_details(app, root)),
    };
    let palette = &app.palette;
    let title_style = Style::default()
        .fg(palette.header)
        .add_modifier(Modifier::BOLD);
    let position = format!(" {}/{} ", index + 1, app.graph.rows().len());
    let title_room = usize::from(area.width).saturating_sub(position.width() + 4);
    let block = Block::bordered()
        .border_style(Style::default().fg(palette.border))
        .title(Span::styled(
            format!(" {} ", cut(name, title_room)),
            title_style,
        ))
        .title_top(Line::styled(position, Style::default().fg(palette.dimmed)).right_aligned());
    let inner = block.inner(area);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    f.render_widget(block, area);
    let lines: Vec<Line> = lines
        .into_iter()
        .map(|line| cut_line(line, inner.width.into()))
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

/// The title and lines of an agent's details, running or ended.
fn child_panel<'a>(app: &App, root: &'a Root, child: usize) -> (&'a String, Vec<Line<'static>>) {
    let place = root.number(child).map(|number| {
        let place = format!("{} of {}", ordinal(number), root.spawns.count);
        vec![Span::styled(place, Style::default().fg(app.palette.text))]
    });
    match root.child(child) {
        Child::Running(child) => (&child.name, child_details(app, root, child, place)),
        Child::Ended(run) => (&run.name, ended_details(app, root, run, place)),
    }
}

fn cut_line(line: Line<'static>, width: usize) -> Line<'static> {
    let mut room = width;
    let mut whole = true;
    let spans: Vec<Span<'static>> = line
        .spans
        .into_iter()
        .map_while(|span| {
            if !whole {
                return None;
            }
            whole = span.width() <= room;
            let part = cut(&span.content, room);
            room -= part.width().min(room);
            Some(Span::styled(part, span.style))
        })
        .collect();
    Line::from(spans).style(line.style)
}

fn ordinal(number: usize) -> String {
    let suffix = match (number % 10, number % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{number}{suffix}")
}

fn child_details(
    app: &App,
    root: &Root,
    child: &Named,
    place: Option<Vec<Span<'static>>>,
) -> Vec<Line<'static>> {
    let dimmed = Style::default().fg(app.palette.dimmed);
    let text = Style::default().fg(app.palette.text);
    let role = app
        .row_meta
        .get(&child.agent.pane_id)
        .and_then(|meta| meta.role.clone());
    let spawned_by = (root.kind != RootKind::NoOrchestrator).then(|| {
        vec![
            Span::styled("Spawned by ", dimmed),
            Span::styled(root.name.clone(), text),
        ]
    });
    let started = app.run_started.get(&child.agent.pane_id).map(|started| {
        let age = format_compact_age(now_secs().saturating_sub(*started));
        vec![
            Span::styled("started ", dimmed),
            Span::styled(format!("{age} ago"), text),
        ]
    });
    vec![
        status_line(app, &child.agent),
        task_line(app, &child.agent),
        facts_line(app, &child.agent, role, &child.project, false),
        joined(app, spawned_by.into_iter().chain(place).chain(started)),
    ]
}

fn ended_details(
    app: &App,
    root: &Root,
    run: &EndedRun,
    place: Option<Vec<Span<'static>>>,
) -> Vec<Line<'static>> {
    let dimmed = Style::default().fg(app.palette.dimmed);
    let text = Style::default().fg(app.palette.text);
    let age = format_compact_age(now_secs().saturating_sub(run.ended_at));
    let ended = match &run.last_status {
        Some(status) => format!("ended {age} ago · last status {status}"),
        None => format!("ended {age} ago"),
    };
    let model = run.model.as_ref().map(|model| match &run.effort {
        Some(effort) => format!("{model}/{effort}"),
        None => model.clone(),
    });
    let facts = [
        run.role.clone(),
        model,
        Some(run.project.clone()),
        Some(run.branch.clone()),
    ];
    let spawned_by = (root.kind != RootKind::NoOrchestrator).then(|| {
        vec![
            Span::styled("Spawned by ", dimmed),
            Span::styled(root.name.clone(), text),
        ]
    });
    let ran = vec![
        Span::styled("ran ", dimmed),
        Span::styled(
            format_elapsed_secs(run.ended_at.saturating_sub(run.started_at)),
            text,
        ),
    ];
    let end_place = (root.kind != RootKind::NoOrchestrator).then(|| {
        let place = format!("{} to end", ordinal(root.end_place(run)));
        vec![Span::styled(place, text)]
    });
    vec![
        Line::styled(ended, dimmed),
        Line::from(vec![
            Span::styled("Task  ", dimmed),
            Span::styled(run.task.clone(), text),
        ]),
        fact_list(app, facts),
        joined(
            app,
            spawned_by
                .into_iter()
                .chain(place)
                .chain(std::iter::once(ran))
                .chain(end_place),
        ),
    ]
}

fn fact_list(app: &App, facts: impl IntoIterator<Item = Option<String>>) -> Line<'static> {
    let text = Style::default().fg(app.palette.text);
    joined(
        app,
        facts
            .into_iter()
            .flatten()
            .filter(|fact| !fact.is_empty())
            .map(|fact| vec![Span::styled(fact, text)]),
    )
}

fn root_details(app: &App, root: &Root) -> Vec<Line<'static>> {
    let dimmed = Style::default().fg(app.palette.dimmed);
    let text = Style::default().fg(app.palette.text);
    let mut spawned = vec![
        Span::styled("Spawned ", dimmed),
        Span::styled(spawned_counts(root), text),
    ];
    if let (Some(first), Some(last)) = (root.spawns.first, root.spawns.last) {
        let ago = |ts: u64| format!("{} ago", format_compact_age(now_secs().saturating_sub(ts)));
        spawned.extend([
            Span::styled(" · first ", dimmed),
            Span::styled(ago(first), text),
            Span::styled(", last ", dimmed),
            Span::styled(ago(last), text),
        ]);
    }
    if root.id == NodeId::NoOrchestrator {
        return vec![Line::styled(
            format!(
                "{} started without an orchestrator",
                count(root.child_count(), "agent")
            ),
            text,
        )];
    }
    let Some(agent) = &root.agent else {
        let state = match (root.ended_at, root.kind) {
            (Some(ended_at), _) => {
                let age = format_compact_age(now_secs().saturating_sub(ended_at));
                format!("ended {age} ago")
            }
            (None, RootKind::Ended) => "ended".to_string(),
            _ => "not reporting yet".to_string(),
        };
        return vec![
            Line::styled(state, dimmed),
            Line::default(),
            Line::default(),
            Line::from(spawned),
        ];
    };
    let codemaxxing = root
        .window_id
        .as_deref()
        .is_some_and(|id| app.orchestrator_codemaxxing(id));
    let foreman = app
        .row_meta
        .get(&agent.pane_id)
        .is_some_and(|meta| meta.origin.is_foreman())
        .then(|| vec![Span::styled("started by foreman", text)]);
    vec![
        status_line(app, agent),
        task_line(app, agent),
        facts_line(
            app,
            agent,
            Some("orchestrator".to_string()),
            &root.project,
            codemaxxing,
        ),
        joined(app, std::iter::once(spawned).chain(foreman)),
    ]
}

fn stack_details(app: &App, root: &Root) -> Vec<Line<'static>> {
    let text = Style::default().fg(app.palette.text);
    let dimmed = Style::default().fg(app.palette.dimmed);
    let ended = Line::styled(count(root.ended.len(), "ended agent"), text);
    let last = root.ended.iter().map(|run| run.ended_at).max();
    let last = last.map(|ended_at| {
        let age = format_compact_age(now_secs().saturating_sub(ended_at));
        Line::styled(format!("Last one ended {age} ago"), dimmed)
    });
    std::iter::once(ended).chain(last).collect()
}

fn spawned_counts(root: &Root) -> String {
    let running = format!("{} running", root.children.len());
    match root.ended.len() {
        0 => running,
        ended => format!("{running}, {ended} ended"),
    }
}

fn joined(app: &App, parts: impl IntoIterator<Item = Vec<Span<'static>>>) -> Line<'static> {
    let dimmed = Style::default().fg(app.palette.dimmed);
    let spans: Vec<Span<'static>> = parts
        .into_iter()
        .flat_map(|part| std::iter::once(Span::styled(" · ", dimmed)).chain(part))
        .skip(1)
        .collect();
    Line::from(spans)
}

fn status_line(app: &App, agent: &AgentPane) -> Line<'static> {
    let style = app
        .get_status_display(agent)
        .first()
        .map(|(_, style)| *style)
        .unwrap_or_default();
    let idle = crate::command::orchestrator_lifecycle::is_idle(
        agent,
        app.config.orchestrator.window_name(),
    );
    let word = match agent.status {
        _ if idle => "idle",
        Some(AgentStatus::Working) => "working",
        Some(AgentStatus::Waiting) => "waiting",
        Some(AgentStatus::Check) => "check",
        Some(AgentStatus::Done) => "done",
        None => "no status",
    };
    let now = now_secs();
    let age = |since: Option<u64>| since.map(|ts| format_compact_age(now.saturating_sub(ts)));
    let (since, joiner) = if app.is_stale(agent) {
        (agent.activity_ts(), " · no update for ")
    } else {
        (agent.status_ts, " ")
    };
    let mut line = word.to_string();
    if let Some(age) = age(since) {
        line = format!("{word}{joiner}{age}");
    }
    if matches!(
        agent.status,
        Some(AgentStatus::Waiting | AgentStatus::Check)
    ) && let Some(reason) = &agent.waiting_reason
    {
        line = format!("{line} · {reason}");
    }
    Line::styled(line, style)
}

fn task_line(app: &App, agent: &AgentPane) -> Line<'static> {
    Line::from(vec![
        Span::styled("Task  ", Style::default().fg(app.palette.dimmed)),
        Span::styled(app.graph_task(agent), Style::default().fg(app.palette.text)),
    ])
}

fn facts_line(
    app: &App,
    agent: &AgentPane,
    role: Option<String>,
    project: &str,
    codemaxxing: bool,
) -> Line<'static> {
    let effort = app
        .row_meta
        .get(&agent.pane_id)
        .and_then(|meta| meta.effort.as_deref());
    let model = app.model_label(agent).map(|label| match effort {
        Some(effort) => format!("{}/{effort}", label.name),
        None => label.name,
    });
    let branch = app
        .git_statuses
        .get(&agent.path)
        .and_then(|status| status.branch.clone());
    let pr = app
        .get_pr_for_agent(agent)
        .map(|pr| format!("PR #{}", pr.number));
    let codemaxxing = (codemaxxing || agent.codemaxxing).then(|| "⚡ codemaxxing".to_string());
    let facts = [
        role,
        model,
        Some(project.to_string()),
        branch,
        pr,
        codemaxxing,
    ];
    fact_list(app, facts)
}

pub struct FooterHint {
    pub key: &'static str,
    pub label: String,
    pub action: Option<Action>,
}

impl FooterHint {
    pub fn text(&self) -> String {
        format!("{} {}", self.key, self.label)
    }
}

pub fn footer_hints(app: &App, width: u16) -> Vec<FooterHint> {
    let item = |key, label: &str, action| FooterHint {
        key,
        label: label.to_string(),
        action,
    };
    let hint = |key, label: &str, command: Option<GraphCommand>| {
        item(key, label, command.map(Action::Graph))
    };
    let one_tree = app.graph.only.is_some();
    let filtered = !app.graph.filter.is_empty();
    let no_agents = app
        .graph
        .tree
        .as_ref()
        .is_some_and(|tree| tree.roots.is_empty());
    let needs_you = !app.graph.waiting().is_empty();
    let empty = no_agents || (filtered && app.graph.rows().is_empty());
    let finished = if app.graph.hide_ended {
        "Finished: off"
    } else {
        "Finished: on"
    };
    let on_tree = [
        (one_tree && !filtered).then(|| hint("Esc", "All trees", Some(GraphCommand::ShowAll))),
        Some(hint("j/k", "Move", None)),
        (!filtered).then(|| hint("h/l", "Fold", None)),
        Some(hint("Enter", "Open", Some(GraphCommand::Open))),
        needs_you.then(|| hint("n", "Need you", Some(GraphCommand::NextWaiting))),
        (!one_tree).then(|| hint("v", "This tree", Some(GraphCommand::ToggleTree))),
    ];
    let (other, density) = match app.graph.density {
        Density::Cards => ("Rows", GraphCommand::Rows),
        Density::Rows => ("Cards", GraphCommand::Cards),
    };
    let on_graph = [
        hint("+/-", other, Some(density)),
        item("o", "Web graph", Some(Action::OpenWebGraph)),
    ];
    let retry = app
        .ledger_error()
        .map(|_| hint("r", "Retry", Some(GraphCommand::Retry)));
    let clear = filtered.then(|| item("Esc", "Clear", Some(Action::ClearFilter)));
    let finished = hint("f", finished, Some(GraphCommand::ToggleFinished));
    let filter_label = if filtered {
        &app.graph.filter
    } else {
        "Filter"
    };
    let filter =
        (filtered || !no_agents).then(|| item("/", filter_label, Some(Action::EnterFilterMode)));
    let (kept, filter) = if filtered {
        (filter, None)
    } else {
        (None, filter)
    };
    let hints = [clear, kept, retry]
        .into_iter()
        .chain(on_tree.into_iter().filter(|_| !empty))
        .chain([Some(finished), filter])
        .chain(on_graph.map(Some).into_iter().filter(|_| !empty));
    let room = usize::from(width.saturating_sub(FOOTER_HELP_WIDTH));
    let mut used = 2;
    hints
        .flatten()
        .enumerate()
        .take_while(|(index, hint)| {
            used += hint.text().width() + if *index > 0 { 3 } else { 0 };
            used <= room
        })
        .map(|(_, hint)| hint)
        .collect()
}

pub(super) fn render_graph_footer(f: &mut Frame, app: &App, area: Rect) {
    let p = &app.palette;
    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
    let items: Vec<_> = footer_hints(app, area.width)
        .iter()
        .map(|hint| footer_cmd(hint.key, &hint.label, dimmed, bold_text))
        .collect();
    render_pinned_footer(
        f,
        area,
        &items,
        dimmed,
        bold_text,
        Style::default().fg(p.border),
    );
}
