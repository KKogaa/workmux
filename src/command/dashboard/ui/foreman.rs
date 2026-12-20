use std::path::Path;

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use super::super::app::App;
use super::super::foreman_panel::{
    ForemanEntry, ForemanPanel, Offer, filtered_known_repos, offered, parked,
};
use super::super::foreman_row::{ForemanRow, ForemanStatus};
use super::format::truncate;
use super::help::render_modal_footer_row;
use super::popup::{centered_rect, popup_block, render_popup};
use super::theme::ThemePalette;

const SEPARATOR: &str = " \u{b7} ";
const INDENT: &str = "  ";
const UNMANAGED: &str = "never started \u{b7} orchestrator without foreman";
const LABEL_WIDTH: usize = "  foreman: ".len();
const MAX_MULTI_FOREMAN_ROWS: usize = 4;

pub(in crate::command::dashboard) fn foreman_stack_height(app: &App, area: Rect) -> u16 {
    let visible = app.visible_foreman_entries();
    if visible.is_empty() {
        return 0;
    }
    if app.is_single_default_foreman_view() {
        return visible[0].row.as_ref().map_or(0, |row| {
            foreman_lines(row, &app.palette, area.width).len() as u16
        });
    }
    let cap = usize::from(area.height.saturating_sub(12)).min(MAX_MULTI_FOREMAN_ROWS);
    visible.len().min(cap.max(1)) as u16
}

pub(in crate::command::dashboard) fn foreman_stack_lines(
    app: &App,
    area: Rect,
) -> Vec<Line<'static>> {
    let visible = app.visible_foreman_entries();
    if visible.is_empty() {
        return Vec::new();
    }
    if app.is_single_default_foreman_view() {
        return visible[0]
            .row
            .as_ref()
            .map_or_else(Vec::new, |row| foreman_lines(row, &app.palette, area.width));
    }
    let cap = usize::from(area.height.saturating_sub(12)).clamp(1, MAX_MULTI_FOREMAN_ROWS);
    let width = usize::from(area.width);
    if visible.len() <= cap {
        return visible
            .into_iter()
            .map(|entry| compact_foreman_line(entry, &app.palette, width))
            .collect();
    }
    let shown = cap.saturating_sub(1);
    let mut lines: Vec<Line<'static>> = visible
        .iter()
        .take(shown)
        .map(|entry| compact_foreman_line(entry, &app.palette, width))
        .collect();
    let hidden = visible.len() - shown;
    let suffix = if hidden == 1 { "" } else { "s" };
    lines.push(Line::styled(
        truncate(
            &format!("  +{hidden} more foreman repo{suffix} (F)"),
            width.max(1),
        ),
        Style::default().fg(app.palette.dimmed),
    ));
    lines
}

fn compact_foreman_line(
    entry: &ForemanEntry,
    palette: &ThemePalette,
    width: usize,
) -> Line<'static> {
    let name = one_line(&entry.target.name);
    match &entry.row {
        Some(ForemanRow::Unreadable) => Line::styled(
            truncate(&format!("  {name}: unreadable record"), width.max(1)),
            Style::default().fg(palette.danger),
        ),
        Some(ForemanRow::Status(status)) => {
            let max = status
                .max_orchestrators
                .map_or_else(String::new, |max| format!("/{max}"));
            let text = format!(
                "  {name}{SEPARATOR}{}{SEPARATOR}cycle {}{SEPARATOR}orch {}{max}{SEPARATOR}parked {}",
                status.state,
                status.cycle,
                status.live_orchestrators,
                status.parked.len()
            );
            Line::styled(
                truncate(&text, width.max(1)),
                Style::default().fg(palette.text),
            )
        }
        Some(ForemanRow::Unmanaged) => Line::styled(
            truncate(&format!("  {name}{SEPARATOR}{UNMANAGED}"), width.max(1)),
            Style::default().fg(palette.danger),
        ),
        None => Line::styled(
            truncate(&format!("  {name}{SEPARATOR}never started"), width.max(1)),
            Style::default().fg(palette.dimmed),
        ),
    }
}

