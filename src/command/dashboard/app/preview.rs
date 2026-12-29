use std::time::Duration;

use super::super::ansi::strip_ansi_escapes;
use super::super::settings::save_preview_size;
use super::App;
use super::types::{AppEvent, DashboardTab};

pub const PREVIEW_LINES: u16 = 200;

const REMOTE_PREVIEW_INTERVAL: Duration = Duration::from_secs(1);
const REMOTE_PREVIEW_TIMEOUT: Duration = Duration::from_secs(15);

impl App {
    pub fn update_preview(&mut self) {
        if !self.mux.supports_preview() {
            return;
        }
        let current_pane_id = self
            .table_state
            .selected()
            .and_then(|idx| self.agents.get(idx))
            .map(|agent| agent.pane_id.clone());

        if current_pane_id != self.preview_pane_id {
            self.preview_pane_id = current_pane_id.clone();
            self.preview = current_pane_id
                .as_ref()
                .and_then(|pane_id| self.capture_preview(pane_id));
            self.preview_scroll = None;
        }
    }

    pub fn refresh_preview(&mut self) {
        if !self.mux.supports_preview() {
            return;
        }
        if self.focused_chat().is_some() {
            self.refresh_chat();
            return;
        }
        if self.active_tab == DashboardTab::Graph {
            self.read_graph_dialog();
            return;
        }
        if self.active_tab == DashboardTab::Bots {
            self.refresh_bot_preview();
            return;
        }
        self.preview = self
            .preview_pane_id
            .clone()
            .and_then(|pane_id| self.capture_preview(&pane_id));
    }

    fn capture_preview(&mut self, pane_id: &str) -> Option<String> {
        let detached = self
            .agents
            .iter()
            .find(|agent| agent.pane_id == pane_id && crate::remote::agents::is_detached(agent))
            .and_then(|agent| agent.remote.clone());
        let Some(remote) = detached else {
            let capture = match self.live_panes.get(pane_id) {
                Some(info) => self.mux.capture_pane_at(pane_id, info, PREVIEW_LINES),
                None => self.mux.capture_pane(pane_id, PREVIEW_LINES),
            };
            return capture.map(|output| collapse_blank_runs(&output));
        };
        let busy = self.remote_preview_fetch.is_some_and(|(started, running)| {
            started.elapsed()
                < if running {
                    REMOTE_PREVIEW_TIMEOUT
                } else {
                    REMOTE_PREVIEW_INTERVAL
                }
        });
        let placeholder = format!("(fetching from {})", remote.at.remote);
        if !busy {
            self.remote_preview_fetch = Some((std::time::Instant::now(), true));
            let tx = self.event_tx.clone();
            let config = self.config.clone();
            let pane_id = pane_id.to_string();
            std::thread::spawn(move || {
                let capture = crate::remote::agents::capture_from(
                    &config,
                    &remote.at.remote,
                    &remote.at.ws_id,
                    Some(remote.at.pane),
                    PREVIEW_LINES,
                )
                .map_err(|err| format!("{err:#}"));
                let _ = tx.send(AppEvent::RemotePreview(pane_id, capture));
            });
        }
        Some(
            self.remote_previews
                .get(pane_id)
                .cloned()
                .unwrap_or(placeholder),
        )
    }

    pub fn scroll_preview_lines(&mut self, delta: isize) {
        if self.focused_chat().is_some() {
            self.scroll_chat_lines(delta);
        } else {
            self.preview_scroll = scrolled(
                self.preview_scroll,
                self.preview_line_count,
                self.preview_height,
                delta,
            );
        }
    }

    pub(super) fn scroll_local(
        current: Option<u16>,
        line_count: u16,
        height: u16,
        delta: isize,
    ) -> Option<u16> {
        scrolled(current, line_count, height, delta)
    }

    pub fn scroll_preview_up(&mut self, visible_height: u16, total_lines: u16) {
        let max_scroll = total_lines.saturating_sub(visible_height);
        let current = self.preview_scroll.unwrap_or(max_scroll);
        let half_page = visible_height / 2;
        self.preview_scroll = Some(current.saturating_sub(half_page));
    }

    pub fn scroll_preview_down(&mut self, visible_height: u16, total_lines: u16) {
        let max_scroll = total_lines.saturating_sub(visible_height);
        let current = self.preview_scroll.unwrap_or(max_scroll);
        let half_page = visible_height / 2;
        let new_scroll = (current + half_page).min(max_scroll);
        if new_scroll >= max_scroll {
            self.preview_scroll = None;
        } else {
            self.preview_scroll = Some(new_scroll);
        }
    }

    pub fn increase_preview_size(&mut self) {
        self.preview_size = (self.preview_size + 10).min(90);
        save_preview_size(self.preview_size);
    }

    pub fn decrease_preview_size(&mut self) {
        self.preview_size = self.preview_size.saturating_sub(10).max(10);
        save_preview_size(self.preview_size);
    }
}

fn scrolled(current: Option<u16>, line_count: u16, height: u16, delta: isize) -> Option<u16> {
    let max_scroll = line_count.saturating_sub(height);
    let current = current.unwrap_or(max_scroll);
    let next = if delta < 0 {
        current.saturating_sub(delta.unsigned_abs() as u16)
    } else {
        current.saturating_add(delta as u16).min(max_scroll)
    };
    (next < max_scroll).then_some(next)
}

pub(super) fn collapse_blank_runs(capture: &str) -> String {
    let lines: Vec<&str> = capture.split_inclusive('\n').collect();
    lines
        .chunk_by(|a, b| is_blank(a) && is_blank(b))
        .map(|run| {
            if run.len() < 3 {
                return run.concat();
            }
            let escapes: String = run
                .iter()
                .flat_map(|line| line.split_whitespace())
                .collect();
            format!("{escapes}\n")
        })
        .collect()
}

fn is_blank(line: &str) -> bool {
    strip_ansi_escapes(line).trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_back_to_the_bottom_follows_new_output_again() {
        assert_eq!(scrolled(None, 100, 20, -5), Some(75));
        assert_eq!(scrolled(Some(75), 100, 20, 5), None);
        assert_eq!(scrolled(None, 10, 20, -5), None);
    }

    #[test]
    fn collapses_the_gap_above_a_pinned_input_box() {
        let gap = "\n".repeat(23);
        let capture = format!("first\nlast output\n{gap}> input box\nfooter\n");

        assert_eq!(
            collapse_blank_runs(&capture),
            "first\nlast output\n\n> input box\nfooter\n"
        );
    }

    #[test]
    fn counts_escape_only_lines_as_blank_and_keeps_their_styles() {
        let capture = "\x1b[31mred\n\x1b[0m\n   \n\x1b[1m  \x1b[0m\ntext";

        assert_eq!(
            collapse_blank_runs(capture),
            "\x1b[31mred\n\x1b[0m\x1b[1m\x1b[0m\ntext"
        );
    }

    #[test]
    fn leaves_short_blank_runs_unchanged() {
        let capture = "\x1b[32ma\x1b[0m\n\nb\n\x1b[0m\n  \nc\n\n";

        assert_eq!(collapse_blank_runs(capture), capture);
    }

    #[test]
    fn leaves_empty_input_empty() {
        assert_eq!(collapse_blank_runs(""), "");
    }
}
