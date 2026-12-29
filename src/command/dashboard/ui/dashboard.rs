use crate::workflow::resurrect::{ResurrectCandidate, ResurrectTarget};
use ansi_to_tui::IntoText;
use ratatui::{
    Frame,
    layout::{Constraint, Flex, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span, StyledGrapheme, Text},
    widgets::{Block, Cell, Paragraph, Row, Table, TableState},
};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::time::{SystemTime, UNIX_EPOCH};
use unicode_width::UnicodeWidthStr;

use crate::agent_display::strip_oc_title_prefix;
use crate::config::AgentColumn;
use crate::multiplexer::{AgentPane, AgentStatus};

use super::super::actions::Action;
use super::super::app::usage::{TOKTOP_LABEL, UsageSource, UsageState, format_elapsed_since};
use super::super::app::{App, ChatId, DashboardTab};
use super::super::grouping;
use super::super::layout::{
    AgentFooterHint, FOOTER_HELP_WIDTH, FooterToggleTone, RowLines, TABLE_HEADER_HEIGHT,
    agent_footer_command_count, agent_footer_hints, agent_row_height, chat_footer_hints,
    dashboard_content_areas, dashboard_outer_areas, remote_tip_footer,
};
use super::super::spinner::SPINNER_FRAMES;
use super::bots::{render_bots, render_bots_footer};
use super::chat::render_chat;
use super::costs::{render_costs_preview, render_costs_table};
use super::details::render_details;
use super::format;
use super::format::{format_git_status, format_pr_status, truncate};
use super::graph::{render_graph, render_graph_footer};
use super::quota::quota_lines;
use super::theme::ThemePalette;
use super::worktree::{render_worktree_preview, render_worktree_table};

pub(in crate::command::dashboard) fn tab_header_items(
    bots_label: String,
    has_worktrees_tab: bool,
    has_usage_tab: bool,
    has_costs_tab: bool,
    has_chat_tab: bool,
) -> Vec<(DashboardTab, String)> {
    let mut items = vec![
        (DashboardTab::Agents, "Agents".to_string()),
        (DashboardTab::Graph, "Graph".to_string()),
        (DashboardTab::Bots, bots_label),
    ];
    if has_worktrees_tab {
        items.push((DashboardTab::Worktrees, "Worktrees".to_string()));
    }
    if has_usage_tab {
        items.push((DashboardTab::Usage, "Usage".to_string()));
    }
    if has_costs_tab {
        items.push((DashboardTab::Costs, "Costs".to_string()));
    }
    if has_chat_tab {
        items.push((DashboardTab::Chat, "Chat".to_string()));
    }
    items
}

fn tab_header_spans(
    active_tab: DashboardTab,
    bots_label: String,
    has_worktrees_tab: bool,
    has_usage_tab: bool,
    has_costs_tab: bool,
    has_chat_tab: bool,
    palette: &ThemePalette,
) -> Vec<Span<'static>> {
    let active_style = Style::default()
        .fg(palette.header)
        .add_modifier(Modifier::BOLD);
    let inactive_style = Style::default().fg(palette.dimmed);
    let pipe_style = Style::default().fg(palette.border);
    let tab_style = |tab| {
        if active_tab == tab {
            active_style
        } else {
            inactive_style
        }
    };

    let items = tab_header_items(
        bots_label,
        has_worktrees_tab,
        has_usage_tab,
        has_costs_tab,
        has_chat_tab,
    );
    let mut spans = vec![Span::raw("  ")];
    for (idx, (tab, label)) in items.into_iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" \u{2502} ", pipe_style));
        }
        spans.push(Span::styled(label, tab_style(tab)));
    }
    spans
}

fn render_tab_header(f: &mut Frame, app: &App, area: Rect) {
    let rule_style = Style::default().fg(app.palette.border);
    let tabs_spans = tab_header_spans(
        app.active_tab,
        app.bots.tab_label(),
        app.has_worktrees_tab(),
        app.has_usage_tab(),
        app.has_costs_tab(),
        app.has_chat_tab(),
        &app.palette,
    );
    let rule = Line::from(Span::styled(
        "\u{2500}".repeat(area.width as usize),
        rule_style,
    ));

    // lint-allow(hardcoded-limit): the width of the tip's own text
    let tip_width = 32u16;
    let tabs_width = Line::from(tabs_spans.clone()).width();

    if app.show_sidebar_tip && tabs_width + usize::from(tip_width) <= usize::from(area.width) {
        let tip_new = Style::default().fg(app.palette.header);
        let tip_text = Style::default().fg(app.palette.text);
        let tip_accent = Style::default().fg(app.palette.accent);
        let tip_line = Line::from(vec![
            Span::styled("New: ", tip_new),
            Span::styled("Check out ", tip_text),
            Span::styled("workmux sidebar ", tip_accent),
        ]);
        let cols = Layout::horizontal([Constraint::Fill(1), Constraint::Length(tip_width)])
            .split(Rect::new(area.x, area.y, area.width, 1));
        f.render_widget(Paragraph::new(Line::from(tabs_spans)), cols[0]);
        f.render_widget(Paragraph::new(tip_line), cols[1]);
        f.render_widget(
            Paragraph::new(rule),
            Rect::new(area.x, area.y + 1, area.width, 1),
        );
    } else {
        f.render_widget(Paragraph::new(vec![Line::from(tabs_spans), rule]), area);
    }
}

fn render_usage_panel(f: &mut Frame, app: &mut App, area: Rect) {
    let command = match app.usage_source() {
        Some(UsageSource::Command(command)) => command.to_string(),
        _ => TOKTOP_LABEL.to_string(),
    };
    render_usage_view(
        f,
        &mut app.usage,
        &command,
        app.spinner_frame,
        app.config.dashboard.usage_block_at_pct(),
        &app.palette,
        area,
    );
}

fn render_usage_view(
    f: &mut Frame,
    usage: &mut UsageState,
    command: &str,
    spinner_frame: u8,
    block_at_pct: u8,
    palette: &ThemePalette,
    area: Rect,
) {
    let mut left_title = vec![Span::styled(
        " Usage",
        Style::default()
            .fg(palette.header)
            .add_modifier(Modifier::BOLD),
    )];
    if !command.is_empty() {
        left_title.push(Span::styled(
            format!(" \u{b7} {command}"),
            Style::default().fg(palette.dimmed),
        ));
    }
    if usage.is_running() {
        let spinner = SPINNER_FRAMES[spinner_frame as usize % SPINNER_FRAMES.len()];
        left_title.push(Span::styled(
            format!(" {spinner}"),
            Style::default().fg(palette.info),
        ));
    }
    left_title.push(Span::raw(" "));

    let mut block = Block::bordered()
        .title(Line::from(left_title))
        .border_style(Style::default().fg(palette.border));

    if let Some((clock, at)) = &usage.last_updated {
        let elapsed = format_elapsed_since(at.elapsed());
        let label = if clock.is_empty() {
            format!(" updated {elapsed} ")
        } else {
            format!(" updated {clock} ({elapsed}) ")
        };
        block = block.title_top(
            Line::from(Span::styled(label, Style::default().fg(palette.dimmed))).right_aligned(),
        );
    } else if usage.is_running() {
        block = block.title_top(
            Line::from(Span::styled(
                " refreshing\u{2026} ",
                Style::default().fg(palette.dimmed),
            ))
            .right_aligned(),
        );
    }

    let inner = block.inner(area);
    let show_error_banner = usage.has_output && usage.last_error.is_some() && inner.height >= 2;
    let output_area = if show_error_banner {
        Rect::new(
            inner.x,
            inner.y.saturating_add(1),
            inner.width,
            inner.height.saturating_sub(1),
        )
    } else {
        inner
    };

    let pad_rect = |rect: Rect| {
        if rect.width > 2 {
            Rect::new(rect.x + 1, rect.y, rect.width - 2, rect.height)
        } else {
            rect
        }
    };

    if let Some(pools) = &usage.pools {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        usage.parsed_lines = quota_lines(
            pools,
            now,
            pad_rect(output_area).width,
            block_at_pct,
            palette,
        );
    }

    usage.viewport_height = output_area.height;
    let total_lines = usage.parsed_lines.len();
    let max_scroll = usage.max_scroll();
    usage.scroll = usage.scroll.min(max_scroll);

    if usage.has_output && total_lines > output_area.height as usize && output_area.height > 0 {
        let first = usage.scroll + 1;
        let last = (usage.scroll + output_area.height as usize).min(total_lines);
        block = block.title_bottom(
            Line::from(Span::styled(
                format!(" {first}-{last}/{total_lines} "),
                Style::default().fg(palette.dimmed),
            ))
            .right_aligned(),
        );
    }

    f.render_widget(block, area);

    if show_error_banner && let Some(err) = &usage.last_error {
        let banner_area = pad_rect(Rect::new(inner.x, inner.y, inner.width, 1));
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("Last refresh failed: {err}"),
                Style::default().fg(palette.danger),
            ))),
            banner_area,
        );
    }

    let padded_output = pad_rect(output_area);
    if usage.has_output {
        let start = usage.scroll;
        let end = (start + output_area.height as usize).min(total_lines);
        let visible = usage.parsed_lines[start..end].to_vec();
        f.render_widget(Paragraph::new(Text::from(visible)), padded_output);
    } else if let Some(err) = &usage.last_error {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("Error: {err}"),
                Style::default().fg(palette.danger),
            ))),
            padded_output,
        );
    } else {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("Running `{command}`\u{2026}"),
                Style::default().fg(palette.dimmed),
            ))),
            padded_output,
        );
    }
}

pub fn render_dashboard(f: &mut Frame, app: &mut App) {
    let area = f.area();

    let supports_preview = app.mux.supports_preview();

    let outer = dashboard_outer_areas(area);
    let tab_area = outer[0];
    let footer_area = outer[2];
    let (table_area, preview_area) = dashboard_content_areas(
        outer[1],
        supports_preview,
        app.preview_size,
        app.config.dashboard.layout.unwrap_or_default(),
    );

    render_tab_header(f, app, tab_area);

    match app.active_tab {
        DashboardTab::Agents => {
            render_table(f, app, table_area);
            if let Some(preview) = preview_area {
                render_preview(f, app, preview);
            }
        }
        DashboardTab::Worktrees => {
            render_worktree_table(f, app, table_area);
            if let Some(preview) = preview_area {
                render_worktree_preview(f, app, preview);
            }
        }
        DashboardTab::Graph => render_graph(f, app, outer[1]),
        DashboardTab::Bots => render_bots(f, app, outer[1]),
        DashboardTab::Usage => render_usage_panel(f, app, outer[1]),
        DashboardTab::Chat => render_chat(f, app, &ChatId::Main, outer[1]),
        DashboardTab::Costs => {
            render_costs_table(f, app, table_area);
            if let Some(preview) = preview_area {
                render_costs_preview(f, app, preview);
            }
        }
    }

    let mut remote_tip_drawn = false;
    if let Some((msg, _)) = &app.status_message {
        let p = &app.palette;
        f.render_widget(
            Paragraph::new(Line::from(vec![Span::styled(
                format!("  {msg}"),
                Style::default().fg(p.text),
            )])),
            footer_area,
        );
    } else {
        match app.active_tab {
            DashboardTab::Agents => {
                if app.filter_active {
                    f.render_widget(render_footer_filter(app), footer_area);
                } else if app.input_mode {
                    f.render_widget(render_footer_input(app), footer_area);
                } else {
                    remote_tip_drawn = render_footer_normal(f, app, footer_area);
                }
            }
            DashboardTab::Worktrees => {
                if app.worktree_filter_active {
                    f.render_widget(render_worktree_footer_filter(app), footer_area);
                } else {
                    render_worktree_footer_normal(f, app, footer_area);
                }
            }
            DashboardTab::Graph => {
                if app.graph.filter_active {
                    f.render_widget(
                        render_footer_filter_mode(app, app.graph.filter.as_str()),
                        footer_area,
                    );
                } else {
                    render_graph_footer(f, app, footer_area);
                }
            }
            DashboardTab::Usage => render_usage_footer_normal(f, app, footer_area),
            DashboardTab::Bots => render_bots_footer(f, app, footer_area),
            DashboardTab::Costs => render_costs_footer_normal(f, app, footer_area),
            DashboardTab::Chat => render_chat_footer(f, app, footer_area),
        }
    }
    if remote_tip_drawn {
        app.note_remote_tip_drawn();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableColumn {
    Number,
    Project,
    Worktree,
    Origin,
    Machine,
    Git,
    Pr,
    PrTitle,
    PrIssues,
    Window,
    Role,
    Model,
    Status,
    Time,
    Title,
    Prompt,
}

type CodemaxxingMark = (&'static str, bool);

fn orchestrator_mark(own: bool, project: bool) -> Option<CodemaxxingMark> {
    match (own, project) {
        (true, _) => Some((" ⚡ on", true)),
        (false, true) => Some((" ⚡ off", false)),
        (false, false) => None,
    }
}

fn mark_text(mark: Option<CodemaxxingMark>) -> &'static str {
    mark.map_or("", |(text, _)| text)
}

struct AgentRowData {
    jump_key: String,
    project: String,
    worktree_display: String,
    worktree_base: String,
    worktree_suffix: String,
    codemaxxing_mark: Option<CodemaxxingMark>,
    origin_is_foreman: bool,
    origin_repo: Option<String>,
    main_checkout: bool,
    is_main: bool,
    is_current: bool,
    machine: String,
    git_spans: Vec<(String, Style)>,
    pr_spans: Option<Vec<(String, Style)>>,
    pr_number: Option<u32>,
    pr_title: String,
    pr_issues: String,
    window_index_label: String,
    role: Option<String>,
    model: Option<String>,
    model_guess: bool,
    status_spans: Vec<(String, Style)>,
    elapsed: Option<u64>,
    duration_line: Line<'static>,
    title: String,
    prompt: String,
}

struct AgentColumnWidths {
    project: u16,
    worktree: u16,
    origin: u16,
    origin_compact: u16,
    machine: u16,
    git: u16,
    git_compact: u16,
    pr: u16,
    pr_title: u16,
    pr_issues: u16,
    role: u16,
    role_compact: u16,
    model: u16,
    time: u16,
    title: u16,
    prompt: u16,
    status: u16,
}

fn expand_columns(
    configured: &[AgentColumn],
    show_pr_column: bool,
    show_machine_column: bool,
) -> Vec<TableColumn> {
    let mut expanded = Vec::new();
    let mut inserted_origin = false;
    for column in configured {
        match column {
            AgentColumn::Number => expanded.push(TableColumn::Number),
            AgentColumn::Project => expanded.push(TableColumn::Project),
            AgentColumn::Worktree => {
                expanded.push(TableColumn::Worktree);
                expanded.push(TableColumn::Origin);
                inserted_origin = true;
            }
            AgentColumn::Machine if show_machine_column => expanded.push(TableColumn::Machine),
            AgentColumn::Machine => {}
            AgentColumn::Git => expanded.push(TableColumn::Git),
            AgentColumn::Pr if show_pr_column => expanded.push(TableColumn::Pr),
            AgentColumn::Pr => {}
            AgentColumn::PrTitle => expanded.push(TableColumn::PrTitle),
            AgentColumn::PrIssues => expanded.push(TableColumn::PrIssues),
            AgentColumn::Window => expanded.push(TableColumn::Window),
            AgentColumn::Label => {
                expanded.push(TableColumn::Role);
                expanded.push(TableColumn::Model);
            }
            AgentColumn::Status => expanded.push(TableColumn::Status),
            AgentColumn::Time => expanded.push(TableColumn::Time),
            AgentColumn::Title => expanded.push(TableColumn::Title),
            AgentColumn::Prompt => expanded.push(TableColumn::Prompt),
        }
    }
    if !inserted_origin {
        expanded.insert(0, TableColumn::Origin);
    }
    if expanded.is_empty() {
        vec![
            TableColumn::Worktree,
            TableColumn::Origin,
            TableColumn::Status,
        ]
    } else {
        expanded
    }
}

fn column_fixed_width(column: TableColumn, widths: &AgentColumnWidths) -> u16 {
    match column {
        TableColumn::Number => NUMBER_WIDTH,
        TableColumn::Project => widths.project,
        TableColumn::Worktree => widths.worktree,
        TableColumn::Origin => widths.origin,
        TableColumn::Machine => widths.machine,
        TableColumn::Git => widths.git,
        TableColumn::Pr => widths.pr,
        TableColumn::PrTitle => widths.pr_title,
        TableColumn::PrIssues => widths.pr_issues,
        TableColumn::Window => 4,
        TableColumn::Role => widths.role,
        TableColumn::Model => widths.model,
        TableColumn::Status => widths.status,
        TableColumn::Time => widths.time,
        TableColumn::Title => widths.title,
        TableColumn::Prompt => widths.prompt,
    }
}

fn required_table_width(columns: &[TableColumn], widths: &AgentColumnWidths) -> u16 {
    let last_column = columns.len().saturating_sub(1);
    let sum: u16 = columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let width = column_fixed_width(*column, widths);
            let fills = index == last_column
                && matches!(
                    column,
                    TableColumn::Title
                        | TableColumn::Prompt
                        | TableColumn::PrTitle
                        | TableColumn::PrIssues
                );
            if fills {
                width.min(MIN_FILL_WIDTH)
            } else {
                width
            }
        })
        .sum();
    let spacing = columns.len().saturating_sub(1) as u16;
    sum.saturating_add(spacing)
        .saturating_add(HIGHLIGHT_SYMBOL_WIDTH)
}

