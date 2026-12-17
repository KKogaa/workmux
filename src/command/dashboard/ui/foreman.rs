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
use super::super::foreman_panel::{ForemanPanel, Offer, offered, parked};
use super::super::foreman_row::{ForemanRow, ForemanStatus};
use super::format::truncate;
use super::help::render_modal_footer_row;
use super::popup::{centered_rect, popup_block, render_popup};
use super::theme::ThemePalette;

const SEPARATOR: &str = " \u{b7} ";
const INDENT: &str = "  ";
const LABEL_WIDTH: usize = "  foreman: ".len();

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
    let (Some(panel), Some(target)) = (&app.foreman_panel, &app.foreman_target) else {
        return;
    };
    let area = f.area();
    let row = app.foreman_row.as_ref();
    let lines = panel_lines(panel, row, target.store.dir(), &app.palette);
    let content = lines.iter().map(Line::width).max().unwrap_or(0) as u16;
    let width = content.saturating_add(4).clamp(44, area.width.max(44));
    let inner = usize::from(width.min(area.width).saturating_sub(2)).max(1);
    let rows: usize = lines
        .iter()
        .map(|line| textwrap::wrap(&line.to_string(), inner).len().max(1))
        .sum();
    let popup = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(popup_block(Some("Foreman"), &app.palette));
    let height = (rows as u16).saturating_add(2);
    render_popup(f, centered_rect(area, width, height), popup);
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
}
