use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use unicode_width::UnicodeWidthStr;

use super::super::foreman_row::{ForemanRow, ForemanStatus};
use super::format::truncate;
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
        format!("parked {}", status.parked),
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
            parked: 3,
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
