use ratatui::{
    Frame,
    layout::Constraint,
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Cell, Paragraph, Row, Table},
};

use unicode_width::UnicodeWidthStr;

use super::super::app::{App, PendingKind, RowContextKind};
use super::super::keymap::{Context, help_rows};
use super::graph::{SPAWN_ORDER, legend};
use super::popup::{centered_rect, popup_block, render_popup};
use super::theme::ThemePalette;

fn get_help_context(app: &App) -> Context {
    app.keymap_context()
}

fn context_title(ctx: Context) -> &'static str {
    match ctx {
        Context::DashboardNormal => "Dashboard",
        Context::DashboardInput => "Input Mode",
        Context::DashboardFilter | Context::WorktreeFilter | Context::GraphFilter => "Filter",
        Context::WorktreeNormal => "Worktrees",
        Context::GraphNormal => "Graph",
        Context::BotsNormal => "Bots",
        Context::UsageNormal => "Usage",
        Context::CostsNormal => "Costs",
        Context::ChatNormal => "Chat",
        Context::BotChatNormal => "Bot chat",
        Context::BotWorkNormal => "Bot agents",
        Context::BotPageNormal => "Bot triggers",
        Context::DiffNormal => "Diff View",
        Context::Patch => "Patch Mode",
        Context::Comment => "Comment",
    }
}

pub fn render_confirm_kill(f: &mut Frame, app: &App) {
    let palette = &app.palette;
    let orchestrator = app.pending_kill_pane_id.as_ref().and_then(|pane_id| {
        app.agents
            .iter()
            .find(|agent| &agent.pane_id == pane_id && app.layout.headers.contains(pane_id))
    });
    let (question, yes_tail, no_tail) = match orchestrator {
        Some(agent) => (
            format!(
                " Kill orchestrator {}? Workers keep running. ",
                agent.window_name
            ),
            "/",
            " ",
        ),
        None => (" Kill working agent? ".to_string(), "es / ", "o"),
    };
    let bold = Style::default()
        .fg(palette.text)
        .add_modifier(Modifier::BOLD);
    let dimmed = Style::default().fg(palette.dimmed);
    let text = Line::from(vec![
        Span::styled(question, Style::default().fg(palette.text)),
        Span::styled("y", bold),
        Span::styled(yes_tail, dimmed),
        Span::styled("n", bold),
        Span::styled(no_tail, dimmed),
    ]);
    let width = (text.width() as u16 + 2).max(34);
    let area = centered_rect(f.area(), width, 3);
    let block = popup_block(None, palette);
    let paragraph = Paragraph::new(text).block(block);
    render_popup(f, area, paragraph);
}

const MAX_DIALOG_LINES: usize = 12;
const POPUP_HORIZONTAL_PADDING: usize = 4;

pub fn render_confirm_approve(f: &mut Frame, app: &App) {
    let Some(ref pending) = app.pending_approve else {
        return;
    };
    let palette = &app.palette;
    let dimmed = Style::default().fg(palette.dimmed);
    let text_style = Style::default().fg(palette.text);
    let bold = text_style.add_modifier(Modifier::BOLD);

    let (content, prompt): (Vec<(String, Style)>, &str) = match &pending.kind {
        PendingKind::Text { reason, text } => (
            vec![
                (reason.clone(), text_style),
                (format!("Send: \"{text}\""), text_style),
            ],
            "Approve?",
        ),
        PendingKind::Dialog(dialog) => {
            let mut content = vec![(dialog.question.clone(), text_style)];
            content.extend(
                dialog
                    .detail
                    .iter()
                    .take(MAX_DIALOG_LINES)
                    .map(|line| (format!("  {line}"), bold)),
            );
            let hidden = dialog.detail.len().saturating_sub(MAX_DIALOG_LINES);
            if hidden > 0 {
                content.push((format!("  … {hidden} more lines in the pane"), dimmed));
            }
            content.push(("Answers \"Yes\" once".to_string(), dimmed));
            (content, "Approve?")
        }
        PendingKind::MergePr {
            number,
            title,
            text,
        } => (
            vec![
                (format!("PR #{number}: {title}"), text_style),
                (format!("Send: \"{text}\""), text_style),
            ],
            "Merge?",
        ),
    };

    let longest = content
        .iter()
        .map(|(line, _)| line.chars().count())
        .max()
        .unwrap_or(0);
    let width = (longest + POPUP_HORIZONTAL_PADDING)
        .clamp(36, 100)
        .min(f.area().width as usize);
    let inner = width.saturating_sub(POPUP_HORIZONTAL_PADDING).max(1);
    let mut lines: Vec<Line> = Vec::new();
    for (content, style) in content {
        let chars: Vec<char> = content.chars().collect();
        lines.extend(chars.chunks(inner).map(|chunk| {
            let chunk: String = chunk.iter().collect();
            Line::from(Span::styled(format!(" {chunk}"), style))
        }));
    }
    let max_rows = f.area().height.saturating_sub(3) as usize;
    if lines.len() > max_rows {
        lines.truncate(max_rows.saturating_sub(1));
        lines.push(Line::from(Span::styled(
            " … cut off, check the pane",
            dimmed,
        )));
    }
    lines.push(Line::from(vec![
        Span::styled(format!(" {prompt} "), text_style),
        Span::styled("y", bold),
        Span::styled("es / ", dimmed),
        Span::styled("n", bold),
        Span::styled("o", dimmed),
    ]));

    let area = centered_rect(f.area(), width as u16, lines.len() as u16 + 2);
    let paragraph = Paragraph::new(lines).block(popup_block(None, palette));
    render_popup(f, area, paragraph);
}

