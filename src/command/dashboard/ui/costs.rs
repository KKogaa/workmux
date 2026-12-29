use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Cell, Paragraph, Row, Table},
};

use crate::costs::{
    CostSummary, GroupBy, GroupCostRow, RunCostRow, SubagentBreakdown, format_duration_compact,
    format_tokens_compact, format_tokens_triple,
};

use super::super::app::App;
use super::super::app::costs::CostsState;
use super::super::app::usage::format_elapsed_since;
use super::super::spinner::SPINNER_FRAMES;
use super::format::{calc_column_width, truncate};
use super::theme::ThemePalette;

pub fn render_costs_table(f: &mut Frame, app: &mut App, area: Rect) {
    let command = app.config.costs.command().unwrap_or_default();
    render_costs_table_view(
        f,
        &mut app.costs,
        command,
        app.spinner_frame,
        &app.palette,
        area,
    );
}

pub fn render_costs_preview(f: &mut Frame, app: &mut App, area: Rect) {
    render_costs_detail_view(f, &mut app.costs, &app.palette, area);
}

pub(crate) fn render_costs_table_view(
    f: &mut Frame,
    costs: &mut CostsState,
    command: &str,
    spinner_frame: u8,
    palette: &ThemePalette,
    area: Rect,
) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let chunks = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).split(area);
    render_costs_summary_bar(f, costs, spinner_frame, palette, chunks[0]);

    let body = chunks[1];
    if body.height == 0 {
        return;
    }

    let show_error_banner =
        costs.last_error.is_some() && (costs.has_cached_report() || !costs.runs.is_empty());
    let table_area = if show_error_banner && body.height >= 2 {
        if let Some(err) = &costs.last_error {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!("  Last refresh failed: {err}"),
                    Style::default().fg(palette.danger),
                ))),
                Rect::new(body.x, body.y, body.width, 1),
            );
        }
        Rect::new(body.x, body.y + 1, body.width, body.height - 1)
    } else {
        body
    };

    if costs.row_count() == 0 {
        render_costs_empty(f, costs, command, palette, table_area);
        return;
    }

    let table = if costs.group_by == GroupBy::Run {
        build_runs_table(&costs.view.runs, palette, table_area.width)
    } else {
        build_group_table(&costs.view.groups, costs.group_by, palette)
    };
    f.render_stateful_widget(table, table_area, &mut costs.table_state);
}

fn render_costs_summary_bar(
    f: &mut Frame,
    costs: &CostsState,
    spinner_frame: u8,
    palette: &ThemePalette,
    area: Rect,
) {
    let dimmed = Style::default().fg(palette.dimmed);
    let accent = Style::default()
        .fg(palette.accent)
        .add_modifier(Modifier::BOLD);
    let cost_style = cost_text_style(costs.view.total_cost, palette);
    let unassigned = if costs.view.unassigned.entries == 0 {
        String::new()
    } else {
        format!(
            " \u{b7} {} unassigned (included)",
            costs.view.unassigned.entries
        )
    };

    let mut left = vec![
        Span::raw("  "),
        Span::styled(format!("by {}", costs.group_by.label()), accent),
        Span::styled(" \u{b7} ", dimmed),
        Span::styled(costs.window.as_str().to_string(), accent),
        Span::styled(
            format!(
                " \u{b7} {} runs{} \u{b7} {} tok \u{b7} ",
                costs.view.total_runs,
                unassigned,
                format_tokens_triple(&costs.view.total_tokens),
            ),
            dimmed,
        ),
        Span::styled(costs.view.total_cost.format_display(), cost_style),
    ];

    if costs.is_running() {
        let spinner = SPINNER_FRAMES[spinner_frame as usize % SPINNER_FRAMES.len()];
        left.push(Span::styled(
            format!(" {spinner}"),
            Style::default().fg(palette.info),
        ));
    }

    let right_text = if let Some((clock, at)) = costs.last_updated() {
        let elapsed = format_elapsed_since(at.elapsed());
        if clock.is_empty() {
            format!("updated {elapsed}  ")
        } else {
            format!("updated {clock} ({elapsed})  ")
        }
    } else if costs.is_running() {
        "loading\u{2026}  ".to_string()
    } else {
        String::new()
    };

    let right_width = right_text.chars().count() as u16;
    if right_width > 0 && area.width > right_width + 20 {
        let cols =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(right_width)]).split(area);
        f.render_widget(Paragraph::new(Line::from(left)), cols[0]);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(right_text, dimmed))).right_aligned(),
            cols[1],
        );
    } else {
        f.render_widget(Paragraph::new(Line::from(left)), area);
    }
}

