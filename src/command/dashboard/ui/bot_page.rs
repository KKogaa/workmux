use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::bot_form::wrap;
use super::bot_memory_page;
use super::bots::{WIDE_MIN_WIDTH, fit_width, pad_to};
use super::theme::ThemePalette;
use crate::command::dashboard::app::{App, BotSection, HitArea, RowKind, TriggerJob};
use crate::command::dashboard::bot_memory_view::MemoryView;
use crate::command::dashboard::bot_triggers::{TriggerRow, TriggerState};

// lint-allow(hardcoded-limit): the design lists three and counts the rest
pub(super) const ROWS_ABOVE_CHAT: usize = 3;

const INDENT: &str = "     ";
const EVENT_COL: usize = 30;
const PROJECTS_COL: usize = 27;
const SHORT_COL: usize = 27;
const LAST_WAKE_COL: usize = 15;
const ALL_COLUMNS_WIDTH: usize = 112;
const OPENS: &str = "t opens";

// lint-allow(hardcoded-limit): a border and five rows of the list, as the design keeps
pub(super) const MIN_HEIGHT: u16 = 7;
const LABEL_COL: usize = 11;
const STATE_COL: usize = 14;
const WIDE_EVENT_COL: usize = 34;
const COUNT_COL: usize = 13;

pub(super) fn mark(state: TriggerState, palette: &ThemePalette) -> (&'static str, Color) {
    match state {
        TriggerState::CantRun => ("✗", palette.danger),
        TriggerState::Held | TriggerState::Paused => ("‖", palette.warning),
        TriggerState::Watching => ("◌", palette.text),
    }
}

pub(super) fn rows_above_chat(
    triggers: &[TriggerRow],
    notes: usize,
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
    let more = (hidden > 0).then(|| format!("+{hidden} more"));
    let noted = (notes > 0).then(|| {
        let plural = if notes == 1 { "" } else { "s" };
        format!("{notes} note{plural}")
    });
    let summary: Vec<String> = more.into_iter().chain(noted).collect();
    if !summary.is_empty() {
        let summary = format!("{INDENT}{}", summary.join(" · "));
        let mut spans = vec![Span::styled(summary, dimmed)];
        push_opens(&mut spans, width, dimmed);
        rows.push((None, spans));
    } else if let Some((_, spans)) = rows.last_mut() {
        push_opens(spans, width, dimmed);
    }
    rows
}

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

pub(super) fn hints(app: &App, is_wide: bool) -> Vec<(&'static str, &'static str)> {
    if app.bots.in_memory() {
        return bot_memory_page::hints(app, is_wide);
    }
    let mut hints = Vec::new();
    let selected = app.bots.page().and_then(|page| page.selected.as_ref());
    let mut rows = app.bots.page_triggers().iter();
    if let Some(row) = rows.find(|row| Some(&row.id) == selected) {
        if !row.paused {
            hints.push(("p", "Pause"));
        }
        if row.paused {
            hints.push(("r", "Resume"));
        } else if row.updates_off {
            hints.push(("r", "Try again"));
        }
        hints.push(("D", "Remove"));
    }
    if is_wide {
        hints.push(("1-2", "Section"));
    }
    hints.push(("Esc", "Chat"));
    if is_wide {
        if !app.bots.page_triggers().is_empty() {
            hints.push(("j/k", "Move"));
        }
        hints.push(("q", "Quit"));
    }
    hints
}

/// The numbered sections with how much each holds, the one on screen in bold.
fn title(app: &App) -> Line<'static> {
    let palette = &app.palette;
    let section = app.bots.page().map(|page| page.section);
    let notes = app.bots.page_memory().map_or(0, MemoryView::count);
    let titles = BotSection::BUILT.iter().zip(1..).map(|(built, number)| {
        let text = match built {
            BotSection::Triggers => {
                format!("{number} Triggers {}", app.bots.page_triggers().len())
            }
            BotSection::Memory => format!("{number} Memory {notes}"),
        };
        let style = if Some(*built) == section {
            Style::default()
                .fg(palette.header)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.dimmed)
        };
        Span::styled(text, style)
    });
    let bar = Span::styled(" │ ", Style::default().fg(palette.border));
    let mut spans = vec![Span::raw(" ")];
    spans.extend(titles.flat_map(|title| [bar.clone(), title]).skip(1));
    spans.push(Span::raw(" "));
    Line::from(spans)
}

