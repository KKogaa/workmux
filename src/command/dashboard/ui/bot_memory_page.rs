use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use super::bot_form::wrap;
use super::bot_page::{MIN_HEIGHT, Window, framed, hanging, labelled, put_rows};
use super::bots::{WIDE_MIN_WIDTH, fit_width, pad_to};
use super::theme::ThemePalette;
use crate::command::bot_memory::format_count;
use crate::command::dashboard::app::{App, MemoryJob, RowKind};
use crate::command::dashboard::bot_memory_view::{MemoryView, NoteRow, Origin};

const FROM_COL: usize = 16;

fn from_words(row: &NoteRow) -> &'static str {
    match row.origin {
        _ if row.undone => "undone",
        Origin::You => "you wrote",
        Origin::Bot => "it noticed",
        Origin::Unrecorded => "-",
    }
}

fn from_style(row: &NoteRow, palette: &ThemePalette) -> Style {
    let color = match row.origin {
        _ if row.undone => palette.dimmed,
        Origin::You => palette.success,
        Origin::Bot => palette.text,
        Origin::Unrecorded => palette.dimmed,
    };
    Style::default().fg(color)
}

fn source(row: &NoteRow) -> String {
    match (row.origin, &row.at) {
        (Origin::You, Some(at)) => format!("you, {at}"),
        (Origin::Bot, Some(at)) => format!("its chat {at}"),
        _ => "the file; the log has no record of it".to_string(),
    }
}

pub(super) fn size(memory: &MemoryView, is_wide: bool) -> Option<String> {
    let chars = format_count(memory.chars?);
    let limit = format_count(memory.limit);
    let lead = if is_wide { "read at each start, " } else { "" };
    Some(format!(" {lead}{chars} of {limit} characters "))
}

pub(super) fn hints(app: &App, is_wide: bool) -> Vec<(&'static str, &'static str)> {
    let mut hints = Vec::new();
    let selected = app.bots.page().and_then(|page| page.selected.as_ref());
    let memory = app.bots.page_memory();
    let undoable = memory.and_then(|memory| memory.undoable.as_ref());
    if selected.is_some() && selected == undoable {
        hints.push(("u", "Undo"));
    }
    let exists = memory.is_some_and(|memory| memory.chars.is_some());
    hints.push(("e", if exists { "Edit file" } else { "Start one" }));
    if is_wide {
        hints.push(("1-2", "Section"));
    }
    hints.push(("Esc", "Chat"));
    if is_wide {
        if memory.is_some_and(|memory| !memory.rows.is_empty()) {
            hints.push(("j/k", "Move"));
        }
        hints.push(("q", "Quit"));
    }
    hints
}