pub(super) fn render_foreman_stack(f: &mut Frame, app: &App, area: Rect) {
    let lines = foreman_stack_lines(app, area);
    f.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
pub(super) fn render_foreman_row(
    f: &mut Frame,
    row: &ForemanRow,
    palette: &ThemePalette,
    area: Rect,
) {
    let lines = foreman_lines(row, palette, area.width);
    f.render_widget(Paragraph::new(lines), area);
}

pub(super) fn render_foreman_panel(f: &mut Frame, app: &App) {
    let Some(panel) = &app.foreman_panel else {
        return;
    };
    let area = f.area();
    let max_width = usize::from(area.width.saturating_sub(4)).max(20);
    let (title, lines) = match panel {
        ForemanPanel::PickRepo {
            cursor,
            filter,
            filtering,
        } => (
            "Foreman \u{b7} Repositories".to_string(),
            picker_lines(app, *cursor, filter, *filtering, max_width),
        ),
        _ => {
            let Some(target) = app.active_foreman_target() else {
                return;
            };
            let title = if app.known_repos.len() > 1
                || app.default_foreman_repo.as_ref() != Some(&target.repo)
            {
                format!("Foreman \u{b7} {}", one_line(&target.name))
            } else {
                "Foreman".to_string()
            };
            let row = app.active_foreman_row();
            (
                title,
                panel_lines(panel, row, target.store.dir(), &app.palette),
            )
        }
    };
    let content = lines.iter().map(Line::width).max().unwrap_or(0) as u16;
    let width = content.saturating_add(4).clamp(44, area.width.max(44));
    let inner = usize::from(width.min(area.width).saturating_sub(2)).max(1);
    let rows: usize = lines
        .iter()
        .map(|line| textwrap::wrap(&line.to_string(), inner).len().max(1))
        .sum();
    let popup = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(popup_block(Some(&title), &app.palette));
    let height = (rows as u16)
        .saturating_add(2)
        .min(area.height.saturating_sub(2).max(3));
    render_popup(f, centered_rect(area, width, height), popup);
}

fn picker_lines(
    app: &App,
    cursor: usize,
    filter: &str,
    filtering: bool,
    max_width: usize,
) -> Vec<Line<'static>> {
    let text = Style::default().fg(app.palette.text);
    let dimmed = Style::default().fg(app.palette.dimmed);
    let accent = Style::default()
        .fg(app.palette.header)
        .add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();

    if filtering || !filter.is_empty() {
        let suffix = if filtering { "_" } else { "" };
        lines.push(Line::styled(
            truncate(&format!("/ {filter}{suffix}"), max_width),
            accent,
        ));
    }

    let items = filtered_known_repos(&app.known_repos, filter);
    if app.known_repos.is_empty() {
        lines.push(Line::styled("No repositories found.", text));
        lines.push(Line::styled(
            "Configure repos.roots in config.yaml or run:",
            dimmed,
        ));
        lines.push(Line::styled("  workmux repos add <path>", text));
        lines.push(Line::from(""));
        lines.push(render_modal_footer_row(&app.palette, &[("Esc", " close")]));
        return lines;
    }

    if items.is_empty() {
        lines.push(Line::styled("No matching repositories.", dimmed));
    } else {
        let has_focused = items.iter().any(|r| r.focused);
        let has_other = items.iter().any(|r| !r.focused);
        let mixed = has_focused && has_other;
        let selected = cursor.min(items.len().saturating_sub(1));
        let mut saw_other = false;
        if mixed {
            lines.push(Line::styled("Focus", dimmed));
        }
        for (idx, repo) in items.iter().enumerate() {
            if mixed && !repo.focused && !saw_other {
                saw_other = true;
                lines.push(Line::styled("Known", dimmed));
            }
            let pointer = if idx == selected { ">" } else { " " };
            let star = if repo.focused { "*" } else { " " };
            let summary = match app.known_repo_rows.get(&repo.path) {
                Some(ForemanRow::Unreadable) => "unreadable".to_string(),
                Some(ForemanRow::Unmanaged) => UNMANAGED.to_string(),
                Some(ForemanRow::Status(status)) => {
                    let mut s = format!("{}{SEPARATOR}c{}", status.state, status.cycle);
                    if !status.parked.is_empty() {
                        s.push_str(&format!("{SEPARATOR}p{}", status.parked.len()));
                    }
                    s
                }
                None => "never started".to_string(),
            };
            let line = format!(
                "{pointer} {star} {}{SEPARATOR}{summary}",
                one_line(&repo.name)
            );
            let style = if idx == selected { accent } else { text };
            lines.push(Line::styled(truncate(&line, max_width), style));
        }
    }

    lines.push(Line::from(""));
    let footer = if filtering {
        vec![("Enter/Esc", " done")]
    } else {
        vec![
            ("Enter", " open  "),
            ("f", " focus  "),
            ("/", " filter  "),
            ("Esc", " close"),
        ]
    };
    lines.push(render_modal_footer_row(&app.palette, &footer));
    lines
}

