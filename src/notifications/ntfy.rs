//! Push notifications through an ntfy topic.
//!
//! The topic URL and the bearer token are secrets: they reach `curl` on its
//! standard input, so neither shows in the process list, and neither is logged.

use std::fmt;
use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::DesktopEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NtfyEvent {
    Waiting,
    Done,
    ForemanParked,
    ForemanPaused,
    ForemanIdle,
    ForemanStopped,
    ForemanDigest,
}

impl NtfyEvent {
    pub fn is_foreman(self) -> bool {
        !matches!(self, NtfyEvent::Waiting | NtfyEvent::Done)
    }
}

impl From<DesktopEvent> for NtfyEvent {
    fn from(event: DesktopEvent) -> Self {
        match event {
            DesktopEvent::Waiting => NtfyEvent::Waiting,
            DesktopEvent::Done => NtfyEvent::Done,
        }
    }
}

/// The `notifications.ntfy` config section.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NtfyConfig {
    /// Topic URL, such as `https://ntfy.sh/my-topic`.
    pub url: String,

    #[serde(default = "default_events")]
    pub events: Vec<NtfyEvent>,

    /// Name of the environment variable holding the access token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_env: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<NtfyPriority>,

    /// Open the web panel when the push is tapped, if it has a public URL.
    /// Default: true.
    #[serde(default = "default_click_web_url")]
    pub click_web_url: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NtfyPriority {
    Min,
    Low,
    Default,
    High,
    Urgent,
}

impl NtfyPriority {
    fn header_value(self) -> &'static str {
        match self {
            NtfyPriority::Min => "min",
            NtfyPriority::Low => "low",
            NtfyPriority::Default => "default",
            NtfyPriority::High => "high",
            NtfyPriority::Urgent => "urgent",
        }
    }
}

fn default_events() -> Vec<NtfyEvent> {
    vec![NtfyEvent::Waiting]
}

fn default_click_web_url() -> bool {
    true
}

impl fmt::Debug for NtfyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NtfyConfig")
            .field("events", &self.events)
            .finish_non_exhaustive()
    }
}

pub(super) fn notify(config: &NtfyConfig, title: &str, message: &str) {
    if super::record_for_test(&format!("ntfy: {title}: {message}")) {
        return;
    }
    let click = click_url(config, web_panel_url);
    let sent = curl_config(config, title, message, click.as_deref(), |name| {
        std::env::var(name).ok()
    })
    .and_then(|request| post(&request));
    if let Err(error) = sent {
        warn!(error = %format!("{error:#}"), "failed to send ntfy notification");
    }
}

fn click_url(config: &NtfyConfig, panel: impl FnOnce() -> Option<String>) -> Option<String> {
    config.click_web_url.then(panel).flatten()
}

/// The public address of the running web panel, which carries no token.
fn web_panel_url() -> Option<String> {
    match crate::web::running() {
        Ok(server) => server.and_then(|server| server.public_url),
        Err(error) => {
            warn!(%error, "failed to look up the web panel for the ntfy link");
            None
        }
    }
}

fn curl_config(
    config: &NtfyConfig,
    title: &str,
    message: &str,
    click: Option<&str>,
    env: impl Fn(&str) -> Option<String>,
) -> Result<String> {
    if !config.url.starts_with("https://") && !config.url.starts_with("http://") {
        bail!("notifications.ntfy.url must start with https:// or http://");
    }
    let token = config
        .token_env
        .as_deref()
        .map(|name| {
            env(name)
                .map(|token| token.trim().to_string())
                .filter(|token| !token.is_empty())
                .context("the variable named by notifications.ntfy.token_env is unset or empty")
        })
        .transpose()?;
    let headers = [
        Some(format!("Title: {title}")),
        config
            .priority
            .map(|priority| format!("Priority: {}", priority.header_value())),
        click.map(|url| format!("Click: {url}")),
        token.map(|token| format!("Authorization: Bearer {token}")),
    ];
    let lines: Vec<String> = [("url", config.url.as_str()), ("data-raw", message)]
        .into_iter()
        .map(|(option, value)| format!("{option} = {}", quoted(value)))
        .chain(
            headers
                .iter()
                .flatten()
                .map(|header| format!("header = {}", quoted(header))),
        )
        .collect();
    Ok(lines.join("\n"))
}