#[derive(Debug, Clone, Copy, Default)]
struct ColumnFit {
    short_origin: bool,
    short_role: bool,
    short_time: bool,
    short_checkout: bool,
    two_lines: bool,
    hidden: usize,
}

type Shortening = fn(&mut ColumnFit, &mut AgentColumnWidths);

const SHORTENINGS: [Shortening; 4] = [
    |fit, widths| {
        fit.short_origin = true;
        widths.origin = widths.origin_compact;
    },
    |fit, widths| {
        fit.short_role = true;
        widths.role = widths.role_compact;
    },
    |fit, widths| {
        fit.short_time = true;
        widths.time = SHORT_TIME_WIDTH;
    },
    |fit, widths| {
        fit.short_checkout = true;
        widths.git = widths.git_compact;
    },
];

const HIDE_ORDER: [TableColumn; 12] = [
    TableColumn::Title,
    TableColumn::Prompt,
    TableColumn::PrTitle,
    TableColumn::PrIssues,
    TableColumn::Window,
    TableColumn::Machine,
    TableColumn::Origin,
    TableColumn::Pr,
    TableColumn::Git,
    TableColumn::Project,
    TableColumn::Time,
    TableColumn::Number,
];

fn fit_columns_to_width(
    columns: &mut Vec<TableColumn>,
    widths: &mut AgentColumnWidths,
    table_width: u16,
) -> ColumnFit {
    let mut fit = shorten_to_fit(columns, widths, table_width);
    if required_table_width(columns, widths) <= table_width {
        return fit;
    }

    let full_worktree = widths.worktree;
    let overflow = required_table_width(columns, widths).saturating_sub(table_width);
    widths.worktree = full_worktree
        .saturating_sub(overflow)
        .max(MIN_WORKTREE_WIDTH.min(full_worktree));

    fit.hidden = hide_to_fit(columns, widths, table_width);

    let spare = table_width.saturating_sub(required_table_width(columns, widths));
    widths.worktree = widths
        .worktree
        .saturating_add(spare)
        .min(full_worktree.max(widths.worktree));
    fit
}

const FIRST_LINE: [TableColumn; 4] = [
    TableColumn::Number,
    TableColumn::Status,
    TableColumn::Worktree,
    TableColumn::Time,
];

const SECOND_LINE: [TableColumn; 5] = [
    TableColumn::Role,
    TableColumn::Model,
    TableColumn::Origin,
    TableColumn::Project,
    TableColumn::Pr,
];

fn fit_two_line_columns(
    columns: &mut Vec<TableColumn>,
    widths: &mut AgentColumnWidths,
    table_width: u16,
) -> ColumnFit {
    let hidden = columns
        .iter()
        .filter(|column| !FIRST_LINE.contains(column) && !SECOND_LINE.contains(column))
        .count();
    *columns = FIRST_LINE
        .into_iter()
        .filter(|column| columns.contains(column))
        .collect();
    if hidden > 0 {
        widths.worktree = widths.worktree.max(MIN_WORKTREE_WIDTH);
    }
    let mut fit = fit_columns_to_width(columns, widths, table_width);
    fit.two_lines = true;
    fit.hidden += hidden;
    fit
}

fn second_line(
    row: &AgentRowData,
    configured: &[TableColumn],
    palette: &ThemePalette,
) -> Line<'static> {
    let dimmed = Style::default().fg(palette.dimmed);
    let model_style = if row.model_guess {
        dimmed
    } else {
        Style::default().fg(palette.text)
    };
    let origin = if row.origin_is_foreman { "fm" } else { "me" };
    let fields = SECOND_LINE
        .into_iter()
        .filter(|column| configured.contains(column))
        .filter_map(|column| match column {
            TableColumn::Role => row
                .role
                .as_deref()
                .map(|role| Span::styled(short_role(role), dimmed)),
            TableColumn::Model => row
                .model
                .clone()
                .map(|model| Span::styled(model, model_style)),
            TableColumn::Origin => Some(Span::styled(origin, dimmed)),
            TableColumn::Project => Some(Span::styled(row.project.clone(), dimmed)),
            TableColumn::Pr => row
                .pr_number
                .map(|number| Span::styled(format!("PR #{number}"), dimmed)),
            _ => None,
        });
    let mut line = Line::default();
    for field in fields {
        if !line.spans.is_empty() {
            line.push_span(Span::styled(" · ", dimmed));
        }
        line.push_span(field);
    }
    line
}

fn shorten_to_fit(
    columns: &[TableColumn],
    widths: &mut AgentColumnWidths,
    table_width: u16,
) -> ColumnFit {
    let mut fit = ColumnFit::default();
    for shorten in SHORTENINGS {
        if required_table_width(columns, widths) <= table_width {
            break;
        }
        shorten(&mut fit, widths);
    }
    fit
}

fn hide_to_fit(
    columns: &mut Vec<TableColumn>,
    widths: &mut AgentColumnWidths,
    table_width: u16,
) -> usize {
    let mut hidden = 0;
    for column in HIDE_ORDER {
        if required_table_width(columns, widths) <= table_width {
            break;
        }
        if drop_column(columns, column) {
            hidden += 1;
            widths.worktree = widths.worktree.max(MIN_WORKTREE_WIDTH);
        }
    }
    hidden
}

fn drop_column(columns: &mut Vec<TableColumn>, target: TableColumn) -> bool {
    if let Some(pos) = columns.iter().position(|col| *col == target) {
        columns.remove(pos);
        true
    } else {
        false
    }
}

fn short_role(role: &str) -> String {
    match role {
        "developer" => "dev".to_string(),
        "orchestrator" => "orch".to_string(),
        "reviewer" => "rev".to_string(),
        "planner" => "plan".to_string(),
        "product-owner" => "po".to_string(),
        "tech-lead" => "lead".to_string(),
        other => truncate(other, MAX_SHORT_ROLE_WIDTH),
    }
}

fn truncate_worktrees(row_data: &mut [AgentRowData], width: u16) {
    for row in row_data {
        let mark_width = mark_text(row.codemaxxing_mark).width();
        let room = usize::from(width)
            .saturating_sub(row.worktree_suffix.chars().count())
            .saturating_sub(mark_width);
        row.worktree_base = truncate(&row.worktree_base, room.max(1));
    }
}

fn agent_cell(
    column: TableColumn,
    row: &AgentRowData,
    palette: &ThemePalette,
    fit: ColumnFit,
) -> Cell<'static> {
    match column {
        TableColumn::Number => {
            Cell::from(row.jump_key.clone()).style(Style::default().fg(palette.keycap))
        }
        TableColumn::Project => Cell::from(row.project.clone()),
        TableColumn::Worktree => {
            let worktree_style = format::make_row_style(row.is_current, row.is_main, palette);
            let dimmed = Style::default().fg(palette.dimmed);
            let mut spans = vec![
                Span::styled(row.worktree_base.clone(), worktree_style),
                Span::styled(row.worktree_suffix.clone(), dimmed),
            ];
            spans.extend(row.codemaxxing_mark.map(|(text, on)| {
                let style = if on {
                    dimmed.fg(palette.warning)
                } else {
                    dimmed
                };
                Span::styled(text, style)
            }));
            Cell::from(Line::from(spans))
        }
        TableColumn::Origin => origin_cell(row, palette, fit),
        TableColumn::Machine => Cell::from(row.machine.clone()),
        TableColumn::Git if fit.short_checkout && row.main_checkout => {
            Cell::from("main").style(Style::default().fg(palette.dimmed))
        }
        TableColumn::Git => Cell::from(format::spans_to_line(row.git_spans.clone())),
        TableColumn::Pr => Cell::from(format::spans_to_line(
            row.pr_spans.clone().unwrap_or_default(),
        )),
        TableColumn::PrTitle => Cell::from(row.pr_title.clone()),
        TableColumn::PrIssues => Cell::from(row.pr_issues.clone()),
        TableColumn::Window => {
            Cell::from(row.window_index_label.clone()).style(Style::default().fg(palette.dimmed))
        }
        TableColumn::Role => match row.role.as_deref() {
            Some(role) if fit.short_role => Cell::from(short_role(role)),
            Some(role) => Cell::from(role.to_string()),
            None => Cell::from("-").style(Style::default().fg(palette.dimmed)),
        },
        TableColumn::Model => match row.model.as_deref() {
            Some(model) if row.model_guess => {
                Cell::from(model.to_string()).style(Style::default().fg(palette.dimmed))
            }
            Some(model) => Cell::from(model.to_string()),
            None => Cell::from("-").style(Style::default().fg(palette.dimmed)),
        },
        TableColumn::Status => Cell::from(format::spans_to_line(row.status_spans.clone())),
        TableColumn::Time => Cell::from(time_line(row, palette, fit)),
        TableColumn::Title => Cell::from(row.title.clone()),
        TableColumn::Prompt => {
            Cell::from(row.prompt.clone()).style(Style::default().fg(palette.dimmed))
        }
    }
}

fn origin_cell(row: &AgentRowData, palette: &ThemePalette, fit: ColumnFit) -> Cell<'static> {
    let dimmed = Style::default().fg(palette.dimmed);
    if !row.origin_is_foreman {
        let label = if fit.short_origin { "me" } else { "manual" };
        return Cell::from(label).style(dimmed);
    }
    if fit.short_origin {
        return Cell::from("fm");
    }
    let Some(repo) = row.origin_repo.as_deref().filter(|repo| !repo.is_empty()) else {
        return Cell::from("foreman bot");
    };
    Cell::from(Line::from(vec![
        Span::raw("foreman bot"),
        Span::styled(format!(" · {repo}"), dimmed),
    ]))
}

fn time_line(row: &AgentRowData, palette: &ThemePalette, fit: ColumnFit) -> Line<'static> {
    let Some(secs) = row.elapsed.filter(|_| fit.short_time) else {
        return row.duration_line.clone();
    };
    Line::styled(
        crate::util::format_compact_age(secs),
        format::elapsed_time_style(Some(secs), palette),
    )
}

pub(in crate::command::dashboard) fn clean_pane_title(raw: Option<&str>) -> String {
    raw.filter(|t| !crate::agent_display::is_injected_pane_title(t, &[]))
        .map(|t| {
            let t = strip_oc_title_prefix(t);
            t.strip_prefix("... ").unwrap_or(t).to_string()
        })
        .unwrap_or_default()
}

fn title_or_detail(title: String, agent: &AgentPane) -> String {
    match (agent.status, agent.waiting_reason.as_ref()) {
        (Some(AgentStatus::Waiting | AgentStatus::Check), Some(reason)) => reason.clone(),
        _ => title,
    }
}

const STATUS_WIDTH: u16 = 8;
const RECOVERABLE_STATUS_WIDTH: u16 = 9;

const MAX_ROLE_WIDTH: usize = 16;
const MAX_MODEL_WIDTH: usize = 24;
const MAX_ORIGIN_REPO_WIDTH: usize = 18;

const HIGHLIGHT_SYMBOL_WIDTH: u16 = 2;
const NUMBER_WIDTH: u16 = 2;

const TIME_WIDTH: u16 = 10;
const SHORT_TIME_WIDTH: u16 = 4;
const MIN_FILL_WIDTH: u16 = 12;
const MAX_SHORT_ROLE_WIDTH: usize = 6;
const SHORT_ORIGIN_WIDTH: u16 = 6;
const MIN_WORKTREE_WIDTH: u16 = 18;

fn truncate_prompts(
    row_data: &mut [AgentRowData],
    columns: &[TableColumn],
    widths: &AgentColumnWidths,
    table_width: u16,
) {
    let Some(index) = columns.iter().position(|c| *c == TableColumn::Prompt) else {
        return;
    };
    let column_area = Rect::new(0, 0, table_width.saturating_sub(HIGHLIGHT_SYMBOL_WIDTH), 1);
    let width = Layout::horizontal(agent_column_constraints(columns, widths))
        .flex(Flex::Start)
        .spacing(1)
        .split(column_area)[index]
        .width;
    for row in row_data {
        row.prompt = crate::util::truncate_with_ellipsis(&row.prompt, width as usize);
    }
}

