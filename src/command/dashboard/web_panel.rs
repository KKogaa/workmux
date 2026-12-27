use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use crossterm::event::KeyCode;

use super::app::{App, AppEvent, open_url};
use crate::web::{self, Listen, WebServerState};

pub enum WebPanelModal {
    Starting { open_graph: bool },
    Running(Box<WebServerState>),
    Stopping,
    Error(String),
}

pub type WebPanelResult = Result<Option<Box<WebServerState>>, String>;

impl App {
    pub fn open_web_panel(&mut self) {
        self.start_web_panel(false);
    }

    pub fn open_web_graph(&mut self) {
        self.start_web_panel(true);
    }

    fn start_web_panel(&mut self, open_graph: bool) {
        self.web_panel = Some(WebPanelModal::Starting { open_graph });
        let config = self.config.clone();
        self.spawn_web_task(move || {
            let listen = Listen::resolve(&config.web, None, None, true);
            let started = web::start(listen, &config)?;
            Ok(Some(Box::new(started.server)))
        });
    }

    fn stop_web_panel(&mut self) {
        self.web_panel = Some(WebPanelModal::Stopping);
        let config = self.config.clone();
        self.spawn_web_task(move || web::stop(&config).map(|_| None));
    }

    fn spawn_web_task(
        &self,
        task: impl FnOnce() -> Result<Option<Box<WebServerState>>> + Send + 'static,
    ) {
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let result = task().map_err(|error| format!("{error:#}"));
            let _ = tx.send(AppEvent::WebPanel(result));
        });
    }

    pub fn apply_web_panel_result(&mut self, result: WebPanelResult) {
        if let Ok(server) = &result {
            self.web_running = server.is_some();
        }
        if self.web_panel.is_none() {
            if let Err(error) = result {
                self.set_status(format!("Web panel: {error}"));
            }
            return;
        }
        if let Ok(Some(server)) = &result
            && let Some(message) = open_requested_graph(self.web_panel.as_ref(), server, open_url)
        {
            self.set_status(message);
        }
        self.web_panel = match result {
            Ok(Some(server)) => Some(WebPanelModal::Running(server)),
            Ok(None) => {
                self.set_status("Web panel stopped".to_string());
                None
            }
            Err(error) => Some(WebPanelModal::Error(error)),
        };
    }

    pub fn refresh_web_state(&mut self) {
        let server = web::running().ok().flatten();
        self.web_running = server.is_some();
        if matches!(self.web_panel, Some(WebPanelModal::Running(_))) {
            self.web_panel = server.map(|server| WebPanelModal::Running(Box::new(server)));
        }
    }

    pub fn handle_web_panel_key(&mut self, code: KeyCode) {
        match (code, &self.web_panel) {
            (KeyCode::Esc | KeyCode::Char('q'), _) => self.web_panel = None,
            (KeyCode::Char('s'), Some(WebPanelModal::Running(_))) => self.stop_web_panel(),
            (KeyCode::Char('c'), Some(WebPanelModal::Running(server))) => {
                let message = match copy_to_clipboard(&server.pairing_url()) {
                    Ok(()) => "Copied the pairing link".to_string(),
                    Err(error) => format!("Could not copy: {error:#}"),
                };
                self.set_status(message);
            }
            (KeyCode::Enter, Some(WebPanelModal::Error(_))) => self.web_panel = None,
            _ => {}
        }
    }

    pub(super) fn set_status(&mut self, message: String) {
        self.status_message = Some((message, std::time::Instant::now()));
    }
}

fn open_requested_graph(
    pending: Option<&WebPanelModal>,
    server: &WebServerState,
    open: impl FnOnce(&str) -> std::io::Result<()>,
) -> Option<String> {
    if !matches!(pending, Some(WebPanelModal::Starting { open_graph: true })) {
        return None;
    }
    open(&server.graph_url())
        .err()
        .map(|error| format!("Could not open the browser: {error}"))
}

fn copy_to_clipboard(text: &str) -> Result<()> {
    if std::env::var_os("TMUX").is_none() {
        let mut stdout = std::io::stdout();
        write!(stdout, "{}", osc52(text))?;
        return Ok(stdout.flush()?);
    }
    let mut child = Command::new("tmux")
        .args(["load-buffer", "-w", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Failed to run tmux")?;
    child
        .stdin
        .take()
        .context("no stdin for tmux")?
        .write_all(text.as_bytes())?;
    if !child.wait()?.success() {
        bail!("tmux load-buffer failed");
    }
    Ok(())
}

fn osc52(text: &str) -> String {
    use base64::Engine;
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    format!("\x1b]52;c;{encoded}\x07")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> WebServerState {
        WebServerState {
            pid: 1,
            local_port: 4000,
            local_url: "http://127.0.0.1:4000".to_string(),
            public_url: None,
            tailscale_port: None,
            token: "test-token".to_string(),
            started_at: 0,
            ready: true,
            notice: None,
        }
    }

    fn opened(pending: Option<WebPanelModal>) -> Vec<String> {
        let mut urls = Vec::new();
        let message = open_requested_graph(pending.as_ref(), &server(), |url| {
            urls.push(url.to_string());
            Ok(())
        });
        assert_eq!(message, None);
        urls
    }

    #[test]
    fn a_requested_graph_opens_with_the_pairing_link() {
        assert_eq!(
            opened(Some(WebPanelModal::Starting { open_graph: true })),
            ["http://127.0.0.1:4000/auth?token=test-token#tab=graph"]
        );
    }

    #[test]
    fn the_web_panel_key_never_opens_a_browser() {
        assert!(opened(Some(WebPanelModal::Starting { open_graph: false })).is_empty());
    }

    #[test]
    fn closing_while_starting_opens_nothing() {
        assert!(opened(None).is_empty());
    }

    #[test]
    fn a_failed_launch_says_why_without_the_link() {
        let pending = WebPanelModal::Starting { open_graph: true };
        let message = open_requested_graph(Some(&pending), &server(), |_| {
            Err(std::io::Error::other("no browser"))
        });
        assert_eq!(
            message.as_deref(),
            Some("Could not open the browser: no browser")
        );
    }

    #[test]
    fn osc52_carries_the_text_in_base64() {
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x07");
    }
}