fn panel_lines(
    panel: &ForemanPanel,
    row: Option<&ForemanRow>,
    store_dir: &Path,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let text = Style::default().fg(palette.text);
    let danger = Style::default().fg(palette.danger);
    let (mut lines, keys): (Vec<Line<'static>>, Vec<(&str, &str)>) = match panel {
        ForemanPanel::Busy(label) => (vec![Line::styled(*label, text)], vec![("Esc", " close")]),
        ForemanPanel::Message(message) => (
            message
                .lines()
                .map(|line| Line::styled(line.to_string(), danger))
                .collect(),
            vec![("Enter", " back  "), ("Esc", " close")],
        ),
        ForemanPanel::Objective(typed) => (
            vec![
                Line::styled("Objective for the foreman:", text),
                Line::styled(format!("> {typed}_"), text),
            ],
            vec![("Enter", " start  "), ("Esc", " back")],
        ),
        ForemanPanel::ConfirmStop => (
            vec![Line::styled("Stop the foreman?", text)],
            vec![("y", " stop  "), ("Esc", " cancel")],
        ),
        ForemanPanel::PickRepo { .. } => (Vec::new(), Vec::new()),
        ForemanPanel::Menu { cursor } => menu_lines(*cursor, row, store_dir, palette),
    };
    lines.push(Line::from(""));
    lines.push(render_modal_footer_row(palette, &keys));
    lines
}

fn menu_lines(
    cursor: usize,
    row: Option<&ForemanRow>,
    store_dir: &Path,
    palette: &ThemePalette,
) -> (Vec<Line<'static>>, Vec<(&'static str, &'static str)>) {
    let text = Style::default().fg(palette.text);
    let dimmed = Style::default().fg(palette.dimmed);
    let mut lines = match row {
        None => vec![Line::styled("Never started for this repository.", text)],
        Some(ForemanRow::Unreadable) => vec![Line::styled(
            format!("record unreadable: {}", store_dir.display()),
            Style::default().fg(palette.danger),
        )],
        Some(ForemanRow::Unmanaged) => vec![Line::styled(
            format!("{UNMANAGED} in this repository."),
            Style::default().fg(palette.danger),
        )],
        Some(ForemanRow::Status(status)) => vec![Line::styled(
            format!("{} \u{b7} cycle {}", status.state, status.cycle),
            text,
        )],
    };
    let items = parked(row);
    if !items.is_empty() {
        lines.push(Line::styled("Parked:", dimmed));
    }
    lines.extend(items.iter().enumerate().map(|(index, item)| {
        let marker = if index == cursor { "> " } else { "  " };
        Line::styled(format!("{marker}{}", one_line(item)), text)
    }));
    let offers = offered(row);
    let wanted = [
        (Offer::Start, "s", " Start  "),
        (Offer::Pause, "p", " Pause  "),
        (Offer::Resume, "r", " Resume  "),
        (Offer::Stop, "X", " Stop  "),
    ];
    let mut keys: Vec<(&str, &str)> = wanted
        .into_iter()
        .filter(|(offer, ..)| offers.contains(offer))
        .map(|(_, key, label)| (key, label))
        .collect();
    if !items.is_empty() {
        keys.push(("j/k", " move  "));
        keys.push(("u", " Unpark  "));
    }
    keys.push(("Tab", " repos  "));
    keys.push(("Esc", " close"));
    (lines, keys)
}

pub(in crate::command::dashboard) fn foreman_lines(
    row: &ForemanRow,
    palette: &ThemePalette,
    width: u16,
) -> Vec<Line<'static>> {
    match row {
        ForemanRow::Unreadable => vec![Line::from(Span::styled(
            "  foreman: unreadable record",
            Style::default().fg(palette.danger),
        ))],
        ForemanRow::Unmanaged => vec![Line::from(Span::styled(
            format!("  foreman: {UNMANAGED}"),
            Style::default().fg(palette.danger),
        ))],
        ForemanRow::Status(status) => status_lines(status, palette, usize::from(width)),
    }
}