fn render_costs_empty(
    f: &mut Frame,
    costs: &CostsState,
    command: &str,
    palette: &ThemePalette,
    area: Rect,
) {
    let line = if !costs.has_loaded && costs.is_running() {
        Line::from(Span::styled(
            format!("  Running `{command}`\u{2026}"),
            Style::default().fg(palette.dimmed),
        ))
    } else if let Some(err) = &costs.last_error {
        Line::from(Span::styled(
            format!("  Error: {err}"),
            Style::default().fg(palette.danger),
        ))
    } else {
        Line::from(Span::styled(
            format!(
                "  No agent runs recorded in window {}.",
                costs.window.as_str()
            ),
            Style::default().fg(palette.dimmed),
        ))
    };
    f.render_widget(Paragraph::new(line), area);
}

#[derive(Clone, Copy)]
enum RunTableDensity {
    Wide,
    Medium,
    Narrow,
}

fn run_table_density(width: u16) -> RunTableDensity {
    if width >= 105 {
        RunTableDensity::Wide
    } else if width >= 80 {
        RunTableDensity::Medium
    } else {
        RunTableDensity::Narrow
    }
}

fn build_runs_table(runs: &[RunCostRow], palette: &ThemePalette, width: u16) -> Table<'static> {
    let density = run_table_density(width);
    let header_style = Style::default()
        .fg(palette.header)
        .add_modifier(Modifier::BOLD);

    let projects: Vec<String> = runs.iter().map(|r| truncate(&r.project, 16)).collect();
    let tasks: Vec<String> = runs.iter().map(|r| truncate(&r.branch, 24)).collect();
    let agents: Vec<String> = runs
        .iter()
        .map(|r| truncate(r.agent.as_deref().unwrap_or("-"), 14))
        .collect();
    let harnesses: Vec<String> = runs
        .iter()
        .map(|r| truncate(r.harness.as_deref().unwrap_or("-"), 11))
        .collect();
    let models: Vec<String> = runs
        .iter()
        .map(|r| truncate(r.model.as_deref().unwrap_or("-"), 22))
        .collect();
    let efforts: Vec<String> = runs
        .iter()
        .map(|r| truncate(r.effort.as_deref().unwrap_or("-"), 8))
        .collect();
    let tokens_col: Vec<String> = runs
        .iter()
        .map(|r| format_tokens_triple(&r.tokens))
        .collect();
    let costs_col: Vec<String> = runs.iter().map(|r| r.cost.format_display()).collect();

    let proj_w = calc_column_width(&projects, 7, 16, 1);
    let task_w = calc_column_width(&tasks, 8, 24, 1);
    let agent_w = calc_column_width(&agents, 5, 14, 1);
    let harness_w = calc_column_width(&harnesses, 7, 11, 1);
    let model_w = calc_column_width(&models, 5, 22, 1);
    let effort_w = calc_column_width(&efforts, 6, 8, 1);
    let tok_w = calc_column_width(&tokens_col, 6, 18, 1);
    let cost_w = calc_column_width(&costs_col, 5, 10, 1);

    let (headers, constraints): (Vec<&str>, Vec<Constraint>) = match density {
        RunTableDensity::Wide => (
            vec![
                "Project", "Task", "Agent", "Harness", "Model", "Effort", "Status", "Dur",
                "Tokens", "Cost",
            ],
            vec![
                Constraint::Length(proj_w),
                Constraint::Fill(1),
                Constraint::Length(agent_w),
                Constraint::Length(harness_w),
                Constraint::Length(model_w),
                Constraint::Length(effort_w),
                Constraint::Length(8),
                Constraint::Length(7),
                Constraint::Length(tok_w),
                Constraint::Length(cost_w),
            ],
        ),
        RunTableDensity::Medium => (
            vec![
                "Project", "Task", "Agent", "Model", "Status", "Dur", "Tokens", "Cost",
            ],
            vec![
                Constraint::Length(proj_w),
                Constraint::Fill(1),
                Constraint::Length(agent_w),
                Constraint::Length(model_w),
                Constraint::Length(8),
                Constraint::Length(7),
                Constraint::Length(tok_w),
                Constraint::Length(cost_w),
            ],
        ),
        RunTableDensity::Narrow => (
            vec!["Task", "Agent", "Model", "Tokens", "Cost"],
            vec![
                Constraint::Length(task_w.min(18)),
                Constraint::Length(agent_w.min(10)),
                Constraint::Fill(1),
                Constraint::Length(tok_w.min(14)),
                Constraint::Length(cost_w),
            ],
        ),
    };

    let rows: Vec<Row> = runs
        .iter()
        .enumerate()
        .map(|(i, run)| {
            let status_style = run_status_style(&run.status, palette);
            let cost_cell =
                Cell::from(costs_col[i].clone()).style(cost_text_style(run.cost, palette));
            let tok_cell = Cell::from(tokens_col[i].clone()).style(if run.tokens.total() == 0 {
                Style::default().fg(palette.dimmed)
            } else {
                Style::default().fg(palette.text)
            });
            let dur_cell = Cell::from(format_duration_compact(run.duration_secs))
                .style(Style::default().fg(palette.dimmed));
            let status_cell = Cell::from(truncate(&run.status, 8)).style(status_style);

            let cells = match density {
                RunTableDensity::Wide => vec![
                    Cell::from(projects[i].clone()),
                    Cell::from(tasks[i].clone()),
                    Cell::from(agents[i].clone()),
                    Cell::from(harnesses[i].clone()).style(Style::default().fg(palette.dimmed)),
                    Cell::from(models[i].clone()),
                    Cell::from(efforts[i].clone()).style(Style::default().fg(palette.dimmed)),
                    status_cell,
                    dur_cell,
                    tok_cell,
                    cost_cell,
                ],
                RunTableDensity::Medium => vec![
                    Cell::from(projects[i].clone()),
                    Cell::from(tasks[i].clone()),
                    Cell::from(agents[i].clone()),
                    Cell::from(models[i].clone()),
                    status_cell,
                    dur_cell,
                    tok_cell,
                    cost_cell,
                ],
                RunTableDensity::Narrow => vec![
                    Cell::from(tasks[i].clone()),
                    Cell::from(agents[i].clone()),
                    Cell::from(models[i].clone()),
                    tok_cell,
                    cost_cell,
                ],
            };
            Row::new(cells)
        })
        .collect();

    let header = Row::new(headers).style(header_style);
    build_styled_table(rows, header, constraints, palette)
}

