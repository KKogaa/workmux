//! A chat bot's triggers: the rows above its chat and the page behind them.

use ratatui::style::{Color, Style};
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

use super::bots::{WIDE_MIN_WIDTH, fit_width, pad_to};
use super::theme::ThemePalette;
use crate::command::dashboard::bot_triggers::{TriggerRow, TriggerState};

/// How many triggers are listed above the chat.
// lint-allow(hardcoded-limit): the design lists three and counts the rest
pub(super) const ROWS_ABOVE_CHAT: usize = 3;

const INDENT: &str = "     ";
const EVENT_COL: usize = 30;
const PROJECTS_COL: usize = 27;
const SHORT_COL: usize = 27;
const LAST_WAKE_COL: usize = 15;
/// Below this the projects don't fit beside the other columns.
const ALL_COLUMNS_WIDTH: usize = 112;
const OPENS: &str = "t opens";

pub(super) fn mark(state: TriggerState, palette: &ThemePalette) -> (&'static str, Color) {
    match state {
        TriggerState::CantRun => ("✗", palette.danger),
        TriggerState::Held | TriggerState::Paused => ("‖", palette.warning),
        TriggerState::Watching => ("◌", palette.text),
    }
}

/// The first triggers of an opened bot, then how many more there are. Each row names its
/// trigger; the count row names none.
pub(super) fn rows_above_chat(
    triggers: &[TriggerRow],
    width: u16,
    palette: &ThemePalette,
) -> Vec<(Option<String>, Vec<Span<'static>>)> {
    let width = usize::from(width);
    let mut rows: Vec<_> = triggers
        .iter()
        .take(ROWS_ABOVE_CHAT)
        .map(|trigger| (Some(trigger.id.clone()), row(trigger, width, palette)))
        .collect();
    let dimmed = Style::default().fg(palette.dimmed);
    let hidden = triggers.len().saturating_sub(ROWS_ABOVE_CHAT);
    if hidden > 0 {
        let mut spans = vec![Span::styled(format!("{INDENT}+{hidden} more"), dimmed)];
        push_opens(&mut spans, width, dimmed);
        rows.push((None, spans));
    } else if let Some((_, spans)) = rows.last_mut() {
        push_opens(spans, width, dimmed);
    }
    rows
}

/// Right-aligns the hint, or leaves it out when the row has no room for it.
fn push_opens(spans: &mut Vec<Span<'static>>, width: usize, style: Style) {
    let used: usize = spans.iter().map(|span| span.content.width()).sum();
    let Some(gap) = width.checked_sub(used + OPENS.len() + 2) else {
        return;
    };
    if gap == 0 {
        return;
    }
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(Span::styled(OPENS, style));
}

fn row(trigger: &TriggerRow, width: usize, palette: &ThemePalette) -> Vec<Span<'static>> {
    let (glyph, color) = mark(trigger.state, palette);
    let dimmed = Style::default().fg(palette.dimmed);
    let short_style = match trigger.state {
        TriggerState::CantRun | TriggerState::Held => Style::default().fg(color),
        TriggerState::Paused | TriggerState::Watching => dimmed,
    };
    let text = Style::default().fg(palette.text);
    let mut spans = vec![
        Span::raw(INDENT),
        Span::styled(format!("{glyph} "), Style::default().fg(color)),
    ];
    let used = INDENT.len() + 2;

    if width < usize::from(WIDE_MIN_WIDTH) {
        let short = trigger.short.as_str();
        let room = width.saturating_sub(used + 1);
        let event = fit_width(&trigger.event, room.saturating_sub(short.width() + 2));
        let gap = room.saturating_sub(event.width() + short.width());
        spans.push(Span::styled(event, text));
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(fit_width(short, room), short_style));
        return spans;
    }

    let column = |value: &str, col: usize| pad_to(&fit_width(value, col - 2), col);
    spans.push(Span::styled(column(&trigger.event, EVENT_COL), text));
    if width >= ALL_COLUMNS_WIDTH {
        spans.push(Span::styled(
            column(&trigger.projects, PROJECTS_COL),
            dimmed,
        ));
    }
    spans.push(Span::styled(column(&trigger.short, SHORT_COL), short_style));
    spans.push(Span::styled(
        fit_width(&trigger.last_wake, LAST_WAKE_COL),
        dimmed,
    ));
    spans
}