/// A double-quoted `curl` config value, which cannot end its own line.
fn quoted(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

fn post(request: &str) -> Result<()> {
    // `-q` must come first: it keeps a user's curlrc, which may trace
    // headers, out of the request.
    let mut child = Command::new("curl")
        .args([
            "-q",
            "--silent",
            "--max-time",
            "5",
            "--proto",
            "=http,https",
        ])
        .args(["--output", "/dev/null", "--write-out", "%{http_code}"])
        .args(["--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("failed to run curl")?;
    child
        .stdin
        .take()
        .context("curl has no standard input")?
        .write_all(request.as_bytes())
        .context("failed to hand the request to curl")?;
    let output = child
        .wait_with_output()
        .context("failed to wait for curl")?;
    let code = String::from_utf8_lossy(&output.stdout);
    // A redirect is not followed, so only 2xx means the push was accepted.
    if !output.status.success() || !code.starts_with('2') {
        bail!("curl failed ({}, HTTP {code})", output.status);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    fn parse(yaml: &str) -> NtfyConfig {
        serde_yaml::from_str(yaml).unwrap()
    }

    #[test]
    fn defaults_to_waiting_with_a_panel_link() {
        let config = parse("url: https://ntfy.example/topic");
        assert_eq!(config.events, vec![NtfyEvent::Waiting]);
        assert!(config.click_web_url);
        assert_eq!(config.token_env, None);
        assert_eq!(config.priority, None);
    }

    #[test]
    fn debug_output_hides_the_topic() {
        let config = parse("url: https://ntfy.example/secret-topic");
        assert!(!format!("{config:?}").contains("secret-topic"));
    }

    #[test]
    fn request_carries_headers_and_the_token_from_the_environment() {
        let config =
            parse("{url: 'https://ntfy.example/t', token_env: NTFY_TOKEN, priority: high}");
        let request = curl_config(
            &config,
            "proj",
            "@wm \"a\\b\" needs input",
            Some("https://box.example:8443"),
            |name| (name == "NTFY_TOKEN").then(|| "tk_fake\n".to_string()),
        )
        .unwrap();
        assert_eq!(
            request.lines().collect::<Vec<_>>(),
            [
                r#"url = "https://ntfy.example/t""#,
                r#"data-raw = "@wm \"a\\b\" needs input""#,
                r#"header = "Title: proj""#,
                r#"header = "Priority: high""#,
                r#"header = "Click: https://box.example:8443""#,
                r#"header = "Authorization: Bearer tk_fake""#,
            ]
        );
    }

    #[test]
    fn click_link_follows_the_setting_and_the_panel() {
        let panel = || Some("https://box.example:8443".to_string());
        let on = parse("url: https://ntfy.example/t");
        let off = parse("{url: 'https://ntfy.example/t', click_web_url: false}");
        assert_eq!(click_url(&on, panel), panel());
        assert_eq!(click_url(&on, || None), None);
        assert_eq!(click_url(&off, panel), None);
    }

    /// Post to a one-shot server on loopback that answers with `status`.
    fn post_to_fake(status: &'static str) -> (Result<()>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/t", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut received = Vec::new();
            let mut buffer = [0; 1024];
            std::iter::from_fn(|| {
                let read = stream.read(&mut buffer).unwrap();
                received.extend_from_slice(&buffer[..read]);
                (read > 0 && !received.ends_with(b"needs input")).then_some(())
            })
            .count();
            write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n").unwrap();
            String::from_utf8(received).unwrap()
        });
        let config = parse(&format!("url: '{url}'"));
        let request = curl_config(&config, "proj", "wm needs input", None, |_| None).unwrap();
        let sent = post(&format!("{request}\nnoproxy = \"*\""));
        (sent, server.join().unwrap())
    }

    #[test]
    fn post_delivers_the_request_and_reports_refusals() {
        let (sent, received) = post_to_fake("200 OK");
        sent.unwrap();
        assert!(received.starts_with("POST /t "));
        assert!(received.contains("Title: proj\r\n"));

        for status in ["403 Forbidden", "301 Moved Permanently"] {
            let error = post_to_fake(status).0.unwrap_err().to_string();
            assert!(error.contains(&status[..3]), "{error}");
            assert!(!error.contains("127.0.0.1"));
        }
    }

    #[test]
    fn optional_headers_are_left_out() {
        let config = parse("url: https://ntfy.example/t");
        let request = curl_config(&config, "proj", "done", None, |_| None).unwrap();
        assert_eq!(request.lines().count(), 3);
    }

    #[test]
    fn missing_token_or_other_scheme_sends_nothing() {
        let config = parse("{url: 'https://ntfy.example/t', token_env: NTFY_TOKEN}");
        for value in [None, Some("  ".to_string())] {
            assert!(curl_config(&config, "t", "m", None, |_| value.clone()).is_err());
        }
        let config = parse("url: 'file:///etc/passwd'");
        let error = curl_config(&config, "t", "m", None, |_| None).unwrap_err();
        assert!(!error.to_string().contains("passwd"));
    }
}