fn build_group_table(
    groups: &[GroupCostRow],
    group_by: GroupBy,
    palette: &ThemePalette,
) -> Table<'static> {
    let header_style = Style::default()
        .fg(palette.header)
        .add_modifier(Modifier::BOLD);

    let tokens_col: Vec<String> = groups
        .iter()
        .map(|g| format_tokens_triple(&g.tokens))
        .collect();
    let avg_col: Vec<String> = groups.iter().map(|g| g.avg_cost.format_display()).collect();
    let total_col: Vec<String> = groups
        .iter()
        .map(|g| g.total_cost.format_display())
        .collect();

    let tok_w = calc_column_width(&tokens_col, 14, 20, 2);
    let avg_w = calc_column_width(&avg_col, 8, 12, 2);
    let total_w = calc_column_width(&total_col, 6, 12, 2);

    let constraints = vec![
        Constraint::Fill(1),
        Constraint::Length(6),
        Constraint::Length(tok_w),
        Constraint::Length(avg_w),
        Constraint::Length(total_w),
    ];

    let rows: Vec<Row> = groups
        .iter()
        .enumerate()
        .map(|(i, group)| {
            Row::new(vec![
                Cell::from(group.key.clone()),
                Cell::from(group.runs.to_string()).style(Style::default().fg(palette.dimmed)),
                Cell::from(tokens_col[i].clone()).style(if group.tokens.total() == 0 {
                    Style::default().fg(palette.dimmed)
                } else {
                    Style::default().fg(palette.text)
                }),
                Cell::from(avg_col[i].clone()).style(cost_text_style(group.avg_cost, palette)),
                Cell::from(total_col[i].clone()).style(cost_text_style(group.total_cost, palette)),
            ])
        })
        .collect();

    let header = Row::new(vec![
        group_by.column_header(),
        "Runs",
        "Tokens (in/out/cache)",
        "Avg/run",
        "Total",
    ])
    .style(header_style);

    build_styled_table(rows, header, constraints, palette)
}

