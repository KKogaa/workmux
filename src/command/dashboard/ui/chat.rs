use ansi_to_tui::IntoText;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, Padding, Paragraph, Wrap},
};

use super::super::ansi::strip_ansi_escapes;
use super::super::app::{App, ChatId, ChatTab, ChatView};
use super::super::spinner::SPINNER_FRAMES;
use super::dashboard::render_preview_text;
use super::popup::{centered_rect, popup_block, render_popup};
use super::theme::ThemePalette;

struct ChatLook<'a> {
    palette: &'a ThemePalette,
    spinner_frame: u8,
    typing: bool,
    harness: String,
    hint: Option<&'static str>,
    failure_advice: &'static str,
}

pub(super) fn render_chat(f: &mut Frame, app: &mut App, id: &ChatId, area: Rect) {
    let look = ChatLook {
        harness: app.chat_harness_name(),
        palette: &app.palette,
        spinner_frame: app.spinner_frame,
        typing: app.input_mode,
        hint: match id {
            ChatId::Main => None,
            ChatId::Bot(_) if app.bots.in_work() => Some("w to the chat"),
            ChatId::Bot(_) => Some("i to type"),
        },
        failure_advice: match id {
            ChatId::Main => "",
            ChatId::Bot(_) => " Press e to change this bot's job or repositories.",
        },
    };
    let tab = match id {
        ChatId::Main => Some(&mut app.chat),
        ChatId::Bot(id) => app.bot_chats.get_mut(id),
    };
    if let Some(tab) = tab {
        draw_chat(f, tab, look, area);
    }
}

fn draw_chat(f: &mut Frame, tab: &mut ChatTab, look: ChatLook, area: Rect) {
    let palette = look.palette;
    let (title, title_style, border_style) = if look.typing {
        let success = Style::default().fg(palette.success);
        (
            " INPUT: chat ",
            success.add_modifier(Modifier::BOLD),
            success,
        )
    } else {
        (
            " Chat ",
            Style::default().fg(palette.header),
            Style::default().fg(palette.border),
        )
    };
    let mut block = Block::bordered()
        .title(title)
        .title_style(title_style)
        .border_style(border_style);
    let can_type = tab.pane_id().is_some() && !look.typing;
    let corner = match tab.notice.as_deref() {
        Some(notice) => Some((
            fitting_notice(notice, title.len(), area.width),
            palette.warning,
        )),
        None => look
            .hint
            .filter(|_| can_type)
            .map(|hint| (hint, palette.dimmed)),
    };
    if let Some((text, color)) = corner {
        let span = Span::styled(format!(" {text} "), Style::default().fg(color));
        block = block.title_top(Line::from(span).right_aligned());
    }

    let inner = block.inner(area);
    tab.frame = (inner.width, inner.height);

    let text = match &tab.view {
        ChatView::Running { .. } => {
            let text = screen_text(tab.screen.as_deref().unwrap_or_default());
            tab.line_count = render_preview_text(f, area, block, text, &mut tab.scroll);
            return;
        }
        ChatView::Closed | ChatView::Starting => {
            let frame = SPINNER_FRAMES[look.spinner_frame as usize % SPINNER_FRAMES.len()];
            Text::from(vec![
                Line::default(),
                Line::from(vec![
                    Span::styled(format!("{frame} "), Style::default().fg(palette.accent)),
                    Span::styled("Starting the chat...", Style::default().fg(palette.text)),
                ]),
            ])
        }
        ChatView::Failed { reason } => no_chat_text(
            palette,
            "The chat could not start.",
            reason,
            format!(
                "Install {}, or change the chat settings in the workmux config.{}",
                look.harness, look.failure_advice
            ),
            "try again",
        ),
        ChatView::Ended { reason, .. } => no_chat_text(
            palette,
            "The chat ended.",
            reason,
            "Starting it again resumes the conversation.".to_string(),
            "start again",
        ),
        ChatView::Unavailable { reason } => Text::from(vec![
            Line::default(),
            Line::styled(reason.clone(), Style::default().fg(palette.danger)),
        ]),
    };

    f.render_widget(
        Paragraph::new(text)
            .wrap(Wrap { trim: false })
            .block(block.padding(Padding::horizontal(2))),
        area,
    );
}

pub(super) fn screen_text(screen: &str) -> Text<'static> {
    let screen = screen.trim_end();
    screen
        .into_text()
        .unwrap_or_else(|_| Text::raw(strip_ansi_escapes(screen)))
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
    palette: &ThemePalette,
    heading: &'static str,
    reason: &str,
    advice: String,
    retry: &'static str,
) -> Text<'static> {
    let danger = Style::default().fg(palette.danger);
    Text::from(vec![
        Line::default(),
        Line::styled(heading, danger.add_modifier(Modifier::BOLD)),
        Line::styled(reason.to_string(), danger),
        Line::default(),
        Line::styled(advice, Style::default().fg(palette.text)),
        Line::default(),
        Line::from(vec![
            Span::styled(
                "r",
                Style::default()
                    .fg(palette.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {retry}"), Style::default().fg(palette.dimmed)),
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
