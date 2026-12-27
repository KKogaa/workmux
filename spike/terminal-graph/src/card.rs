//! One card, drawn into whatever area it is given. Shared by every prototype.
use crate::data::{Run, Status, Team};
use crate::layout::Kind;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Widget},
};
use unicode_width::UnicodeWidthStr;

pub fn age(minutes: u32) -> String {
    if minutes < 60 {
        format!("{minutes}m")
    } else {
        format!("{}h", minutes / 60)
    }
}

pub fn state_text(run: &Run) -> String {
    match run.status {
        Status::Ended => format!("ended · ran {}", age(run.minutes)),
        status => format!("{} {}", status.word(), age(run.minutes)),
    }
}

pub fn cut(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let kept: String = text.chars().take(width.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// `left` cut to what `right` leaves over, with `right` flush at the end.
fn spread(left: &str, right: &str, width: usize) -> String {
    let room = width.saturating_sub(right.width() + usize::from(!right.is_empty()));
    let left = cut(left, room);
    let gap = width.saturating_sub(left.width() + right.width());
    format!("{left}{}{right}", " ".repeat(gap))
}

fn frame(area: Rect, buf: &mut Buffer, run: &Run, selected: bool) -> Rect {
    let border = if selected {
        Color::Cyan
    } else {
        run.status.color()
    };
    let kind = match (selected, run.status) {
        (true, _) => BorderType::Thick,
        (false, Status::Stale) => BorderType::LightTripleDashed,
        _ => BorderType::Rounded,
    };
    let block = Block::bordered()
        .border_type(kind)
        .border_style(Style::default().fg(border));
    let inner = block.inner(area);
    block.render(area, buf);
    inner
}

fn text(buf: &mut Buffer, area: Rect, row: u16, value: String, style: Style) {
    if row < area.height {
        let line = Line::from(Span::styled(value, style));
        buf.set_line(
            area.x + 1,
            area.y + row,
            &line,
            area.width.saturating_sub(2),
        );
    }
}

pub fn draw(
    teams: &[Team],
    team: usize,
    kind: Kind,
    area: Rect,
    buf: &mut Buffer,
    selected: bool,
    open: bool,
) {
    let team = &teams[team];
    let width = usize::from(area.width);
    let marked = |style: Style| {
        if selected {
            style.add_modifier(Modifier::REVERSED)
        } else {
            style
        }
    };
    let dim = Style::default().fg(Color::DarkGray);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    match kind {
        Kind::Heading => text(buf, area, 0, "No orchestrator".to_string(), marked(dim)),
        Kind::Stack(count) => {
            let label = if open {
                format!("▾ hide {count} ended")
            } else {
                format!("▸ {count} ended")
            };
            text(buf, area, 0, label, marked(dim));
        }
        Kind::Orchestrator => {
            let Some(run) = &team.orchestrator else {
                return;
            };
            let inner = frame(area, buf, run, selected);
            let inside = usize::from(inner.width).saturating_sub(2);
            let dots: Vec<&str> = team.agents.iter().map(|a| a.status.icon()).collect();
            let title = format!("{} {}", run.status.icon(), run.name);
            if inner.height >= 3 {
                text(buf, inner, 0, cut(&title, inside), bold);
                text(
                    buf,
                    inner,
                    1,
                    cut(&format!("{} · {}", run.project, run.status.word()), inside),
                    dim,
                );
                text(buf, inner, 2, cut(&dots.join(""), inside), Style::default());
            } else {
                text(buf, inner, 0, cut(&title, inside), bold);
            }
        }
        Kind::Agent(index) => {
            let run = &team.agents[index];
            let number = if team.orchestrator.is_some() {
                (index + 1).to_string()
            } else {
                String::new()
            };
            let right = if run.pr.is_empty() { run.role } else { run.pr };
            let name = format!("{} {}", run.status.icon(), run.name);
            if area.height >= 4 {
                let inner = frame(area, buf, run, selected);
                let inside = usize::from(inner.width).saturating_sub(2);
                text(buf, inner, 0, spread(&name, &number, inside), bold);
                text(
                    buf,
                    inner,
                    1,
                    spread(&state_text(run), right, inside),
                    Style::default().fg(run.status.color()),
                );
                lifeline(buf, area, run);
            } else {
                let style = Style::default().fg(run.status.color());
                let short = format!("{} {}", run.status.word(), age(run.minutes));
                let inside = width.saturating_sub(2);
                text(buf, area, 0, spread(&name, &short, inside), marked(style));
            }
        }
    }
}

/// When the agent ran within its orchestrator's life, on the bottom border.
fn lifeline(buf: &mut Buffer, area: Rect, run: &Run) {
    let (from, to) = run.span;
    let room = area.width.saturating_sub(4);
    if to <= from || room == 0 {
        return;
    }
    let left = room * from / 100;
    let right = (room * to / 100).max(left + 1);
    let y = area.y + area.height - 1;
    for x in left..right.min(room) {
        buf[(area.x + 2 + x, y)].set_symbol("━");
    }
}