fn build_styled_table(
    rows: Vec<Row<'static>>,
    header: Row<'static>,
    constraints: Vec<Constraint>,
    palette: &ThemePalette,
) -> Table<'static> {
    let highlight_symbol = Text::from(Line::from(Span::styled(
        "\u{258c} ",
        Style::default().fg(palette.info),
    )));
    Table::new(rows, constraints)
        .header(header)
        .block(Block::default())
        .row_highlight_style(Style::default().bg(palette.highlight_row_bg))
        .highlight_symbol(highlight_symbol)
}

pub(crate) fn render_costs_detail_view(
    f: &mut Frame,
    costs: &mut CostsState,
    palette: &ThemePalette,
    area: Rect,
) {
    let (title, right_title, lines) = if let Some(run) = costs.selected_run() {
        let title = format!(" Run: {}/{} ", run.project, run.branch);
        let right = format!(" {} ", run.cost.format_display());
        (title, Some(right), build_run_detail_lines(run, palette))
    } else if let Some(group) = costs.selected_group() {
        let title = format!(" {}: {} ", costs.group_by.column_header(), group.key);
        let right = format!(
            " {} ({} runs) ",
            group.total_cost.format_display(),
            group.runs
        );
        (title, Some(right), build_group_detail_lines(group, palette))
    } else {
        (
            " Cost details ".to_string(),
            None,
            vec![Line::from(Span::styled(
                " (no row selected)",
                Style::default().fg(palette.dimmed),
            ))],
        )
    };

    let mut block = Block::bordered()
        .title(Span::styled(
            title,
            Style::default()
                .fg(palette.header)
                .add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::default().fg(palette.border));

    if let Some(right) = right_title {
        block = block.title_top(
            Line::from(Span::styled(right, Style::default().fg(palette.dimmed))).right_aligned(),
        );
    }

    let inner = block.inner(area);
    costs.detail_viewport_height = inner.height;
    costs.detail_line_count = lines.len();
    let max_scroll = lines.len().saturating_sub(inner.height as usize);
    costs.detail_scroll = costs.detail_scroll.min(max_scroll);

    let paragraph = Paragraph::new(Text::from(lines))
        .block(block)
        .scroll((costs.detail_scroll as u16, 0));
    f.render_widget(paragraph, area);
}

fn build_run_detail_lines(run: &RunCostRow, palette: &ThemePalette) -> Vec<Line<'static>> {
    let label = Style::default().fg(palette.dimmed);
    let text = Style::default().fg(palette.text);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(" Agent     ", label),
            Span::styled(run.agent.as_deref().unwrap_or("-").to_string(), text),
            Span::styled("   Harness ", label),
            Span::styled(run.harness.as_deref().unwrap_or("-").to_string(), text),
            Span::styled("   Status ", label),
            Span::styled(run.status.clone(), run_status_style(&run.status, palette)),
        ]),
        Line::from(vec![
            Span::styled(" Model     ", label),
            Span::styled(run.model.as_deref().unwrap_or("-").to_string(), text),
            Span::styled("   Effort  ", label),
            Span::styled(run.effort.as_deref().unwrap_or("-").to_string(), text),
            Span::styled("   Dur    ", label),
            Span::styled(format_duration_compact(run.duration_secs), text),
        ]),
        Line::from(vec![
            Span::styled(" Tokens    ", label),
            Span::styled(
                format!(
                    "in {}  out {}  cache_r {}  cache_w {}  total {}",
                    format_tokens_compact(run.tokens.input),
                    format_tokens_compact(run.tokens.output),
                    format_tokens_compact(run.tokens.cache_read),
                    format_tokens_compact(run.tokens.cache_write),
                    format_tokens_compact(run.tokens.total()),
                ),
                text,
            ),
        ]),
        Line::from(vec![
            Span::styled(" Path      ", label),
            Span::styled(run.worktree_path.display().to_string(), label),
        ]),
    ];

    if let Some(cmd) = run.agent_command.as_deref() {
        lines.push(Line::from(vec![
            Span::styled(" Command   ", label),
            Span::styled(cmd.to_string(), label),
        ]));
    }

    lines.push(Line::from(""));
    append_subagent_lines(&mut lines, &run.subagents, palette);
    lines
}