pub fn render_confirm_remove(f: &mut Frame, app: &App) {
    let Some(ref plan) = app.pending_remove else {
        return;
    };
    let palette = &app.palette;

    let mut lines: Vec<Line> = Vec::new();

    lines.push(Line::from(vec![Span::styled(
        format!(" Remove {}?", plan.handle),
        Style::default().fg(palette.text),
    )]));
    lines.push(Line::from(""));

    if plan.is_dirty {
        lines.push(Line::from(vec![Span::styled(
            " Has uncommitted changes.",
            Style::default().fg(palette.danger),
        )]));
    }
    if plan.is_unmerged {
        lines.push(Line::from(vec![Span::styled(
            " Has unmerged commits.",
            Style::default().fg(palette.dimmed),
        )]));
    }

    if plan.keep_branch {
        lines.push(Line::from(vec![Span::styled(
            " Branch will be kept.",
            Style::default().fg(palette.dimmed),
        )]));
    } else {
        lines.push(Line::from(vec![Span::styled(
            " Branch will be deleted.",
            Style::default().fg(palette.dimmed),
        )]));
    }

    lines.push(Line::from(""));

    let branch_label = if plan.keep_branch {
        " delete branch"
    } else {
        " keep branch"
    };
    let action_line = if plan.is_dirty && !plan.force_armed {
        render_modal_footer_row(
            palette,
            &[("f", " force  "), ("n", " cancel  "), ("k", branch_label)],
        )
    } else if plan.is_dirty && plan.force_armed {
        render_modal_footer_row(
            palette,
            &[
                ("y", " confirm force  "),
                ("n", " cancel  "),
                ("k", branch_label),
            ],
        )
    } else {
        render_modal_footer_row(
            palette,
            &[("y", " remove  "), ("n", " cancel  "), ("k", branch_label)],
        )
    };
    lines.push(action_line);

    let height = lines.len() as u16 + 2;
    let width = 44;

    let area = centered_rect(f.area(), width, height);
    let block = popup_block(None, palette);
    let paragraph = Paragraph::new(Text::from(lines)).block(block);
    render_popup(f, area, paragraph);
}

const RESURRECT_MODAL_ROWS: usize = 10;
const RESURRECT_MODAL_WIDTH: u16 = 60;

pub fn render_confirm_resurrect_all(f: &mut Frame, app: &App) {
    let Some(ref batch) = app.pending_resurrect_all else {
        return;
    };
    let palette = &app.palette;
    let item_width = usize::from(RESURRECT_MODAL_WIDTH) - 4;
    let dimmed = Style::default().fg(palette.dimmed);
    let mut lines = vec![
        Line::from(Span::styled(
            format!(" Resurrect {} item(s)?", batch.len()),
            Style::default().fg(palette.text),
        )),
        Line::from(""),
    ];
    lines.extend(batch.iter().take(RESURRECT_MODAL_ROWS).map(|candidate| {
        let item = format!("{} / {}", candidate.repo_name, candidate.handle);
        let item = crate::util::truncate_with_ellipsis(&item, item_width);
        Line::from(Span::styled(format!(" {item}"), dimmed))
    }));
    let hidden = batch.len().saturating_sub(RESURRECT_MODAL_ROWS);
    if hidden > 0 {
        lines.push(Line::from(Span::styled(format!(" +{hidden} more"), dimmed)));
    }
    lines.push(Line::from(""));
    lines.push(render_modal_footer_row(
        palette,
        &[("y", " resurrect  "), ("n", " cancel")],
    ));

    let height = lines.len() as u16 + 2;
    let area = centered_rect(f.area(), RESURRECT_MODAL_WIDTH, height);
    let paragraph = Paragraph::new(Text::from(lines)).block(popup_block(None, palette));
    render_popup(f, area, paragraph);
}

pub fn render_resurrect_progress(f: &mut Frame, app: &App) {
    let Some(ref progress) = app.resurrect_progress else {
        return;
    };
    let palette = &app.palette;
    let spinner = super::super::spinner::SPINNER_FRAMES
        [app.spinner_frame as usize % super::super::spinner::SPINNER_FRAMES.len()];
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!(" {spinner} Resurrecting... "),
            Style::default().fg(palette.text),
        )),
        Line::from(Span::styled(
            format!(
                " {} ({}/{}) ",
                progress.label, progress.current, progress.total
            ),
            Style::default().fg(palette.dimmed),
        )),
        Line::from(""),
    ];
    let height = lines.len() as u16 + 2;
    let area = centered_rect(f.area(), RESURRECT_MODAL_WIDTH, height);
    let paragraph = Paragraph::new(lines).block(popup_block(None, palette));
    render_popup(f, area, paragraph);
}

const HELP_MIN_WIDTH: u16 = 44;
const HELP_KEY_WIDTH: u16 = 10;
const HELP_FRAME_WIDTH: u16 = 6;
const GRAPH_HELP_WIDTH: u16 = 78;

/// A row of the shape legend: its first mark in the key column, any other beside its word.
fn legend_row(
    palette: &ThemePalette,
    entries: &[(&'static str, &'static str, Style)],
) -> Row<'static> {
    let muted = Style::default().fg(palette.help_muted);
    let text = Style::default().fg(palette.text);
    let (mark, word, style) = entries[0];
    let separator = if word.is_empty() { "" } else { " · " };
    let width = if entries.len() > 1 { 12 } else { 0 };
    let others = entries.iter().skip(1).flat_map(|&(mark, word, style)| {
        [
            Span::styled(mark, style),
            Span::styled(" · ", muted),
            Span::styled(word, text),
        ]
    });
    let first = [
        Span::styled(separator, muted),
        Span::styled(format!("{word:<width$}"), text),
    ];
    Row::new(vec![
        Cell::from(Span::styled(format!(" {mark:>8}"), style)),
        Cell::from(Line::from(
            first.into_iter().chain(others).collect::<Vec<_>>(),
        )),
    ])
}