pub(super) fn render(f: &mut Frame, app: &mut App, area: Rect) {
    let title = title(app);
    if app.bots.in_memory() {
        return bot_memory_page::render(f, app, area, title);
    }
    let Some(page) = app.bots.page() else {
        return;
    };
    let (selected, scroll) = (page.selected.clone(), page.scroll);
    let is_wide = area.width >= WIDE_MIN_WIDTH;
    let palette = &app.palette;
    let triggers = app.bots.page_triggers();
    let place = triggers
        .iter()
        .position(|row| Some(&row.id) == selected.as_ref());
    let inner_width = usize::from(area.width.saturating_sub(2));

    let bot_id = app.bots.opened.clone().unwrap_or_default();
    let jobs = &app.bots.trigger_jobs;
    let key = |trigger: &TriggerRow| (bot_id.clone(), trigger.id.clone());
    let note = |trigger: &TriggerRow| jobs.busy.get(&key(trigger)).map(|(job, _)| job.note());

    let detail = place.and_then(|place| triggers.get(place)).map(|trigger| {
        let failed = jobs.failed.get(&key(trigger));
        let lines = detail_lines(trigger, failed, inner_width, palette);
        (trigger, lines)
    });
    let detail_height = detail.as_ref().map_or(0, |(_, lines)| {
        let wanted = u16::try_from(lines.len())
            .unwrap_or(u16::MAX)
            .saturating_add(2);
        wanted.min(area.height.saturating_sub(MIN_HEIGHT))
    });
    let list_area = Rect {
        height: area.height - detail_height,
        ..area
    };

    let mut block = framed(palette).title(title);
    if let Some((used, allowed)) = wakes(app)
        && is_wide
    {
        let text = format!(" {used} of {allowed} wakes today ");
        let dimmed = Style::default().fg(palette.dimmed);
        block = block.title_top(Line::from(Span::styled(text, dimmed)).right_aligned());
    }
    let inner = block.inner(list_area);
    f.render_widget(block, list_area);

    let head = u16::from(is_wide && !triggers.is_empty()).min(inner.height);
    if head > 0 {
        let line = Line::styled(header(inner_width), Style::default().fg(palette.dimmed));
        f.render_widget(Paragraph::new(line), Rect { height: 1, ..inner });
    }
    let body = Rect {
        y: inner.y + head,
        height: inner.height - head,
        ..inner
    };

    let mut hits = Vec::new();
    let mut shown = 0;
    let mut scroll = scroll;
    if triggers.is_empty() {
        render_empty(f, app, body);
    } else {
        let per_row = if is_wide { 1 } else { 2 };
        let window = Window::around(
            place.unwrap_or(0),
            scroll,
            triggers.len(),
            usize::from(body.height),
            per_row,
        );
        scroll = window.first;
        shown = window.count;
        let visible = triggers.iter().skip(window.first).take(window.count);
        let rows = visible.map(|trigger| {
            let lines = if is_wide {
                vec![wide_row(trigger, note(trigger), inner_width, palette)]
            } else {
                narrow_rows(trigger, note(trigger), inner_width, palette)
            };
            let is_selected = Some(&trigger.id) == selected.as_ref();
            (RowKind::Trigger(trigger.id.clone()), is_selected, lines)
        });
        let below = triggers.len().saturating_sub(window.first + window.count);
        hits = put_rows(f, palette, body, (window.first, below), rows);
    }

    if let Some((trigger, mut lines)) = detail
        && detail_height > 2
    {
        let detail_area = Rect {
            y: list_area.bottom(),
            height: detail_height,
            ..area
        };
        let title = fit_width(&trigger.event, inner_width.saturating_sub(2));
        let block = framed(palette).title(format!(" {title} "));
        let room = usize::from(detail_height - 2);
        if lines.len() > room {
            lines.truncate(room.saturating_sub(1));
            lines.push(Line::styled(" …", Style::default().fg(palette.dimmed)));
        }
        f.render_widget(Paragraph::new(lines).block(block), detail_area);
    }

    app.bots.hits.extend(hits);
    app.bots.list_height = shown;
    app.bots.scroll_page_to(scroll);
}