fn agent_column_constraints(
    columns: &[TableColumn],
    widths: &AgentColumnWidths,
) -> Vec<Constraint> {
    let last_column = columns.len().saturating_sub(1);
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| match column {
            TableColumn::Number => Constraint::Length(NUMBER_WIDTH),
            TableColumn::Project => Constraint::Length(widths.project),
            TableColumn::Worktree => Constraint::Length(widths.worktree),
            TableColumn::Origin => Constraint::Length(widths.origin),
            TableColumn::Machine => Constraint::Length(widths.machine),
            TableColumn::Git => Constraint::Length(widths.git),
            TableColumn::Pr => Constraint::Length(widths.pr),
            TableColumn::PrTitle if index == last_column => Constraint::Fill(1),
            TableColumn::PrTitle => Constraint::Length(widths.pr_title),
            TableColumn::PrIssues if index == last_column => Constraint::Fill(1),
            TableColumn::PrIssues => Constraint::Length(widths.pr_issues),
            TableColumn::Window => Constraint::Length(4),
            TableColumn::Role => Constraint::Length(widths.role),
            TableColumn::Model => Constraint::Length(widths.model),
            TableColumn::Status => Constraint::Length(widths.status),
            TableColumn::Time => Constraint::Length(widths.time),
            TableColumn::Title if index == last_column => Constraint::Fill(1),
            TableColumn::Title => Constraint::Length(widths.title),
            TableColumn::Prompt if index == last_column => Constraint::Fill(1),
            TableColumn::Prompt => Constraint::Length(widths.prompt),
        })
        .collect()
}

fn build_agent_table(
    columns: &[TableColumn],
    row_data: Vec<AgentRowData>,
    widths: AgentColumnWidths,
    header_state: format::ResourceHeaderState<'_>,
    headings: &[(usize, grouping::Heading)],
    fit: ColumnFit,
) -> Table<'static> {
    let palette = header_state.palette;

    let worktree_header = match fit.hidden {
        0 => "Worktree".to_string(),
        hidden => format!("Worktree +{hidden} hidden"),
    };
    let header_cells: Vec<format::ResourceHeaderCell> = columns
        .iter()
        .map(|column| match column {
            TableColumn::Number => format::ResourceHeaderCell::Plain("#"),
            TableColumn::Project => format::ResourceHeaderCell::Plain("Project"),
            TableColumn::Worktree => format::ResourceHeaderCell::Text(worktree_header.clone()),
            TableColumn::Origin => format::ResourceHeaderCell::Plain("Origin"),
            TableColumn::Machine => format::ResourceHeaderCell::Plain("Machine"),
            TableColumn::Git => format::ResourceHeaderCell::Git,
            TableColumn::Pr => format::ResourceHeaderCell::Pr,
            TableColumn::PrTitle => format::ResourceHeaderCell::Plain("PR Title"),
            TableColumn::PrIssues => format::ResourceHeaderCell::Plain("PR Issues"),
            TableColumn::Window => format::ResourceHeaderCell::Plain("Win"),
            TableColumn::Role => format::ResourceHeaderCell::Plain("Role"),
            TableColumn::Model => format::ResourceHeaderCell::Plain("Model"),
            TableColumn::Status => format::ResourceHeaderCell::Plain("Status"),
            TableColumn::Time => format::ResourceHeaderCell::Plain("Time"),
            TableColumn::Title => format::ResourceHeaderCell::Plain("Title"),
            TableColumn::Prompt => format::ResourceHeaderCell::Plain("Prompt"),
        })
        .collect();

    let row_height = if fit.two_lines { 2 } else { 1 };
    let mut rows: Vec<Row> = row_data
        .into_iter()
        .map(|row_data| {
            let cells: Vec<Cell> = columns
                .iter()
                .map(|column| agent_cell(*column, &row_data, palette, fit))
                .collect();

            let row = Row::new(cells).height(row_height);
            if row_data.is_current {
                row.style(Style::default().bg(palette.current_row_bg))
            } else {
                row
            }
        })
        .collect();

    for (before, _) in headings.iter().rev() {
        rows.insert(*before, Row::new(Vec::<Cell>::new()));
    }

    let constraints = agent_column_constraints(columns, &widths);

    let marker = Line::from(Span::styled("▌ ", Style::default().fg(palette.info)));
    let highlight_symbol = Text::from(vec![marker; row_height.into()]);
    let row_highlight_style = Style::default().bg(palette.highlight_row_bg);

    Table::new(rows, constraints)
        .header(format::resource_table_header(header_state, &header_cells))
        .block(Block::default())
        .row_highlight_style(row_highlight_style)
        .highlight_symbol(highlight_symbol)
}

pub(super) fn is_orchestrator_row(app: &App, agent: &AgentPane) -> bool {
    app.layout.headers.contains(&agent.pane_id) || app.is_orchestrator_pane(&agent.pane_id)
}

pub(super) fn agent_title(agent: &AgentPane, now: u64) -> String {
    let title = clean_pane_title(agent.pane_title.as_deref());
    let title = agent
        .remote
        .as_ref()
        .and_then(|remote| crate::remote::agents::row_title(remote, now, Some(&title)))
        .unwrap_or(title);
    title_or_detail(title, agent)
}

pub(super) fn agent_git_spans(
    app: &App,
    agent: &AgentPane,
    main_checkout: bool,
) -> Vec<(String, Style)> {
    if main_checkout {
        return vec![(
            "main checkout".to_string(),
            Style::default().fg(app.palette.dimmed),
        )];
    }
    match &agent.remote {
        Some(remote) if remote.git.is_none() => Vec::new(),
        Some(remote) => format_git_status(remote.git.as_ref(), app.spinner_frame, &app.palette),
        None => {
            let git_status = app.git_statuses.get(&agent.path);
            format_git_status(git_status, app.spinner_frame, &app.palette)
        }
    }
}

fn recoverable_row(
    app: &App,
    row: usize,
    candidate: &ResurrectCandidate,
    now: u64,
) -> AgentRowData {
    let elapsed = candidate.last_active_ts.map(|ts| now.saturating_sub(ts));
    let duration = elapsed
        .map(|d| app.format_duration(d))
        .unwrap_or_else(|| "-".to_string());
    let status = if app.resurrect_errors.contains_key(&candidate.key) {
        ("! failed", app.palette.danger)
    } else {
        ("↺ crashed", app.palette.warning)
    };
    let filtered_pane_title = candidate
        .pane_title
        .as_deref()
        .filter(|t| !crate::agent_display::is_injected_pane_title(t, &[]));
    let title = [Some(candidate.agent_display.as_str()), filtered_pane_title]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    AgentRowData {
        jump_key: if row < 9 {
            format!("{}", row + 1)
        } else {
            String::new()
        },
        project: candidate.repo_name.clone(),
        worktree_display: candidate.handle.clone(),
        worktree_base: truncate(&candidate.handle, 25),
        worktree_suffix: String::new(),
        codemaxxing_mark: None,
        origin_is_foreman: false,
        origin_repo: None,
        main_checkout: false,
        is_main: false,
        is_current: false,
        machine: match &candidate.target {
            ResurrectTarget::Remote { record } => truncate(&record.remote, 20),
            _ => "local".to_string(),
        },
        git_spans: Vec::new(),
        pr_spans: None,
        pr_number: None,
        pr_title: String::new(),
        pr_issues: String::new(),
        window_index_label: String::new(),
        role: None,
        model: None,
        model_guess: false,
        status_spans: vec![(status.0.to_string(), Style::default().fg(status.1))],
        elapsed,
        duration_line: format::elapsed_time_line(duration, elapsed, &app.palette),
        title,
        prompt: String::new(),
    }
}

fn render_table(f: &mut Frame, app: &mut App, area: Rect) {
    let show_pr_column = app.has_any_github_status();
    let show_check_counts = app.config.dashboard.show_check_counts();
    let show_machine_column = app.agents.iter().any(|agent| agent.remote.is_some());
    let mut columns = expand_columns(
        &app.config.dashboard.agent_columns(),
        show_pr_column,
        show_machine_column,
    );

    let mut window_groups: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (idx, agent) in app.agents.iter().enumerate() {
        let key = (agent.session.clone(), agent.window_name.clone());
        window_groups.entry(key).or_default().push(idx);
    }

    let multi_pane_windows: HashSet<(String, String)> = window_groups
        .iter()
        .filter(|(_, indices)| indices.len() > 1)
        .map(|(key, _)| key.clone())
        .collect();

    let mut window_positions: BTreeMap<(String, String), usize> = BTreeMap::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let mut row_data: Vec<_> = app
        .agents
        .iter()
        .enumerate()
        .map(|(idx, agent)| {
            let key = (agent.session.clone(), agent.window_name.clone());
            let is_multi_pane = multi_pane_windows.contains(&key);

            let pane_suffix = if is_multi_pane {
                let pos = window_positions.entry(key.clone()).or_insert(0);
                *pos += 1;
                format!(" ({})", pos)
            } else {
                String::new()
            };

            let jump_key = if idx < 9 {
                format!("{}", idx + 1)
            } else {
                String::new()
            };

            let project_name = App::extract_project_name(agent);
            let project_codemaxxing = app.is_project_codemaxxing(&agent.path);
            let project = if project_codemaxxing {
                format!("{project_name} ⚡")
            } else {
                project_name
            };
            let (worktree_name, raw_is_main) = app.extract_worktree_name(agent);
            let is_orch = is_orchestrator_row(app, agent);
            let is_main_checkout = app.is_main_checkout(&agent.path) || raw_is_main;
            let is_header = app.layout.headers.contains(&agent.pane_id);
            let codemaxxing_mark = is_header
                .then(|| app.is_orchestrator_codemaxxing(&agent.pane_id))
                .and_then(|own| orchestrator_mark(own, project_codemaxxing));
            let (worktree_name, is_main) = if is_header {
                (agent.window_name.clone(), false)
            } else if app.layout.members.contains(&agent.pane_id) {
                (format!("└ {worktree_name}"), raw_is_main)
            } else {
                (worktree_name, raw_is_main)
            };
            let is_current = app.current_worktree.as_ref().is_some_and(|cwd| {
                if let (Ok(cwd_canonical), Ok(agent_canonical)) =
                    (cwd.canonicalize(), agent.path.canonicalize())
                {
                    cwd_canonical == agent_canonical
                } else {
                    agent.path == *cwd
                }
            });
            let mark = mark_text(codemaxxing_mark);
            let worktree_display = format!("{worktree_name}{pane_suffix}{mark}");
            let worktree_base = truncate(
                &worktree_name,
                25usize
                    .saturating_sub(pane_suffix.chars().count())
                    .saturating_sub(mark.width()),
            );
            let worktree_suffix = pane_suffix;
            let title = agent_title(agent, now);
            let mut status_spans = app.get_status_display(agent);
            if agent.codemaxxing {
                status_spans.push((
                    " ⚡".to_string(),
                    ratatui::style::Style::default().fg(app.palette.warning),
                ));
            }
            let elapsed = app.get_elapsed(agent);
            let duration = elapsed
                .map(|d| app.format_duration(d))
                .unwrap_or_else(|| "-".to_string());
            let duration_line = format::elapsed_time_line(duration, elapsed, &app.palette);

            let main_checkout = is_orch && is_main_checkout;
            let git_spans = agent_git_spans(app, agent, main_checkout);

            let pr = app.get_pr_for_agent(agent);
            let pr_title = pr.map(|pr| pr.title.clone()).unwrap_or_default();
            let pr_issues = format::format_pr_issues(pr);

            let pr_spans = if show_pr_column {
                let checks = app.get_checks_for_agent(agent);
                Some(format_pr_status(
                    pr,
                    checks,
                    show_check_counts,
                    app.spinner_frame,
                    &app.palette,
                ))
            } else {
                None
            };

            let row_meta = app.row_meta.get(&agent.pane_id);
            let origin_is_foreman = row_meta.is_some_and(|meta| meta.origin.is_foreman());
            let origin_repo = row_meta
                .and_then(|meta| meta.origin.repo())
                .map(|repo| truncate(repo, MAX_ORIGIN_REPO_WIDTH));
            let role = row_meta
                .and_then(|meta| meta.role.as_deref())
                .map(|r| truncate(r, MAX_ROLE_WIDTH));
            let model_label = app.model_label(agent);
            let model_guess = model_label.as_ref().is_some_and(|label| label.guess);
            let model = model_label
                .map(|label| crate::util::truncate_with_ellipsis(&label.name, MAX_MODEL_WIDTH));

            AgentRowData {
                jump_key,
                project,
                worktree_display,
                worktree_base,
                worktree_suffix,
                codemaxxing_mark,
                origin_is_foreman,
                origin_repo,
                main_checkout,
                is_main,
                is_current,
                machine: agent.remote.as_ref().map_or_else(
                    || "local".to_string(),
                    |remote| truncate(&remote.at.remote, 20),
                ),
                git_spans,
                pr_spans,
                pr_number: pr.map(|pr| pr.number),
                pr_title,
                pr_issues,
                window_index_label: agent
                    .window_index
                    .map(|index| index.to_string())
                    .unwrap_or_default(),
                role,
                model,
                model_guess,
                status_spans,
                elapsed,
                duration_line,
                title,
                prompt: agent.prompt.clone().unwrap_or_default(),
            }
        })
        .collect();
    row_data.extend(
        app.recoverable
            .iter()
            .enumerate()
            .map(|(index, candidate)| {
                recoverable_row(app, app.agents.len() + index, candidate, now)
            }),
    );

    let project_names: Vec<String> = row_data.iter().map(|r| r.project.clone()).collect();
    let max_project_width = format::calc_column_width(&project_names, 5, 20, 2);

    let worktree_names: Vec<String> = row_data
        .iter()
        .map(|r| r.worktree_display.clone())
        .collect();
    let max_worktree_width = format::calc_column_width(&worktree_names, 8, 25, 1);

    let machines: Vec<String> = row_data.iter().map(|r| r.machine.clone()).collect();
    let max_machine_width = format::calc_column_width(&machines, 7, 20, 1);

    let max_git_width = row_data
        .iter()
        .map(|r| {
            r.git_spans
                .iter()
                .map(|(text, _)| text.chars().count())
                .sum::<usize>()
        })
        .max()
        .unwrap_or(4)
        .clamp(4, 30)
        + 1;

    let git_compact_width = row_data
        .iter()
        .map(|r| {
            if r.main_checkout {
                "main".len()
            } else {
                r.git_spans
                    .iter()
                    .map(|(text, _)| text.chars().count())
                    .sum::<usize>()
            }
        })
        .max()
        .unwrap_or(4)
        .clamp(4, 30)
        + 1;

    let max_pr_width = row_data
        .iter()
        .filter_map(|r| r.pr_spans.as_ref())
        .map(|spans| {
            spans
                .iter()
                .map(|(text, _)| text.chars().count())
                .sum::<usize>()
        })
        .max()
        .unwrap_or(4)
        .clamp(4, 20)
        + 1;

    let pr_titles: Vec<String> = row_data.iter().map(|r| r.pr_title.clone()).collect();
    let max_pr_title_width = format::calc_column_width(&pr_titles, 8, 60, 1);
    let pr_issues: Vec<String> = row_data.iter().map(|r| r.pr_issues.clone()).collect();
    let max_pr_issues_width = format::calc_column_width(&pr_issues, 9, 40, 1);

    let origin_labels: Vec<String> = row_data
        .iter()
        .map(|r| {
            if r.origin_is_foreman {
                match r.origin_repo.as_deref() {
                    Some(repo) if !repo.is_empty() => format!("foreman bot · {repo}"),
                    _ => "foreman bot".to_string(),
                }
            } else {
                "manual".to_string()
            }
        })
        .collect();
    let max_origin_width = format::calc_column_width(&origin_labels, 6, 32, 1);
    let titles: Vec<String> = row_data.iter().map(|r| r.title.clone()).collect();
    let max_title_width = format::calc_column_width(&titles, 5, 60, 1);
    let roles: Vec<String> = row_data
        .iter()
        .map(|r| r.role.clone().unwrap_or_else(|| "-".to_string()))
        .collect();
    let max_role_width = format::calc_column_width(&roles, 4, MAX_ROLE_WIDTH, 1);
    let short_roles: Vec<String> = roles.iter().map(|role| short_role(role)).collect();
    let short_role_width = format::calc_column_width(&short_roles, 4, MAX_SHORT_ROLE_WIDTH, 1);
    let models: Vec<String> = row_data
        .iter()
        .map(|r| r.model.clone().unwrap_or_else(|| "-".to_string()))
        .collect();
    let max_model_width = format::calc_column_width(&models, 5, MAX_MODEL_WIDTH, 1);
    let prompts: Vec<String> = row_data.iter().map(|r| r.prompt.clone()).collect();
    let max_prompt_width = format::calc_column_width(&prompts, 6, 60, 1);

    let mut widths = AgentColumnWidths {
        project: max_project_width,
        worktree: max_worktree_width,
        origin: max_origin_width,
        origin_compact: SHORT_ORIGIN_WIDTH.min(max_origin_width),
        machine: max_machine_width,
        git: max_git_width as u16,
        git_compact: git_compact_width as u16,
        pr: max_pr_width as u16,
        pr_title: max_pr_title_width,
        pr_issues: max_pr_issues_width,
        role: max_role_width,
        role_compact: short_role_width.min(max_role_width),
        model: max_model_width,
        time: TIME_WIDTH,
        title: max_title_width,
        prompt: max_prompt_width,
        status: if app.recoverable.is_empty() {
            STATUS_WIDTH
        } else {
            RECOVERABLE_STATUS_WIDTH
        },
    };
    let row_height = agent_row_height(area.width);
    let mut second_lines = Vec::new();
    let fit = if row_height == 1 {
        fit_columns_to_width(&mut columns, &mut widths, area.width)
    } else {
        second_lines = row_data
            .iter()
            .map(|row| second_line(row, &columns, &app.palette))
            .collect();
        fit_two_line_columns(&mut columns, &mut widths, area.width)
    };
    truncate_worktrees(&mut row_data, widths.worktree);
    truncate_prompts(&mut row_data, &columns, &widths, area.width);

    let table = build_agent_table(
        &columns,
        row_data,
        widths,
        format::ResourceHeaderState {
            palette: &app.palette,
            spinner_frame: app.spinner_frame,
            git_fetching: app
                .is_git_fetching
                .load(std::sync::atomic::Ordering::Relaxed),
            pr_fetching: app.is_pr_fetching(),
        },
        &app.layout.headings,
        fit,
    );

    let selected = app
        .table_state
        .selected()
        .map(|agent| app.layout.display_index(agent));
    let mut offset = app.table_state.offset();
    if let Some(row) = selected
        && row > 0
        && offset >= row
        && app
            .layout
            .agent_at(row - 1, app.total_agent_rows())
            .is_none()
    {
        offset = row - 1;
    }
    let mut view = TableState::default()
        .with_offset(offset)
        .with_selected(selected);
    f.render_stateful_widget(table, area, &mut view);
    *app.table_state.offset_mut() = view.offset();
    let heading_rows = app.layout.heading_rows();
    let lines = RowLines {
        offset: view.offset(),
        row_height,
        headings: &heading_rows,
    };
    render_group_headings(f, app, area, &lines);
    let indent = if columns.contains(&TableColumn::Number) {
        HIGHLIGHT_SYMBOL_WIDTH + NUMBER_WIDTH + 1
    } else {
        HIGHLIGHT_SYMBOL_WIDTH
    };
    render_second_lines(f, app, area, &lines, indent, second_lines);
}

