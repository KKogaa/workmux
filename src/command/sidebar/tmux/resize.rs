use std::time::{Duration, Instant};

use crate::config::{Config, SidebarPosition};

use super::super::host::TmuxHost;
use super::super::width_exceeds_defensive_max;
use super::{
    SIDEBAR_APPLIED_SIZE_OPTION, effective_size_for, reflow, reflow_all_sidebars_except,
    set_synced_extent,
};

const RESIZE_DEBOUNCE: Duration = Duration::from_millis(500);

pub(crate) struct TmuxResize {
    tmux: TmuxHost,
    last_window_width: Option<u16>,
    last_window_height: Option<u16>,
    pending_cols: Option<u16>,
    pending_rows: Option<u16>,
    deadline: Option<Instant>,
    suppress_once: bool,
}

impl TmuxResize {
    pub(crate) fn new(tmux: TmuxHost) -> Self {
        let last_window_width = query_u16(&tmux, "#{window_width}");
        let last_window_height = query_u16(&tmux, "#{window_height}");
        Self {
            tmux,
            last_window_width,
            last_window_height,
            pending_cols: None,
            pending_rows: None,
            deadline: None,
            suppress_once: false,
        }
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    fn clear_pending(&mut self) {
        self.pending_cols = None;
        self.pending_rows = None;
        self.deadline = None;
    }

    pub(crate) fn on_resize_event(&mut self, position: SidebarPosition, cols: u16, rows: u16) {
        if self.suppress_once {
            self.suppress_once = false;
            self.clear_pending();
            return;
        }

        match position {
            SidebarPosition::Left => {
                let window_w = self.window_width();
                if self.last_window_width.is_some_and(|prev| prev != window_w) {
                    self.last_window_width = Some(window_w);
                    self.clear_pending();
                    return;
                }
                self.pending_cols = Some(cols);
            }
            SidebarPosition::Top => {
                let window_h = self.window_height();
                if self.last_window_height.is_some_and(|prev| prev != window_h) {
                    self.last_window_height = Some(window_h);
                    self.clear_pending();
                    return;
                }
                self.pending_rows = Some(rows);
            }
        }

        self.deadline = Some(Instant::now() + RESIZE_DEBOUNCE);
    }

    pub(crate) fn process_pending(
        &mut self,
        position: SidebarPosition,
        window_id: Option<&str>,
        startup: &Instant,
        startup_grace: Duration,
    ) {
        if startup.elapsed() < startup_grace {
            self.clear_pending();
            return;
        }

        let Some(deadline) = self.deadline else {
            return;
        };
        if Instant::now() < deadline {
            return;
        }

        let config = Config::load(None).unwrap_or_default();
        let tmux = self.tmux.clone();
        match position {
            SidebarPosition::Left => {
                let Some(pane_width) = self.pending_cols else {
                    self.deadline = None;
                    return;
                };
                let window_w = self.window_width();
                let prev_window_w = self.last_window_width.replace(window_w);
                self.clear_pending();
                if prev_window_w != Some(window_w) {
                    return;
                }
                let actual_width = self.pane_extent("#{pane_width}").unwrap_or(pane_width);
                let expected = effective_size_for(&tmux, &config, position, window_w);
                if actual_width == expected {
                    return;
                }
                if self.was_applied_by_reflow(actual_width) {
                    if let Some(wid) = window_id {
                        let _ = reflow(&tmux, Some(wid));
                    }
                } else if width_exceeds_defensive_max(actual_width) {
                    if let Some(wid) = window_id {
                        set_synced_extent(&tmux, position, expected);
                        self.suppress_once = true;
                        let _ = reflow(&tmux, Some(wid));
                    }
                } else if config.sidebar.width.is_none() {
                    set_synced_extent(&tmux, position, actual_width);
                    self.record_applied_size(actual_width);
                    if let Some(wid) = window_id {
                        reflow_all_sidebars_except(&tmux, wid);
                    }
                } else if let Some(wid) = window_id {
                    self.suppress_once = true;
                    let _ = reflow(&tmux, Some(wid));
                }
            }
            SidebarPosition::Top => {
                let Some(pane_height) = self.pending_rows else {
                    self.deadline = None;
                    return;
                };
                let window_h = self.window_height();
                let prev_window_h = self.last_window_height.replace(window_h);
                self.clear_pending();
                if prev_window_h != Some(window_h) {
                    return;
                }
                let actual_height = self.pane_extent("#{pane_height}").unwrap_or(pane_height);
                let expected = effective_size_for(&tmux, &config, position, window_h);
                if actual_height == expected {
                    return;
                }
                if self.was_applied_by_reflow(actual_height) {
                    if let Some(wid) = window_id {
                        let _ = reflow(&tmux, Some(wid));
                    }
                } else if config.sidebar.height.is_none() {
                    set_synced_extent(&tmux, position, actual_height);
                    self.record_applied_size(actual_height);
                    if let Some(wid) = window_id {
                        reflow_all_sidebars_except(&tmux, wid);
                    }
                } else if let Some(wid) = window_id {
                    self.suppress_once = true;
                    let _ = reflow(&tmux, Some(wid));
                }
            }
        }
    }

    fn window_width(&self) -> u16 {
        query_u16(&self.tmux, "#{window_width}").unwrap_or(0)
    }

    fn window_height(&self) -> u16 {
        query_u16(&self.tmux, "#{window_height}").unwrap_or(0)
    }

    fn pane_extent(&self, format: &str) -> Option<u16> {
        query_u16(&self.tmux, format).filter(|&extent| extent > 0)
    }

    fn was_applied_by_reflow(&self, extent: u16) -> bool {
        let format = format!("#{{{}}}", SIDEBAR_APPLIED_SIZE_OPTION);
        query_u16(&self.tmux, &format) == Some(extent)
    }

    fn record_applied_size(&self, extent: u16) {
        let pane_id = std::env::var("TMUX_PANE").unwrap_or_default();
        if pane_id.is_empty() {
            return;
        }
        let _ = self
            .tmux
            .cmd()
            .args(&[
                "set-option",
                "-p",
                "-t",
                &pane_id,
                SIDEBAR_APPLIED_SIZE_OPTION,
                &extent.to_string(),
            ])
            .run();
    }
}

fn query_format(tmux: &TmuxHost, format: &str) -> Option<String> {
    let pane_id = std::env::var("TMUX_PANE").unwrap_or_default();
    let mut args = vec!["display-message", "-p"];
    if !pane_id.is_empty() {
        args.extend_from_slice(&["-t", &pane_id]);
    }
    args.push(format);
    tmux.cmd()
        .args(&args)
        .run_and_capture_stdout()
        .ok()
        .map(|s| s.trim().to_string())
}

fn query_u16(tmux: &TmuxHost, format: &str) -> Option<u16> {
    query_format(tmux, format).and_then(|s| s.parse().ok())
}
