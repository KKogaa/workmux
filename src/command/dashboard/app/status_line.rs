//! Optional user command whose first output line the dashboard shows next to the tabs.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::App;
use super::types::AppEvent;
use crate::command::dashboard::ansi::strip_ansi_escapes;

/// How long a single run may take before it is killed.
const RUN_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound on the output read from the command.
const MAX_OUTPUT_BYTES: u64 = 64 * 1024;

/// First non-empty line of the command output, ANSI stripped and trimmed.
pub(super) fn sanitize_status_output(output: &str) -> Option<String> {
    let stripped = strip_ansi_escapes(output);
    stripped
        .lines()
        .map(|line| line.trim().replace('\t', " "))
        .find(|line| !line.is_empty())
}

/// Run `command` through the shell and return its sanitized first line.
/// Returns None on spawn failure, non-zero exit, timeout or empty output.
fn run_status_command(command: &str, timeout: Duration) -> Option<String> {
    let mut child = Command::new("sh")
        .args(["-c", command])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.take(MAX_OUTPUT_BYTES).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });

    let Ok(buf) = rx.recv_timeout(timeout) else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let status = child.wait().ok()?;
    if !status.success() {
        return None;
    }
    sanitize_status_output(&String::from_utf8_lossy(&buf))
}

/// Shorten `text` to `max_width` columns with an ellipsis.
fn fit_to_width(text: &str, max_width: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    if unicode_width::UnicodeWidthStr::width(text) <= max_width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut width = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if width + w + 1 > max_width {
            break;
        }
        out.push(c);
        width += w;
    }
    out.push('\u{2026}');
    out
}

/// Narrowest slot, in columns, worth drawing a status line in.
const MIN_STATUS_WIDTH: usize = 8;

/// Text to draw in `free` columns right of the tabs, or None when too narrow.
pub(in crate::command::dashboard) fn fit_status(text: &str, free: usize) -> Option<String> {
    (free >= MIN_STATUS_WIDTH).then(|| fit_to_width(text, free))
}

impl App {
    /// Start a status command run when one is configured, none is in flight
    /// and the refresh interval has elapsed.
    pub(super) fn maybe_spawn_status_command(&mut self) {
        let Some(command) = self.config.dashboard.status_command() else {
            return;
        };
        let due = self.last_status_run.is_none_or(|t| {
            t.elapsed() >= Duration::from_secs(self.config.dashboard.status_interval())
        });
        if !due
            || self
                .is_status_running
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        self.last_status_run = Some(Instant::now());

        let command = command.to_string();
        let tx = self.event_tx.clone();
        let running = self.is_status_running.clone();
        std::thread::spawn(move || {
            struct ResetFlag(Arc<AtomicBool>);
            impl Drop for ResetFlag {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let _reset = ResetFlag(running);
            if let Some(line) = run_status_command(&command, RUN_TIMEOUT) {
                let _ = tx.send(AppEvent::StatusLine(line));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_takes_first_non_empty_line() {
        assert_eq!(
            sanitize_status_output("\n  claude 34%  \nsecond\n").as_deref(),
            Some("claude 34%")
        );
        assert_eq!(sanitize_status_output("  \n\n"), None);
    }

    #[test]
    fn sanitize_strips_ansi() {
        assert_eq!(
            sanitize_status_output("\x1b[31mclaude\x1b[0m 34% \x1b[1;32m!\x1b[0m").as_deref(),
            Some("claude 34% !")
        );
    }

    #[test]
    fn fit_truncates_with_ellipsis_and_hides_when_narrow() {
        assert_eq!(fit_status("claude 34%", 20).as_deref(), Some("claude 34%"));
        assert_eq!(
            fit_status("claude 34% · opencode", 10).as_deref(),
            Some("claude 34…")
        );
        assert_eq!(fit_status("claude", MIN_STATUS_WIDTH - 1), None);
    }

    #[test]
    fn run_returns_first_line_of_successful_command() {
        let out = run_status_command("printf 'a b\\nc\\n'", Duration::from_secs(5));
        assert_eq!(out.as_deref(), Some("a b"));
    }

    #[test]
    fn run_ignores_failure_and_kills_on_timeout() {
        assert_eq!(
            run_status_command("echo x; exit 1", Duration::from_secs(5)),
            None
        );
        let start = Instant::now();
        assert_eq!(
            run_status_command("sleep 5", Duration::from_millis(200)),
            None
        );
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}
