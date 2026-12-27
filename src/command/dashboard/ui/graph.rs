mod shape;
mod stars;

pub use shape::legend as star_legend;

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::multiplexer::{AgentPane, AgentStatus};
use crate::util::{format_compact_age, format_elapsed_secs};

use super::super::actions::Action;
use super::super::app::{App, GraphCommand};
use super::super::graph::{Child, Named, NodeId, ORCHESTRATOR_ROLE, Root, RootKind, Row, Tree};
use super::super::layout::FOOTER_HELP_WIDTH;
use super::super::run_history::EndedRun;
use super::super::spinner::SPINNER_FRAMES;
use super::dashboard::{footer_cmd, render_pinned_footer};

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 10;
const DETAILS_HEIGHT: u16 = 6;
const DETAILS_FROM_HEIGHT: u16 = 14;
const STATUS_WIDTH: usize = 5;
const AGE_WIDTH: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Columns {
    name: usize,
    role: Option<usize>,
    project: Option<usize>,
    age: bool,
}

fn columns(width: u16) -> Columns {
    let (name, role, project, age) = match width {
        120.. => (28, Some(13), Some(10), true),
        100.. => (26, Some(9), Some(10), true),
        80.. => (24, Some(9), None, true),
        60.. => (22, None, None, true),
        _ => (19, None, None, false),
    };
    Columns {
        name,
        role,
        project,
        age,
    }
}

fn fit(text: &str, width: usize) -> String {
    let mut out = cut(text, width);
    let used = out.width();
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(used)));
    out
}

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

pub(super) fn render_graph(f: &mut Frame, app: &mut App, area: Rect) {
    let pane = f.area();
    let text = Style::default().fg(app.palette.text);
    let dimmed = Style::default().fg(app.palette.dimmed);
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
    let message = match &app.graph.tree {
        None => {
            let spinner = SPINNER_FRAMES[app.spinner_frame as usize];
            Some(Line::styled(format!("Loading agents... {spinner}"), text))
        }
        Some(tree) if tree.roots.is_empty() => Some(Line::styled(empty_message(app), dimmed)),
        Some(_) if app.graph.matched.is_some() && app.graph.rows().is_empty() => {
            Some(Line::styled(
                format!("No agent matches \"{}\".", app.graph.filter),
                dimmed,
            ))
        }
        Some(_) => None,
    };
    if let Some(message) = message {
        let error = app
            .graph
            .tree
            .is_some()
            .then(|| ledger_error_line(app))
            .flatten();
        let lines: Vec<Line> = std::iter::once(message).chain(error).collect();
        f.render_widget(Paragraph::new(lines), area);
        return;
    }

    if let Some(layout) = stars::layout(app, area) {
        stars::render(f, app, &layout);
        if layout.details.height > 0 {
            render_details(f, app, layout.details);
        }
        return;
    }

    let details_height = if area.height < DETAILS_FROM_HEIGHT {
        0
    } else {
        DETAILS_HEIGHT
    };
    let tree_area = Rect {
        height: area.height - details_height,
        ..area
    };
    render_tree(f, app, tree_area);
    if details_height > 0 {
        let details_area = Rect {
            y: tree_area.bottom(),
            height: details_height,
            ..area
        };
        render_details(f, app, details_area);
    }
}

fn empty_message(app: &App) -> &'static str {
    if app.graph.hide_ended {
        "No agents are running. f shows ended ones."
    } else if app.ledger_error().is_some() {
        "No agents are running."
    } else {
        "No agents are running and none ended in the last 24 hours."
    }
}

fn ledger_error_line(app: &App) -> Option<Line<'static>> {
    app.ledger_error().map(|reason| {
        Line::styled(
            format!("Ended agents not shown: cannot read runs.jsonl ({reason}). r retries"),
            Style::default().fg(app.palette.danger),
        )
    })
}

fn render_tree(f: &mut Frame, app: &mut App, area: Rect) {
    let rows = app.graph.rows();
    let others = other_trees(app);
    let error = ledger_error_line(app);
    let note_height = if others.is_some() { 2 } else { 0 } + u16::from(error.is_some());
    let page = usize::from(area.height.saturating_sub(note_height)).max(1);
    app.graph.page = page;
    let selected = app.graph.selected_index().unwrap_or(0);
    let offset = app
        .graph
        .offset
        .min(rows.len().saturating_sub(page))
        .min(selected)
        .max((selected + 1).saturating_sub(page));
    app.graph.offset = offset;

    let Some(tree) = &app.graph.tree else {
        return;
    };
    let columns = columns(f.area().width);
    let now = now_secs();
    let shown = rows.iter().enumerate().skip(offset).take(page);
    let mut drawn = 0;
    for (y, (index, row)) in (area.y..area.bottom()).zip(shown) {
        let last = rows.get(index + 1).is_none_or(|next| next.child.is_none());
        let line = tree_line(app, tree, *row, last, columns, area.width.into(), now);
        let mut paragraph = Paragraph::new(line);
        if index == selected {
            paragraph = paragraph.style(Style::default().bg(app.palette.highlight_row_bg));
        }
        f.render_widget(
            paragraph,
            Rect {
                y,
                height: 1,
                ..area
            },
        );
        drawn += 1;
    }

    let mut note_y = area.y + drawn;
    if let Some(error) = error
        && note_y < area.bottom()
    {
        let line = Rect {
            y: note_y,
            height: 1,
            ..area
        };
        f.render_widget(Paragraph::new(error), line);
        note_y += 1;
    }
    if let Some(others) = others {
        render_others_note(f, app, area, note_y + 1, others);
    }
}

