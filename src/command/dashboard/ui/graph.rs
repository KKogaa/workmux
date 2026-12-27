pub(crate) mod details;
mod paint;
mod shape;
mod text;

pub use shape::{SPAWN_ORDER, legend};

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::Line,
    widgets::Paragraph,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::super::actions::Action;
use super::super::app::{App, GraphCommand};
use super::super::graph::layout::Density;
use super::super::layout::FOOTER_HELP_WIDTH;
use super::super::spinner::SPINNER_FRAMES;
use super::dashboard::{footer_cmd, render_pinned_footer};

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 10;
const GAP_FROM_HEIGHT: u16 = 27;
const SHEET_FRAME_ROWS: u16 = 2;
const SHEET_MIN_HEIGHT: u16 = SHEET_FRAME_ROWS + 1;
const GRAPH_MIN_HEIGHT: u16 = 3;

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
    panel: Rect,
    sheet: Rect,
}

fn areas(app: &App, area: Rect) -> Areas {
    let is_open = app.graph.details && app.graph.selected_row().is_some();
    let is_wide = area.width >= details::PANEL_FROM_WIDTH;
    let error = u16::from(app.ledger_error().is_some());
    let gap = u16::from(area.height >= GAP_FROM_HEIGHT);
    let [header, error, body] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(error),
        Constraint::Min(0),
    ])
    .areas(area);
    let panel_width = match is_open && is_wide {
        true => details::PANEL_WIDTH,
        false => 0,
    };
    let [body, panel] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(panel_width)]).areas(body);
    let sheet_height =
        details::SHEET_HEIGHT.min(body.height.saturating_sub(gap + GRAPH_MIN_HEIGHT));
    let sheet_height = match is_open && !is_wide && sheet_height >= SHEET_MIN_HEIGHT {
        true => sheet_height,
        false => 0,
    };
    let [_, graph, sheet] = Layout::vertical([
        Constraint::Length(gap),
        Constraint::Min(0),
        Constraint::Length(sheet_height),
    ])
    .areas(body);
    Areas {
        header,
        error,
        graph,
        panel,
        sheet,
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
    let layout_width = area.width;
    app.graph.fit(layout_width, areas.graph.height);
    let header = text::header(app, areas.header.width.into());
    f.render_widget(Paragraph::new(header), areas.header);
    if let Some(error) = ledger_error_line(app) {
        f.render_widget(Paragraph::new(error), areas.error);
    }
    paint::paint(
        app,
        &app.graph.layout,
        areas.graph,
        area.width,
        f.buffer_mut(),
    );
    if areas.panel.width > 0 {
        details::render(f, app, areas.panel, false);
    }
    if areas.sheet.height > 0 {
        details::render(f, app, areas.sheet, true);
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
    let column = column
        .checked_sub(areas.graph.x)
        .filter(|column| *column < areas.graph.width)?;
    let column = column + paint::shift(app, areas.graph.width);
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
    let needs_you = !app.graph_waiting().is_empty();
    let empty = no_agents || (filtered && app.graph.rows().is_empty());
    let finished = if app.graph.hide_ended {
        "Finished: off"
    } else {
        "Finished: on"
    };
    let details = if app.graph.details {
        "Close"
    } else {
        "Details"
    };
    let on_tree = [
        (one_tree && !filtered && !app.graph.details)
            .then(|| hint("Esc", "All trees", Some(GraphCommand::ShowAll))),
        Some(hint("j/k", "Move", None)),
        (!filtered).then(|| hint("h/l", "Fold", None)),
        Some(hint("Enter", "Open", Some(GraphCommand::Open))),
        Some(hint("Space", details, Some(GraphCommand::ToggleDetails))),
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
    let clear =
        (filtered && !app.graph.details).then(|| item("Esc", "Clear", Some(Action::ClearFilter)));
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
