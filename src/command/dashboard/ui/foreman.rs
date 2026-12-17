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

pub(super) fn render_foreman_row(
    f: &mut Frame,
    row: &ForemanRow,
    palette: &ThemePalette,
    area: Rect,
) {
    let line = match row {
        ForemanRow::Unreadable => Line::from(Span::styled(
            "  foreman: unreadable record",
            Style::default().fg(palette.danger),
        )),
        ForemanRow::Status(status) => status_line(status, palette, usize::from(area.width)),
    };
    f.render_widget(Paragraph::new(line), area);
}

fn status_line(status: &ForemanStatus, palette: &ThemePalette, width: usize) -> Line<'static> {
    let max = status
        .max_orchestrators
        .map_or_else(String::new, |max| format!("/{max}"));
    let label = "  foreman: ";
    let counts = format!(
        "{} \u{b7} cycle {} \u{b7} orchestrators {}{max} \u{b7} parked {}",
        status.state, status.cycle, status.live_orchestrators, status.parked
    );
    let objective = one_line(&status.objective);
    let reason = status.last_reason.as_deref().map(one_line);
    let separator = " \u{b7} ";
    let last = " \u{b7} last: ";
    let free =
        width.saturating_sub(label.width() + counts.width() + separator.width() + last.width());
    let reason_width = reason.as_deref().map_or(0, UnicodeWidthStr::width);
    let objective_width = free.saturating_sub(reason_width).max(free / 2);
    let objective = truncate(&objective, objective_width.max(1));

    let dimmed = Style::default().fg(palette.dimmed);
    let text = Style::default().fg(palette.text);
    let mut spans = vec![
        Span::styled(
            label,
            Style::default()
                .fg(palette.header)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(counts, text),
        Span::styled(separator, dimmed),
        Span::styled(objective, text),
    ];
    if let Some(reason) = reason {
        spans.push(Span::styled(last, dimmed));
        spans.push(Span::styled(reason, dimmed));
    }
    Line::from(spans)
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

    fn drawn(row: &ForemanRow, width: u16) -> String {
        let palette = ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark);
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|f| render_foreman_row(f, row, &palette, f.area()))
            .unwrap();
        let cells = terminal.backend().buffer().content();
        let line: String = cells.iter().map(|cell| cell.symbol()).collect();
        line.trim_end().to_string()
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
    fn row_shows_every_field() {
        assert_eq!(
            drawn(&status("ship it"), 120),
            "  foreman: running \u{b7} cycle 4 \u{b7} orchestrators 1/2 \u{b7} parked 3 \
             \u{b7} ship it \u{b7} last: backlog empty"
        );
    }

    #[test]
    fn a_long_objective_leaves_room_for_the_reason() {
        let line = drawn(&status(&"long objective ".repeat(20)), 110);
        assert!(line.ends_with("last: backlog empty"), "{line}");
    }

    #[test]
    fn a_narrow_terminal_keeps_the_counts() {
        let line = drawn(&status("ship it"), 72);
        assert!(line.contains("orchestrators 1/2 \u{b7} parked 3"), "{line}");
    }

    #[test]
    fn unreadable_row_says_so() {
        assert_eq!(
            drawn(&ForemanRow::Unreadable, 60),
            "  foreman: unreadable record"
        );
    }
}