fn graph_legend(app: &App) -> Vec<(&'static str, &'static str, Style)> {
    let (numbers, meaning) = SPAWN_ORDER;
    let dimmed = Style::default().fg(app.palette.dimmed);
    legend(app).chain([(numbers, meaning, dimmed)]).collect()
}

fn help_block(title: &'static str, palette: &ThemePalette) -> Block<'static> {
    popup_block(Some(title), palette).title_bottom(Line::from(vec![
        Span::styled(" ", Style::default()),
        Span::styled("any key", Style::default().fg(palette.dimmed)),
        Span::styled(" to close ", Style::default().fg(palette.help_muted)),
    ]))
}

fn render_graph_help(
    f: &mut Frame,
    app: &App,
    keys: &[(String, &'static str)],
    shapes: &[(&'static str, &'static str, Style)],
) {
    let palette = &app.palette;
    let text = Style::default().fg(palette.text);
    let dimmed = Style::default().fg(palette.dimmed);
    let cell = |(key, does): &(String, &'static str)| {
        [
            Span::styled(format!(" {key:>8}"), dimmed.add_modifier(Modifier::BOLD)),
            Span::styled(" · ", Style::default().fg(palette.help_muted)),
            Span::styled(format!("{does:<25}"), text),
        ]
    };
    let (left, right) = keys.split_at(keys.len().div_ceil(2));
    let rows = left.iter().enumerate().map(|(index, key)| {
        let beside = right.get(index).into_iter().flat_map(cell);
        cell(key).into_iter().chain(beside).collect::<Line>()
    });
    let marks = shapes.iter().flat_map(|&(mark, word, style)| {
        [
            Span::styled(format!("  {mark}"), style),
            Span::styled(format!(" {word}"), text),
        ]
    });
    let lines: Vec<Line> = std::iter::once(Line::default())
        .chain(rows)
        .chain([Line::default(), marks.collect(), Line::default()])
        .collect();
    let height = lines.len() as u16 + 2;
    let area = centered_rect(f.area(), GRAPH_HELP_WIDTH, height);
    let block = help_block(context_title(Context::GraphNormal), palette);
    render_popup(f, area, Paragraph::new(lines).block(block));
}

pub fn render_help(f: &mut Frame, app: &App) {
    let ctx = get_help_context(app);
    let title = context_title(ctx);
    let keybindings = help_rows(ctx, app.config.dashboard.input_exit_key());

    let shapes: Vec<(&str, &str, Style)> = if ctx == Context::GraphNormal {
        graph_legend(app)
    } else {
        Vec::new()
    };

    if ctx == Context::GraphNormal && f.area().width >= GRAPH_HELP_WIDTH {
        render_graph_help(f, app, &keybindings, &shapes);
        return;
    }

    // One shape on a row after a blank one, or two on a row when the frame is too short.
    // Around the list: the blank rows at its top and before the shapes, and two borders.
    let spaced_height = keybindings.len() + shapes.len() + 4;
    let paired = !shapes.is_empty() && spaced_height > usize::from(f.area().height);
    let per_row = if paired { 2 } else { 1 };
    let gap = (!paired && !shapes.is_empty()).then_some(("", "", Style::default()));
    let shapes: Vec<_> = gap.into_iter().chain(shapes).collect();

    let row_count = (keybindings.len() + shapes.len().div_ceil(per_row)) as u16;
    let height = row_count + 5;
    let longest = keybindings.iter().map(|(_, desc)| desc.width()).max();
    let width =
        HELP_MIN_WIDTH.max(longest.unwrap_or_default() as u16 + HELP_KEY_WIDTH + HELP_FRAME_WIDTH);

    let palette = &app.palette;
    let block = help_block(title, palette);

    let mut rows: Vec<Row> = vec![Row::new(vec![Cell::from(""), Cell::from("")])];
    rows.extend(keybindings.into_iter().map(|(key, desc)| {
        Row::new(vec![
            Cell::from(Line::from(vec![
                Span::styled(" ", Style::default()),
                Span::styled(
                    format!("{:>8}", key),
                    Style::default()
                        .fg(palette.dimmed)
                        .add_modifier(Modifier::BOLD),
                ),
            ])),
            Cell::from(Line::from(vec![
                Span::styled(" · ", Style::default().fg(palette.help_muted)),
                Span::styled(desc, Style::default().fg(palette.text)),
            ])),
        ])
    }));

    rows.extend(
        shapes
            .chunks(per_row)
            .map(|entries| legend_row(palette, entries)),
    );

    let table = Table::new(
        rows,
        [Constraint::Length(HELP_KEY_WIDTH), Constraint::Min(25)],
    )
    .block(block)
    .column_spacing(0);

    render_popup(f, centered_rect(f.area(), width, height), table);
}

pub fn render_sweep_progress(f: &mut Frame, app: &App) {
    let Some(ref progress) = app.sweep_progress else {
        return;
    };
    let palette = &app.palette;
    let spinner = super::super::spinner::SPINNER_FRAMES
        [app.spinner_frame as usize % super::super::spinner::SPINNER_FRAMES.len()];

    let lines = vec![
        Line::from(""),
        Line::from(vec![Span::styled(
            format!(" {spinner} Removing worktrees... "),
            Style::default().fg(palette.text),
        )]),
        Line::from(vec![Span::styled(
            format!(
                " {} ({}/{}) ",
                progress.handle, progress.current, progress.total
            ),
            Style::default().fg(palette.dimmed),
        )]),
        Line::from(""),
    ];

    let height = lines.len() as u16 + 2;
    let content_width = lines.iter().map(|l| l.width()).max().unwrap_or(30);
    let width = (content_width as u16 + 4).max(36);
    let area = centered_rect(f.area(), width, height);
    let block = popup_block(Some("Sweep"), palette);
    let paragraph = Paragraph::new(Text::from(lines)).block(block);
    render_popup(f, area, paragraph);
}

pub fn render_sweep(f: &mut Frame, app: &App) {
    let Some(ref sweep) = app.pending_sweep else {
        return;
    };
    let palette = &app.palette;

    if sweep.candidates.is_empty() {
        let lines = vec![
            Line::from(""),
            render_empty_state(" No merged or gone worktrees found.", palette),
            Line::from(""),
        ];

        let height = lines.len() as u16 + 2;
        let width = 38;
        let area = centered_rect(f.area(), width, height);
        let block = popup_block(Some("Sweep"), palette);
        let paragraph = Paragraph::new(Text::from(lines)).block(block);
        render_popup(f, area, paragraph);
        return;
    }

    let selected_count = sweep.candidates.iter().filter(|c| c.selected).count();

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(""));

    for (i, candidate) in sweep.candidates.iter().enumerate() {
        let cursor = if i == sweep.cursor { "> " } else { "  " };
        let cursor_style = Style::default().fg(palette.text);

        if candidate.is_dirty {
            lines.push(Line::from(vec![
                Span::styled(cursor, cursor_style),
                render_modal_dim_text(
                    palette,
                    &format!(
                        "[ ] {} ({}, dirty)",
                        candidate.handle,
                        candidate.reason.label()
                    ),
                ),
            ]));
        } else {
            let checkbox = if candidate.selected { "[x]" } else { "[ ]" };
            let style = Style::default().fg(palette.text);
            lines.push(Line::from(vec![
                Span::styled(cursor, cursor_style),
                Span::styled(format!("{} {} ", checkbox, candidate.handle), style),
                render_modal_dim_text(palette, &format!("({})", candidate.reason.label())),
            ]));
        }
    }

    lines.push(Line::from(""));

    let remove_label = if selected_count > 0 {
        format!(" remove ({})", selected_count)
    } else {
        " remove".to_string()
    };
    lines.push(render_modal_footer_row(
        palette,
        &[
            ("Space", " toggle  "),
            ("Enter", &remove_label),
            ("", "  "),
            ("Esc", " cancel"),
        ],
    ));

    let height = lines.len() as u16 + 2;
    let content_width = sweep
        .candidates
        .iter()
        .map(|c| 2 + 4 + c.handle.len() + c.reason.label().len() + 10)
        .max()
        .unwrap_or(30);
    let width = (content_width as u16 + 4).max(44);

    let area = centered_rect(f.area(), width, height);
    let block = popup_block(Some("Sweep"), palette);
    let paragraph = Paragraph::new(Text::from(lines)).block(block);
    render_popup(f, area, paragraph);
}

fn render_filter_line(filter: &str, palette: &ThemePalette) -> Line<'static> {
    if filter.is_empty() {
        Line::from(vec![
            Span::styled(" /", Style::default().fg(palette.dimmed)),
            Span::styled("_", Style::default().fg(palette.dimmed)),
        ])
    } else {
        Line::from(vec![
            Span::styled(" /", Style::default().fg(palette.dimmed)),
            Span::styled(filter.to_string(), Style::default().fg(palette.text)),
            Span::styled("_", Style::default().fg(palette.text)),
        ])
    }
}

fn render_empty_state(text: &str, palette: &ThemePalette) -> Line<'static> {
    Line::from(vec![Span::styled(
        text.to_string(),
        Style::default().fg(palette.dimmed),
    )])
}

