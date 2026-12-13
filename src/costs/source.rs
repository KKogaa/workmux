use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use clap::ValueEnum;
use console::strip_ansi_codes;
use serde::Deserialize;

use crate::config::CostsConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, ValueEnum)]
pub enum CostWindow {
    #[value(name = "5h")]
    FiveHours,
    #[value(name = "24h")]
    Day,
    #[value(name = "7d")]
    Week,
    #[default]
    #[value(name = "30d")]
    Month,
    #[value(name = "all")]
    All,
}

impl CostWindow {
    pub fn as_str(self) -> &'static str {
        match self {
            CostWindow::FiveHours => "5h",
            CostWindow::Day => "24h",
            CostWindow::Week => "7d",
            CostWindow::Month => "30d",
            CostWindow::All => "all",
        }
    }

    pub fn duration_secs(self) -> Option<u64> {
        match self {
            CostWindow::FiveHours => Some(5 * 3_600),
            CostWindow::Day => Some(24 * 3_600),
            CostWindow::Week => Some(7 * 86_400),
            CostWindow::Month => Some(30 * 86_400),
            CostWindow::All => None,
        }
    }

    pub fn next_dashboard(self) -> Self {
        match self {
            CostWindow::FiveHours | CostWindow::All => CostWindow::Day,
            CostWindow::Day => CostWindow::Week,
            CostWindow::Week => CostWindow::Month,
            CostWindow::Month => CostWindow::All,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CostReport {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub entries: Vec<CostEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CostEntry {
    pub cwd: PathBuf,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub subagent: Option<String>,
    #[serde(default)]
    pub sessions: u64,
    #[serde(default)]
    pub first_at: Option<String>,
    #[serde(default)]
    pub last_at: Option<String>,
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write: u64,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

pub fn parse_cost_report(raw: &str) -> Result<CostReport, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("cost command produced no output".to_string());
    }
    let mut report: CostReport =
        serde_json::from_str(trimmed).map_err(|err| format!("invalid cost JSON: {err}"))?;
    if report.schema_version != 1 {
        return Err(format!(
            "unsupported cost report schema_version {}",
            report.schema_version
        ));
    }
    for entry in &mut report.entries {
        entry.cost_usd = entry.cost_usd.filter(|usd| usd.is_finite() && *usd >= 0.0);
    }
    Ok(report)
}

fn contains_shell_operator(command: &str) -> bool {
    command.contains('|')
        || command.contains(';')
        || command.contains("&&")
        || command.contains("||")
        || command.contains('>')
        || command.contains('<')
}

fn is_static_output_utility(first_token: &str) -> bool {
    let stem = std::path::Path::new(first_token)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(first_token);
    matches!(stem, "cat" | "echo" | "printf")
}

fn is_shell_safe_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./:=+@".contains(&b))
}

fn quote_shell_tokens(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| {
            if is_shell_safe_token(token) {
                token.clone()
            } else {
                shlex::try_quote(token)
                    .map(|quoted| quoted.into_owned())
                    .unwrap_or_else(|_| token.clone())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn replace_window_flag(tokens: &[String], window: &str) -> Option<Vec<String>> {
    let mut updated = Vec::with_capacity(tokens.len());
    let mut replaced = false;
    let mut skip_next = false;

    for token in tokens {
        if skip_next {
            updated.push(window.to_string());
            skip_next = false;
            continue;
        }
        if token == "--window" {
            updated.push(token.clone());
            replaced = true;
            skip_next = true;
            continue;
        }
        if token.starts_with("--window=") {
            updated.push(format!("--window={window}"));
            replaced = true;
            continue;
        }
        updated.push(token.clone());
    }

    if skip_next {
        updated.push(window.to_string());
    }
    replaced.then_some(updated)
}

pub fn build_cost_command(template: &str, window: CostWindow) -> String {
    let win = window.as_str();
    if template.contains("{window}") {
        return template.replace("{window}", win);
    }
    if contains_shell_operator(template) {
        return template.to_string();
    }
    let Some(tokens) = shlex::split(template) else {
        return template.to_string();
    };
    let Some(first) = tokens.first() else {
        return template.to_string();
    };
    if let Some(updated) = replace_window_flag(&tokens, win) {
        return quote_shell_tokens(&updated);
    }
    if is_static_output_utility(first) {
        return template.to_string();
    }
    format!("{template} --window {win}")
}

fn spawn_capped_reader<R: Read + Send + 'static>(reader: R, limit: u64) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.take(limit).read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

fn format_timeout_error(timeout: Duration) -> String {
    if timeout.as_secs() > 0 {
        format!("timed out after {}s", timeout.as_secs())
    } else {
        format!("timed out after {}ms", timeout.as_millis())
    }
}

fn first_non_empty_line(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    strip_ansi_codes(&text)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

fn format_exit_error(status: ExitStatus, stderr_line: Option<String>) -> String {
    let base = match status.code() {
        Some(code) => format!("exited with status {code}"),
        None => "terminated by signal".to_string(),
    };
    match stderr_line {
        Some(line) => format!("{base}: {line}"),
        None => base,
    }
}

fn wait_with_deadline(
    child: &mut std::process::Child,
    deadline: Instant,
    timeout: Duration,
    poll_interval: Duration,
) -> Result<ExitStatus, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let poll_ms = poll_interval.as_millis().max(1);
    let max_polls = ((remaining.as_millis() / poll_ms).max(1) as usize) + 1;
    for _ in 0..max_polls {
        if let Some(status) = child
            .try_wait()
            .map_err(|err| format!("failed waiting for cost command: {err}"))?
        {
            return Ok(status);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(poll_interval));
    }
    if let Some(status) = child
        .try_wait()
        .map_err(|err| format!("failed waiting for cost command: {err}"))?
    {
        return Ok(status);
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(format_timeout_error(timeout))
}

pub fn run_cost_command(
    template: &str,
    window: CostWindow,
    config: &CostsConfig,
) -> Result<CostReport, String> {
    let timeout = Duration::from_secs(config.timeout());
    let poll_interval = Duration::from_millis(config.poll_interval_ms());
    let command = build_cost_command(template, window);
    let deadline = Instant::now() + timeout;
    let mut child = Command::new("sh")
        .args(["-c", &command])
        .env("WORKMUX_COSTS_WINDOW", window.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to start cost command: {err}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to capture cost command stdout".to_string())?;
    let stdout_rx = spawn_capped_reader(stdout, config.output_limit_bytes());
    let stderr_rx = child
        .stderr
        .take()
        .map(|stderr| spawn_capped_reader(stderr, config.stderr_limit_bytes()));

    let Ok(buf) = stdout_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format_timeout_error(timeout));
    };

    let status = wait_with_deadline(&mut child, deadline, timeout, poll_interval)?;
    if !status.success() {
        let stderr_line = stderr_rx
            .and_then(|rx| rx.recv_timeout(Duration::from_millis(50)).ok())
            .and_then(|bytes| first_non_empty_line(&bytes));
        return Err(format_exit_error(status, stderr_line));
    }

    let raw = String::from_utf8_lossy(&buf);
    parse_cost_report(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_window_flag_without_breaking_shell_fixtures() {
        assert_eq!(
            build_cost_command("toktop cost --json", CostWindow::Week),
            "toktop cost --json --window 7d"
        );
        assert_eq!(
            build_cost_command("toktop cost --json --window 30d", CostWindow::Day),
            "toktop cost --json --window 24h"
        );
        assert_eq!(
            build_cost_command("toktop cost --json --window=30d", CostWindow::All),
            "toktop cost --json --window=all"
        );
        assert_eq!(
            build_cost_command("my-script --w {window} --json", CostWindow::Week),
            "my-script --w 7d --json"
        );
        assert_eq!(
            build_cost_command("cat /tmp/fixture.json", CostWindow::Month),
            "cat /tmp/fixture.json"
        );
        assert_eq!(
            build_cost_command("cat /tmp/fixture.json | jq .", CostWindow::Month),
            "cat /tmp/fixture.json | jq ."
        );
    }

    #[test]
    fn parses_contract_json_and_ignores_additive_fields() {
        let json = r#"{
            "schema_version": 1,
            "generated_at": "2026-12-12T18:55:00Z",
            "window": "30d",
            "future_top_level": true,
            "entries": [
                {
                    "cwd": "/repos/app__worktrees/feat-a",
                    "harness": "claude-code",
                    "model": "claude-sonnet-5-5",
                    "subagent": null,
                    "sessions": 3,
                    "first_at": "2026-12-12T10:00:00Z",
                    "last_at": "2026-12-12T11:00:00Z",
                    "input": 1000,
                    "output": 500,
                    "cache_read": 2000,
                    "cache_write": 300,
                    "cost_usd": 1.23,
                    "extra_field": "ignored"
                },
                {
                    "cwd": "/repos/app__worktrees/feat-a",
                    "harness": "opencode",
                    "model": "glm-5.4",
                    "subagent": "reviewer",
                    "sessions": 1,
                    "first_at": "2026-12-12T10:30:00Z",
                    "last_at": "2026-12-12T10:45:00Z",
                    "input": 400,
                    "output": 200,
                    "cache_read": 0,
                    "cache_write": 0,
                    "cost_usd": null
                }
            ]
        }"#;
        let report = parse_cost_report(json).unwrap();
        assert_eq!(report.schema_version, 1);
        assert_eq!(report.entries.len(), 2);
        assert_eq!(report.entries[0].cost_usd, Some(1.23));
        assert_eq!(report.entries[0].subagent, None);
        assert_eq!(report.entries[1].subagent.as_deref(), Some("reviewer"));
        assert_eq!(report.entries[1].cost_usd, None);
    }

    #[test]
    fn rejects_invalid_or_unsupported_json() {
        assert!(parse_cost_report("").is_err());
        assert!(parse_cost_report("not json").is_err());
        assert!(parse_cost_report(r#"{"schema_version": 0, "entries": []}"#).is_err());
        assert!(parse_cost_report(r#"{"entries": []}"#).is_err());
        assert!(parse_cost_report(r#"{"schema_version": 2, "entries": []}"#).is_err());
    }

    #[test]
    fn runs_fixture_command_and_enforces_timeout() {
        let ok_cmd = r#"printf '{"schema_version":1,"window":"30d","entries":[{"cwd":"/tmp/a","input":10,"output":5,"cost_usd":0.12}]}'"#;
        let config = CostsConfig {
            timeout: Some(5),
            ..CostsConfig::default()
        };
        let report = run_cost_command(ok_cmd, CostWindow::Month, &config).unwrap();
        assert_eq!(report.entries.len(), 1);
        assert_eq!(report.entries[0].cost_usd, Some(0.12));

        let err =
            run_cost_command("echo boom >&2; exit 2", CostWindow::Month, &config).unwrap_err();
        assert!(err.contains("2") && err.contains("boom"), "{err}");

        let start = Instant::now();
        let quick_timeout = CostsConfig {
            timeout: Some(1),
            ..CostsConfig::default()
        };
        let timeout_err =
            run_cost_command("sleep 5; true", CostWindow::Month, &quick_timeout).unwrap_err();
        assert!(timeout_err.contains("timed out"), "{timeout_err}");
        assert!(start.elapsed() < Duration::from_secs(3));

        let start = Instant::now();
        let early_eof_err = run_cost_command(
            "echo '{}'; exec 1>&-; sleep 5",
            CostWindow::Month,
            &quick_timeout,
        )
        .unwrap_err();
        assert!(early_eof_err.contains("timed out"), "{early_eof_err}");
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn dashboard_window_cycles_through_24h_7d_30d_all() {
        assert_eq!(CostWindow::Day.next_dashboard(), CostWindow::Week);
        assert_eq!(CostWindow::Week.next_dashboard(), CostWindow::Month);
        assert_eq!(CostWindow::Month.next_dashboard(), CostWindow::All);
        assert_eq!(CostWindow::All.next_dashboard(), CostWindow::Day);
    }
}