fn build_group_detail_lines(group: &GroupCostRow, palette: &ThemePalette) -> Vec<Line<'static>> {
    let label = Style::default().fg(palette.dimmed);
    let text = Style::default().fg(palette.text);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(" Runs      ", label),
            Span::styled(group.runs.to_string(), text),
            Span::styled("   Sessions ", label),
            Span::styled(group.sessions.to_string(), text),
            Span::styled("   Avg/run ", label),
            Span::styled(
                group.avg_cost.format_display(),
                cost_text_style(group.avg_cost, palette),
            ),
            Span::styled("   Total ", label),
            Span::styled(
                group.total_cost.format_display(),
                cost_text_style(group.total_cost, palette),
            ),
        ]),
        Line::from(vec![
            Span::styled(" Tokens    ", label),
            Span::styled(
                format!(
                    "in {}  out {}  cache_r {}  cache_w {}  total {}",
                    format_tokens_compact(group.tokens.input),
                    format_tokens_compact(group.tokens.output),
                    format_tokens_compact(group.tokens.cache_read),
                    format_tokens_compact(group.tokens.cache_write),
                    format_tokens_compact(group.tokens.total()),
                ),
                text,
            ),
        ]),
        Line::from(""),
    ];

    append_subagent_lines(&mut lines, &group.subagents, palette);

    if !group.top_runs.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            " Top runs",
            Style::default()
                .fg(palette.header)
                .add_modifier(Modifier::BOLD),
        )));
        for run in &group.top_runs {
            let meta = match (run.agent.as_deref(), run.model.as_deref()) {
                (Some(a), Some(m)) => format!("{a} · {m}"),
                (Some(a), None) => a.to_string(),
                (None, Some(m)) => m.to_string(),
                (None, None) => "-".to_string(),
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!(
                        "   {:<26} ",
                        truncate(&format!("{}/{}", run.project, run.branch), 26)
                    ),
                    text,
                ),
                Span::styled(format!("{:<24} ", truncate(&meta, 24)), label),
                Span::styled(format!("{:>14} ", format_tokens_triple(&run.tokens)), label),
                Span::styled(
                    format!("{:>8}", run.cost.format_display()),
                    cost_text_style(run.cost, palette),
                ),
            ]));
        }
    }

    lines
}

fn append_subagent_lines(
    lines: &mut Vec<Line<'static>>,
    subagents: &[SubagentBreakdown],
    palette: &ThemePalette,
) {
    let header_style = Style::default()
        .fg(palette.header)
        .add_modifier(Modifier::BOLD);
    let label = Style::default().fg(palette.dimmed);
    let text = Style::default().fg(palette.text);

    lines.push(Line::from(Span::styled(
        " Subagent breakdown",
        header_style,
    )));
    if subagents.is_empty() {
        lines.push(Line::from(Span::styled(
            "   (no token usage recorded in this window)",
            label,
        )));
        return;
    }

    lines.push(Line::from(Span::styled(
        format!(
            "   {:<18} {:>8} {:>16} {:>9}  {}",
            "Subagent", "Sessions", "In/Out/Cache", "Cost", "Models"
        ),
        label,
    )));
    for sub in subagents {
        let models = if sub.models.is_empty() {
            "-".to_string()
        } else {
            sub.models.join(", ")
        };
        lines.push(Line::from(vec![
            Span::styled(format!("   {:<18} ", truncate(&sub.name, 18)), text),
            Span::styled(format!("{:>8} ", sub.sessions), label),
            Span::styled(format!("{:>16} ", format_tokens_triple(&sub.tokens)), text),
            Span::styled(
                format!("{:>9}", sub.cost.format_display()),
                cost_text_style(sub.cost, palette),
            ),
            Span::styled(format!("  {models}"), label),
        ]));
    }
}

fn cost_text_style(cost: CostSummary, palette: &ThemePalette) -> Style {
    match cost {
        CostSummary::Known(0.0) => Style::default().fg(palette.dimmed),
        CostSummary::Known(_) => Style::default().fg(palette.success),
        CostSummary::Partial(_) | CostSummary::Unknown => Style::default().fg(palette.warning),
    }
}