fn render_modal_key_text(palette: &ThemePalette, text: &str) -> Span<'static> {
    Span::styled(
        text.to_string(),
        Style::default()
            .fg(palette.text)
            .add_modifier(Modifier::BOLD),
    )
}

fn render_modal_dim_text(palette: &ThemePalette, text: &str) -> Span<'static> {
    Span::styled(text.to_string(), Style::default().fg(palette.dimmed))
}

pub(super) fn render_modal_footer_row(
    palette: &ThemePalette,
    pairs: &[(&str, &str)],
) -> Line<'static> {
    let mut spans = Vec::with_capacity(1 + pairs.len() * 2);
    spans.push(Span::raw(" "));

    for (key, label) in pairs {
        if !key.is_empty() {
            spans.push(render_modal_key_text(palette, key));
        }
        spans.push(render_modal_dim_text(palette, label));
    }

    Line::from(spans)
}

fn append_blank_lines(lines: &mut Vec<Line>, count: usize) {
    for _ in 0..count {
        lines.push(Line::from(""));
    }
}

fn scroll_window(cursor: usize, total: usize, max_visible: usize) -> (usize, usize) {
    let start = if total <= max_visible || cursor < max_visible / 2 {
        0
    } else if cursor + max_visible / 2 >= total {
        total.saturating_sub(max_visible)
    } else {
        cursor - max_visible / 2
    };
    let end = (start + max_visible).min(total);
    (start, end)
}