fn render_others_note(f: &mut Frame, app: &App, area: Rect, y: u16, others: (usize, usize)) {
    if y >= area.bottom() {
        return;
    }
    let agents = count(others.0, "agent");
    let trees = count(others.1, "other tree");
    let note = format!("{agents} in {trees}. Esc shows all.");
    let dimmed = Style::default().fg(app.palette.dimmed);
    f.render_widget(
        Paragraph::new(Line::styled(note, dimmed)),
        Rect {
            y,
            height: 1,
            ..area
        },
    );
}

fn count(number: usize, noun: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}

fn other_trees(app: &App) -> Option<(usize, usize)> {
    if app.graph.matched.is_some() {
        return None;
    }
    let only = app.graph.only.as_ref()?;
    let roots = &app.graph.tree.as_ref()?.roots;
    let others = roots.iter().filter(|root| &root.id != only);
    let trees = others.clone().count();
    let agents = others.map(Root::child_count).sum();
    (trees > 0).then_some((agents, trees))
}

struct Cells<'a> {
    connector: &'static str,
    number: String,
    name: &'a str,
    suffix: String,
    name_style: Style,
    agent: Option<&'a AgentPane>,
    since: Option<u64>,
    status: Vec<(String, Style)>,
    role: String,
    project: &'a str,
    task: Vec<Span<'static>>,
    dimmed: bool,
}

fn root_cells<'a>(app: &App, root: &'a Root) -> Cells<'a> {
    let text = Style::default().fg(app.palette.text);
    let dimmed = Style::default().fg(app.palette.dimmed);
    let folded = app.graph.matched.is_none()
        && app.graph.folded.contains(&root.id)
        && root.child_count() > 0;
    let ended = root.kind == RootKind::Ended;
    let mut task = Vec::new();
    if folded {
        task = needs_spans(app, root);
    }
    let status = match (&root.agent, root.kind) {
        (Some(agent), _) => app.get_status_display(agent),
        (None, RootKind::Ended) => vec![("ended".to_string(), dimmed)],
        _ => Vec::new(),
    };
    match (&root.agent, root.kind) {
        (Some(agent), _) => task.push(Span::styled(app.graph_task(agent), text)),
        (None, RootKind::Live) => task.push(Span::styled("not reporting yet", dimmed)),
        _ => {}
    }
    Cells {
        connector: "",
        number: String::new(),
        name: &root.name,
        suffix: if folded {
            format!(" +{}", root.child_count())
        } else {
            String::new()
        },
        name_style: text.add_modifier(Modifier::BOLD),
        agent: root.agent.as_ref(),
        since: match root.kind {
            RootKind::Ended => root.ended_at,
            _ => root.agent.as_ref().and_then(|agent| agent.status_ts),
        },
        status,
        role: match root.kind {
            RootKind::NoOrchestrator => String::new(),
            _ => ORCHESTRATOR_ROLE.to_string(),
        },
        project: &root.project,
        task,
        dimmed: ended,
    }
}

fn number_prefix(root: &Root, child: usize) -> String {
    root.number(child)
        .map(|number| format!("{number} "))
        .unwrap_or_default()
}

fn child_cells<'a>(app: &App, child: &'a Named, number: String, last: bool) -> Cells<'a> {
    let text = Style::default().fg(app.palette.text);
    let meta = app.row_meta.get(&child.agent.pane_id);
    Cells {
        connector: if last { "└─ " } else { "├─ " },
        number,
        name: &child.name,
        suffix: String::new(),
        name_style: text,
        agent: Some(&child.agent),
        since: child.agent.status_ts,
        status: app.get_status_display(&child.agent),
        role: meta.and_then(|meta| meta.role.clone()).unwrap_or_default(),
        project: &child.project,
        task: vec![Span::styled(app.graph_task(&child.agent), text)],
        dimmed: false,
    }
}

