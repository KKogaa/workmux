//! Rendering of the web panel popup.

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Paragraph, Wrap};

use super::super::app::App;
use super::super::web_panel::WebPanelModal;
use super::help::render_modal_footer_row;
use super::popup::{centered_rect, popup_block, render_popup};
use super::theme::ThemePalette;

pub fn render_web_panel(f: &mut Frame, app: &App) {
    if let Some(modal) = &app.web_panel {
        render(f, modal, &app.palette);
    }
}

fn render(f: &mut Frame, modal: &WebPanelModal, palette: &ThemePalette) {
    let area = f.area();
    let lines = lines(modal, palette, area);
    let content = lines.iter().map(Line::width).max().unwrap_or(0) as u16;
    let width = content.saturating_add(4).clamp(40, area.width.max(40));
    let height = (rows(&lines, width.min(area.width)) as u16).saturating_add(2);
    let popup = Paragraph::new(Text::from(lines))
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: false })
        .block(popup_block(Some("Web panel"), palette));
    render_popup(f, centered_rect(area, width, height), popup);
}

/// How many rows the lines take, wrapped, in a popup this wide.
fn rows(lines: &[Line], width: u16) -> usize {
    let inner = usize::from(width.saturating_sub(2)).max(1);
    lines
        .iter()
        .map(|line| textwrap::wrap(&line.to_string(), inner).len().max(1))
        .sum()
}

fn lines(modal: &WebPanelModal, palette: &ThemePalette, area: Rect) -> Vec<Line<'static>> {
    let text = Style::default().fg(palette.text);
    let dimmed = Style::default().fg(palette.dimmed);
    let close: &[(&str, &str)] = &[("Esc", " close")];
    let (mut lines, keys) = match modal {
        WebPanelModal::Starting => (vec![Line::styled("Starting the server...", text)], close),
        WebPanelModal::Stopping => (vec![Line::styled("Stopping the server...", text)], close),
        WebPanelModal::Error(error) => (
            error
                .lines()
                .map(|line| Line::styled(line.to_string(), Style::default().fg(palette.danger)))
                .collect(),
            close,
        ),
        WebPanelModal::Running(server) => {
            let mut lines = vec![Line::styled(
                server.url().to_string(),
                text.add_modifier(Modifier::BOLD),
            )];
            if let Some(notice) = &server.notice {
                lines.push(Line::styled(notice.clone(), dimmed));
            }
            // A clipped code cannot be scanned, so it is shown whole or not
            // at all. The rest of the popup takes the other five rows.
            let code = crate::web::render_qr(&server.pairing_url())
                .ok()
                .filter(|code| {
                    code.lines().count() + rows(&lines, area.width) + 4 <= usize::from(area.height)
                        && code
                            .lines()
                            .all(|line| line.chars().count() + 2 <= usize::from(area.width))
                });
            match code {
                Some(code) => {
                    // Black on white in every theme, so a phone can read it.
                    let ink = Style::default().fg(Color::White).bg(Color::Black);
                    lines.extend(
                        code.lines()
                            .map(|row| Line::from(Span::styled(row.to_string(), ink))),
                    );
                }
                None => lines.push(Line::styled(
                    "Terminal too small for the QR code: copy the link",
                    dimmed,
                )),
            }
            let keys: &[(&str, &str)] = &[
                ("s", " Stop  "),
                ("c", " Copy URL  "),
                ("Esc", " Close (keep running)"),
            ];
            (lines, keys)
        }
    };
    lines.push(Line::from(""));
    lines.push(render_modal_footer_row(palette, keys));
    lines
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::config::{ThemeConfig, ThemeMode};
    use crate::web::WebServerState;

    fn running() -> WebPanelModal {
        WebPanelModal::Running(Box::new(WebServerState {
            pid: 1,
            local_port: 4000,
            local_url: "http://127.0.0.1:4000".to_string(),
            public_url: Some("https://box.tail0.ts.net:8443".to_string()),
            tailscale_port: Some(8443),
            token: "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG".to_string(),
            started_at: 0,
            ready: true,
            notice: None,
        }))
    }

    fn screen(width: u16, height: u16) -> String {
        screen_of(&running(), width, height)
    }

    fn screen_of(modal: &WebPanelModal, width: u16, height: u16) -> String {
        let palette = ThemePalette::from_config(&ThemeConfig::default(), ThemeMode::Dark);
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| render(f, modal, &palette)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect()
    }

    #[test]
    fn shows_the_url_code_and_keys_without_printing_the_token() {
        let shown = screen(100, 40);

        assert!(shown.contains("https://box.tail0.ts.net:8443"));
        assert!(shown.chars().any(|c| "▀▄█".contains(c)));
        assert!(shown.contains("Close (keep running)"));
        assert!(!shown.contains("abcdefghij"));
    }

    #[test]
    fn a_wrapped_error_keeps_its_end_and_the_keys() {
        let error = format!("{}the last word", "failed to start ".repeat(20));

        let shown = screen_of(&WebPanelModal::Error(error), 50, 30);

        assert!(shown.contains("last word"));
        assert!(shown.contains("close"));
    }

    #[test]
    fn leaves_the_code_out_of_a_terminal_too_small_for_it() {
        for (width, height) in [(60, 12), (30, 40), (1, 1)] {
            let shown = screen(width, height);
            assert!(
                !shown.chars().any(|c| "▀▄█".contains(c)),
                "{width}x{height}"
            );
        }
    }
}