fn render_second_lines(
    f: &mut Frame,
    app: &App,
    area: Rect,
    lines: &RowLines,
    indent: u16,
    second_lines: Vec<Line<'static>>,
) {
    for (agent, second_line) in second_lines.into_iter().enumerate() {
        let below = lines.line_of(app.layout.display_index(agent));
        let Some(row) = below.and_then(|top| table_line(area, top + 1, indent)) else {
            continue;
        };
        let clipped = clip_line(second_line, usize::from(row.width));
        f.render_widget(Paragraph::new(clipped), row);
    }
}

fn clip_line(line: Line<'static>, width: usize) -> Line<'static> {
    if line.width() <= width {
        return line;
    }
    let mut room = width.max(1);
    let mut clipped = Line::default();
    for span in line.spans {
        let length = span.content.chars().count();
        if length >= room {
            let cut = format::truncate(&format!("{}…", span.content), room);
            clipped.push_span(Span::styled(cut, span.style));
            break;
        }
        room -= length;
        clipped.push_span(span);
    }
    clipped
}

fn render_group_headings(f: &mut Frame, app: &App, area: Rect, lines: &RowLines) {
    for (display, (_, heading)) in lines.headings.iter().zip(&app.layout.headings) {
        let line = lines.line_of(*display);
        let Some(row) = line.and_then(|line| table_line(area, line, HIGHLIGHT_SYMBOL_WIDTH)) else {
            continue;
        };
        let style = Style::default().fg(app.palette.dimmed);
        f.render_widget(Paragraph::new(heading.text()).style(style), row);
    }
}

fn table_line(area: Rect, line: usize, indent: u16) -> Option<Rect> {
    let y = usize::from(area.y + TABLE_HEADER_HEIGHT) + line;
    (y < usize::from(area.bottom())).then(|| Rect {
        x: area.x + indent,
        y: y as u16,
        width: area.width.saturating_sub(indent),
        height: 1,
    })
}

fn recoverable_preview(app: &App, candidate: &ResurrectCandidate) -> Text<'static> {
    let agent = match candidate.agent_display.as_str() {
        "" => "-",
        agent => agent,
    };
    let mut lines = vec![Line::from(format!("Agent: {agent}"))];
    if let Some(title) = candidate
        .pane_title
        .as_deref()
        .filter(|t| !crate::agent_display::is_injected_pane_title(t, &[]))
    {
        lines.push(Line::from(format!("Last title: {title}")));
    }
    if let Some(error) = app.resurrect_errors.get(&candidate.key) {
        lines.push(Line::from(Span::styled(
            format!("Resurrect failed: {error}"),
            Style::default().fg(app.palette.danger),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Press u (or Enter) to resurrect · U to resurrect all",
        Style::default().fg(app.palette.dimmed),
    )));
    Text::from(lines)
}

fn render_preview(f: &mut Frame, app: &mut App, area: Rect) {
    let area = render_details(f, app, area);
    let selected_agent = app
        .table_state
        .selected()
        .and_then(|idx| app.agents.get(idx));

    let (title, title_style, border_style) = if app.input_mode {
        let worktree_name = selected_agent
            .map(|a| app.extract_worktree_name(a).0)
            .unwrap_or_default();
        (
            format!(" INPUT: {} ", worktree_name),
            Style::default()
                .fg(app.palette.success)
                .add_modifier(Modifier::BOLD),
            Style::default().fg(app.palette.success),
        )
    } else if let Some(candidate) = app.selected_recoverable() {
        (
            format!(
                " Recoverable: {} / {} ",
                candidate.repo_name, candidate.handle
            ),
            Style::default().fg(app.palette.header),
            Style::default().fg(app.palette.border),
        )
    } else if let Some(agent) = selected_agent {
        let mut worktree_name = app.extract_worktree_name(agent).0;
        if let Some(remote) = &agent.remote {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            if !remote.host.is_empty() {
                worktree_name = format!("{worktree_name} · {}", remote.host);
            }
            if let Some(connectivity) = crate::remote::agents::connectivity(remote, now) {
                worktree_name = format!("{worktree_name} · {connectivity}");
            }
        }
        (
            format!(" Preview: {} ", worktree_name),
            Style::default().fg(app.palette.header),
            Style::default().fg(app.palette.border),
        )
    } else {
        (
            " Preview ".to_string(),
            Style::default().fg(app.palette.header),
            Style::default().fg(app.palette.border),
        )
    };

    let mut block = Block::bordered()
        .title(title)
        .title_style(title_style)
        .border_style(border_style);

    if let Some(agent) = selected_agent
        && let Some(pr) = app.get_pr_for_agent(agent)
    {
        let detail_spans = format::format_pr_details(pr, app.spinner_frame, &app.palette);
        if !detail_spans.is_empty() {
            let mut title_spans = vec![Span::raw(" ")];
            title_spans.extend(detail_spans);
            title_spans.push(Span::raw(" "));
            block = block.title_top(Line::from(title_spans).right_aligned());
        }
    }

    let inner_area = block.inner(area);

    app.preview_height = inner_area.height;

    let text = match (&app.preview, selected_agent) {
        (Some(preview), Some(_)) => {
            let trimmed = preview.trim_end();
            if trimmed.is_empty() {
                Text::raw("(empty output)")
            } else {
                trimmed
                    .into_text()
                    .unwrap_or_else(|_| Text::raw(super::super::ansi::strip_ansi_escapes(trimmed)))
            }
        }
        (None, Some(_)) => Text::raw("(pane not available)"),
        (_, None) => app.selected_recoverable().map_or_else(
            || Text::raw("(no agent selected)"),
            |candidate| recoverable_preview(app, candidate),
        ),
    };

    app.preview_line_count = render_preview_text(f, area, block, text, &mut app.preview_scroll);
}

pub(super) fn render_preview_text(
    f: &mut Frame,
    area: Rect,
    block: Block,
    text: Text,
    manual_scroll: &mut Option<u16>,
) -> u16 {
    let inner = block.inner(area);
    let mut rows: Vec<Line> = text
        .lines
        .iter()
        .flat_map(|line| wrap_line(line, inner.width.into()))
        .collect();
    rows.drain(..rows.len().saturating_sub(u16::MAX.into()));
    let line_count = rows.len() as u16;

    let max_scroll = line_count.saturating_sub(inner.height);
    *manual_scroll = manual_scroll.filter(|&scroll| scroll < max_scroll);
    let scroll_offset = manual_scroll.unwrap_or(max_scroll);

    let paragraph = Paragraph::new(rows).block(block).scroll((scroll_offset, 0));

    f.render_widget(paragraph, area);
    line_count
}

pub(super) fn wrap_line(line: &Line, width: usize) -> Vec<Line<'static>> {
    let mut cells: Vec<StyledGrapheme> = line.styled_graphemes(Style::default()).collect();
    let content = cells
        .iter()
        .rposition(|cell| cell.symbol != " ")
        .map_or(0, |last| last + 1);
    let overflow = columns(&cells[..content]).saturating_sub(width);
    if overflow == 0 {
        return vec![to_line(&cells[..fitting(&cells, width)])];
    }
    cells.truncate(content);
    if shrink_runs(&mut cells, width, overflow) {
        return vec![to_line(&cells)];
    }
    if cells.iter().all(is_drawing) {
        return vec![cut_drawing(&cells, width)];
    }
    word_wrap(&cells, width)
}

fn columns(cells: &[StyledGrapheme]) -> usize {
    cells.iter().map(|cell| cell.symbol.width()).sum()
}

fn fitting(cells: &[StyledGrapheme], width: usize) -> usize {
    cells
        .iter()
        .scan(0, |used, cell| {
            *used += cell.symbol.width();
            Some(*used)
        })
        .take_while(|&used| used <= width)
        .count()
}

fn filler_run(symbol: &str) -> Option<usize> {
    match symbol {
        " " => Some(4),
        "─" | "━" | "═" | "╌" | "╍" | "┄" | "┅" | "┈" | "┉" => Some(2),
        _ => None,
    }
}

fn shrink_runs(cells: &mut Vec<StyledGrapheme>, width: usize, overflow: usize) -> bool {
    let mut runs: Vec<Range<usize>> = cells
        .chunk_by(|a, b| a.symbol == b.symbol)
        .scan(0, |start, run| {
            let range = *start..*start + run.len();
            *start = range.end;
            Some(range)
        })
        .filter(|run| !is_indentation(cells, run, width))
        .filter(|run| filler_run(cells[run.start].symbol).is_some_and(|min| run.len() >= min))
        .collect();
    if runs.iter().map(|run| run.len() - 1).sum::<usize>() < overflow {
        return false;
    }
    runs.sort_by_key(|run| Reverse(run.len()));
    let mut remaining = overflow;
    let mut cuts: Vec<Range<usize>> = runs
        .iter()
        .map(|run| {
            let cut = remaining.min(run.len() - 1);
            remaining -= cut;
            run.end - cut..run.end
        })
        .collect();
    cuts.sort_by_key(|cut| Reverse(cut.start));
    for cut in cuts {
        cells.drain(cut);
    }
    true
}

fn is_indentation(cells: &[StyledGrapheme], run: &Range<usize>, width: usize) -> bool {
    run.start == 0 && cells[run.start].symbol == " " && run.len() <= width / 2
}

fn is_drawing(cell: &StyledGrapheme) -> bool {
    cell.symbol == " "
        || cell
            .symbol
            .starts_with(|c| ('\u{2500}'..='\u{259f}').contains(&c))
}

fn cut_drawing(cells: &[StyledGrapheme], width: usize) -> Line<'static> {
    let mut row = cells[..width.saturating_sub(1).min(cells.len())].to_vec();
    row.extend(cells.last().cloned());
    to_line(&row)
}

fn word_wrap(cells: &[StyledGrapheme], width: usize) -> Vec<Line<'static>> {
    let leading = cells.iter().take_while(|cell| cell.symbol == " ").count();
    let indent = &cells[..leading.min(width / 2)];
    let mut rest = cells;
    let mut prefix: &[StyledGrapheme] = &[];
    std::iter::from_fn(|| {
        if rest.is_empty() {
            return None;
        }
        let (row, tail) = rest.split_at(row_end(rest, width.saturating_sub(prefix.len())));
        let line = to_line(&[prefix, row].concat());
        let spaces = tail.iter().take_while(|cell| cell.symbol == " ").count();
        rest = &tail[spaces..];
        prefix = indent;
        Some(line)
    })
    .collect()
}

fn row_end(cells: &[StyledGrapheme], width: usize) -> usize {
    let fit = fitting(cells, width).max(1);
    if fit >= cells.len() {
        return cells.len();
    }
    let first_word = cells
        .iter()
        .position(|cell| cell.symbol != " ")
        .unwrap_or(0);
    cells[..=fit]
        .iter()
        .rposition(|cell| cell.symbol == " ")
        .filter(|&space| space > first_word)
        .unwrap_or(fit)
}