pub fn render_base_picker(f: &mut Frame, app: &App) {
    let Some(ref picker) = app.pending_base_picker else {
        return;
    };
    let palette = &app.palette;

    let filtered = picker.filtered();

    let content_width = picker
        .branches
        .iter()
        .map(|b| 2 + b.len())
        .max()
        .unwrap_or(20);
    let width = (content_width as u16 + 4).clamp(44, 60);
    let area = f.area();
    let height = (area.height * 2 / 5).clamp(10, 25);
    let max_visible: usize = height.saturating_sub(6) as usize;

    let mut lines: Vec<Line> = Vec::new();

    lines.push(render_filter_line(&picker.filter, palette));

    lines.push(Line::from(""));

    if filtered.is_empty() {
        lines.push(render_empty_state(" No matching branches.", palette));
        append_blank_lines(&mut lines, max_visible.saturating_sub(1));
    } else {
        let (start, end) = scroll_window(picker.cursor, filtered.len(), max_visible);

        for (fi, &idx) in filtered.iter().enumerate().take(end).skip(start) {
            let branch = &picker.branches[idx];
            let cursor = if fi == picker.cursor { "> " } else { "  " };

            let is_current = picker.current_base.as_ref().is_some_and(|b| b == branch);

            let name_style = if is_current {
                Style::default().fg(palette.accent)
            } else {
                Style::default().fg(palette.text)
            };

            lines.push(Line::from(vec![
                Span::styled(cursor, Style::default().fg(palette.text)),
                Span::styled(branch.clone(), name_style),
            ]));
        }

        append_blank_lines(
            &mut lines,
            max_visible.saturating_sub(end.saturating_sub(start)),
        );
    }

    lines.push(Line::from(""));

    lines.push(render_modal_footer_row(
        palette,
        &[("Enter", " set base  "), ("Esc", " cancel")],
    ));

    let popup_area = centered_rect(f.area(), width, height);

    let block = popup_block(Some("Set Base Branch"), palette);
    let paragraph = Paragraph::new(Text::from(lines)).block(block);

    render_popup(f, popup_area, paragraph);
}

pub fn render_project_picker(f: &mut Frame, app: &App) {
    let Some(ref picker) = app.pending_project_picker else {
        return;
    };
    let palette = &app.palette;

    let filtered = picker.filtered();

    let mut lines: Vec<Line> = Vec::new();

    if !picker.filter.is_empty() {
        lines.push(render_filter_line(&picker.filter, palette));
    }

    lines.push(Line::from(""));

    if filtered.is_empty() {
        lines.push(render_empty_state(" No matching projects.", palette));
    } else {
        for (fi, &idx) in filtered.iter().enumerate() {
            let project = &picker.projects[idx];
            let cursor = if fi == picker.cursor { "> " } else { "  " };

            let is_current = picker
                .current_name
                .as_ref()
                .is_some_and(|n| *n == project.name);

            let name_style = if is_current {
                Style::default().fg(palette.accent)
            } else {
                Style::default().fg(palette.text)
            };

            lines.push(Line::from(vec![
                Span::styled(cursor, Style::default().fg(palette.text)),
                Span::styled(project.name.clone(), name_style),
            ]));
        }
    }

    lines.push(Line::from(""));

    lines.push(render_modal_footer_row(
        palette,
        &[("Enter", " switch  "), ("Esc", " cancel")],
    ));

    let height = lines.len() as u16 + 2;
    let content_width = picker
        .projects
        .iter()
        .map(|p| 2 + p.name.len())
        .max()
        .unwrap_or(20);
    let width = (content_width as u16 + 4).clamp(36, 60);

    let area = centered_rect(f.area(), width, height);
    let block = popup_block(Some("Switch Project"), palette);
    let paragraph = Paragraph::new(Text::from(lines)).block(block);

    render_popup(f, area, paragraph);
}

pub fn render_row_context(f: &mut Frame, app: &App) {
    let Some(menu) = &app.pending_row_context else {
        return;
    };
    let area = menu.area(f.area());
    let inner_width = area.width.saturating_sub(2) as usize;
    let lines = menu
        .commands
        .iter()
        .enumerate()
        .map(|(index, command)| {
            let selected = index == menu.cursor;
            let label_style = if selected {
                Style::default().fg(app.palette.accent)
            } else {
                Style::default().fg(app.palette.text)
            };
            let prefix = if selected { "> " } else { "  " };
            let used = 2 + command.label.len() + command.key_hint.len();
            let padding = inner_width.saturating_sub(used);
            Line::from(vec![
                Span::styled(prefix, label_style),
                Span::styled(command.label, label_style),
                Span::raw(" ".repeat(padding)),
                Span::styled(command.key_hint, Style::default().fg(app.palette.dimmed)),
            ])
        })
        .collect::<Vec<_>>();
    let title = match menu.kind {
        RowContextKind::Agent => "Agent actions",
        RowContextKind::Worktree => "Worktree actions",
    };
    let paragraph = Paragraph::new(Text::from(lines)).block(popup_block(Some(title), &app.palette));
    render_popup(f, area, paragraph);
}

pub fn render_command_palette(f: &mut Frame, app: &App) {
    let Some(ref palette) = app.pending_command_palette else {
        return;
    };
    let palette_ref = &app.palette;

    let filtered = palette.filtered();

    let area = f.area();
    let width = (area.width * 3 / 5).clamp(40, 70);
    let height = (area.height * 2 / 5).clamp(10, 25);
    let overhead: u16 = 6;
    let max_visible: usize = height.saturating_sub(overhead) as usize;

    let popup_width = width.min(area.width);
    let popup_height = height.min(area.height);
    let inner_width = popup_width.saturating_sub(2) as usize;

    let mut lines: Vec<Line> = Vec::new();

    lines.push(render_filter_line(&palette.filter, palette_ref));

    lines.push(Line::from(""));

    if filtered.is_empty() {
        lines.push(render_empty_state(" No matching commands.", palette_ref));
        append_blank_lines(&mut lines, max_visible.saturating_sub(1));
    } else {
        let total = filtered.len();
        let (start, end) = scroll_window(palette.cursor, total, max_visible);

        for (fi, &idx) in filtered.iter().enumerate().take(end).skip(start) {
            let cmd = &palette.commands[idx];
            let is_selected = fi == palette.cursor;
            let cursor_str = if is_selected { "> " } else { "  " };

            let label_style = if is_selected {
                Style::default().fg(palette_ref.accent)
            } else {
                Style::default().fg(palette_ref.text)
            };

            let mut spans = vec![
                Span::styled(cursor_str, Style::default().fg(palette_ref.text)),
                Span::styled(cmd.label, label_style),
            ];

            if !cmd.key_hint.is_empty() {
                let label_len = 2 + cmd.label.len() + 1 + cmd.key_hint.len();
                let pad = inner_width.saturating_sub(label_len);
                spans.push(Span::raw(" ".repeat(pad)));
                spans.push(Span::styled(
                    cmd.key_hint,
                    Style::default()
                        .fg(palette_ref.dimmed)
                        .add_modifier(Modifier::BOLD),
                ));
            }

            lines.push(Line::from(spans));
        }

        append_blank_lines(
            &mut lines,
            max_visible.saturating_sub(end.saturating_sub(start)),
        );
    }

    lines.push(Line::from(""));

    lines.push(render_modal_footer_row(
        palette_ref,
        &[("Enter", " run  "), ("Esc", " cancel")],
    ));

    let popup_area = centered_rect(f.area(), popup_width, popup_height);

    let block = popup_block(Some("Command Palette"), palette_ref);
    let paragraph = Paragraph::new(Text::from(lines)).block(block);

    render_popup(f, popup_area, paragraph);
}