pub(super) fn render(f: &mut Frame, app: &mut App, area: Rect, title: Line<'static>) {
    let Some(page) = app.bots.page() else {
        return;
    };
    let (selected, scroll) = (page.selected.clone(), page.scroll);
    let is_wide = area.width >= WIDE_MIN_WIDTH;
    let palette = &app.palette;
    let empty = MemoryView::default();
    let memory = app.bots.page_memory().unwrap_or(&empty);
    let place = memory
        .rows
        .iter()
        .position(|row| Some(&row.id) == selected.as_ref());
    let inner_width = usize::from(area.width.saturating_sub(2));

    let note = place.and_then(|place| memory.rows.get(place));
    let failed = app.bots.memory_failed.as_ref();
    let mut detail = detail_lines(note, failed, inner_width, palette);
    if let Some(reason) = &memory.log_error {
        let danger = Style::default().fg(palette.danger);
        let text = format!("Couldn't read the log: {reason}");
        let mut lines = hanging(wrap(&text, inner_width.saturating_sub(4), danger), " ✗ ");
        if !detail.is_empty() {
            lines.push(Line::raw(""));
        }
        detail.splice(0..0, lines);
    }
    let detail_height = if detail.is_empty() {
        0
    } else {
        let wanted = u16::try_from(detail.len())
            .unwrap_or(u16::MAX)
            .saturating_add(2);
        wanted.min(area.height.saturating_sub(MIN_HEIGHT))
    };
    let list_area = Rect {
        height: area.height - detail_height,
        ..area
    };

    let room = inner_width.saturating_sub(title.width());
    let mut block = framed(palette).title(title);
    if let Some(text) = size(memory, is_wide).filter(|text| text.width() < room) {
        let dimmed = Style::default().fg(palette.dimmed);
        block = block.title_top(Line::from(Span::styled(text, dimmed)).right_aligned());
    }
    let inner = block.inner(list_area);
    f.render_widget(block, list_area);

    let head = u16::from(is_wide && !memory.rows.is_empty()).min(inner.height);
    if head > 0 {
        let header = format!(" {}Note", pad_to("From", FROM_COL));
        let line = Line::styled(header, Style::default().fg(palette.dimmed));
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
    if memory.rows.is_empty() {
        render_empty(f, app, memory, body);
    } else {
        let per_row = if is_wide { 1 } else { 2 };
        let window = Window::around(
            place.unwrap_or(0),
            scroll,
            memory.rows.len(),
            usize::from(body.height),
            per_row,
        );
        scroll = window.first;
        shown = window.count;
        let visible = memory.rows.iter().skip(window.first).take(window.count);
        let rows = visible.map(|row| {
            let lines = if is_wide {
                vec![wide_row(row, inner_width, palette)]
            } else {
                narrow_rows(row, inner_width, palette)
            };
            let is_selected = Some(&row.id) == selected.as_ref();
            (RowKind::Note(row.id.clone()), is_selected, lines)
        });
        let below = memory
            .rows
            .len()
            .saturating_sub(window.first + window.count);
        hits = put_rows(f, palette, body, (window.first, below), rows);
    }

    if detail_height > 2 {
        let detail_area = Rect {
            y: list_area.bottom(),
            height: detail_height,
            ..area
        };
        let title = note.map_or("Memory", |note| note.text.as_str());
        let title = fit_width(title, inner_width.saturating_sub(2));
        let block = framed(palette).title(format!(" {title} "));
        let room = usize::from(detail_height - 2);
        let mut lines = detail;
        if lines.len() > room {
            lines.truncate(room.saturating_sub(1));
            let dimmed = Style::default().fg(palette.dimmed);
            lines.push(Line::styled(" … e shows the whole file", dimmed));
        }
        f.render_widget(Paragraph::new(lines).block(block), detail_area);
    }

    app.bots.hits.extend(hits);
    app.bots.list_height = shown;
    app.bots.scroll_page_to(scroll);
}

fn render_empty(f: &mut Frame, app: &App, memory: &MemoryView, area: Rect) {
    let palette = &app.palette;
    let width = usize::from(area.width.saturating_sub(2));
    let texts = match memory.chars {
        None => [
            "No memory yet. Its chat reads a memory at each start.",
            "e starts one in your editor.",
        ],
        Some(_) => [
            "The memory is empty.",
            "e writes in it in your editor. Its chat adds what you correct it on.",
        ],
    };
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

fn note_style(row: &NoteRow, palette: &ThemePalette) -> Style {
    let color = if row.undone {
        palette.dimmed
    } else {
        palette.text
    };
    Style::default().fg(color)
}

fn wide_row(row: &NoteRow, width: usize, palette: &ThemePalette) -> Line<'static> {
    let room = width.saturating_sub(FROM_COL + 2);
    Line::from(vec![
        Span::raw(" "),
        Span::styled(pad_to(from_words(row), FROM_COL), from_style(row, palette)),
        Span::styled(fit_width(&row.text, room), note_style(row, palette)),
    ])
}

fn narrow_rows(row: &NoteRow, width: usize, palette: &ThemePalette) -> Vec<Line<'static>> {
    let text = fit_width(&row.text, width.saturating_sub(2));
    vec![
        Line::styled(format!(" {text}"), note_style(row, palette)),
        Line::styled(format!("   {}", from_words(row)), from_style(row, palette)),
    ]
}

fn detail_lines(
    note: Option<&NoteRow>,
    failed: Option<&(MemoryJob, String)>,
    width: usize,
    palette: &ThemePalette,
) -> Vec<Line<'static>> {
    let text = Style::default().fg(palette.text);
    let mut lines = failed.map_or_else(Vec::new, |(job, reason)| {
        let danger = Style::default().fg(palette.danger);
        let room = width.saturating_sub(4);
        let mut lines = wrap(&format!("{}: {reason}", job.failure()), room, danger);
        lines.extend(wrap(job.after(), room, text));
        hanging(lines, " ✗ ")
    });
    let Some(note) = note else {
        return lines;
    };
    if !lines.is_empty() {
        lines.push(Line::raw(""));
    }
    let added = Style::default().fg(palette.success);
    let change = match note.origin {
        _ if note.undone => ("State", "undone".to_string(), text),
        Origin::Unrecorded => ("Line", note.line.clone(), text),
        Origin::You | Origin::Bot => ("Changed", format!("+ {}", note.text), added),
    };
    let kept = note.undone.then(|| ("Note", note.text.clone(), text));
    let parts = [("From", source(note), text), change]
        .into_iter()
        .chain(kept);
    lines.extend(
        parts.flat_map(|(label, value, style)| labelled(label, &value, style, width, palette)),
    );
    lines
}