/// Draws the rows of a list that fit, between the counts of those above and below, and returns
/// where each can be clicked.
pub(super) fn put_rows(
    f: &mut Frame,
    palette: &ThemePalette,
    body: Rect,
    (above, below): (usize, usize),
    rows: impl Iterator<Item = (RowKind, bool, Vec<Line<'static>>)>,
) -> Vec<HitArea> {
    let dimmed = Style::default().fg(palette.dimmed);
    let count = |count: usize, place: &str| {
        let line = Line::styled(format!(" {count} more {place}"), dimmed);
        (count > 0).then_some((None, line))
    };
    let lines = rows.flat_map(|(node, is_selected, lines)| {
        let style = if is_selected {
            Style::default().bg(palette.highlight_row_bg)
        } else {
            Style::default()
        };
        let lines = lines.into_iter();
        lines.map(move |line| (Some(node.clone()), line.patch_style(style)))
    });
    let all = count(above, "above")
        .into_iter()
        .chain(lines)
        .chain(count(below, "below"));
    (body.y..body.bottom())
        .zip(all)
        .filter_map(|(y, (node, line))| {
            f.render_widget(Paragraph::new(line), Rect::new(body.x, y, body.width, 1));
            node.map(|node| HitArea {
                y,
                node,
                fold_end_x: None,
            })
        })
        .collect()
}

pub(super) fn framed(palette: &ThemePalette) -> Block<'static> {
    Block::bordered()
        .title_style(Style::default().fg(palette.header))
        .border_style(Style::default().fg(palette.border))
}

fn wakes(app: &App) -> Option<(u32, u32)> {
    let bot = app.bots.selected_bot()?;
    bot.chat.as_ref()?.facts.wakes
}

fn render_empty(f: &mut Frame, app: &App, area: Rect) {
    let palette = &app.palette;
    let width = usize::from(area.width.saturating_sub(2));
    let name = app.bots.selected_bot().map_or("<bot>", |bot| &bot.name);
    let texts = [
        "No triggers. Nothing wakes this bot except you and its own work.".to_string(),
        format!("Add one with: workmux bot trigger add {name}"),
    ];
    let styles = [palette.text, palette.dimmed];
    let lines: Vec<Line> = texts
        .iter()
        .zip(styles)
        .flat_map(|(text, color)| {
            let mut lines = vec![Line::raw("")];
            lines.extend(wrap(text, width, Style::default().fg(color)));
            lines
        })
        .map(|mut line| {
            line.spans.insert(0, Span::raw(" "));
            line
        })
        .collect();
    f.render_widget(Paragraph::new(lines), area);
}

pub(super) struct Window {
    pub(super) first: usize,
    pub(super) count: usize,
}

impl Window {
    pub(super) fn around(
        selected: usize,
        first: usize,
        total: usize,
        height: usize,
        per_row: usize,
    ) -> Self {
        if total * per_row <= height {
            return Self {
                first: 0,
                count: total,
            };
        }
        let one_hint = (height.saturating_sub(1) / per_row).max(1);
        let two_hints = (height.saturating_sub(2) / per_row).max(1);
        let last_first = total.saturating_sub(one_hint);
        let count_from = |first: usize| {
            if first == 0 || first >= last_first {
                one_hint
            } else {
                two_hints
            }
        };
        let mut first = first.min(last_first).min(selected);
        if selected >= first + count_from(first) {
            first = if selected + one_hint >= total {
                last_first
            } else {
                selected + 1 - two_hints
            };
        }
        Self {
            first,
            count: count_from(first),
        }
    }
}

fn state_words(state: TriggerState) -> &'static str {
    match state {
        TriggerState::CantRun => "can't run",
        TriggerState::Held => "held",
        TriggerState::Paused => "paused",
        TriggerState::Watching => "watching",
    }
}

fn header(width: usize) -> String {
    let mut text = format!(
        " {}{}",
        pad_to("State", STATE_COL),
        pad_to("Event", WIDE_EVENT_COL)
    );
    if width >= ALL_COLUMNS_WIDTH {
        text.push_str(&pad_to("Projects", PROJECTS_COL));
    }
    text.push_str(&pad_to("Count", COUNT_COL));
    text.push_str("Last wake");
    text
}

fn wide_row(
    trigger: &TriggerRow,
    note: Option<&str>,
    width: usize,
    palette: &ThemePalette,
) -> Line<'static> {
    let (glyph, color) = mark(trigger.state, palette);
    let text = Style::default().fg(palette.text);
    let dimmed = Style::default().fg(palette.dimmed);
    let column = |value: &str, col: usize| pad_to(&fit_width(value, col - 2), col);
    let words = note.unwrap_or(state_words(trigger.state));
    let state = format!("{glyph} {words}");
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(column(&state, STATE_COL), Style::default().fg(color)),
        Span::styled(column(&trigger.event, WIDE_EVENT_COL), text),
    ];
    if width >= ALL_COLUMNS_WIDTH {
        spans.push(Span::styled(
            column(&trigger.projects, PROJECTS_COL),
            dimmed,
        ));
    }
    spans.push(Span::styled(column(&trigger.count, COUNT_COL), text));
    let used: usize = spans.iter().map(|span| span.content.width()).sum();
    spans.push(Span::styled(
        fit_width(&trigger.last_wake, width.saturating_sub(used)),
        dimmed,
    ));
    Line::from(spans)
}

