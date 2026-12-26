use ansi_to_tui::IntoText;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Padding, Paragraph, Wrap},
};

use super::super::ansi::strip_ansi_escapes;
use super::super::app::{App, ChatView};
use super::super::spinner::SPINNER_FRAMES;
use super::dashboard::render_preview_text;
use super::popup::{centered_rect, popup_block, render_popup};

pub(super) fn render_chat(f: &mut Frame, app: &mut App, area: Rect) {
    let (title, title_style, border_style) = if app.input_mode {
        let success = Style::default().fg(app.palette.success);
        (
            " INPUT: chat ",
            success.add_modifier(Modifier::BOLD),
            success,
        )
    } else {
        (
            " Chat ",
            Style::default().fg(app.palette.header),
            Style::default().fg(app.palette.border),
        )
    };
    let mut block = Block::bordered()
        .title(title)
        .title_style(title_style)
        .border_style(border_style);
    if let Some(notice) = app.chat.notice {
        let notice = fitting_notice(notice, title.len(), area.width);
        let warning = Style::default().fg(app.palette.warning);
        block = block
            .title_top(Line::from(Span::styled(format!(" {notice} "), warning)).right_aligned());
    }

    let inner = block.inner(area);
    app.chat.frame = (inner.width, inner.height);

    let text = match &app.chat.view {
        ChatView::Running { .. } => {
            let screen = app.chat.screen.as_deref().unwrap_or_default().trim_end();
            let text = screen
                .into_text()
                .unwrap_or_else(|_| Text::raw(strip_ansi_escapes(screen)));
            app.chat.line_count = render_preview_text(f, area, block, text, &mut app.chat.scroll);
            return;
        }
        ChatView::Closed | ChatView::Starting => {
            let frame = SPINNER_FRAMES[app.spinner_frame as usize % SPINNER_FRAMES.len()];
            Text::from(vec![
                Line::default(),
                Line::from(vec![
                    Span::styled(format!("{frame} "), Style::default().fg(app.palette.accent)),
                    Span::styled(
                        "Starting the chat...",
                        Style::default().fg(app.palette.text),
                    ),
                ]),
            ])
        }
        ChatView::Failed { reason } => no_chat_text(
            app,
            "The chat could not start.",
            reason,
            format!(
                "Install {}, or change the chat settings in the workmux config.",
                app.chat_harness_name()
            ),
            "try again",
        ),
        ChatView::Ended { reason } => no_chat_text(
            app,
            "The chat ended.",
            reason,
            "Starting it again resumes the conversation.".to_string(),
            "start again",
        ),
    };

    f.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .block(block.padding(Padding::horizontal(2))),
        area,
    );
}

fn fitting_notice(notice: &str, title_width: usize, frame_width: u16) -> &str {
    let corners_and_padding = 4;
    let room = usize::from(frame_width).saturating_sub(title_width + corners_and_padding);
    match notice.split_once(';') {
        Some((first, _)) if notice.len() > room => first,
        _ => notice,
    }
}

fn no_chat_text(
    app: &App,
    heading: &'static str,
    reason: &str,
    advice: String,
    retry: &'static str,
) -> Text<'static> {
    let danger = Style::default().fg(app.palette.danger);
    Text::from(vec![
        Line::default(),
        Line::styled(heading, danger.add_modifier(Modifier::BOLD)),
        Line::styled(reason.to_string(), danger),
        Line::default(),
        Line::styled(advice, Style::default().fg(app.palette.text)),
        Line::default(),
        Line::from(vec![
            Span::styled(
                "r",
                Style::default()
                    .fg(app.palette.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {retry}"), Style::default().fg(app.palette.dimmed)),
        ]),
    ])
}

pub(super) fn render_confirm_new_chat(f: &mut Frame, app: &App) {
    let palette = &app.palette;
    let text_style = Style::default().fg(palette.text);
    let bold = text_style.add_modifier(Modifier::BOLD);
    let dimmed = Style::default().fg(palette.dimmed);
    let lines = vec![
        Line::styled(" Start a new chat?", bold),
        Line::default(),
        Line::styled(
            " The reply in progress will stop.",
            Style::default().fg(palette.danger),
        ),
        Line::styled(
            format!(
                " This chat stays in {}'s own history.",
                app.chat_harness_name()
            ),
            dimmed,
        ),
        Line::default(),
        Line::from(vec![
            Span::styled(" y", bold),
            Span::styled(" new chat  ", dimmed),
            Span::styled("n", bold),
            Span::styled(" cancel", dimmed),
        ]),
    ];
    let width = lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 4;
    let height = lines.len() as u16 + 2;
    let area = centered_rect(f.area(), width, height);
    let block = popup_block(None, palette);
    render_popup(f, area, Paragraph::new(lines).block(block));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_frame_keeps_the_title_clear_of_the_notice() {
        let notice = "Previous chat not found; started a new chat";

        assert_eq!(fitting_notice(notice, 13, 100), notice);
        assert_eq!(fitting_notice(notice, 13, 56), "Previous chat not found");
    }
}