pub fn render_add_worktree(f: &mut Frame, app: &App) {
    use super::super::app::{AddWorktreeMode, PrListState};

    let Some(ref state) = app.pending_add_worktree else {
        return;
    };
    let palette = &app.palette;

    let is_pr_mode = state.mode == AddWorktreeMode::Pr;

    let area = f.area();
    let width = (area.width * 3 / 5).clamp(44, 80);

    let area = f.area();
    let height = (area.height * 2 / 5).clamp(10, 25);
    let has_action_row = !is_pr_mode && !state.filter.trim().is_empty();
    let overhead: u16 = 7 + if has_action_row { 1 } else { 0 };
    let max_visible: usize = height.saturating_sub(overhead) as usize;

    let mut lines: Vec<Line> = Vec::new();

    lines.push(render_filter_line(&state.filter, palette));

    lines.push(Line::from(""));

    if is_pr_mode {
        match &state.pr_list {
            Some(PrListState::Loading) => {
                lines.push(Line::from(vec![Span::styled(
                    " Loading PRs...",
                    Style::default().fg(palette.dimmed),
                )]));
                append_blank_lines(&mut lines, max_visible.saturating_sub(1));
            }
            Some(PrListState::Loaded { prs, .. }) => {
                let filtered = state.filtered_prs();
                if filtered.is_empty() {
                    lines.push(Line::from(vec![Span::styled(
                        if state.filter.is_empty() {
                            " No open PRs."
                        } else {
                            " No matching PRs."
                        },
                        Style::default().fg(palette.dimmed),
                    )]));
                    append_blank_lines(&mut lines, max_visible.saturating_sub(1));
                } else {
                    let total = filtered.len();
                    let (start, end) = scroll_window(state.cursor, total, max_visible);

                    for (fi, &idx) in filtered.iter().enumerate().take(end).skip(start) {
                        let pr = &prs[idx];
                        let is_selected = fi == state.cursor;
                        let cursor_str = if is_selected { "> " } else { "  " };

                        let title_style = if is_selected {
                            Style::default().fg(palette.accent)
                        } else {
                            Style::default().fg(palette.text)
                        };

                        let mut spans = vec![
                            Span::styled(cursor_str, Style::default().fg(palette.text)),
                            Span::styled(
                                format!("#{} ", pr.number),
                                Style::default().fg(palette.dimmed),
                            ),
                            Span::styled(pr.title.clone(), title_style),
                        ];
                        if pr.is_draft {
                            spans.push(render_modal_dim_text(palette, " [draft]"));
                        }

                        lines.push(Line::from(spans));
                    }

                    append_blank_lines(
                        &mut lines,
                        max_visible.saturating_sub(end.saturating_sub(start)),
                    );
                }
            }
            Some(PrListState::Error { message }) => {
                lines.push(Line::from(vec![Span::styled(
                    format!(" {}", message),
                    Style::default().fg(palette.danger),
                )]));
                append_blank_lines(&mut lines, max_visible.saturating_sub(1));
            }
            None => {
                append_blank_lines(&mut lines, max_visible);
            }
        }
    } else {
        let filtered = state.filtered();

        if !state.filter.trim().is_empty() {
            let cursor_str = if state.cursor == 0 { "> " } else { "  " };
            let action_style = if state.cursor == 0 {
                Style::default()
                    .fg(palette.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(palette.text)
            };

            let label = if let Some(pr_num) = state.detected_pr_number() {
                format!("+ Checkout PR #{}", pr_num)
            } else {
                format!("+ Create \"{}\"", state.filter.trim())
            };

            lines.push(Line::from(vec![
                Span::styled(cursor_str, Style::default().fg(palette.text)),
                Span::styled(label, action_style),
            ]));
        }

        if filtered.is_empty() && state.filter.trim().is_empty() {
            lines.push(Line::from(vec![Span::styled(
                " Type to search or create...",
                Style::default().fg(palette.dimmed),
            )]));
            append_blank_lines(&mut lines, max_visible.saturating_sub(1));
        } else if filtered.is_empty() {
            append_blank_lines(&mut lines, max_visible);
        } else {
            let has_create_row = !state.filter.trim().is_empty();
            let branch_cursor = if has_create_row {
                state.cursor.checked_sub(1)
            } else {
                Some(state.cursor)
            };

            let total = filtered.len();
            let effective_cursor = branch_cursor.unwrap_or(0);
            let (start, end) = scroll_window(effective_cursor, total, max_visible);

            for (fi, &idx) in filtered.iter().enumerate().take(end).skip(start) {
                let branch = &state.branches[idx];
                let is_selected = branch_cursor == Some(fi);
                let cursor_str = if is_selected { "> " } else { "  " };
                let is_occupied = state.occupied_branches.contains(branch);

                let branch_style = if is_occupied {
                    Style::default().fg(palette.dimmed)
                } else if is_selected {
                    Style::default().fg(palette.accent)
                } else {
                    Style::default().fg(palette.text)
                };

                let mut spans = vec![
                    Span::styled(cursor_str, Style::default().fg(palette.text)),
                    Span::styled(branch.clone(), branch_style),
                ];
                if is_occupied {
                    spans.push(render_modal_dim_text(palette, " (in use)"));
                }

                lines.push(Line::from(spans));
            }

            append_blank_lines(
                &mut lines,
                max_visible.saturating_sub(end.saturating_sub(start)),
            );
        }
    }

    if !is_pr_mode {
        let has_create_row = !state.filter.trim().is_empty();
        let hint = if has_create_row && state.cursor == 0 {
            if state.detected_pr_number().is_some() {
                None
            } else {
                Some(format!("New branch from {}", state.base_branch))
            }
        } else {
            let branch_cursor = if has_create_row {
                state.cursor.checked_sub(1)
            } else {
                Some(state.cursor)
            };
            let filtered = state.filtered();
            branch_cursor
                .and_then(|bc| filtered.get(bc))
                .map(|&idx| format!("Worktree for existing branch '{}'", state.branches[idx]))
        };
        if let Some(hint) = hint {
            lines.push(Line::from(vec![Span::styled(
                format!(" {}", hint),
                Style::default().fg(palette.dimmed),
            )]));
        } else {
            lines.push(Line::from(""));
        }
    } else {
        lines.push(Line::from(""));
    }

    if is_pr_mode {
        lines.push(render_modal_footer_row(
            palette,
            &[
                ("Enter", " checkout  "),
                ("^p", " branches  "),
                ("Esc", " cancel"),
            ],
        ));
    } else {
        lines.push(render_modal_footer_row(
            palette,
            &[
                ("Enter", " select  "),
                ("^b", " base  "),
                ("^p", " PRs  "),
                ("Esc", " cancel"),
            ],
        ));
    }
    lines.push(Line::from(""));

    let popup_area = centered_rect(f.area(), width, height);

    let title_text = if is_pr_mode {
        "Checkout PR"
    } else {
        "Add Worktree"
    };

    let mut block = popup_block(Some(title_text), palette);

    if !is_pr_mode {
        let base_title = if state.editing_base {
            Line::from(vec![
                Span::styled(" Base: ", Style::default().fg(palette.dimmed)),
                Span::styled(
                    state.base_filter.clone(),
                    Style::default().fg(palette.accent),
                ),
                Span::styled("_ ", Style::default().fg(palette.accent)),
            ])
        } else {
            Line::from(vec![
                Span::styled(" Base: ", Style::default().fg(palette.dimmed)),
                Span::styled(
                    format!("{} ", state.base_branch),
                    Style::default().fg(palette.text),
                ),
            ])
        };
        block = block.title_bottom(base_title);
    }

    let paragraph = Paragraph::new(Text::from(lines)).block(block);

    render_popup(f, popup_area, paragraph);
}

fn orchestrator_step_header(
    picker: &super::super::orchestrator_picker::OrchestratorPicker,
) -> String {
    use super::super::orchestrator_picker::PickerStep;

    let total_steps = if picker.step != PickerStep::Harness
        && picker.selected_harness().is_some_and(|h| !h.has_effort)
    {
        2
    } else {
        3
    };
    let harness = picker
        .selected_harness()
        .map(|h| h.name.as_str())
        .unwrap_or("");

    match picker.step {
        PickerStep::Harness => " Step 1/3: Select harness".to_string(),
        PickerStep::Model => format!(" Step 2/{total_steps}: Select or type model ({harness})"),
        PickerStep::Effort => {
            let model = picker.selected_model_preview().unwrap_or("");
            format!(" Step 3/3: Select effort ({harness} / {model})")
        }
    }
}

fn orchestrator_confirm_label(
    picker: &super::super::orchestrator_picker::OrchestratorPicker,
) -> &'static str {
    use super::super::orchestrator_picker::PickerStep;

    match picker.step {
        PickerStep::Effort => " start  ",
        PickerStep::Model if picker.selected_harness().is_some_and(|h| !h.has_effort) => " start  ",
        _ => " next  ",
    }
}