fn to_line(cells: &[StyledGrapheme]) -> Line<'static> {
    let mut line = Line::default();
    for cell in cells {
        match line.spans.last_mut() {
            Some(span) if span.style == cell.style => {
                span.content.to_mut().push_str(cell.symbol);
            }
            _ => line.push_span(Span::styled(cell.symbol.to_owned(), cell.style)),
        }
    }
    line
}

fn render_footer_filter_mode<'a>(app: &'a App, filter_text: &'a str) -> Paragraph<'a> {
    Paragraph::new(Line::from(vec![
        Span::styled(
            "  /",
            Style::default()
                .fg(app.palette.keycap)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(filter_text),
        Span::styled("_", Style::default().fg(app.palette.keycap)),
        Span::raw("  "),
        Span::styled("Enter", Style::default().fg(app.palette.dimmed)),
        Span::raw(" accept  "),
        Span::styled("Esc", Style::default().fg(app.palette.dimmed)),
        Span::raw(" clear"),
    ]))
}

fn render_footer_filter<'a>(app: &'a App) -> Paragraph<'a> {
    render_footer_filter_mode(app, app.filter_text.as_str())
}

pub(super) fn render_footer_input<'a>(app: &'a App) -> Paragraph<'a> {
    Paragraph::new(Line::from(vec![
        Span::styled(
            "  INPUT MODE",
            Style::default()
                .fg(app.palette.success)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" \u{2014} type to send keys to agent  "),
        Span::styled(
            app.input_exit_key().to_string(),
            Style::default().fg(app.palette.keycap),
        ),
        Span::raw(" exit"),
    ]))
}

pub(super) fn footer_cmd(k: &str, l: &str, dimmed: Style, bold_text: Style) -> Vec<Span<'static>> {
    vec![
        Span::styled(k.to_string(), dimmed),
        Span::styled(format!(" {l}"), bold_text),
    ]
}

fn footer_toggle(
    k: &str,
    l: &str,
    v: &str,
    active: bool,
    dimmed: Style,
    bold_text: Style,
    active_style: Style,
) -> Vec<Span<'static>> {
    vec![
        Span::styled(k.to_string(), dimmed),
        Span::styled(format!(" {l} "), bold_text),
        Span::styled(format!("({v})"), if active { active_style } else { dimmed }),
    ]
}

fn footer_web(app: &App, dimmed: Style, bold_text: Style) -> Vec<Span<'static>> {
    let state = if app.web_running { "on" } else { "off" };
    let active_style = Style::default().fg(app.palette.success);
    footer_toggle(
        "W",
        "Web",
        state,
        app.web_running,
        dimmed,
        bold_text,
        active_style,
    )
}

pub(super) fn footer_pipe(pipe_style: Style) -> Span<'static> {
    Span::styled(" \u{2502} ", pipe_style)
}

fn render_right_help(f: &mut Frame, area: Rect, dimmed: Style, bold_text: Style) {
    let right = Line::from(vec![
        Span::styled("?", dimmed),
        Span::styled(" Help ", bold_text),
    ]);
    let cols = Layout::horizontal([Constraint::Fill(1), Constraint::Length(FOOTER_HELP_WIDTH)])
        .split(area);
    f.render_widget(Paragraph::new(right), cols[1]);
}

fn remote_tip_line(p: &ThemePalette) -> Line<'static> {
    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
    let mut spans = vec![
        Span::styled("New: ", Style::default().fg(p.header)),
        Span::styled("remote servers", Style::default().fg(p.accent)),
        Span::raw("  "),
    ];
    spans.extend(footer_cmd("g", "Guide", dimmed, bold_text));
    spans.push(Span::raw("  "));
    spans.extend(footer_cmd("x", "Hide", dimmed, bold_text));
    spans.push(footer_pipe(Style::default().fg(p.border)));
    Line::from(spans)
}

pub(super) fn render_pinned_footer(
    f: &mut Frame,
    area: Rect,
    items: &[Vec<Span<'static>>],
    dimmed: Style,
    bold_text: Style,
    pipe_style: Style,
) {
    let mut s: Vec<Span<'static>> = vec![Span::raw("  ")];
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            s.push(footer_pipe(pipe_style));
        }
        s.extend(item.iter().cloned());
    }

    let cols = Layout::horizontal([Constraint::Fill(1), Constraint::Length(FOOTER_HELP_WIDTH)])
        .split(area);
    f.render_widget(Paragraph::new(Line::from(s)), cols[0]);
    render_right_help(f, area, dimmed, bold_text);
}

fn render_agent_footer(
    f: &mut Frame,
    area: Rect,
    items: Vec<Vec<Span<'static>>>,
    with_tip: bool,
    commands: usize,
    p: &ThemePalette,
) -> bool {
    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
    let pipe_style = Style::default().fg(p.border);

    let widths: Vec<u16> = items
        .iter()
        .map(|item| item.iter().map(Span::width).sum::<usize>() as u16)
        .collect();
    let Some(layout) = with_tip
        .then(|| remote_tip_footer(area, &widths, commands))
        .flatten()
    else {
        render_pinned_footer(f, area, &items, dimmed, bold_text, pipe_style);
        return false;
    };
    let kept: Vec<_> = items
        .into_iter()
        .zip(&layout.keep)
        .filter_map(|(item, keep)| keep.then_some(item))
        .collect();
    render_pinned_footer(f, area, &kept, dimmed, bold_text, pipe_style);
    f.render_widget(Paragraph::new(remote_tip_line(p)), layout.tip);
    true
}

fn agent_footer_spans(hints: Vec<AgentFooterHint>, p: &ThemePalette) -> Vec<Vec<Span<'static>>> {
    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);

    hints
        .into_iter()
        .map(|hint| match hint.toggle {
            Some((active, tone)) => {
                let state = if active { "on" } else { "off" };
                let active_style = match tone {
                    FooterToggleTone::Warning => Style::default().fg(p.warning),
                    FooterToggleTone::Success => Style::default().fg(p.success),
                };
                footer_toggle(
                    hint.key,
                    &hint.label,
                    state,
                    active,
                    dimmed,
                    bold_text,
                    active_style,
                )
            }
            None => footer_cmd(hint.key, &hint.label, dimmed, bold_text),
        })
        .collect()
}

fn render_footer_normal(f: &mut Frame, app: &App, area: Rect) -> bool {
    let hints = agent_footer_hints(app);
    let commands = agent_footer_command_count(&hints);
    let tip = app.show_remote_tip && app.selected_recoverable().is_none();
    let items = agent_footer_spans(hints, &app.palette);
    render_agent_footer(f, area, items, tip, commands, &app.palette)
}

fn render_worktree_footer_filter<'a>(app: &'a App) -> Paragraph<'a> {
    render_footer_filter_mode(app, app.worktree_filter_text.as_str())
}

fn render_worktree_footer_normal(f: &mut Frame, app: &App, area: Rect) {
    let p = &app.palette;

    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
    let pipe_style = Style::default().fg(p.border);

    let (codemaxxing, codemaxxing_on) = app.selected_codemaxxing_switch();
    let codemaxxing_state = if codemaxxing_on { "on" } else { "off" };
    let codemaxxing_style = Style::default().fg(p.warning);

    let mut items: Vec<Vec<Span<'static>>> = vec![
        footer_cmd("a", "Add", dimmed, bold_text),
        footer_cmd("r", "Remove", dimmed, bold_text),
        footer_cmd("R", "Sweep", dimmed, bold_text),
        footer_cmd("c", "Close", dimmed, bold_text),
        footer_cmd("o", "PR", dimmed, bold_text),
        footer_toggle(
            "C",
            codemaxxing,
            codemaxxing_state,
            codemaxxing_on,
            dimmed,
            bold_text,
            codemaxxing_style,
        ),
        footer_web(app, dimmed, bold_text),
        footer_cmd("p", "Project", dimmed, bold_text),
    ];
    if !app.worktree_filter_text.is_empty() {
        items.push(footer_cmd(
            "/",
            &app.worktree_filter_text,
            dimmed,
            bold_text,
        ));
    }
    let next_tab = app.next_tab_from(DashboardTab::Worktrees).label();
    items.push(footer_cmd("Tab", next_tab, dimmed, bold_text));
    items.push(footer_cmd("q", "Quit", dimmed, bold_text));

    render_pinned_footer(f, area, &items, dimmed, bold_text, pipe_style);
}

fn render_chat_footer(f: &mut Frame, app: &App, area: Rect) {
    if app.input_mode {
        f.render_widget(render_footer_input(app), area);
        return;
    }
    let p = &app.palette;
    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
    let pipe_style = Style::default().fg(p.border);
    let next_tab = app.next_tab_from(DashboardTab::Chat).label();
    let items: Vec<_> = chat_footer_hints(&app.chat.view, next_tab, app.web_running, area.width)
        .into_iter()
        .map(|hint| match hint.action {
            Action::ToggleWebPanel => footer_web(app, dimmed, bold_text),
            _ => footer_cmd(hint.key, &hint.label, dimmed, bold_text),
        })
        .collect();
    render_pinned_footer(f, area, &items, dimmed, bold_text, pipe_style);
}

fn render_usage_footer_normal(f: &mut Frame, app: &App, area: Rect) {
    let p = &app.palette;
    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
    let pipe_style = Style::default().fg(p.border);

    let next_tab = app.next_tab_from(DashboardTab::Usage).label();
    let items = vec![
        footer_cmd("j/k", "Scroll", dimmed, bold_text),
        footer_cmd("PgUp/PgDn", "Page", dimmed, bold_text),
        footer_cmd("r", "Refresh", dimmed, bold_text),
        footer_web(app, dimmed, bold_text),
        footer_cmd("Tab", next_tab, dimmed, bold_text),
        footer_cmd("q", "Quit", dimmed, bold_text),
    ];

    render_pinned_footer(f, area, &items, dimmed, bold_text, pipe_style);
}

fn render_costs_footer_normal(f: &mut Frame, app: &App, area: Rect) {
    let p = &app.palette;
    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
    let pipe_style = Style::default().fg(p.border);
    let items = vec![
        footer_cmd("PgUp/PgDn", "Detail", dimmed, bold_text),
        footer_cmd("g", "Group", dimmed, bold_text),
        footer_cmd("w", "Window", dimmed, bold_text),
        footer_cmd("r", "Refresh", dimmed, bold_text),
        footer_web(app, dimmed, bold_text),
        footer_cmd(
            "Tab",
            app.next_tab_from(DashboardTab::Costs).label(),
            dimmed,
            bold_text,
        ),
        footer_cmd("q", "Quit", dimmed, bold_text),
    ];
    render_pinned_footer(f, area, &items, dimmed, bold_text, pipe_style);
}
#[cfg(test)]
mod tests {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::widgets::TableState;

    use super::*;
    use crate::command::dashboard::mouse::handle_mouse_event;
    use crate::config::{ThemeConfig, ThemeMode};

    fn pane(status: Option<AgentStatus>, reason: Option<&str>) -> AgentPane {
        AgentPane {
            name: None,
            parent: None,
            label: None,
            codemaxxing: false,
            session: String::new(),
            window_name: "w".to_string(),
            pane_id: "%1".to_string(),
            window_id: String::new(),
            window_index: None,
            path: std::path::PathBuf::from("/tmp"),
            pane_title: Some("title".to_string()),
            status,
            status_ts: None,
            activity_ts: None,
            updated_ts: None,
            window_cmd: None,
            agent_command: None,
            agent_kind: Some("claude".to_string()),
            prompt: None,
            waiting_reason: reason.map(str::to_string),
            remote: None,
        }
    }