fn narrow_rows(
    trigger: &TriggerRow,
    note: Option<&str>,
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let (glyph, color) = mark(trigger.state, palette);
    let text = Style::default().fg(palette.text);
    let dimmed = Style::default().fg(palette.dimmed);
    let (right, right_style) = match (note, trigger.state) {
        (Some(note), _) => (note.to_string(), dimmed),
        (None, TriggerState::Watching) => (trigger.count.clone(), text),
        (None, state) => (
            format!("{glyph} {}", state_words(state)),
            Style::default().fg(color),
        ),
    };
    let room = width.saturating_sub(4);
    let event = fit_width(&trigger.event, room.saturating_sub(right.width() + 2));
    let gap = room.saturating_sub(event.width() + right.width());
    let first = Line::from(vec![
        Span::styled(format!(" {glyph} "), Style::default().fg(color)),
        Span::styled(event, text),
        Span::raw(" ".repeat(gap)),
        Span::styled(right, right_style),
    ]);
    let about = match trigger.projects.as_str() {
        "-" => trigger.last_wake.clone(),
        projects => format!("{projects} · {}", trigger.last_wake),
    };
    let about = fit_width(&about, width.saturating_sub(4));
    vec![first, Line::styled(format!("   {about}"), dimmed)]
}

fn failure_lines(
    trigger: &TriggerRow,
    (job, reason): &(TriggerJob, String),
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let after = match job {
        TriggerJob::StartUpdates => format!("{} tries again.", job.retry_key()),
        _ => format!(
            "Nothing changed, it is still {}. {} tries again.",
            state_words(trigger.state),
            job.retry_key()
        ),
    };
    let room = width.saturating_sub(4);
    let danger = Style::default().fg(palette.danger);
    let mut lines = wrap(&format!("{}: {reason}", job.failure()), room, danger);
    lines.extend(wrap(&after, room, Style::default().fg(palette.text)));
    let mut lines = hanging(lines, " ✗ ");
    lines.push(Line::raw(""));
    lines
}

/// Puts `lead` before the first line and the same room before the others.
pub(super) fn hanging(lines: Vec<Line<'static>>, lead: &'static str) -> Vec<Line<'static>> {
    let indented = lines.into_iter().enumerate().map(|(index, mut line)| {
        let lead = if index == 0 { lead } else { "   " };
        line.spans.insert(0, Span::raw(lead));
        line
    });
    indented.collect()
}

/// A value of the detail box beside its label, wrapped under itself.
pub(super) fn labelled(
    label: &str,
    value: &str,
    style: Style,
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let label_style = Style::default()
        .fg(palette.dimmed)
        .add_modifier(Modifier::BOLD);
    let room = width.saturating_sub(LABEL_COL + 2);
    let wrapped = wrap(value, room, style).into_iter().enumerate();
    let lines = wrapped.map(|(index, line)| {
        let label = if index == 0 { label } else { "" };
        let mut spans = vec![Span::styled(
            format!(" {}", pad_to(label, LABEL_COL)),
            label_style,
        )];
        spans.extend(
            line.spans
                .into_iter()
                .map(|span| span.patch_style(line.style)),
        );
        Line::from(spans)
    });
    lines.collect()
}

fn detail_lines(
    trigger: &TriggerRow,
    failed: Option<&(TriggerJob, String)>,
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let now = match trigger.state {
        TriggerState::CantRun | TriggerState::Held => {
            format!("{}: {}", state_words(trigger.state), trigger.now)
        }
        TriggerState::Paused | TriggerState::Watching => trigger.now.clone(),
    };
    let text = Style::default().fg(palette.text);
    let now_style = match trigger.state {
        TriggerState::CantRun | TriggerState::Held => {
            Style::default().fg(mark(trigger.state, palette).1)
        }
        TriggerState::Paused | TriggerState::Watching => text,
    };
    let now_part = failed.is_none().then_some(("Now", now.as_str(), now_style));
    let parts = [
        ("Asks", trigger.asks.as_str(), text),
        ("Wakes", trigger.wakes.as_str(), text),
    ];
    let mut lines = failed.map_or_else(Vec::new, |failed| {
        failure_lines(trigger, failed, width, palette)
    });
    let parts = now_part.into_iter().chain(parts);
    lines.extend(
        parts.flat_map(|(label, value, style)| labelled(label, value, style, width, palette)),
    );
    lines
}