fn render_orchestrator_harness_step(
    picker: &super::super::orchestrator_picker::OrchestratorPicker,
    palette: &ThemePalette,
    lines: &mut Vec<Line<'static>>,
) {
    for (i, harness) in picker.harnesses.iter().enumerate() {
        let cursor = if i == picker.harness_cursor {
            "> "
        } else {
            "  "
        };
        let mut spans = vec![Span::styled(cursor, Style::default().fg(palette.text))];
        let name_style = if !harness.installed {
            Style::default().fg(palette.dimmed)
        } else if i == picker.harness_cursor {
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.text)
        };
        spans.push(Span::styled(harness.name.clone(), name_style));
        if !harness.installed {
            spans.push(Span::styled(
                format!(" ({} not installed)", harness.command),
                Style::default().fg(palette.danger),
            ));
        }
        lines.push(Line::from(spans));
    }
}

fn render_orchestrator_model_step(
    picker: &super::super::orchestrator_picker::OrchestratorPicker,
    palette: &ThemePalette,
    lines: &mut Vec<Line<'static>>,
) {
    let input_line = if picker.model_input.is_empty() {
        Line::from(vec![
            Span::styled(" Custom: ", Style::default().fg(palette.dimmed)),
            Span::styled(
                "(type to override, or pick below)",
                Style::default().fg(palette.dimmed),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(" Custom: ", Style::default().fg(palette.dimmed)),
            Span::styled(
                picker.model_input.clone(),
                Style::default()
                    .fg(palette.accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("_", Style::default().fg(palette.accent)),
        ])
    };
    lines.push(input_line);
    lines.push(Line::from(""));

    let models = picker.current_models();
    if models.is_empty() {
        lines.push(render_empty_state(
            " No preset models; type a model name.",
            palette,
        ));
        return;
    }

    let using_preset = picker.model_input.trim().is_empty();
    for (i, model) in models.iter().enumerate() {
        let selected = using_preset && i == picker.model_cursor;
        let cursor = if selected { "> " } else { "  " };
        let style = if selected {
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD)
        } else if using_preset {
            Style::default().fg(palette.text)
        } else {
            Style::default().fg(palette.dimmed)
        };
        lines.push(Line::from(vec![
            Span::styled(cursor, Style::default().fg(palette.text)),
            Span::styled(model.clone(), style),
        ]));
    }
}

fn render_orchestrator_effort_step(
    picker: &super::super::orchestrator_picker::OrchestratorPicker,
    palette: &ThemePalette,
    lines: &mut Vec<Line<'static>>,
) {
    for (i, effort) in picker.efforts.iter().enumerate() {
        let selected = i == picker.effort_cursor;
        let cursor = if selected { "> " } else { "  " };
        let style = if selected {
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.text)
        };
        lines.push(Line::from(vec![
            Span::styled(cursor, Style::default().fg(palette.text)),
            Span::styled(effort.clone(), style),
        ]));
    }
}

fn orchestrator_row(
    cursor: bool,
    text: String,
    detail: String,
    palette: &ThemePalette,
) -> Line<'static> {
    let (marker, style) = if cursor {
        (
            "> ",
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        ("  ", Style::default().fg(palette.text))
    };
    Line::from(vec![
        Span::styled(marker, Style::default().fg(palette.text)),
        Span::styled(text, style),
        Span::styled(detail, Style::default().fg(palette.dimmed)),
    ])
}

pub fn render_orchestrator_list(f: &mut Frame, app: &App) {
    let Some(ref list) = app.pending_orchestrator_list else {
        return;
    };
    let palette = &app.palette;
    let home = home::home_dir();

    let mut lines: Vec<Line<'static>> = list
        .entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let dir = home
                .as_deref()
                .and_then(|home| entry.dir.strip_prefix(home).ok())
                .map(|rest| format!("~/{}", rest.display()))
                .unwrap_or_else(|| entry.dir.display().to_string());
            let detail = match &entry.selection {
                Some(selection) => format!("  {selection}  {dir}"),
                None => format!("  {dir}"),
            };
            orchestrator_row(i == list.cursor, entry.window_name.clone(), detail, palette)
        })
        .collect();
    lines.push(orchestrator_row(
        list.cursor == list.entries.len(),
        "New orchestrator".to_string(),
        String::new(),
        palette,
    ));
    lines.push(Line::from(""));
    lines.push(render_modal_footer_row(
        palette,
        &[("Enter", " select  "), ("Esc", " cancel")],
    ));

    let height = (lines.len() as u16 + 2).min(f.area().height);
    let content_width = lines.iter().map(Line::width).max().unwrap_or(36);
    let width = (content_width as u16 + 4).max(44).min(f.area().width);
    let popup_area = centered_rect(f.area(), width, height);
    let block = popup_block(Some("Orchestrators"), palette);
    let scroll = (list.cursor as u16 + 3).saturating_sub(height);
    let paragraph = Paragraph::new(Text::from(lines))
        .block(block)
        .scroll((scroll, 0));

    render_popup(f, popup_area, paragraph);
}