fn run_status_style(status: &str, palette: &ThemePalette) -> Style {
    match status {
        "working" => Style::default().fg(palette.info),
        "waiting" => Style::default().fg(palette.accent),
        "done" => Style::default().fg(palette.success),
        _ => Style::default().fg(palette.dimmed),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::command::dashboard::app::costs::CostsFetchResult;
    use crate::config::{ThemeConfig, ThemeMode};
    use crate::costs::source::CostEntry;
    use crate::costs::{CostReport, CostWindow, RunRecord};

    fn palette() -> ThemePalette {
        ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark)
    }

    fn populated_state() -> CostsState {
        let mut state = CostsState::default();
        let runs = vec![
            RunRecord {
                id: "r1".into(),
                parent_run_id: None,
                project: "workmux".into(),
                repo: None,
                worktree_path: PathBuf::from("/w/1"),
                branch: "feat/costs".into(),
                handle: Some("feat-costs".into()),
                label: Some("developer · sonnet/medium".into()),
                agent_command: Some("claude --model sonnet --effort medium".into()),
                harness: Some("claude-code".into()),
                model: Some("sonnet".into()),
                effort: Some("medium".into()),
                agent: Some("developer".into()),
                workmux_version: None,
                started_at: 1000,
                ended_at: Some(1600),
                last_status: Some("done".into()),
                spawned_by: None,
                bot: None,
                title: None,
                end_source: None,
                usage: None,
            },
            RunRecord {
                id: "r2".into(),
                parent_run_id: None,
                project: "toktop".into(),
                repo: None,
                worktree_path: PathBuf::from("/w/2"),
                branch: "feat/cwd".into(),
                handle: Some("feat-cwd".into()),
                label: Some("reviewer · glm-5.4".into()),
                agent_command: Some("opencode -m glm-5.4".into()),
                harness: Some("opencode".into()),
                model: Some("glm-5.4".into()),
                effort: None,
                agent: Some("reviewer".into()),
                workmux_version: None,
                started_at: 1100,
                ended_at: Some(1400),
                last_status: Some("done".into()),
                spawned_by: None,
                bot: None,
                title: None,
                end_source: None,
                usage: None,
            },
        ];
        let report = CostReport {
            schema_version: 1,
            entries: vec![
                CostEntry {
                    cwd: PathBuf::from("/w/1"),
                    harness: Some("claude-code".into()),
                    model: Some("claude-sonnet-5-5".into()),
                    subagent: None,
                    sessions: 2,
                    first_at: None,
                    last_at: None,
                    input: 12_000,
                    output: 3_000,
                    cache_read: 50_000,
                    cache_write: 5_000,
                    cost_usd: Some(2.40),
                },
                CostEntry {
                    cwd: PathBuf::from("/w/1"),
                    harness: Some("claude-code".into()),
                    model: Some("claude-haiku-4-5".into()),
                    subagent: Some("Explore".into()),
                    sessions: 1,
                    first_at: None,
                    last_at: None,
                    input: 2_000,
                    output: 500,
                    cache_read: 0,
                    cache_write: 0,
                    cost_usd: Some(0.15),
                },
                CostEntry {
                    cwd: PathBuf::from("/w/2"),
                    harness: Some("opencode".into()),
                    model: Some("glm-5.4".into()),
                    subagent: None,
                    sessions: 1,
                    first_at: None,
                    last_at: None,
                    input: 4_000,
                    output: 1_000,
                    cache_read: 0,
                    cache_write: 0,
                    cost_usd: None,
                },
            ],
        };
        state.apply_result(
            CostsFetchResult {
                window: CostWindow::Month,
                runs,
                report: Ok(report),
            },
            &HashMap::new(),
            2000,
        );
        state
    }

    fn render_lines(width: u16, height: u16, draw: impl FnOnce(&mut Frame)) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(draw).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_runs_table_and_subagent_detail_at_wide_and_narrow_widths() {
        let palette = palette();
        let mut state = populated_state();

        let wide = render_lines(120, 8, |f| {
            render_costs_table_view(f, &mut state, "toktop cost --json", 0, &palette, f.area());
        });
        assert!(wide.contains("feat/costs"), "{wide}");
        assert!(wide.contains("$2.55"), "{wide}");
        assert!(wide.contains("n/a"), "{wide}");

        let detail = render_lines(100, 12, |f| {
            render_costs_detail_view(f, &mut state, &palette, f.area());
        });
        assert!(detail.contains("Subagent breakdown"), "{detail}");
        assert!(detail.contains("main"), "{detail}");
        assert!(detail.contains("Explore"), "{detail}");
        assert!(detail.contains("$0.15"), "{detail}");

        let narrow = render_lines(60, 8, |f| {
            render_costs_table_view(f, &mut state, "toktop cost --json", 0, &palette, f.area());
        });
        assert!(narrow.contains("feat/costs"), "{narrow}");
        assert!(narrow.contains("$2.55"), "{narrow}");
    }
}