    fn render_preview_rows(
        ansi: &str,
        width: u16,
        height: u16,
        scroll: &mut Option<u16>,
    ) -> (u16, Vec<String>, ratatui::buffer::Buffer) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut line_count = 0;
        terminal
            .draw(|f| {
                let text = ansi.into_text().unwrap();
                line_count = render_preview_text(f, f.area(), Block::bordered(), text, scroll);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let rows = (1..height - 1)
            .map(|y| (1..width - 1).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        (line_count, rows, buffer)
    }

    #[test]
    fn preview_wraps_long_words_keeping_indent_and_styles() {
        let (count, rows, buffer) =
            render_preview_rows("  abcdefgh\x1b[31mijklmnop\x1b[0m\nend", 12, 6, &mut None);

        assert_eq!(count, 3);
        assert_eq!(rows[0], "  abcdefgh");
        assert_eq!(rows[1], "  ijklmnop");
        assert_eq!(rows[2], "end       ");
        assert_eq!(buffer[(3, 2)].fg, ratatui::style::Color::Red);
    }

    #[test]
    fn preview_wraps_at_word_boundaries_with_a_hanging_indent() {
        let (count, rows, _) = render_preview_rows("  one two three four", 12, 6, &mut None);

        assert_eq!(count, 3);
        assert_eq!(rows[..3], ["  one two ", "  three   ", "  four    "]);
    }

    #[test]
    fn preview_keeps_a_row_with_only_trailing_overflow_on_one_row() {
        let (count, rows, _) = render_preview_rows("ab cd          ", 12, 3, &mut None);

        assert_eq!(count, 1);
        assert_eq!(rows, ["ab cd     "]);
    }

    #[test]
    fn preview_shortens_rules_and_box_borders_to_fit() {
        let input = format!(
            "{rule}\n╭{rule}╮\n── title {rule}\n┌{cells}┐",
            rule = "─".repeat(30),
            cells = "─┬".repeat(15),
        );

        let (count, rows, _) = render_preview_rows(&input, 12, 6, &mut None);

        assert_eq!(count, 4);
        assert_eq!(
            rows,
            ["──────────", "╭────────╮", "── title ─", "┌─┬─┬─┬─┬┐"]
        );
    }

    #[test]
    fn preview_shrinks_padding_to_keep_the_right_side_visible() {
        let input = "  ab           \x1b[31mright\x1b[0m";

        let (count, rows, buffer) = render_preview_rows(input, 14, 3, &mut None);

        assert_eq!(count, 1);
        assert_eq!(rows, ["  ab   right"]);
        assert_eq!(buffer[(8, 1)].fg, ratatui::style::Color::Red);
    }

    #[test]
    fn preview_shrinks_padding_of_a_right_aligned_row() {
        let input = format!("{}right", " ".repeat(30));

        let (count, rows, _) = render_preview_rows(&input, 14, 3, &mut None);

        assert_eq!(count, 1);
        assert_eq!(rows, ["       right"]);
    }

    #[test]
    fn preview_wraps_wide_characters_by_display_width() {
        let (count, _, buffer) = render_preview_rows("ab漢字漢", 7, 5, &mut None);

        assert_eq!(count, 2);
        assert_eq!(buffer[(3, 1)].symbol(), "漢");
        assert_eq!(buffer[(1, 2)].symbol(), "字");
        assert_eq!(buffer[(3, 2)].symbol(), "漢");
    }

    #[test]
    fn preview_auto_scroll_shows_the_last_wrapped_row() {
        let input = format!("{}\n> typed text TAIL", "x".repeat(40));

        let (count, rows, _) = render_preview_rows(&input, 12, 4, &mut None);

        assert_eq!(count, 6);
        assert_eq!(rows, ["> typed   ", "text TAIL "]);
    }

    #[test]
    fn preview_follows_the_output_again_when_scrolled_past_the_wrapped_rows() {
        let mut scroll = Some(40);

        let (_, rows, _) = render_preview_rows("one\ntwo\nthree", 12, 4, &mut scroll);

        assert_eq!(rows, ["two       ", "three     "]);
        assert_eq!(scroll, None);
    }

    #[test]
    fn preview_keeps_a_scroll_position_above_the_last_page() {
        let mut scroll = Some(0);

        let (_, rows, _) = render_preview_rows("one\ntwo\nthree", 12, 4, &mut scroll);

        assert_eq!(rows, ["one       ", "two       "]);
        assert_eq!(scroll, Some(0));
    }

    #[test]
    fn preview_keeps_the_newest_rows_when_the_count_exceeds_u16() {
        let input = format!("{}END", "x".repeat(usize::from(u16::MAX) + 10));

        let (count, rows, _) = render_preview_rows(&input, 3, 5, &mut None);

        assert_eq!(count, u16::MAX);
        assert_eq!(rows, ["E", "N", "D"]);
    }

    #[test]
    fn turn_end_detail_replaces_the_title_only_for_actionable_statuses() {
        let waiting = pane(Some(AgentStatus::Waiting), Some("ship it?"));
        assert_eq!(title_or_detail("t".into(), &waiting), "ship it?");
        let check = pane(Some(AgentStatus::Check), Some("Usage limit reached"));
        assert_eq!(title_or_detail("t".into(), &check), "Usage limit reached");
        let done = pane(Some(AgentStatus::Done), Some("ship it?"));
        assert_eq!(title_or_detail("t".into(), &done), "t");
        let dialog = pane(Some(AgentStatus::Waiting), None);
        assert_eq!(title_or_detail("t".into(), &dialog), "t");
    }

    fn palette() -> ThemePalette {
        ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark)
    }

    fn row(palette: &ThemePalette) -> AgentRowData {
        AgentRowData {
            jump_key: "1".to_string(),
            project: "proj".to_string(),
            worktree_display: "wt".to_string(),
            worktree_base: "wt".to_string(),
            worktree_suffix: String::new(),
            codemaxxing_mark: None,
            origin_is_foreman: true,
            main_checkout: false,
            model_guess: false,
            elapsed: Some(42),
            origin_repo: Some("workmux".to_string()),
            is_main: false,
            is_current: false,
            machine: "devbox".to_string(),
            git_spans: vec![("+1".to_string(), Style::default())],
            pr_number: Some(7),
            pr_spans: Some(vec![("#7".to_string(), Style::default())]),
            pr_title: "fix the dashboard".to_string(),
            pr_issues: "#308 #270".to_string(),
            window_index_label: "3".to_string(),
            role: Some("developer".to_string()),
            model: Some("sonnet".to_string()),
            status_spans: vec![("work".to_string(), Style::default())],
            duration_line: format::elapsed_time_line("00:42".to_string(), Some(42), palette),
            title: "the title".to_string(),
            prompt: String::new(),
        }
    }

    fn render_header_row(
        width: u16,
        active: DashboardTab,
        has_worktrees: bool,
        has_usage: bool,
        has_costs: bool,
    ) -> String {
        let palette = palette();
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|f| {
                let spans = tab_header_spans(
                    active,
                    "Bots".to_string(),
                    has_worktrees,
                    has_usage,
                    has_costs,
                    false,
                    &palette,
                );
                f.render_widget(Paragraph::new(Line::from(spans)), f.area());
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..width).map(|x| buffer[(x, 0)].symbol()).collect()
    }

    #[test]
    fn tab_header_omits_worktrees_when_hidden() {
        let hidden = render_header_row(60, DashboardTab::Agents, false, false, false);
        assert_eq!(
            hidden,
            format!("  Agents \u{2502} Graph \u{2502} Bots{:37}", "")
        );
        let with_usage = render_header_row(60, DashboardTab::Agents, false, true, false);
        assert_eq!(
            with_usage,
            format!(
                "  Agents \u{2502} Graph \u{2502} Bots \u{2502} Usage{:29}",
                ""
            )
        );
    }

    #[test]
    fn tab_header_renders_only_tabs_with_and_without_usage() {
        let without = render_header_row(60, DashboardTab::Agents, true, false, false);
        assert_eq!(
            without,
            format!(
                "  Agents \u{2502} Graph \u{2502} Bots \u{2502} Worktrees{:25}",
                ""
            )
        );

        let with = render_header_row(60, DashboardTab::Usage, true, true, false);
        assert_eq!(
            with,
            format!(
                "  Agents \u{2502} Graph \u{2502} Bots \u{2502} Worktrees \u{2502} Usage{:17}",
                ""
            )
        );

        let with_costs = render_header_row(60, DashboardTab::Costs, true, true, true);
        assert_eq!(
            with_costs,
            format!(
                "  Agents \u{2502} Graph \u{2502} Bots \u{2502} Worktrees \u{2502} Usage \u{2502} Costs{:9}",
                ""
            )
        );

        let costs_only = render_header_row(60, DashboardTab::Costs, true, false, true);
        assert_eq!(
            costs_only,
            format!(
                "  Agents \u{2502} Graph \u{2502} Bots \u{2502} Worktrees \u{2502} Costs{:17}",
                ""
            )
        );
    }

    #[test]
    fn usage_view_renders_output_error_banner_and_scroll() {
        let palette = palette();
        let mut usage = UsageState::default();
        usage.apply_result(Ok(
            "\x1b[32mLine 1\x1b[0m\nLine 2\nLine 3\nLine 4\nLine 5".to_string()
        ));
        usage.apply_result(Err("timed out after 10s".to_string()));
        usage.scroll = 1;

        let mut terminal = Terminal::new(TestBackend::new(60, 6)).unwrap();
        terminal
            .draw(|f| render_usage_view(f, &mut usage, "toktop quota", 0, 80, &palette, f.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let rendered: Vec<String> = (0..6)
            .map(|y| (0..60).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();

        assert!(rendered[0].contains("Usage"), "{rendered:?}");
        assert!(rendered[0].contains("updated"), "{rendered:?}");
        assert!(
            rendered[1].contains("Last refresh failed: timed out after 10s"),
            "{rendered:?}"
        );
        assert!(rendered[2].contains("Line 2"), "{rendered:?}");
        assert!(rendered[3].contains("Line 3"), "{rendered:?}");
        assert!(rendered[4].contains("Line 4"), "{rendered:?}");
        assert!(rendered[5].contains("2-4/5"), "{rendered:?}");
    }

    #[test]
    fn usage_view_draws_native_gauges_and_scrolls() {
        let palette = palette();
        let mut usage = UsageState::default();
        usage.apply_quota(crate::command::dashboard::app::quota::parse_quota_report(
            include_str!("../testdata/quota.json"),
        ));
        usage.scroll = usize::MAX;

        let mut terminal = Terminal::new(TestBackend::new(60, 7)).unwrap();
        terminal
            .draw(|f| render_usage_view(f, &mut usage, TOKTOP_LABEL, 0, 80, &palette, f.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let rendered: Vec<String> = (0..7)
            .map(|y| (0..60).map(|x| buffer[(x, y)].symbol()).collect())
            .collect();
        let text = rendered.join("\n");

        assert!(text.contains("toktop quota"), "{text}");
        assert!(text.contains("monthly"), "{text}");
        assert!(text.contains("disabled"), "{text}");
        assert!(usage.scroll > 0 && usage.scroll == usage.max_scroll());
    }

    fn render_line(columns: &[TableColumn], line: u16) -> String {
        let palette = palette();
        let table = build_agent_table(
            columns,
            vec![row(&palette)],
            AgentColumnWidths {
                project: 8,
                worktree: 9,
                origin: 22,
                origin_compact: 8,
                machine: 8,
                git: 6,
                git_compact: 5,
                pr: 5,
                pr_title: 20,
                pr_issues: 12,
                role: 10,
                role_compact: 5,
                model: 8,
                time: TIME_WIDTH,
                title: 12,
                prompt: 6,
                status: STATUS_WIDTH,
            },
            format::ResourceHeaderState {
                palette: &palette,
                spinner_frame: 0,
                git_fetching: false,
                pr_fetching: false,
            },
            &[],
            ColumnFit::default(),
        );

        let width = 120u16;
        let mut terminal = Terminal::new(TestBackend::new(width, 4)).unwrap();
        terminal
            .draw(|f| f.render_stateful_widget(table, f.area(), &mut TableState::default()))
            .unwrap();

        let buffer = terminal.backend().buffer();
        (0..width)
            .map(|x| buffer[(x, line)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    fn render_agents_footer(width: u16, tip: bool) -> (String, bool) {
        render_agents_footer_with_codemaxxing(width, tip, false)
    }

    fn render_agents_footer_with_codemaxxing(
        width: u16,
        tip: bool,
        codemaxxing: bool,
    ) -> (String, bool) {
        let p = palette();
        let dimmed = Style::default().fg(p.dimmed);
        let bold = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
        let warning = Style::default().fg(p.warning);
        let items = vec![
            footer_cmd("i", "Input", dimmed, bold),
            footer_cmd("d", "Diff", dimmed, bold),
            footer_cmd("o", "PR", dimmed, bold),
            footer_cmd("n", "Orchestrator", dimmed, bold),
            footer_toggle(
                "C",
                "Codemaxxing",
                if codemaxxing { "on" } else { "off" },
                codemaxxing,
                dimmed,
                bold,
                warning,
            ),
            footer_toggle("W", "Web", "off", false, dimmed, bold, dimmed),
            footer_cmd("X", "Kill", dimmed, bold),
            footer_cmd("Tab", "Worktrees", dimmed, bold),
            footer_cmd("q", "Quit", dimmed, bold),
        ];
        let mut drawn = false;
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|f| drawn = render_agent_footer(f, f.area(), items, tip, 7, &p))
            .unwrap();
        let buffer = terminal.backend().buffer();
        ((0..width).map(|x| buffer[(x, 0)].symbol()).collect(), drawn)
    }

    #[test]
    fn agents_footer_shows_codemaxxing_toggle_and_no_scope() {
        let (off_line, _) = render_agents_footer_with_codemaxxing(190, false, false);
        assert!(off_line.contains("C Codemaxxing (off)"), "{off_line:?}");
        assert!(!off_line.contains("Scope"), "{off_line:?}");
        assert!(!off_line.contains("Stale"), "{off_line:?}");
        assert!(off_line.contains("X Kill"), "{off_line:?}");
        assert!(!off_line.contains("Select"), "{off_line:?}");
        assert!(!off_line.contains("Sort"), "{off_line:?}");

        let (on_line, _) = render_agents_footer_with_codemaxxing(190, false, true);
        assert!(on_line.contains("C Codemaxxing (on)"), "{on_line:?}");
    }

    #[test]
    fn agent_footer_spans_match_hint_text_with_approve_and_merge() {
        use super::super::super::layout::{AgentFooterState, agent_footer_hints_for};

        let hints = agent_footer_hints_for(AgentFooterState {
            can_approve: true,
            can_merge: true,
            codemaxxing: ("Project codemaxxing", true),
            web_running: true,
            filter_text: "auth",
            next_tab: Some("Worktrees"),
            selected_recoverable: false,
            recoverable_count: 0,
        });
        let expected: Vec<String> = hints.iter().map(|h| h.text()).collect();
        let rendered: Vec<String> = agent_footer_spans(hints, &palette())
            .into_iter()
            .map(|spans| spans.into_iter().map(|s| s.content).collect())
            .collect();
        assert_eq!(rendered, expected);
    }

    #[test]
    fn remote_tip_columns_match_its_text() {
        use super::super::super::layout::{
            REMOTE_TIP_GUIDE_COLUMNS, REMOTE_TIP_HIDE_COLUMNS, REMOTE_TIP_WIDTH,
        };
        let line = remote_tip_line(&palette());
        assert_eq!(line.width() as u16, REMOTE_TIP_WIDTH);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        let columns = |range: std::ops::Range<u16>| {
            text.chars()
                .skip(range.start as usize)
                .take(range.len())
                .collect::<String>()
        };
        assert_eq!(columns(REMOTE_TIP_GUIDE_COLUMNS), "remote servers  g Guide");
        assert_eq!(columns(REMOTE_TIP_HIDE_COLUMNS), "x Hide");
    }

    const TIP: &str = "New: remote servers  g Guide  x Hide │ ? Help ";

    #[test]
    fn remote_tip_renders_between_hints_and_help() {
        let (line, drawn) = render_agents_footer(200, true);
        assert!(drawn);
        assert!(
            line.contains("W Web (off) │ X Kill │ Tab Worktrees │ q Quit"),
            "{line:?}"
        );
        assert!(line.ends_with(TIP), "{line:?}");
    }

    #[test]
    fn remote_tip_replaces_low_priority_hints_at_ordinary_widths() {
        let (line, drawn) = render_agents_footer(120, true);
        assert!(drawn);
        assert!(
            line.starts_with(
                "  i Input │ d Diff │ o PR │ n Orchestrator │ Tab Worktrees │ q Quit "
            ),
            "{line:?}"
        );
        assert!(!line.contains("Codemaxxing"), "{line:?}");
        assert!(line.ends_with(TIP), "{line:?}");

        let (line, drawn) = render_agents_footer(80, true);
        assert!(drawn);
        assert_eq!(line, format!("  Tab Worktrees │ q Quit{:10}{TIP}", ""));
    }

    #[test]
    fn very_narrow_footers_omit_the_tip_and_keep_their_hints() {
        let (line, drawn) = render_agents_footer(50, true);
        assert!(!drawn);
        assert!(!line.contains("remote servers"), "{line:?}");
        assert!(line.starts_with("  i Input │ d Diff"), "{line:?}");
        assert_eq!(line, render_agents_footer(50, false).0);
    }

    #[test]
    fn footer_without_the_tip_is_unchanged() {
        let (line, drawn) = render_agents_footer(170, false);
        assert!(!drawn);
        assert!(!line.contains("remote servers"), "{line:?}");
        assert!(
            line.contains("W Web (off) │ X Kill │ Tab Worktrees │ q Quit"),
            "{line:?}"
        );
    }

    fn widths() -> AgentColumnWidths {
        AgentColumnWidths {
            project: 8,
            worktree: 9,
            origin: 22,
            origin_compact: 8,
            machine: 8,
            git: 6,
            git_compact: 5,
            pr: 5,
            pr_title: 20,
            pr_issues: 12,
            role: 10,
            role_compact: 5,
            model: 8,
            time: TIME_WIDTH,
            title: 12,
            prompt: 60,
            status: STATUS_WIDTH,
        }
    }

    fn render_prompt_row(columns: &[TableColumn], prompt: &str, width: u16) -> String {
        let palette = palette();
        let mut data = row(&palette);
        data.prompt = prompt.to_string();
        let mut rows = vec![data];
        truncate_prompts(&mut rows, columns, &widths(), width);
        let table = build_agent_table(
            columns,
            rows,
            widths(),
            format::ResourceHeaderState {
                palette: &palette,
                spinner_frame: 0,
                git_fetching: false,
                pr_fetching: false,
            },
            &[],
            ColumnFit::default(),
        );

        let mut state = TableState::default();
        state.select(Some(0));
        let mut terminal = Terminal::new(TestBackend::new(width, 3)).unwrap();
        terminal
            .draw(|f| f.render_stateful_widget(table, f.area(), &mut state))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..width)
            .map(|x| buffer[(x, 1)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn trailing_prompt_is_cut_to_the_remaining_width_with_an_ellipsis() {
        let columns = [TableColumn::Worktree, TableColumn::Prompt];
        let line = render_prompt_row(&columns, "修正してください the dashboard layout bug", 30);
        assert!(line.ends_with('…'), "{line:?}");
        assert!(line.contains("修 正"), "{line:?}");

        let short = render_prompt_row(&columns, "fix it", 30);
        assert!(short.ends_with("fix it"), "{short:?}");
    }

    #[test]
    fn inner_prompt_is_cut_to_its_content_width() {
        let columns = [TableColumn::Prompt, TableColumn::Status];
        let line = render_prompt_row(&columns, &"word ".repeat(30), 100);
        assert!(line.contains("…"), "{line:?}");
        assert!(line.trim_end().ends_with("work"), "{line:?}");
    }

    const REORDERED: [TableColumn; 4] = [
        TableColumn::Title,
        TableColumn::Status,
        TableColumn::Number,
        TableColumn::Project,
    ];

    fn local_default_columns() -> Vec<TableColumn> {
        expand_columns(&crate::config::DEFAULT_AGENT_COLUMNS, true, false)
    }

    #[test]
    fn agents_table_header_follows_column_order() {
        assert_eq!(
            render_line(&local_default_columns(), 0),
            "#  Project  Worktree  Origin                 Git    PR    Status   Role       Model    Time       Title"
        );
        assert_eq!(
            render_line(&REORDERED, 0),
            "Title        Status   #  Project"
        );
    }

    #[test]
    fn agents_table_rows_follow_column_order() {
        assert_eq!(
            render_line(&local_default_columns(), 1),
            "1  proj     wt        foreman bot · workmux  +1     #7    work     developer  sonnet   00:42      the title"
        );
        assert_eq!(render_line(&REORDERED, 1), "the title    work     1  proj");
    }

    #[test]
    fn agents_table_omits_unlisted_columns() {
        assert_eq!(
            render_line(&[TableColumn::Worktree, TableColumn::Title], 0),
            "Worktree  Title"
        );
        assert_eq!(
            render_line(&[TableColumn::Worktree, TableColumn::Title], 1),
            "wt        the title"
        );
    }

    #[test]
    fn agents_table_renders_opt_in_pr_metadata_without_pr_status() {
        assert_eq!(
            render_line(&[TableColumn::PrTitle, TableColumn::PrIssues], 0),
            "PR Title             PR Issues"
        );
        assert_eq!(
            render_line(&[TableColumn::PrTitle, TableColumn::PrIssues], 1),
            "fix the dashboard    #308 #270"
        );
    }

    #[test]
    fn agents_table_renders_window_index_column() {
        assert_eq!(
            render_line(&[TableColumn::Window, TableColumn::Worktree], 0),
            "Win  Worktree"
        );
        assert_eq!(
            render_line(&[TableColumn::Window, TableColumn::Worktree], 1),
            "3    wt"
        );
    }

    #[test]
    fn agents_table_keeps_columns_after_a_title_contiguous() {
        assert_eq!(
            render_line(&[TableColumn::Title, TableColumn::Status], 0),
            "Title        Status"
        );
        assert_eq!(
            render_line(&[TableColumn::Title, TableColumn::Status], 1),
            "the title    work"
        );
    }

    #[test]
    fn label_expands_to_role_and_model_with_origin_after_worktree() {
        let columns = expand_columns(&crate::config::DEFAULT_AGENT_COLUMNS, true, false);
        let wt_idx = columns
            .iter()
            .position(|c| *c == TableColumn::Worktree)
            .unwrap();
        assert_eq!(columns[wt_idx + 1], TableColumn::Origin);
        assert!(columns.contains(&TableColumn::Role));
        assert!(columns.contains(&TableColumn::Model));
    }

    #[test]
    fn missing_role_and_model_render_placeholder() {
        let palette = palette();
        let mut r = row(&palette);
        r.origin_is_foreman = false;
        r.origin_repo = None;
        r.role = None;
        r.model = None;
        let table = build_agent_table(
            &[TableColumn::Origin, TableColumn::Role, TableColumn::Model],
            vec![r],
            AgentColumnWidths {
                role: 6,
                model: 6,
                ..widths()
            },
            format::ResourceHeaderState {
                palette: &palette,
                spinner_frame: 0,
                git_fetching: false,
                pr_fetching: false,
            },
            &[],
            ColumnFit::default(),
        );
        let mut terminal = Terminal::new(TestBackend::new(40, 3)).unwrap();
        terminal
            .draw(|f| f.render_stateful_widget(table, f.area(), &mut TableState::default()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let line: String = (0..40)
            .map(|x| buffer[(x, 1)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string();
        assert_eq!(line, "manual                 -      -");
    }

    #[test]
    fn fit_columns_shortens_before_hiding_and_never_hides_role_or_model() {
        let fit_at = |width: u16| {
            let mut columns = expand_columns(&crate::config::DEFAULT_AGENT_COLUMNS, true, false);
            let mut w = widths();
            let fit = fit_columns_to_width(&mut columns, &mut w, width);
            (columns, fit)
        };

        let (columns, fit) = fit_at(200);
        assert!(!fit.short_origin && !fit.short_role && fit.hidden == 0);

        let (columns_at_90, fit) = fit_at(90);
        assert!(fit.short_origin && fit.short_role);
        assert_eq!(fit.hidden, 0);
        assert_eq!(columns_at_90, columns);

        let (columns, fit) = fit_at(40);
        assert!(fit.hidden > 0);
        for kept in [
            TableColumn::Status,
            TableColumn::Worktree,
            TableColumn::Role,
            TableColumn::Model,
        ] {
            assert!(columns.contains(&kept), "{kept:?}");
        }
    }

    #[test]
    fn columns_are_hidden_title_first_then_origin_git_project() {
        let all = expand_columns(&crate::config::DEFAULT_AGENT_COLUMNS, true, false);
        let order: Vec<TableColumn> = (30..=120)
            .rev()
            .scan(all.clone(), |shown, width| {
                let mut columns = all.clone();
                fit_columns_to_width(&mut columns, &mut widths(), width);
                let gone: Vec<TableColumn> = shown
                    .iter()
                    .filter(|column| !columns.contains(column))
                    .copied()
                    .collect();
                *shown = columns;
                Some(gone)
            })
            .flatten()
            .collect();
        assert_eq!(
            &order[..5],
            [
                TableColumn::Title,
                TableColumn::Origin,
                TableColumn::Pr,
                TableColumn::Git,
                TableColumn::Project
            ]
        );
    }

    #[test]
    fn clean_pane_title_filters_wm_v_wrapper() {
        assert_eq!(clean_pane_title(Some("for _wm_v in ; do; case $_wm_v")), "");
        assert_eq!(
            clean_pane_title(Some("OC | ... working on #168")),
            "working on #168"
        );
    }

    #[test]
    fn orchestrator_row_in_main_checkout_shows_main_checkout_marker() {
        use std::path::PathBuf;
        use std::sync::{Arc, mpsc};

        use crate::command::dashboard::row_meta::{AgentRowMeta, Origin};
        use crate::git::GitStatus;
        use crate::multiplexer::AgentPane;
        use crate::workflow::create::tests::TestMux;

        let main_path = PathBuf::from("/tmp/repo-main");
        let wt_path = PathBuf::from("/tmp/repo-main__worktrees/feat-1");
        let (tx, _rx) = mpsc::channel();
        let mut app = App::new(Arc::new(TestMux::default()), false, tx).unwrap();
        app.main_roots.insert(main_path.clone(), main_path.clone());
        app.main_roots.insert(wt_path.clone(), main_path.clone());
        let dirty = GitStatus {
            is_dirty: true,
            lines_added: 3,
            lines_removed: 1,
            uncommitted_added: 3,
            uncommitted_removed: 1,
            branch: Some("main".to_string()),
            ..GitStatus::default()
        };
        app.git_statuses.insert(main_path.clone(), dirty.clone());
        app.git_statuses.insert(wt_path.clone(), dirty);
        app.agents = vec![
            AgentPane {
                name: None,
                session: "repo".to_string(),
                window_name: "orchestrator-foreman-1".to_string(),
                pane_id: "%1".to_string(),
                window_id: "@1".to_string(),
                window_index: Some(1),
                path: main_path,
                pane_title: Some("for _wm_v in ; do".to_string()),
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
                parent: None,
                remote: None,
            },
            AgentPane {
                name: None,
                session: "repo".to_string(),
                window_name: "wm-feat-1".to_string(),
                pane_id: "%2".to_string(),
                window_id: "@2".to_string(),
                window_index: Some(2),
                path: wt_path,
                pane_title: Some("developer · #1".to_string()),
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
                parent: None,
                remote: None,
            },
        ];
        app.row_meta.insert(
            "%1".to_string(),
            AgentRowMeta {
                origin: Origin::Foreman {
                    repo: Some("workmux".to_string()),
                },
                role: Some("orchestrator".to_string()),
                model: Some("gemini-helium-high".to_string()),
                effort: None,
                is_orchestrator: true,
            },
        );
        app.row_meta.insert(
            "%2".to_string(),
            AgentRowMeta {
                origin: Origin::Foreman {
                    repo: Some("workmux".to_string()),
                },
                role: Some("developer".to_string()),
                model: Some("sonnet".to_string()),
                effort: None,
                is_orchestrator: false,
            },
        );

        let mut terminal = Terminal::new(TestBackend::new(160, 6)).unwrap();
        terminal
            .draw(|f| render_table(f, &mut app, f.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let lines: Vec<String> = (0..6)
            .map(|y| {
                (0..160)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect();
        assert!(lines[1].contains("main checkout"), "{:?}", lines[1]);
        assert!(!lines[1].contains("_wm_v"), "{:?}", lines[1]);
        assert!(!lines[2].contains("main checkout"), "{:?}", lines[2]);
    }

    #[test]
    fn agents_table_shows_machine_beside_worktree_by_default() {
        let columns = expand_columns(&crate::config::DEFAULT_AGENT_COLUMNS, true, true);
        assert_eq!(
            render_line(&columns, 0),
            "#  Project  Worktree  Origin                 Machine  Git    PR    Status   Role       Model    Time       Title"
        );
        assert_eq!(
            render_line(&columns, 1),
            "1  proj     wt        foreman bot · workmux  devbox   +1     #7    work     developer  sonnet   00:42      the title"
        );
    }

    #[test]
    fn pr_column_hidden_until_an_agent_has_github_status() {
        assert_eq!(
            expand_columns(&[AgentColumn::Worktree, AgentColumn::Pr], false, true),
            vec![TableColumn::Worktree, TableColumn::Origin]
        );
        assert_eq!(
            expand_columns(&[AgentColumn::Worktree, AgentColumn::Pr], true, true),
            vec![TableColumn::Worktree, TableColumn::Origin, TableColumn::Pr]
        );
    }

    #[test]
    fn machine_column_hidden_until_an_agent_is_remote() {
        let configured = [AgentColumn::Worktree, AgentColumn::Machine];
        assert_eq!(
            expand_columns(&configured, true, false),
            vec![TableColumn::Worktree, TableColumn::Origin]
        );
        assert_eq!(
            expand_columns(&configured, true, true),
            vec![
                TableColumn::Worktree,
                TableColumn::Origin,
                TableColumn::Machine
            ]
        );
        assert_eq!(
            expand_columns(&[AgentColumn::Worktree], true, true),
            vec![TableColumn::Worktree, TableColumn::Origin]
        );
    }

    #[test]
    fn hiding_conditional_columns_never_empties_the_table() {
        assert_eq!(
            expand_columns(&[AgentColumn::Pr], false, false),
            vec![TableColumn::Origin]
        );
        assert_eq!(
            expand_columns(&[AgentColumn::Machine], false, false),
            vec![TableColumn::Origin]
        );
    }
    fn dashboard_app() -> App {
        use crate::command::dashboard::row_meta::{AgentRowMeta, Origin};
        use crate::workflow::create::tests::TestMux;

        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(std::sync::Arc::new(TestMux::default()), false, tx).unwrap();
        let main = std::path::PathBuf::from("/tmp/acme");
        app.main_roots.insert(main.clone(), main.clone());
        app.agents.clear();
        app.git_statuses.clear();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let rows = [
            ("%1", "", "orchestrator", "opus", "high"),
            (
                "%2",
                "feat-billing-export-retries",
                "developer",
                "sonnet",
                "medium",
            ),
            ("%3", "fix-login", "reviewer", "opus", "high"),
        ];
        for (pane_id, handle, role, model, effort) in rows {
            let is_orchestrator = handle.is_empty();
            let path = if is_orchestrator {
                main.clone()
            } else {
                std::path::PathBuf::from(format!("/tmp/acme__worktrees/{handle}"))
            };
            app.main_roots.insert(path.clone(), main.clone());
            let branch = if is_orchestrator { "main" } else { handle };
            app.git_statuses.insert(
                path.clone(),
                crate::git::GitStatus {
                    is_dirty: !is_orchestrator,
                    lines_added: 42,
                    lines_removed: 7,
                    uncommitted_added: 42,
                    uncommitted_removed: 7,
                    branch: Some(branch.to_string()),
                    ..Default::default()
                },
            );
            if pane_id == "%2" {
                app.set_pr(
                    &path,
                    branch,
                    crate::github::PrSummary {
                        number: 171,
                        title: "feat: retry billing exports".to_string(),
                        state: "OPEN".to_string(),
                        is_draft: false,
                        checks: None,
                        check_meta: None,
                        url: None,
                        closing_issues: Vec::new(),
                    },
                );
            }
            app.agents.push(AgentPane {
                name: None,
                session: "acme".to_string(),
                window_name: if is_orchestrator {
                    "orchestrator".to_string()
                } else {
                    format!("wm-{handle}")
                },
                pane_id: pane_id.to_string(),
                window_id: pane_id.replace('%', "@"),
                window_index: Some(1),
                path,
                pane_title: Some("Add retries to the nightly billing export job".to_string()),
                status: Some(AgentStatus::Working),
                status_ts: Some(now - 312),
                activity_ts: Some(now),
                updated_ts: Some(now),
                window_cmd: None,
                agent_command: None,
                agent_kind: Some("claude".to_string()),
                label: None,
                codemaxxing: false,
                prompt: None,
                waiting_reason: None,
                parent: None,
                remote: None,
            });
            app.row_meta.insert(
                pane_id.to_string(),
                AgentRowMeta {
                    origin: Origin::Foreman {
                        repo: Some("acme".to_string()),
                    },
                    role: Some(role.to_string()),
                    model: Some(model.to_string()),
                    effort: Some(effort.to_string()),
                    is_orchestrator,
                },
            );
        }
        app.table_state.select(Some(1));
        answer_in_sessions(
            &mut app,
            &[("%1", "claude-opus-5-6"), ("%2", "claude-sonnet-5-6")],
        );
        app
    }

    fn answer_in_sessions(app: &mut App, replies: &[(&str, &str)]) {
        use crate::command::dashboard::session_model::{SessionModels, SessionRef};
        use crate::multiplexer::conversation::ClaudeForker;

        let config = tempfile::tempdir().unwrap();
        let project = config.path().join("projects").join("-tmp-acme");
        std::fs::create_dir_all(&project).unwrap();
        let mut panes = std::collections::HashMap::new();
        for (index, (pane_id, model)) in replies.iter().enumerate() {
            let session_id = format!("session-{index}");
            let reply =
                format!("{{\"type\":\"assistant\",\"message\":{{\"model\":\"{model}\"}}}}\n");
            std::fs::write(project.join(format!("{session_id}.jsonl")), reply).unwrap();
            let session = SessionRef {
                session_id,
                cwd: "/tmp/acme".into(),
            };
            panes.insert(pane_id.to_string(), session);
        }
        app.session_models =
            SessionModels::new(ClaudeForker::with_config_dir(config.path().to_path_buf()));
        app.session_models.track(panes);
        app.session_models.scan_blocking();
    }

    const TABLE_ROWS: u16 = 7;

    fn buffer_lines(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    fn screen(width: u16) -> Vec<String> {
        let mut app = dashboard_app();
        let mut terminal = Terminal::new(TestBackend::new(width, 20)).unwrap();
        terminal
            .draw(|f| {
                let [table, preview] =
                    Layout::vertical([Constraint::Length(TABLE_ROWS), Constraint::Min(0)])
                        .areas(f.area());
                render_table(f, &mut app, table);
                render_preview(f, &mut app, preview);
            })
            .unwrap();
        buffer_lines(&terminal)
    }

    fn agent_lines(lines: &[String], width: u16, agent: usize) -> String {
        let height = usize::from(agent_row_height(width));
        lines[1 + agent * height..1 + (agent + 1) * height].join("\n")
    }

    fn assert_headings(width: u16, header: &str) {
        let narrow = ["Worktree", "Status", "Time"];
        let wide = ["Worktree", "Status", "Role", "Model"];
        let headings: &[&str] = if width < 80 { &narrow } else { &wide };
        for heading in headings {
            assert!(header.contains(heading), "{width}: {header:?}");
        }
    }

    #[test]
    fn unanswered_panes_show_a_guess_only_for_claude_and_sort_by_shown_model() {
        let mut app = dashboard_app();
        let label = |app: &App, index: usize| {
            let label = app.model_label(&app.agents[index]).unwrap();
            (label.name, label.guess)
        };
        assert_eq!(label(&app, 1), ("sonnet 5.6".to_string(), false));
        assert_eq!(label(&app, 2), ("opus".to_string(), true));
        app.agents[2].agent_kind = Some("opencode".to_string());
        assert_eq!(label(&app, 2), ("opus".to_string(), false));

        app.sort_mode = crate::command::dashboard::sort::SortMode::Model;
        app.sort_agents();
        let order: Vec<&str> = app.agents.iter().map(|a| a.pane_id.as_str()).collect();
        assert_eq!(order, ["%3", "%1", "%2"]);
    }

    #[test]
    fn key_columns_survive_every_width() {
        for width in [60, 79, 80, 108, 140, 232] {
            let lines = screen(width);
            println!("--- {width} columns\n{}", lines[..8].join("\n"));
            assert_headings(width, &lines[0]);
            assert!(
                agent_lines(&lines, width, 0).contains("opus 5.6"),
                "{width}"
            );
            assert!(
                agent_lines(&lines, width, 1).contains("sonnet 5.6"),
                "{width}"
            );
            let unanswered = agent_lines(&lines, width, 2);
            assert!(unanswered.contains("opus"), "{width}: {unanswered}");
            assert!(!unanswered.contains("opus 5.6"), "{width}: {unanswered}");
        }
    }

    #[test]
    fn tables_under_80_columns_show_each_agent_on_two_lines() {
        for width in [60, 79] {
            let lines = screen(width);
            let first: Vec<&str> = lines[3].split_whitespace().collect();
            assert_eq!(first.len(), 6, "{width}: {first:?}");
            assert_eq!(first[..2], ["▌", "2"], "{width}");
            assert!(first[4].starts_with("feat-billing"), "{width}: {first:?}");
            assert_eq!(
                lines[4], "▌    dev · sonnet 5.6 · fm · acme · PR #171",
                "{width}"
            );
            assert_eq!(lines[6], "     rev · opus · fm · acme", "{width}");
        }
    }

    #[test]
    fn tables_of_80_columns_and_more_keep_one_line_per_agent() {
        for width in [80, 108, 140, 232] {
            let lines = screen(width);
            assert!(lines[2].contains("sonnet 5.6"), "{width}: {:?}", lines[2]);
            assert!(lines[2].contains("feat-billing"), "{width}: {:?}", lines[2]);
        }
    }

    #[test]
    fn a_second_line_too_long_for_the_table_ends_in_an_ellipsis() {
        let lines = screen(40);
        assert!(lines[4].ends_with("PR …"), "{:?}", lines[4]);
        assert_eq!(lines[4].chars().count(), 40);
    }

    #[test]
    fn second_line_dims_an_unconfirmed_model_and_keeps_the_selection_background() {
        let mut app = dashboard_app();
        let mut terminal = Terminal::new(TestBackend::new(60, TABLE_ROWS)).unwrap();
        terminal
            .draw(|f| render_table(f, &mut app, f.area()))
            .unwrap();
        let lines = buffer_lines(&terminal);
        let buffer = terminal.backend().buffer();
        let style_of = |line: usize, text: &str| {
            let column = lines[line][..lines[line].find(text).unwrap()]
                .chars()
                .count();
            buffer[(column as u16, line as u16)].style()
        };
        assert_eq!(style_of(4, "sonnet").fg, Some(app.palette.text));
        assert_eq!(style_of(4, "dev").fg, Some(app.palette.dimmed));
        assert_eq!(style_of(6, "opus").fg, Some(app.palette.dimmed));
        assert_eq!(style_of(4, "dev").bg, Some(app.palette.highlight_row_bg));
    }

    const FRAME_WIDTH: u16 = 60;

    fn draw_dashboard(app: &mut App, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(FRAME_WIDTH, height)).unwrap();
        app.terminal_area = Rect::new(0, 0, FRAME_WIDTH, height);
        terminal.draw(|f| render_dashboard(f, app)).unwrap();
        buffer_lines(&terminal)
    }

    fn codemaxxing_project_app() -> App {
        let mut app = dashboard_app();
        app.layout.headers.insert("%1".to_string());
        let paths: Vec<_> = app.agents.iter().map(|agent| agent.path.clone()).collect();
        app.codemaxxing_projects = paths.into_iter().map(|path| (path, true)).collect();
        app
    }

    fn table_lines(app: &mut App, width: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, TABLE_ROWS)).unwrap();
        terminal.draw(|f| render_table(f, app, f.area())).unwrap();
        buffer_lines(&terminal)
    }

    #[test]
    fn orchestrator_mark_shows_its_own_switch_when_either_is_on() {
        assert_eq!(orchestrator_mark(true, true), Some((" ⚡ on", true)));
        assert_eq!(orchestrator_mark(true, false), Some((" ⚡ on", true)));
        assert_eq!(orchestrator_mark(false, true), Some((" ⚡ off", false)));
        assert_eq!(orchestrator_mark(false, false), None);
    }

    #[test]
    fn an_attended_orchestrator_in_a_codemaxxing_project_is_marked_off() {
        let assert_marked_off = |name: &str, width: u16| {
            let mut app = codemaxxing_project_app();
            app.agents[0].window_name = name.to_string();
            let lines = table_lines(&mut app, width);
            let row = agent_lines(&lines, width, 0);
            assert!(row.contains("orch"), "{width}: {row:?}");
            assert!(row.contains("⚡  off"), "{width}: {row:?}");
            assert!(!agent_lines(&lines, width, 1).contains("off"), "{width}");
        };
        for width in [60, 80, 160] {
            assert_marked_off("orchestrator", width);
            assert_marked_off("orchestrator-with-a-very-long-window-name", width);
        }
    }

    #[test]
    fn the_footer_names_the_switch_that_c_changes() {
        let label = |app: &App| {
            let hints = agent_footer_hints(app);
            hints.iter().find(|hint| hint.key == "C").unwrap().text()
        };
        let mut app = codemaxxing_project_app();
        app.table_state.select(Some(0));
        assert_eq!(label(&app), "C Orchestrator codemaxxing (off)");
        app.table_state.select(Some(1));
        assert_eq!(label(&app), "C Project codemaxxing (on)");

        app.active_tab = DashboardTab::Worktrees;
        app.current_worktree = Some("/tmp/acme".into());
        let mut terminal = Terminal::new(TestBackend::new(200, 1)).unwrap();
        terminal
            .draw(|f| render_worktree_footer_normal(f, &app, f.area()))
            .unwrap();
        let footer = &buffer_lines(&terminal)[0];
        assert!(footer.contains("C Project codemaxxing (on)"), "{footer:?}");
    }

    fn grouped_app(agents: usize) -> App {
        let mut app = dashboard_app();
        for number in app.agents.len() + 1..=agents {
            let mut agent = app.agents[2].clone();
            agent.pane_id = format!("%{number}");
            agent.path = format!("/tmp/acme__worktrees/task-{number}").into();
            agent.window_name = format!("wm-task-{number}");
            app.agents.push(agent);
        }
        app.layout.headings = vec![(1, grouping::Heading::NoOrchestrator)];
        app
    }

    fn line_with(lines: &[String], text: &str) -> u16 {
        let found = lines.iter().position(|line| line.contains(text));
        found.unwrap_or_else(|| panic!("{text} not in {lines:#?}")) as u16
    }

    fn mouse(app: &mut App, kind: MouseEventKind, row: u16) {
        let event = MouseEvent {
            kind,
            column: 10,
            row,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_event(app, event);
    }

    fn scroll(app: &mut App, kind: MouseEventKind) {
        for _ in 0..6 {
            mouse(app, kind, 4);
            draw_dashboard(app, 20);
        }
    }

    #[test]
    fn clicks_on_either_line_select_the_agent_below_a_heading() {
        let mut app = grouped_app(3);
        let lines = draw_dashboard(&mut app, 40);
        let heading = line_with(&lines, "No orchestrator");
        let billing = line_with(&lines, "feat-billing");
        let login = line_with(&lines, "fix-login");
        assert_eq!((billing, login), (heading + 1, heading + 3), "{lines:#?}");
        assert!(lines[usize::from(billing) + 1].contains("sonnet 5.6"));

        let click = MouseEventKind::Down(MouseButton::Left);
        for (row, agent) in [(login + 1, 2), (billing, 1), (heading - 1, 0), (login, 2)] {
            mouse(&mut app, click, row);
            assert_eq!(app.table_state.selected(), Some(agent), "row {row}");
        }
        mouse(&mut app, click, heading);
        assert_eq!(app.table_state.selected(), Some(2));
    }

    #[test]
    fn scrolled_two_line_rows_stay_aligned_with_headings_and_clicks() {
        let mut app = grouped_app(8);
        draw_dashboard(&mut app, 20);
        scroll(&mut app, MouseEventKind::ScrollDown);
        assert_eq!(app.table_state.selected(), Some(7));
        assert!(app.table_state.offset() > 0);

        let lines = draw_dashboard(&mut app, 20);
        let last = line_with(&lines, "task-8");
        assert!(
            lines[usize::from(last) + 1].contains("me · acme"),
            "{lines:#?}"
        );
        let previous = line_with(&lines, "task-7");
        assert_eq!(previous + 2, last);
        mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            previous + 1,
        );
        assert_eq!(app.table_state.selected(), Some(6));

        scroll(&mut app, MouseEventKind::ScrollUp);
        let lines = draw_dashboard(&mut app, 20);
        assert_eq!(app.table_state.selected(), Some(0));
        let billing = line_with(&lines, "feat-billing");
        assert!(lines[usize::from(billing) - 1].contains("No orchestrator"));
    }

    #[test]
    fn narrow_table_uses_short_labels_and_counts_hidden_columns() {
        let narrow = screen(80);
        assert!(narrow[0].contains("hidden"), "{:?}", narrow[0]);
        assert!(narrow[1].contains("orch"), "{:?}", narrow[1]);
        assert!(!narrow[1].contains("orchestrator "), "{:?}", narrow[1]);
        assert!(narrow[2].contains("…"), "{:?}", narrow[2]);

        let wide = screen(232);
        assert!(!wide[0].contains("hidden"), "{:?}", wide[0]);
        assert!(wide[1].contains("orchestrator"), "{:?}", wide[1]);
        assert!(wide[1].contains("main checkout"), "{:?}", wide[1]);
        assert!(wide[2].contains("foreman bot · acme"), "{:?}", wide[2]);
    }

    #[test]
    fn details_of_the_selected_row_wrap_instead_of_cutting() {
        let details = screen(60)[usize::from(TABLE_ROWS)..11].join(" ");
        for text in [
            "feat-billing-export-retries",
            "developer",
            "sonnet 5.6 (medium)",
            "foreman bot · acme",
            "Add retries to the nightly billing export job",
        ] {
            let words = text.split(' ').all(|word| details.contains(word));
            assert!(words, "{text}: {details:?}");
        }
    }

    #[test]
    fn origin_column_fits_eighteen_character_repo_name() {
        let mut row = row(&palette());
        row.origin_is_foreman = true;
        row.origin_repo = Some("eighteen-char-repo".to_string());
        let labels = vec!["foreman bot · eighteen-char-repo".to_string()];
        assert_eq!(format::calc_column_width(&labels, 6, 32, 1), 33);
        let cell = origin_cell(&row, &palette(), ColumnFit::default());
        let mut buf = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 40, 1));
        ratatui::widgets::Widget::render(
            Table::new(vec![Row::new(vec![cell])], [Constraint::Length(33)]),
            buf.area,
            &mut buf,
        );
        let text: String = (0..32).map(|x| buf[(x, 0)].symbol()).collect();
        assert_eq!(text, "foreman bot · eighteen-char-repo");
    }
}