fn picker_codemaxxing_line(
    picker: &super::super::orchestrator_picker::OrchestratorPicker,
    palette: &ThemePalette,
) -> Line<'static> {
    let dimmed = Style::default().fg(palette.dimmed);
    let warning = Style::default().fg(palette.warning);
    let mut spans = if picker.codemaxxing {
        vec![
            Span::styled(" ⚡ Codemaxxing: ", warning),
            Span::styled(
                "ON (orchestrator + new agents)",
                warning.add_modifier(Modifier::BOLD),
            ),
        ]
    } else {
        vec![Span::styled(" Codemaxxing: off", dimmed)]
    };
    if picker.codemaxxing_from_project {
        spans.push(Span::styled(" · project setting", dimmed));
    }
    Line::from(spans)
}

pub fn render_orchestrator_picker(f: &mut Frame, app: &App) {
    use super::super::orchestrator_picker::PickerStep;

    let Some(ref picker) = app.pending_orchestrator_picker else {
        return;
    };
    let palette = &app.palette;

    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(
            orchestrator_step_header(picker),
            Style::default().fg(palette.dimmed),
        )),
        Line::from(""),
    ];

    match picker.step {
        PickerStep::Harness => render_orchestrator_harness_step(picker, palette, &mut lines),
        PickerStep::Model => render_orchestrator_model_step(picker, palette, &mut lines),
        PickerStep::Effort => render_orchestrator_effort_step(picker, palette, &mut lines),
    }

    if let Some(ref error) = picker.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(" {error}"),
            Style::default().fg(palette.danger),
        )));
    }

    lines.push(Line::from(""));
    lines.push(picker_codemaxxing_line(picker, palette));

    lines.push(Line::from(""));
    lines.push(render_modal_footer_row(
        palette,
        &[
            ("Enter", orchestrator_confirm_label(picker)),
            ("Tab", " codemaxxing"),
            ("Esc", " cancel"),
        ],
    ));

    let height = (lines.len() as u16 + 2).min(f.area().height);
    let content_width = lines.iter().map(Line::width).max().unwrap_or(36);
    let width = (content_width as u16 + 4).clamp(44, 68);
    let popup_area = centered_rect(f.area(), width, height);
    let block = popup_block(Some("Start Orchestrator"), palette);
    let paragraph = Paragraph::new(Text::from(lines)).block(block);

    render_popup(f, popup_area, paragraph);
}