fn ended_cells<'a>(app: &App, run: &'a EndedRun, number: String, last: bool) -> Cells<'a> {
    let dimmed = Style::default().fg(app.palette.dimmed);
    Cells {
        connector: if last { "└─ " } else { "├─ " },
        number,
        name: &run.name,
        suffix: String::new(),
        name_style: dimmed,
        agent: None,
        since: Some(run.ended_at),
        status: vec![("ended".to_string(), dimmed)],
        role: run.role.clone().unwrap_or_default(),
        project: &run.project,
        task: vec![Span::styled(run.task.clone(), dimmed)],
        dimmed: true,
    }
}

fn needs_spans(app: &App, root: &Root) -> Vec<Span<'static>> {
    let needs = root.needs();
    let mut spans: Vec<Span<'static>> = [
        (needs.waiting, "waiting", app.palette.accent),
        (needs.check, "check", app.palette.warning),
    ]
    .into_iter()
    .filter(|(number, _, _)| *number > 0)
    .flat_map(|(number, word, color)| {
        [
            Span::raw(", "),
            Span::styled(format!("{number} {word}"), Style::default().fg(color)),
        ]
    })
    .skip(1)
    .collect();
    if !spans.is_empty() {
        spans.push(Span::raw(" · "));
    }
    spans
}

fn tree_line(
    app: &App,
    tree: &Tree,
    row: Row,
    last: bool,
    columns: Columns,
    width: usize,
    now: u64,
) -> Line<'static> {
    let root = &tree.roots[row.root];
    let cells = match row.child {
        Some(index) => match root.child(index) {
            Child::Running(child) => child_cells(app, child, number_prefix(root, index), last),
            Child::Ended(run) => ended_cells(app, run, number_prefix(root, index), last),
        },
        None => root_cells(app, root),
    };
    let dimmed = Style::default().fg(app.palette.dimmed);
    let dim = cells.dimmed || cells.agent.is_some_and(|agent| app.is_stale(agent));
    let paint = |style: Style| {
        if dim {
            style.fg(app.palette.dimmed)
        } else {
            style
        }
    };
    let text = paint(Style::default().fg(app.palette.text));

    let name_room = columns
        .name
        .saturating_sub(cells.connector.width() + cells.number.width() + cells.suffix.width());
    let name = cut(cells.name, name_room);
    let used = cells.connector.width() + cells.number.width() + name.width() + cells.suffix.width();
    let mut spans = vec![
        Span::styled(cells.connector, Style::default().fg(app.palette.border)),
        Span::styled(cells.number, dimmed),
        Span::styled(name, paint(cells.name_style)),
        Span::styled(cells.suffix, text),
        Span::raw(" ".repeat(columns.name.saturating_sub(used) + 1)),
    ];

    let mut status_used = 0;
    for (part, style) in cells.status {
        let part = cut(&part, STATUS_WIDTH - status_used);
        status_used += part.width();
        spans.push(Span::styled(part, paint(style)));
    }
    spans.push(Span::raw(" ".repeat(STATUS_WIDTH - status_used + 1)));

    if let Some(role) = columns.role {
        spans.push(Span::styled(fit(&cells.role, role), text));
        spans.push(Span::raw(" "));
    }
    if let Some(project) = columns.project {
        spans.push(Span::styled(fit(cells.project, project), text));
        spans.push(Span::raw(" "));
    }
    if columns.age {
        let age = cells
            .since
            .map(|since| format_compact_age(now.saturating_sub(since)))
            .unwrap_or_default();
        spans.push(Span::styled(format!("{age:>AGE_WIDTH$}"), text));
    }
    spans.push(Span::raw("  "));

    let taken: usize = spans.iter().map(Span::width).sum();
    let mut room = width.saturating_sub(taken);
    for span in cells.task {
        let part = cut(&span.content, room);
        room -= part.width().min(room);
        let style = if dim { dimmed } else { span.style };
        spans.push(Span::styled(part, style));
    }
    Line::from(spans)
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
    let (name, lines) = match row.child {
        Some(child) => child_panel(app, root, child),
        None => (&root.name, root_details(app, root)),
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
    let empty = no_agents || (filtered && app.graph.rows().is_empty());
    let finished = if app.graph.hide_ended {
        "Finished: off"
    } else {
        "Finished: on"
    };
    let on_tree = [
        (one_tree && !filtered).then(|| hint("Esc", "All trees", Some(GraphCommand::ShowAll))),
        Some(hint("j/k", "Move", None)),
        Some(hint("h/l", "Fold", None)),
        Some(hint("Enter", "Open", Some(GraphCommand::Open))),
        (!one_tree).then(|| hint("v", "This tree", Some(GraphCommand::ToggleTree))),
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
        .chain([Some(finished), filter]);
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