fn status_lines(
    status: &ForemanStatus,
    palette: &ThemePalette,
    width: usize,
) -> Vec<Line<'static>> {
    let max = status
        .max_orchestrators
        .map_or_else(String::new, |max| format!("/{max}"));
    let fields = [
        status.state.to_string(),
        format!("cycle {}", status.cycle),
        format!("orchestrators {}{max}", status.live_orchestrators),
        format!("parked {}", status.parked.len()),
    ];
    let objective = one_line(&status.objective);
    let reason = status
        .last_reason
        .as_deref()
        .map(|reason| format!("last: {}", one_line(reason)));

    let header = Style::default()
        .fg(palette.header)
        .add_modifier(Modifier::BOLD);
    let text = Style::default().fg(palette.text);
    let dimmed = Style::default().fg(palette.dimmed);

    let mut lines = vec![vec![Span::styled("  foreman: ", header)]];
    let mut used = LABEL_WIDTH;
    for (index, field) in fields.into_iter().enumerate() {
        let needed = SEPARATOR.width() + field.width();
        if index > 0 && used + needed > width {
            lines.push(vec![Span::raw(INDENT)]);
            used = INDENT.width();
        } else if index > 0 {
            lines.last_mut().into_iter().for_each(|line| {
                line.push(Span::styled(SEPARATOR, dimmed));
            });
            used += SEPARATOR.width();
        }
        used += field.width();
        lines
            .last_mut()
            .into_iter()
            .for_each(|line| line.push(Span::styled(field.clone(), text)));
    }

    let reason_width = reason.as_deref().map_or(0, UnicodeWidthStr::width);
    let separators = SEPARATOR.width() * (1 + usize::from(reason.is_some()));
    let fits = lines.len() == 1 && used + separators + objective.width() + reason_width <= width;
    let mut free = width.saturating_sub(used + separators);
    let mut tail = Vec::new();
    if !fits {
        free = width.saturating_sub(INDENT.width() + separators - SEPARATOR.width());
    } else {
        tail.push(Span::styled(SEPARATOR, dimmed));
    }
    let share = free.saturating_sub(reason_width).max(free / 2);
    let objective = truncate(&objective, share.max(1));
    let rest = free.saturating_sub(objective.width());
    tail.push(Span::styled(objective, text));
    if let Some(reason) = reason {
        tail.push(Span::styled(SEPARATOR, dimmed));
        tail.push(Span::styled(truncate(&reason, rest.max(1)), dimmed));
    }
    if fits {
        lines
            .last_mut()
            .into_iter()
            .for_each(|line| line.append(&mut tail));
    } else {
        tail.insert(0, Span::raw(INDENT));
        lines.push(tail);
    }
    lines.into_iter().map(Line::from).collect()
}

fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

#[cfg(test)]
mod tests {
    use super::super::super::foreman_row::ForemanState;
    use super::*;
    use crate::config::{ThemeConfig, ThemeMode};
    use ratatui::{Terminal, backend::TestBackend};

    fn drawn(row: &ForemanRow, width: u16) -> Vec<String> {
        let palette = ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark);
        let height = foreman_lines(row, &palette, width).len() as u16;
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| render_foreman_row(f, row, &palette, f.area()))
            .unwrap();
        let cells = terminal.backend().buffer().content();
        cells
            .chunks(usize::from(width))
            .map(|line| line.iter().map(|cell| cell.symbol()).collect::<String>())
            .map(|line| line.trim_end().to_string())
            .collect()
    }

    fn status(objective: &str) -> ForemanRow {
        ForemanRow::Status(ForemanStatus {
            objective: objective.into(),
            state: ForemanState::Running,
            cycle: 4,
            live_orchestrators: 1,
            max_orchestrators: Some(2),
            parked: vec!["a".into(), "b".into(), "c".into()],
            last_reason: Some("backlog\nempty".into()),
        })
    }

    #[test]
    fn a_wide_terminal_shows_every_field_on_one_line() {
        assert_eq!(
            drawn(&status("ship it"), 120),
            [
                "  foreman: running \u{b7} cycle 4 \u{b7} orchestrators 1/2 \u{b7} parked 3 \
                 \u{b7} ship it \u{b7} last: backlog empty"
            ]
        );
    }

    #[test]
    fn a_narrow_terminal_wraps_instead_of_dropping_fields() {
        let mut row = status(&"long objective ".repeat(20));
        if let ForemanRow::Status(status) = &mut row {
            status.state = ForemanState::PausedByPolicy {
                until: "2026-01-01T13:00:00Z".into(),
            };
        }
        let lines = drawn(&row, 80);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[1], "  orchestrators 1/2 \u{b7} parked 3");
        assert!(lines[2].starts_with("  long objective"), "{lines:?}");
        assert!(lines[2].ends_with("last: backlog empty"), "{lines:?}");
    }

    #[test]
    fn unreadable_row_says_so() {
        assert_eq!(
            drawn(&ForemanRow::Unreadable, 60),
            ["  foreman: unreadable record"]
        );
    }

    #[test]
    fn an_unmanaged_repo_row_flags_the_orchestrator_without_foreman() {
        assert_eq!(
            drawn(&ForemanRow::Unmanaged, 80),
            ["  foreman: never started \u{b7} orchestrator without foreman"]
        );
    }

    #[test]
    fn compact_multi_repo_lines_truncate_cleanly_at_60_cols() {
        let palette = ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark);
        let entry = ForemanEntry {
            target: super::super::super::foreman_panel::ForemanTarget {
                repo: std::path::PathBuf::from("/tmp/very-long-repository-name-for-layout-test"),
                name: "very-long-repository-name-for-layout-test".into(),
                store: crate::command::foreman_store::Store::at(std::path::PathBuf::from("/tmp/s")),
            },
            row: Some(status("objective")),
        };
        let line = compact_foreman_line(&entry, &palette, 60);
        assert!(line.width() <= 60, "width={}", line.width());
        assert!(line.to_string().contains("very-long-repository"));
    }
}
