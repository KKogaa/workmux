use anyhow::{Context, Result, anyhow};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use crate::bot_start::BotOwner;
use crate::cmd::Cmd;
use crate::config::{SplitDirection as ConfigSplitDirection, WindowPlacement};
use crate::state::OrchestratorStateMeta;

use super::handshake::TmuxHandshake;
use super::types::*;
use super::{Multiplexer, PaneHandshake, submit, util};

const CHAT_WITHOUT_SESSION_ID: &str = "1";

#[derive(Clone, Debug, Default)]
pub struct TmuxBackend {
    socket_path: Option<String>,
}

const LIVE_PANE_RECORD_SEPARATOR: char = '\x1e';
const LIVE_PANE_FIELD_SEPARATOR: char = '\x1f';
const LIVE_PANE_ESCAPED_RECORD_SEPARATOR: &str = "\\036";
const LIVE_PANE_ESCAPED_FIELD_SEPARATOR: &str = "\\037";
const LIVE_PANE_FORMAT: &str = "\x1e#{pane_id}\x1f#{pane_pid}\x1f#{pane_current_command}\x1f#{pane_current_path}\x1f#{pane_title}\x1f#{session_name}\x1f#{window_name}\x1f#{session_id}\x1f#{window_id}\x1f#{window_index}";
const WINDOW_OWNERSHIP_FORMAT: &str = "\x1e#{window_id}\x1f#{window_name}\x1f#{session_name}\x1f#{@workmux_token}\x1f#{pane_current_path}";
const BOT_PANE_FORMAT: &str = "\x1e#{pane_id}\x1f#{pane_dead}\x1f#{@workmux_bot_owner}\x1f#{@workmux_orchestrator}\x1f#{window_name}\x1f#{pane_current_path}\x1f#{pane_current_command}\x1f#{@workmux_bot_started}\x1f#{@workmux_bot_asked}";
macro_rules! server_boot_format {
    () => {
        "#{start_time}:#{pid}"
    };
}

const SIDEBAR_STATE_FORMAT: &str = concat!(
    "\x1e#{pane_id}\x1f#{pane_pid}\x1f#{pane_current_command}\x1f#{pane_title}",
    "\x1f#{session_name}\x1f#{window_name}\x1f#{window_id}\x1f#{@workmux_pane_status}",
    "\x1f#{window_active}\x1f#{session_attached}\x1f#{pane_active}\x1f#{window_index}\x1f",
    server_boot_format!(),
    "\x1f#{@workmux_sidebar_position}\x1f#{@workmux_sidebar_layout}",
    "\x1f#{@workmux_sidebar_filter}\x1f#{@workmux_sleeping_panes}",
    "\x1f#{@workmux_sidebar_group_by}\x1f#{@workmux_sidebar_expanded}\x1f#{@workmux_sidebar_views_enabled}\x1f#{pane_current_path}"
);

#[derive(Debug)]
pub(crate) struct TmuxSidebarSnapshot {
    pub live_panes: HashMap<String, LivePaneInfo>,
    pub window_statuses: HashMap<String, Option<String>>,
    pub active_windows: HashSet<(String, String)>,
    pub pane_window_ids: HashMap<String, String>,
    pub pane_window_indexes: HashMap<String, u32>,
    pub active_pane_ids: HashSet<String>,
    pub window_pane_counts: HashMap<String, usize>,
    pub server_boot_id: Option<String>,
    pub position: Option<String>,
    pub layout: Option<String>,
    pub filter: Option<String>,
    pub views_enabled: Option<String>,
    pub sleeping_panes: Option<String>,
    pub group_by: Option<String>,
    pub expanded_groups: Option<String>,
}

fn live_pane_fields(line: &str) -> Vec<&str> {
    if line.contains(LIVE_PANE_FIELD_SEPARATOR) {
        line.split(LIVE_PANE_FIELD_SEPARATOR).collect()
    } else if line.contains(LIVE_PANE_ESCAPED_FIELD_SEPARATOR) {
        line.split(LIVE_PANE_ESCAPED_FIELD_SEPARATOR).collect()
    } else {
        line.split('\t').collect()
    }
}

fn parse_live_pane_line(line: &str) -> Option<(String, LivePaneInfo)> {
    let line = line
        .strip_prefix(LIVE_PANE_RECORD_SEPARATOR)
        .or_else(|| line.strip_prefix(LIVE_PANE_ESCAPED_RECORD_SEPARATOR))
        .unwrap_or(line);
    let parts = live_pane_fields(line);
    if parts.len() < 7 {
        return None;
    }

    Some((
        parts[0].to_string(),
        LivePaneInfo {
            pid: parts[1].parse().ok(),
            current_command: Some(parts[2].to_string()),
            working_dir: PathBuf::from(parts[3]),
            title: if parts[4].is_empty() {
                None
            } else {
                Some(parts[4].to_string())
            },
            session: Some(parts[5].to_string()),
            window: Some(parts[6].to_string()),
            session_id: parts
                .get(7)
                .map(|value| value.to_string())
                .filter(|value| !value.is_empty()),
            window_id: parts
                .get(8)
                .map(|value| value.to_string())
                .filter(|value| !value.is_empty()),
            window_index: parts.get(9).and_then(|value| value.parse().ok()),
        },
    ))
}

fn live_pane_records(output: &str) -> Vec<&str> {
    if output.contains(LIVE_PANE_RECORD_SEPARATOR) {
        output
            .split(LIVE_PANE_RECORD_SEPARATOR)
            .filter(|record| !record.is_empty())
            .map(|record| record.strip_suffix('\n').unwrap_or(record))
            .collect()
    } else if output.contains(LIVE_PANE_ESCAPED_RECORD_SEPARATOR) {
        output
            .split(LIVE_PANE_ESCAPED_RECORD_SEPARATOR)
            .filter(|record| !record.is_empty())
            .map(|record| record.strip_suffix('\n').unwrap_or(record))
            .collect()
    } else {
        output.lines().collect()
    }
}

fn parse_live_pane_snapshot_lossy(output: &str) -> HashMap<String, LivePaneInfo> {
    live_pane_records(output)
        .into_iter()
        .filter_map(parse_live_pane_line)
        .collect()
}

fn nonempty(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
}

fn parse_sidebar_snapshot(output: &str) -> Result<TmuxSidebarSnapshot> {
    let mut snapshot = TmuxSidebarSnapshot {
        live_panes: HashMap::new(),
        window_statuses: HashMap::new(),
        active_windows: HashSet::new(),
        pane_window_ids: HashMap::new(),
        pane_window_indexes: HashMap::new(),
        active_pane_ids: HashSet::new(),
        window_pane_counts: HashMap::new(),
        server_boot_id: None,
        position: None,
        layout: None,
        filter: None,
        views_enabled: None,
        sleeping_panes: None,
        group_by: None,
        expanded_groups: None,
    };

    for record in live_pane_records(output) {
        let fields = live_pane_fields(
            record
                .strip_prefix(LIVE_PANE_RECORD_SEPARATOR)
                .or_else(|| record.strip_prefix(LIVE_PANE_ESCAPED_RECORD_SEPARATOR))
                .unwrap_or(record),
        );
        if fields.len() != 21 || fields[0].is_empty() {
            return Err(anyhow!("tmux returned malformed sidebar state: {record:?}"));
        }

        let pane_id = fields[0].to_string();
        let pid = fields[1]
            .parse()
            .map_err(|_| anyhow!("tmux returned malformed sidebar pane PID: {:?}", fields[1]))?;
        let session = fields[4].to_string();
        let window_id = fields[6].to_string();
        let window_index = fields[11]
            .parse()
            .map_err(|_| anyhow!("tmux returned malformed window index: {:?}", fields[11]))?;
        let attached_clients: u32 = fields[9].parse().map_err(|_| {
            anyhow!(
                "tmux returned malformed attached client count: {:?}",
                fields[9]
            )
        })?;
        if session.is_empty()
            || window_id.is_empty()
            || !matches!(fields[8], "0" | "1")
            || !matches!(fields[10], "0" | "1")
        {
            return Err(anyhow!("tmux returned malformed sidebar state: {record:?}"));
        }
        let status = nonempty(fields[7]);
        let first_occurrence = !snapshot.live_panes.contains_key(&pane_id);
        snapshot.live_panes.insert(
            pane_id.clone(),
            LivePaneInfo {
                pid: Some(pid),
                current_command: Some(fields[2].to_string()),
                working_dir: PathBuf::from(fields[20]),
                title: nonempty(fields[3]),
                session: Some(session.clone()),
                window: Some(fields[5].to_string()),
                session_id: None,
                window_id: nonempty(fields[6]),
                window_index: Some(window_index),
            },
        );
        snapshot.window_statuses.insert(pane_id.clone(), status);
        snapshot
            .pane_window_ids
            .insert(pane_id.clone(), window_id.clone());
        snapshot
            .pane_window_indexes
            .insert(pane_id.clone(), window_index);
        if first_occurrence {
            *snapshot
                .window_pane_counts
                .entry(window_id.clone())
                .or_default() += 1;
        }
        if fields[8] == "1" && attached_clients > 0 {
            snapshot.active_windows.insert((session, window_id));
        }
        if fields[10] == "1" {
            snapshot.active_pane_ids.insert(pane_id);
        }

        if snapshot.server_boot_id.is_none() {
            snapshot.server_boot_id = nonempty(fields[12]);
            snapshot.position = nonempty(fields[13]);
            snapshot.layout = nonempty(fields[14]);
            snapshot.filter = nonempty(fields[15]);
            snapshot.views_enabled = nonempty(fields[19]);
            snapshot.sleeping_panes = nonempty(fields[16]);
            snapshot.group_by = nonempty(fields[17]);
            snapshot.expanded_groups = nonempty(fields[18]);
        }
    }

    Ok(snapshot)
}

fn parse_window_ownership_record(line: &str) -> Option<WindowOwnershipRecord> {
    let line = line
        .strip_prefix(LIVE_PANE_RECORD_SEPARATOR)
        .or_else(|| line.strip_prefix(LIVE_PANE_ESCAPED_RECORD_SEPARATOR))
        .unwrap_or(line);
    let parts = live_pane_fields(line);
    if parts.len() != 5 || parts[0].is_empty() {
        return None;
    }

    Some(WindowOwnershipRecord {
        window_id: parts[0].to_string(),
        window_name: parts[1].to_string(),
        session_name: parts[2].to_string(),
        token: (!parts[3].is_empty()).then(|| parts[3].to_string()),
        pane_path: PathBuf::from(parts[4]),
    })
}

fn parse_window_ownership_records(output: &str) -> Result<Vec<WindowOwnershipRecord>> {
    live_pane_records(output)
        .into_iter()
        .map(|line| {
            parse_window_ownership_record(line)
                .ok_or_else(|| anyhow!("tmux returned malformed window ownership data: {line:?}"))
        })
        .collect()
}

fn parse_live_pane_line_strict(line: &str) -> Result<(String, LivePaneInfo)> {
    let parts = live_pane_fields(line);
    if parts.len() != 10 || parts[0].is_empty() {
        return Err(anyhow!(
            "tmux returned malformed pane information: {line:?}"
        ));
    }
    let pid = parts[1]
        .parse()
        .map_err(|_| anyhow!("tmux returned malformed pane PID: {:?}", parts[1]))?;
    let (pane_id, mut info) = parse_live_pane_line(line)
        .ok_or_else(|| anyhow!("tmux returned malformed pane information: {line:?}"))?;
    info.pid = Some(pid);
    Ok((pane_id, info))
}

fn parse_live_pane_snapshot(output: &str) -> Result<HashMap<String, LivePaneInfo>> {
    let mut panes = HashMap::new();
    for line in live_pane_records(output) {
        let (pane_id, info) = parse_live_pane_line_strict(line)?;
        if panes.insert(pane_id.clone(), info).is_some() {
            return Err(anyhow!("tmux returned duplicate pane ID: {pane_id}"));
        }
    }
    Ok(panes)
}

fn parse_live_pane_with_boot(line: &str) -> Option<(String, LivePaneSnapshot)> {
    let (pane_id, pane) = parse_live_pane_line(line)?;
    let parts = live_pane_fields(line);
    if parts.len() != 11 {
        return None;
    }
    let boot_id = parts[10];
    let (start, pid) = boot_id.split_once(':')?;
    if [start, pid]
        .iter()
        .any(|value| value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    Some((
        pane_id,
        LivePaneSnapshot {
            pane,
            boot_id: Some(boot_id.to_string()),
        },
    ))
}

fn classify_live_pane_query<F>(
    pane_id: &str,
    query_result: Result<String>,
    list_pane_ids: F,
) -> Result<Option<LivePaneInfo>>
where
    F: FnOnce() -> Result<String>,
{
    classify_pane_query(pane_id, query_result, list_pane_ids, parse_live_pane_line)
}

fn classify_pane_query<T>(
    pane_id: &str,
    query_result: Result<String>,
    list_pane_ids: impl FnOnce() -> Result<String>,
    parse: impl FnOnce(&str) -> Option<(String, T)>,
) -> Result<Option<T>> {
    let query_error = match query_result {
        Ok(output) => {
            if let Some((_, info)) =
                parse(output.trim()).filter(|(queried_id, _)| queried_id == pane_id)
            {
                return Ok(Some(info));
            }
            anyhow!("tmux returned malformed live pane information for {pane_id}")
        }
        Err(query_error) => query_error,
    };

    let pane_ids = list_pane_ids()
        .with_context(|| format!("failed to confirm whether tmux pane {pane_id} exists"))?;
    let mut pane_is_present = false;
    for candidate in pane_ids.lines() {
        let valid_id = candidate.strip_prefix('%').is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        });
        if !valid_id {
            return Err(anyhow!(
                "tmux returned malformed pane identifier while checking {pane_id}: {candidate:?}"
            ));
        }
        pane_is_present |= candidate == pane_id;
    }

    if pane_is_present {
        Err(query_error.context(format!(
            "tmux pane {pane_id} exists but its live information could not be queried"
        )))
    } else {
        Ok(None)
    }
}

fn select_session_for_cwd(
    live_panes: &HashMap<String, LivePaneInfo>,
    cwd: &Path,
) -> Option<String> {
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let mut best_score = 0;
    let mut sessions = HashSet::new();

    for pane in live_panes.values() {
        let Some(session_id) = pane.session_id.as_deref() else {
            continue;
        };
        let pane_cwd = pane
            .working_dir
            .canonicalize()
            .unwrap_or_else(|_| pane.working_dir.clone());
        if !cwd.starts_with(&pane_cwd) {
            continue;
        }

        let score = pane_cwd.components().count();
        match score.cmp(&best_score) {
            std::cmp::Ordering::Greater => {
                best_score = score;
                sessions.clear();
                sessions.insert(session_id);
            }
            std::cmp::Ordering::Equal => {
                sessions.insert(session_id);
            }
            std::cmp::Ordering::Less => {}
        }
    }

    if sessions.len() == 1 {
        sessions.into_iter().next().map(str::to_string)
    } else {
        None
    }
}

impl TmuxBackend {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn for_socket(socket_path: &str) -> Self {
        Self {
            socket_path: (socket_path != "default").then(|| socket_path.to_string()),
        }
    }

    pub(crate) fn tmux_command(&self) -> Cmd<'_> {
        match self.socket_path.as_deref() {
            Some(socket_path) => Cmd::new("tmux").args(&["-S", socket_path]),
            None => Cmd::new("tmux"),
        }
    }

    fn run_tmux_with_pane_env(
        &self,
        args: &[&str],
        env: &[(&str, &str)],
        tail: &[&str],
        action: &str,
    ) -> Result<String> {
        let mut command = std::process::Command::new("tmux");
        if let Some(socket_path) = self.socket_path.as_deref() {
            command.args(["-S", socket_path]);
        }
        command.args(args);
        for (key, value) in env {
            command.arg("-e").arg(format!("{key}={value}"));
        }
        command.args(tail);
        let output = command
            .output()
            .with_context(|| format!("Failed to {action}"))?;
        if !output.status.success() {
            return Err(anyhow!(
                "Failed to {action} (tmux exit status: {:?})",
                output.status.code()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn shell_tmux_command(&self) -> String {
        self.socket_path.as_deref().map_or_else(
            || "tmux".to_string(),
            |socket_path| format!("tmux -S {}", Self::shell_escape(socket_path)),
        )
    }

    fn location_target(&self) -> Option<String> {
        if let Some(pane) = self.current_pane_id() {
            return Some(pane);
        }
        let context = std::env::var("TMUX").ok()?;
        let mut fields = context.rsplitn(3, ',');
        let session = fields.next()?.parse::<u64>().ok()?;
        let pid = fields.next()?.parse::<u32>().ok()?;
        let socket = fields.next()?;
        if socket.is_empty() {
            return None;
        }
        let target = format!("${session}:");
        let identity = self
            .tmux_query(&[
                "display-message",
                "-p",
                "-t",
                &target,
                "#{pid},#{session_id}",
            ])
            .ok()?;
        (identity.trim() == format!("{pid},${session}")).then_some(target)
    }

    fn session_navigation_script(&self, id: &str, preferred: Option<&str>) -> Result<String> {
        let tmux = self.shell_tmux_command();
        let target = Self::shell_escape(id);
        let server = self.tmux_query(&["display-message", "-p", "#{pid}:#{start_time}"])?;
        let prefix = Self::shell_escape(&format!(
            "#{{&&:#{{==:#{{pid}}:#{{start_time}},{}}},#{{&&:#{{==:#{{session_id}},{id}}},#{{==:#{{N/s:",
            server.trim()
        ));
        let suffix = Self::shell_escape("},0}}}");
        let destination = preferred
            .and_then(|name| {
                self.tmux_query(&[
                    "display-message",
                    "-p",
                    "-t",
                    &format!("={name}:"),
                    "#{session_id}",
                ])
                .ok()
            })
            .map(|id| id.trim().to_string())
            .filter(|destination| !destination.is_empty() && destination != id);
        let preferred_switch = destination.map_or_else(String::new, |destination| {
            format!(
                "destination={}; {tmux} if-shell -F -t \"=$client:\" \"$guard\" \
                 \"switch-client -c '$client' -t '$destination'\" 2>/dev/null || true; ",
                Self::shell_escape(&destination)
            )
        });
        Ok(format!(
            "{tmux} list-clients -t {target} -F '#{{client_name}}' 2>/dev/null | \
             while IFS= read -r client; do \
             case \"$client\" in /dev/*) ;; *) continue ;; esac; \
             case \"$client\" in *[!a-zA-Z0-9/_-]*) continue ;; esac; \
             guard={prefix}\"$client\"{suffix}; \
             {preferred_switch}\
             {tmux} if-shell -F -t \"=$client:\" \"$guard\" \
             \"switch-client -c '$client' -l\" 2>/dev/null || true; done; "
        ))
    }

    pub(crate) fn sidebar_snapshot(&self) -> Result<TmuxSidebarSnapshot> {
        let output = self.tmux_query(&["list-panes", "-a", "-F", SIDEBAR_STATE_FORMAT])?;
        parse_sidebar_snapshot(&output)
    }

    pub(crate) fn global_option(&self, name: &str) -> Result<Option<String>> {
        self.tmux_query(&["show-option", "-gqv", name])
            .map(|value| nonempty(value.trim()))
    }

    pub(crate) fn wake_agent(&self, pane_id: &str) -> Result<()> {
        let Some(value) = self.global_option("@workmux_sleeping_panes")? else {
            return Ok(());
        };
        let panes: Vec<&str> = value.split_whitespace().collect();
        if !panes.contains(&pane_id) {
            return Ok(());
        }
        let remaining: Vec<&str> = panes.into_iter().filter(|pane| *pane != pane_id).collect();
        if remaining.is_empty() {
            self.unset_global_option("@workmux_sleeping_panes")
        } else {
            self.set_global_option("@workmux_sleeping_panes", &remaining.join(" "))
        }
    }

    pub(crate) fn set_global_option(&self, name: &str, value: &str) -> Result<()> {
        self.tmux_cmd(&["set-option", "-g", name, value])
    }

    pub(crate) fn set_window_option(&self, window: &str, name: &str, value: &str) -> Result<()> {
        self.tmux_cmd(&["set-option", "-w", "-t", window, name, value])
    }

    pub(crate) fn unset_window_option(&self, window: &str, name: &str) -> Result<()> {
        self.tmux_cmd(&["set-option", "-wu", "-t", window, name])
    }

    pub(crate) fn unset_global_option(&self, name: &str) -> Result<()> {
        self.tmux_cmd(&["set-option", "-gu", name])
    }

    fn tmux_cmd(&self, args: &[&str]) -> Result<()> {
        self.tmux_command()
            .args(args)
            .run()
            .with_context(|| format!("tmux command failed: {:?}", args))?;
        Ok(())
    }

    fn submit_typed(&self, pane_id: &str, content: &str) -> Result<()> {
        thread::sleep(submit::SUBMIT_DELAY);
        submit::enter_until_submitted(
            content,
            || self.send_enter(pane_id),
            || self.capture_pane(pane_id, 0),
            thread::sleep,
        )
    }

    fn load_buffer(&self, content: &str) -> Result<()> {
        use std::io::Write;

        let mut command = std::process::Command::new("tmux");
        if let Some(socket_path) = self.socket_path.as_deref() {
            command.args(["-S", socket_path]);
        }
        let mut child = command
            .args(["load-buffer", "-"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .context("Failed to spawn tmux load-buffer")?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(content.as_bytes())
                .context("Failed to write to tmux buffer")?;
        }

        let status = child
            .wait()
            .context("Failed to wait for tmux load-buffer")?;
        if !status.success() {
            return Err(anyhow!("tmux load-buffer failed"));
        }

        Ok(())
    }

    fn tmux_query(&self, args: &[&str]) -> Result<String> {
        self.tmux_command()
            .args(args)
            .run_and_capture_stdout()
            .with_context(|| format!("tmux query failed: {:?}", args))
    }

    fn sole_session_id(&self) -> Result<String> {
        let output = self.tmux_query(&["list-sessions", "-F", "#{session_id}"])?;
        let session_ids: Vec<_> = output.lines().filter(|id| !id.is_empty()).collect();

        match session_ids.as_slice() {
            [session_id] => Ok((*session_id).to_string()),
            [] => Err(anyhow!(
                "tmux has no sessions available for window placement"
            )),
            _ => Err(anyhow!(
                "Cannot determine the tmux session for window placement because TMUX_PANE is unset or does not identify a live pane, the working directory does not identify a unique session, and {} sessions exist. Pass --parent-session <name> to select one explicitly.",
                session_ids.len()
            )),
        }
    }

    fn active_window_id(&self, session_id: &str) -> Result<String> {
        let window_id = self
            .tmux_query(&[
                "display-message",
                "-p",
                "-t",
                &format!("{session_id}:"),
                "#{window_id}",
            ])
            .with_context(|| format!("Failed to resolve the active window in {session_id}"))?;
        let window_id = window_id.trim();
        if window_id.is_empty() {
            return Err(anyhow!(
                "tmux returned an empty window identifier for session {session_id}"
            ));
        }
        Ok(window_id.to_string())
    }

    fn invoking_window_id(&self) -> Result<String> {
        if let Some(pane_id) = self.current_pane_id().filter(|id| !id.is_empty())
            && let Ok(window_id) =
                self.tmux_query(&["display-message", "-p", "-t", &pane_id, "#{window_id}"])
            && !window_id.trim().is_empty()
        {
            return Ok(window_id.trim().to_string());
        }

        if let Ok(cwd) = std::env::current_dir()
            && let Ok(live_panes) = self.get_all_live_pane_info()
            && let Some(session_id) = select_session_for_cwd(&live_panes, &cwd)
        {
            return self.active_window_id(&session_id);
        }

        let session_id = self.sole_session_id()?;
        self.active_window_id(&session_id)
    }

    fn get_default_shell_internal(&self) -> Result<String> {
        let output = self.tmux_query(&["show-option", "-gqv", "default-shell"])?;
        let shell = output.trim();
        if shell.is_empty() {
            Ok("/bin/bash".to_string())
        } else {
            Ok(shell.to_string())
        }
    }

    fn run_shell(&self, script: &str) -> Result<()> {
        let escaped_script = script.replace('#', "##");
        self.tmux_cmd(&["run-shell", "-b", &escaped_script])
    }

    fn window_target_arg(target: &WindowTarget) -> String {
        if let Some(window_id) = &target.window_id {
            return window_id.clone();
        }

        match target.parent_session() {
            Some(session) => format!("={}:={}", session, target.full_name),
            None => format!("={}", target.full_name),
        }
    }

    fn shell_kill_session_cmd_to(
        &self,
        full_name: &str,
        destination: Option<&str>,
    ) -> Result<String> {
        let target = format!("={full_name}:");
        let id = self.tmux_query(&["display-message", "-p", "-t", &target, "#{session_id}"])?;
        let id = id.trim();
        if id.is_empty() {
            return Err(anyhow!("Session {full_name} not found"));
        }
        self.shell_close_session_by_id_guard_cmd(id, destination)
    }

    fn shell_escape(value: &str) -> String {
        format!("'{}'", value.replace('\'', r#"'\''"#))
    }

    fn clear_window_status_internal(&self, pane_id: &str) {
        let _ = self.tmux_cmd(&["set-option", "-uw", "-t", pane_id, "@workmux_status"]);
    }

    fn update_format_option(&self, pane: &str, option: &str) -> Result<()> {
        let window_format = self
            .tmux_command()
            .args(&["show-option", "-wv", "-t", pane, option])
            .run()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .map(|s| s.trim_end_matches('\n').to_string())
            .filter(|s| !s.is_empty());

        let current = match window_format {
            Some(fmt) => fmt,
            None => self
                .tmux_command()
                .args(&["show-option", "-gv", option])
                .run()
                .ok()
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|s| s.trim_end_matches('\n').to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "#I:#W#{?window_flags,#{window_flags}, }".to_string()),
        };

        if !current.contains("@workmux_status") {
            let new_format = inject_status_format(&current);
            self.tmux_cmd(&["set-option", "-w", "-t", pane, option, &new_format])?;
        }
        Ok(())
    }

    fn split_pane_internal(
        &self,
        target_pane_id: &str,
        direction: &ConfigSplitDirection,
        working_dir: &Path,
        size: Option<u16>,
        percentage: Option<u8>,
        shell_command: Option<&str>,
    ) -> Result<String> {
        let split_arg = match direction {
            ConfigSplitDirection::Horizontal => "-h",
            ConfigSplitDirection::Vertical => "-v",
            ConfigSplitDirection::Stacked => {
                return Err(anyhow!(
                    "split: stacked is only supported by the Zellij backend"
                ));
            }
        };

        let working_dir_str = working_dir
            .to_str()
            .ok_or_else(|| anyhow!("Working directory path contains non-UTF8 characters"))?;

        let mut cmd = self.tmux_command().args(&[
            "split-window",
            split_arg,
            "-t",
            target_pane_id,
            "-c",
            working_dir_str,
            "-P",
            "-F",
            "#{pane_id}",
        ]);

        let size_arg;
        if let Some(p) = percentage {
            size_arg = format!("{}%", p);
            cmd = cmd.args(&["-l", &size_arg]);
        } else if let Some(s) = size {
            size_arg = s.to_string();
            cmd = cmd.args(&["-l", &size_arg]);
        }

        // Wrap in sh -c "..." to ensure POSIX evaluation even when tmux's
        // default-shell is a non-POSIX shell like nushell.
        let wrapped;
        if let Some(script) = shell_command {
            wrapped = format!("sh -c \"{}\"", util::escape_for_double_quotes(script));
            cmd = cmd.arg(&wrapped);
        }

        let new_pane_id = cmd
            .run_and_capture_stdout()
            .context("Failed to split pane")?;

        Ok(new_pane_id.trim().to_string())
    }

    fn shell_window_command(&self, command: &str, full_name: &str) -> Result<String> {
        let session = self.current_session().unwrap_or_default();
        let session_prefix = if session.is_empty() {
            String::new()
        } else {
            format!("{}:", session)
        };
        let target = format!("{}={}", session_prefix, full_name);
        let escaped = Self::shell_escape(&target);
        Ok(format!(
            "{} {command} -t {escaped} >/dev/null 2>&1",
            self.shell_tmux_command()
        ))
    }
}

impl Multiplexer for TmuxBackend {
    fn name(&self) -> &'static str {
        "tmux"
    }

    fn supports_session_mode(&self) -> bool {
        true
    }

    fn is_running(&self) -> Result<bool> {
        self.tmux_command().arg("has-session").run_as_check()
    }

    fn current_pane_id(&self) -> Option<String> {
        std::env::var("TMUX_PANE").ok()
    }

    fn active_pane_id(&self) -> Option<String> {
        self.tmux_query(&["display-message", "-p", "#{pane_id}"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn get_client_active_pane_path(&self) -> Result<PathBuf> {
        let tmux = self.shell_tmux_command();
        let script = format!(
            "{tmux} display-message -p -t \"$({tmux} display-message -p '#{{client_session}}')\" '#{{pane_current_path}}'"
        );
        let output = Cmd::new("sh")
            .args(&["-c", &script])
            .run_and_capture_stdout()
            .context("Failed to get client active pane path")?;

        let path = output.trim();
        if path.is_empty() {
            return Err(anyhow!("Empty path returned from tmux"));
        }

        Ok(PathBuf::from(path))
    }

    fn create_window(&self, params: CreateWindowParams) -> Result<String> {
        let prefixed_name = util::prefixed(params.prefix, params.name);
        let working_dir_str = params
            .cwd
            .to_str()
            .ok_or_else(|| anyhow!("Working directory path contains non-UTF8 characters"))?;

        let mut cmd = self.tmux_command().args(&["new-window", "-d", "-a"]);

        if let Some(target) = params.after_window {
            cmd = cmd.args(&["-t", target]);
        }

        let pane_id = cmd
            .args(&[
                "-n",
                &prefixed_name,
                "-c",
                working_dir_str,
                "-P",
                "-F",
                "#{pane_id}",
            ])
            .run_and_capture_stdout()
            .context("Failed to create tmux window and get pane ID")?;

        Ok(pane_id.trim().to_string())
    }

    fn create_session(&self, params: CreateSessionParams) -> Result<String> {
        let prefixed_name = util::prefixed(params.prefix, params.name);
        let working_dir_str = params
            .cwd
            .to_str()
            .ok_or_else(|| anyhow!("Working directory path contains non-UTF8 characters"))?;

        let mut cmd = self.tmux_command().args(&[
            "new-session",
            "-d",
            "-s",
            &prefixed_name,
            "-c",
            working_dir_str,
        ]);

        if let Some(window_name) = params.initial_window_name {
            cmd = cmd.args(&["-n", window_name]);
        }

        let pane_id = cmd
            .args(&["-P", "-F", "#{pane_id}"])
            .run_and_capture_stdout()
            .context("Failed to create tmux session and get pane ID")?;

        let pane_id = pane_id.trim().to_string();

        if params.initial_window_name.is_some() {
            let _ = self.tmux_cmd(&[
                "set-window-option",
                "-w",
                "-t",
                &pane_id,
                "automatic-rename",
                "off",
            ]);
        }

        Ok(pane_id)
    }

    fn create_window_in_session(&self, params: CreateWindowInSessionParams) -> Result<String> {
        let working_dir_str = params
            .cwd
            .to_str()
            .ok_or_else(|| anyhow!("Working directory path contains non-UTF8 characters"))?;

        let target = format!("={}:", params.session_name);

        let mut cmd =
            self.tmux_command()
                .args(&["new-window", "-d", "-t", &target, "-c", working_dir_str]);

        if let Some(window_name) = params.name {
            cmd = cmd.args(&["-n", window_name]);
        }

        let pane_id = cmd
            .args(&["-P", "-F", "#{pane_id}"])
            .run_and_capture_stdout()
            .context("Failed to create window in session")?;

        let pane_id = pane_id.trim().to_string();

        if params.name.is_some() {
            let _ = self.tmux_cmd(&[
                "set-window-option",
                "-w",
                "-t",
                &pane_id,
                "automatic-rename",
                "off",
            ]);
        }

        Ok(pane_id)
    }

    fn supports_window_ownership(&self) -> bool {
        true
    }

    fn set_window_ownership(&self, pane_id: &str, token: &str, is_primary: bool) -> Result<()> {
        self.tmux_cmd(&[
            "set-window-option",
            "-q",
            "-t",
            pane_id,
            "@workmux_token",
            token,
        ])?;
        self.tmux_cmd(&[
            "set-window-option",
            "-q",
            "-t",
            pane_id,
            "@workmux_primary",
            if is_primary { "1" } else { "0" },
        ])
    }

    fn set_window_label(&self, pane_id: &str, label: &str) -> Result<()> {
        self.tmux_cmd(&[
            "set-window-option",
            "-q",
            "-t",
            pane_id,
            "@workmux_label",
            label,
        ])
    }

    fn pane_label(&self, pane_id: &str) -> Option<String> {
        let output = self
            .tmux_query(&["display-message", "-t", pane_id, "-p", "#{@workmux_label}"])
            .ok()?;
        let label = output.trim();
        (!label.is_empty()).then(|| label.to_string())
    }

    fn set_pane_title(&self, pane_id: &str, title: &str) -> Result<()> {
        self.tmux_cmd(&["select-pane", "-t", pane_id, "-T", title])
    }

    fn set_pane_agent_name(&self, pane_id: &str, name: &str) -> Result<()> {
        self.tmux_cmd(&[
            "set-option",
            "-p",
            "-t",
            pane_id,
            "@workmux_agent_name",
            name,
        ])
    }

    fn agent_names(&self) -> HashMap<String, String> {
        let Ok(output) = self.tmux_query(&[
            "list-panes",
            "-a",
            "-F",
            "#{pane_id} #{@workmux_agent_name}",
        ]) else {
            return HashMap::new();
        };
        parse_agent_names(&output)
    }

    fn set_window_role(&self, pane_id: &str, role: &str) -> Result<()> {
        self.tmux_cmd(&[
            "set-window-option",
            "-q",
            "-t",
            pane_id,
            "@workmux_role",
            role,
        ])
    }

    fn pane_role(&self, pane_id: &str) -> Option<String> {
        let output = self
            .tmux_query(&["display-message", "-t", pane_id, "-p", "#{@workmux_role}"])
            .ok()?;
        let role = output.trim();
        (!role.is_empty()).then(|| role.to_string())
    }

    fn set_window_model(&self, pane_id: &str, model: &str) -> Result<()> {
        self.tmux_cmd(&[
            "set-window-option",
            "-q",
            "-t",
            pane_id,
            "@workmux_model",
            model,
        ])
    }

    fn pane_model(&self, pane_id: &str) -> Option<String> {
        let output = self
            .tmux_query(&["display-message", "-t", pane_id, "-p", "#{@workmux_model}"])
            .ok()?;
        let model = output.trim();
        (!model.is_empty()).then(|| model.to_string())
    }

    fn set_window_orchestrator_id(&self, pane_id: &str, id: &str) -> Result<()> {
        self.tmux_cmd(&[
            "set-window-option",
            "-q",
            "-t",
            pane_id,
            "@workmux_orchestrator",
            id,
        ])
    }

    fn pane_orchestrator_id(&self, pane_id: &str) -> Option<String> {
        let output = self
            .tmux_query(&[
                "display-message",
                "-t",
                pane_id,
                "-p",
                "#{@workmux_orchestrator}",
            ])
            .ok()?;
        let id = output.trim();
        (!id.is_empty()).then(|| id.to_string())
    }

    fn set_window_foreman_loop(&self, pane_id: &str, loop_id: &str) -> Result<()> {
        self.set_window_option(pane_id, "@workmux_foreman_loop", loop_id)
    }

    fn pane_foreman_loop(&self, pane_id: &str) -> Option<String> {
        let output = self
            .tmux_query(&[
                "display-message",
                "-t",
                pane_id,
                "-p",
                "#{@workmux_foreman_loop}",
            ])
            .ok()?;
        let id = output.trim();
        (!id.is_empty()).then(|| id.to_string())
    }

    fn set_window_orchestrator_meta(
        &self,
        pane_id: &str,
        meta: &OrchestratorStateMeta,
    ) -> Result<()> {
        let json = serde_json::to_string(meta)?;
        self.tmux_cmd(&[
            "set-window-option",
            "-q",
            "-t",
            pane_id,
            "@workmux_orchestrator_meta",
            &json,
        ])
    }

    fn pane_orchestrator_meta(&self, pane_id: &str) -> Option<OrchestratorStateMeta> {
        let output = self
            .tmux_query(&[
                "display-message",
                "-t",
                pane_id,
                "-p",
                "#{@workmux_orchestrator_meta}",
            ])
            .ok()?;
        serde_json::from_str(output.trim()).ok()
    }

    fn orchestrator_window_ids(&self) -> HashMap<String, String> {
        let Ok(output) = self.tmux_query(&[
            "list-windows",
            "-a",
            "-F",
            "#{window_id} #{@workmux_orchestrator}",
        ]) else {
            return HashMap::new();
        };
        output
            .lines()
            .filter_map(|line| line.trim().split_once(' '))
            .map(|(window_id, id)| (window_id.to_string(), id.to_string()))
            .collect()
    }

    fn set_window_parent(&self, pane_id: &str, parent: &OrchestratorRef) -> Result<()> {
        self.tmux_cmd(&[
            "set-window-option",
            "-q",
            "-t",
            pane_id,
            "@workmux_parent",
            &parent.encode(),
        ])
    }

    fn pane_parent(&self, pane_id: &str) -> Option<OrchestratorRef> {
        let output = self
            .tmux_query(&["display-message", "-t", pane_id, "-p", "#{@workmux_parent}"])
            .ok()?;
        OrchestratorRef::decode(&output)
    }

    fn set_window_bot_owner(&self, pane_id: &str, owner: &BotOwner) -> Result<()> {
        let now = crate::bot_start::unix_now();
        self.set_window_option(pane_id, "@workmux_bot_started", &now.to_string())?;
        if owner.from_person {
            self.set_window_option(pane_id, "@workmux_bot_asked", "1")?;
        } else {
            self.unset_window_option(pane_id, "@workmux_bot_asked")?;
        }
        self.set_window_option(pane_id, "@workmux_bot_owner", &owner.encode())
    }

    fn bot_owned_panes(&self) -> Result<Vec<BotPane>> {
        let output = self.tmux_query(&["list-panes", "-a", "-F", BOT_PANE_FORMAT])?;
        parse_bot_panes(&output)
    }

    fn set_pane_codemaxxing(&self, pane_id: &str, enabled: bool) -> Result<()> {
        if enabled {
            self.tmux_cmd(&[
                "set-option",
                "-p",
                "-q",
                "-t",
                pane_id,
                "@workmux_codemaxxing",
                "1",
            ])
        } else {
            self.tmux_cmd(&[
                "set-option",
                "-pu",
                "-q",
                "-t",
                pane_id,
                "@workmux_codemaxxing",
            ])
        }
    }

    fn pane_codemaxxing(&self, pane_id: &str) -> bool {
        self.tmux_query(&[
            "display-message",
            "-t",
            pane_id,
            "-p",
            "#{@workmux_codemaxxing}",
        ])
        .ok()
        .is_some_and(|output| output.trim() == "1")
    }

    fn set_pane_chat(&self, pane_id: &str, session_id: Option<&str>) -> Result<()> {
        self.tmux_cmd(&[
            "set-option",
            "-p",
            "-t",
            pane_id,
            "@workmux_chat",
            session_id.unwrap_or(CHAT_WITHOUT_SESSION_ID),
        ])
    }

    fn chat_pane(&self) -> Result<Option<ChatPane>> {
        let output = self.tmux_query(&[
            "list-panes",
            "-a",
            "-F",
            "#{?pane_dead,,#{pane_id} #{@workmux_chat}}",
        ])?;
        Ok(output
            .lines()
            .filter_map(|line| line.trim().split_once(' '))
            .next()
            .map(|(pane_id, mark)| marked_chat_pane(pane_id, mark)))
    }

    fn set_pane_bot_chat(
        &self,
        pane_id: &str,
        bot_id: &str,
        session_id: Option<&str>,
    ) -> Result<()> {
        let session_id = session_id.unwrap_or(CHAT_WITHOUT_SESSION_ID);
        self.tmux_cmd(&[
            "set-option",
            "-p",
            "-t",
            pane_id,
            "@workmux_bot_chat",
            &format!("{bot_id}:{session_id}"),
        ])
    }

    fn pane_is_on_display(&self, pane_id: &str) -> bool {
        self.tmux_query(&["list-panes", "-a", "-F", DISPLAYED_PANE_FORMAT])
            .is_ok_and(|output| output.lines().any(|displayed| displayed == pane_id))
    }

    fn bot_chat_panes(&self) -> Result<HashMap<String, ChatPane>> {
        self.tmux_query(&[
            "list-panes",
            "-a",
            "-F",
            "#{?pane_dead,,#{pane_id} #{@workmux_bot_chat}}",
        ])
        .map(|output| parse_bot_chat_panes(&output))
    }

    fn pane_is_chat(&self, pane_id: &str) -> bool {
        self.tmux_query(&[
            "display-message",
            "-t",
            pane_id,
            "-p",
            "#{@workmux_chat}#{@workmux_bot_chat}",
        ])
        .map_or(true, |mark| !mark.trim().is_empty())
    }

    fn set_orchestrator_codemaxxing(&self, pane_id: &str, enabled: bool) -> Result<()> {
        if enabled {
            self.tmux_cmd(&[
                "set-window-option",
                "-q",
                "-t",
                pane_id,
                "@workmux_orchestrator_codemaxxing",
                "1",
            ])
        } else {
            self.tmux_cmd(&[
                "set-window-option",
                "-qu",
                "-t",
                pane_id,
                "@workmux_orchestrator_codemaxxing",
            ])
        }
    }

    fn codemaxxing_orchestrator_ids(&self) -> HashSet<String> {
        let Ok(output) = self.tmux_query(&[
            "list-windows",
            "-a",
            "-F",
            "#{@workmux_orchestrator} #{@workmux_orchestrator_codemaxxing}",
        ]) else {
            return HashSet::new();
        };
        parse_codemaxxing_orchestrators(&output)
    }

    fn pane_has_workmux_token(&self, pane_id: &str) -> bool {
        self.tmux_query(&["display-message", "-t", pane_id, "-p", "#{@workmux_token}"])
            .is_ok_and(|token| !token.trim().is_empty())
    }

    fn pane_window_owned(&self, pane_id: &str) -> bool {
        self.tmux_query(&["display-message", "-t", pane_id, "-p", "#{@workmux_token}"])
            .map_or(true, |token| !token.trim().is_empty())
    }

    fn owned_window_targets(&self, token: &str) -> Result<Vec<OwnedWindowTarget>> {
        let output = self.tmux_query(&[
            "list-windows",
            "-a",
            "-F",
            "#{window_id}\t#{window_name}\t#{session_name}\t#{@workmux_token}\t#{@workmux_primary}",
        ])?;

        Ok(output
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\t');
                let window_id = parts.next()?;
                let window_name = parts.next()?;
                let session_name = parts.next()?;
                let candidate_token = parts.next()?;
                let primary = parts.next().unwrap_or_default();
                (candidate_token == token).then(|| OwnedWindowTarget {
                    target: WindowTarget::with_id(
                        window_name.to_string(),
                        Some(session_name.to_string()),
                        window_id.to_string(),
                    ),
                    is_primary: primary == "1",
                })
            })
            .collect())
    }

    fn owned_window_tokens(&self) -> Result<HashSet<String>> {
        let output = self.tmux_query(&["list-windows", "-a", "-F", "#{@workmux_token}"])?;
        Ok(output
            .lines()
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .collect())
    }

    fn window_ownership_records(&self) -> Result<Vec<WindowOwnershipRecord>> {
        let output = self.tmux_query(&["list-panes", "-a", "-F", WINDOW_OWNERSHIP_FORMAT])?;
        parse_window_ownership_records(&output)
    }

    fn switch_to_session(&self, prefix: &str, name: &str) -> Result<()> {
        let prefixed_name = util::prefixed(prefix, name);
        self.tmux_cmd(&["switch-client", "-t", &prefixed_name])
    }

    fn session_exists(&self, full_name: &str) -> Result<bool> {
        self.tmux_command()
            .args(&["has-session", "-t", &format!("={full_name}")])
            .run_as_check()
    }

    fn kill_session(&self, full_name: &str) -> Result<()> {
        self.kill_session_to(full_name, None)
    }

    fn kill_session_to(&self, full_name: &str, destination: Option<&str>) -> Result<()> {
        let script = self.shell_kill_session_cmd_to(full_name, destination)?;
        Cmd::new("sh").args(&["-c", &script]).run()?;
        Ok(())
    }

    fn session_close_handles_navigation(&self) -> bool {
        true
    }

    fn kill_window(&self, full_name: &str) -> Result<()> {
        let target = format!("={}", full_name);
        self.tmux_cmd(&["kill-window", "-t", &target])
    }

    fn kill_window_target(&self, target: &WindowTarget) -> Result<()> {
        let target_arg = Self::window_target_arg(target);
        self.tmux_cmd(&["kill-window", "-t", &target_arg])
    }

    fn rename_window(&self, old_full_name: &str, new_full_name: &str) -> Result<()> {
        let target = format!("={}", old_full_name);
        self.tmux_cmd(&["rename-window", "-t", &target, new_full_name])
    }

    fn rename_window_at_pane(&self, pane_id: &str, new_name: &str) -> Result<()> {
        self.tmux_cmd(&["rename-window", "-t", pane_id, new_name])
    }

    fn rename_session(&self, old_full_name: &str, new_full_name: &str) -> Result<()> {
        let target = format!("={}", old_full_name);
        self.tmux_cmd(&["rename-session", "-t", &target, new_full_name])
    }

    fn schedule_window_close(&self, full_name: &str, delay: Duration) -> Result<()> {
        let delay_secs = format!("{:.3}", delay.as_secs_f64());
        let target = format!("={}", full_name);
        let escaped_target = format!("'{}'", target.replace('\'', r#"'\''"#));
        let script = format!(
            "sleep {delay}; tmux kill-window -t {target} >/dev/null 2>&1",
            delay = delay_secs,
            target = escaped_target
        );

        self.run_shell(&script)
    }

    fn schedule_window_target_close(&self, target: &WindowTarget, delay: Duration) -> Result<()> {
        let delay_secs = format!("{:.3}", delay.as_secs_f64());
        let target_arg = Self::window_target_arg(target);
        let escaped_target = Self::shell_escape(&target_arg);
        let script = format!(
            "sleep {delay}; tmux kill-window -t {target} >/dev/null 2>&1",
            delay = delay_secs,
            target = escaped_target
        );

        self.run_shell(&script)
    }

    fn schedule_session_close(&self, full_name: &str, delay: Duration) -> Result<()> {
        self.schedule_session_close_to(full_name, None, delay)
    }

    fn schedule_session_close_to(
        &self,
        full_name: &str,
        destination: Option<&str>,
        delay: Duration,
    ) -> Result<()> {
        let delay_secs = format!("{:.3}", delay.as_secs_f64());
        let kill = self.shell_kill_session_cmd_to(full_name, destination)?;
        let script = format!("sleep {delay_secs}; {kill}");

        self.run_shell(&script)
    }

    fn run_deferred_script(&self, script: &str) -> Result<()> {
        self.run_shell(script)
    }

    fn current_window_id(&self) -> Result<Option<String>> {
        let Some(pane_id) = self.location_target() else {
            return Ok(None);
        };
        match self.tmux_query(&["display-message", "-p", "-t", &pane_id, "#{window_id}"]) {
            Ok(id) => Ok(Some(id.trim().to_string()).filter(|s| !s.is_empty())),
            Err(_) => Ok(None),
        }
    }

    fn rightmost_window_id(&self) -> Result<Option<String>> {
        let Some(pane_id) = self.current_pane_id() else {
            return Ok(None);
        };
        let session_id =
            match self.tmux_query(&["display-message", "-p", "-t", &pane_id, "#{session_id}"]) {
                Ok(id) => id.trim().to_string(),
                Err(_) => return Ok(None),
            };
        if session_id.is_empty() {
            return Ok(None);
        }

        match self.tmux_query(&["list-windows", "-t", &session_id, "-F", "#{window_id}"]) {
            Ok(ids) => Ok(ids
                .lines()
                .filter_map(|id| {
                    let id = id.trim();
                    (!id.is_empty()).then(|| id.to_string())
                })
                .next_back()),
            Err(_) => Ok(None),
        }
    }

    fn resolve_window_placement_target(
        &self,
        placement: WindowPlacement,
    ) -> Result<Option<String>> {
        let window_id = self.invoking_window_id()?;
        if placement == WindowPlacement::AfterCurrent {
            return Ok(Some(window_id));
        }

        let session_id = self
            .tmux_query(&["display-message", "-p", "-t", &window_id, "#{session_id}"])?
            .trim()
            .to_string();
        if session_id.is_empty() {
            return Err(anyhow!(
                "tmux returned an empty session identifier for window {window_id}"
            ));
        }

        let ids = self.tmux_query(&["list-windows", "-t", &session_id, "-F", "#{window_id}"])?;
        let rightmost = ids
            .lines()
            .filter_map(|id| {
                let id = id.trim();
                (!id.is_empty()).then(|| id.to_string())
            })
            .next_back()
            .ok_or_else(|| anyhow!("tmux session {session_id} has no windows"))?;
        Ok(Some(rightmost))
    }

    fn current_session_id(&self) -> Result<Option<String>> {
        let Some(pane_id) = self.location_target() else {
            return Ok(None);
        };
        match self.tmux_query(&["display-message", "-p", "-t", &pane_id, "#{session_id}"]) {
            Ok(id) => Ok(Some(id.trim().to_string()).filter(|s| !s.is_empty())),
            Err(_) => Ok(None),
        }
    }

    fn shell_close_window_by_id_guard_cmd(&self, id: &str) -> Result<String> {
        let tmux = self.shell_tmux_command();
        let target = Self::shell_escape(id);
        Ok(format!(
            "{tmux} display-message -p -t {target} '#{{window_id}}' >/dev/null 2>&1 && {tmux} kill-window -t {target} >/dev/null 2>&1 || true"
        ))
    }

    fn shell_close_session_by_id_guard_cmd(
        &self,
        id: &str,
        preferred_session: Option<&str>,
    ) -> Result<String> {
        let tmux = self.shell_tmux_command();
        let target = Self::shell_escape(id);
        let navigation = self.session_navigation_script(id, preferred_session)?;
        Ok(format!(
            "if {tmux} has-session -t {target} 2>/dev/null; then \
             {navigation}\
             previous=$({tmux} show-options -qv -t {target} detach-on-destroy) && {{ \
             {tmux} set-option -t {target} detach-on-destroy off \\; kill-session -t {target} || {{ \
             if [ -n \"$previous\" ]; then \
             {tmux} set-option -t {target} detach-on-destroy \"$previous\"; \
             else {tmux} set-option -u -t {target} detach-on-destroy; fi; false; }}; }}; fi"
        ))
    }

    fn shell_select_window_cmd(&self, full_name: &str) -> Result<String> {
        self.shell_window_command("select-window", full_name)
    }

    fn shell_kill_window_cmd(&self, full_name: &str) -> Result<String> {
        self.shell_window_command("kill-window", full_name)
    }

    fn shell_kill_window_target_cmd(&self, target: &WindowTarget) -> Result<String> {
        let target_arg = Self::window_target_arg(target);
        let escaped = Self::shell_escape(&target_arg);
        Ok(format!(
            "{} kill-window -t {} >/dev/null 2>&1",
            self.shell_tmux_command(),
            escaped
        ))
    }

    fn shell_switch_session_cmd(&self, full_name: &str) -> Result<String> {
        let escaped = Self::shell_escape(full_name);
        Ok(format!(
            "{} switch-client -t {} >/dev/null 2>&1",
            self.shell_tmux_command(),
            escaped
        ))
    }

    fn shell_kill_session_cmd(&self, full_name: &str) -> Result<String> {
        self.shell_kill_session_cmd_to(full_name, None)
    }

    fn shell_switch_to_last_session_cmd(&self) -> Result<String> {
        Ok(format!(
            "{} switch-client -l >/dev/null 2>&1",
            self.shell_tmux_command()
        ))
    }

    fn select_window(&self, prefix: &str, name: &str) -> Result<()> {
        let prefixed_name = util::prefixed(prefix, name);
        let target = format!("={}", prefixed_name);
        self.tmux_cmd(&["select-window", "-t", &target])
    }

    fn select_window_target(&self, target: &WindowTarget) -> Result<()> {
        let target_arg = Self::window_target_arg(target);
        self.tmux_cmd(&["switch-client", "-t", &target_arg])
            .or_else(|_| self.tmux_cmd(&["select-window", "-t", &target_arg]))
    }

    fn window_exists(&self, prefix: &str, name: &str) -> Result<bool> {
        let prefixed_name = util::prefixed(prefix, name);
        self.window_exists_by_full_name(&prefixed_name)
    }

    fn window_exists_by_full_name(&self, full_name: &str) -> Result<bool> {
        match self.tmux_query(&["list-windows", "-F", "#{window_name}"]) {
            Ok(output) => Ok(output.lines().any(|line| line == full_name)),
            Err(_) => Ok(false),
        }
    }

    fn window_target_exists(&self, target: &WindowTarget) -> Result<bool> {
        if let Some(window_id) = &target.window_id {
            let ids = self.tmux_query(&["list-windows", "-a", "-F", "#{window_id}"])?;
            return Ok(ids.lines().any(|candidate| candidate == window_id));
        }

        let windows = match target.parent_session() {
            Some(session) => self.get_window_names_in_session(session)?,
            None => self.get_all_window_names()?,
        };
        Ok(windows.contains(&target.full_name))
    }

    fn current_window_name(&self) -> Result<Option<String>> {
        let Some(pane_id) = self.location_target() else {
            return Ok(None);
        };
        match self.tmux_query(&["display-message", "-p", "-t", &pane_id, "#{window_name}"]) {
            Ok(name) => Ok(Some(name.trim().to_string()).filter(|s| !s.is_empty())),
            Err(_) => Ok(None),
        }
    }

    fn current_session(&self) -> Option<String> {
        let pane_id = self.location_target()?;
        self.tmux_query(&["display-message", "-p", "-t", &pane_id, "#{session_name}"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    fn client_session(&self) -> Option<String> {
        self.tmux_query(&["display-message", "-p", "#{client_session}"])
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| self.current_session())
    }

    fn get_all_window_names(&self) -> Result<HashSet<String>> {
        let windows = self
            .tmux_query(&["list-windows", "-F", "#{window_name}"])
            .unwrap_or_default();
        Ok(windows.lines().map(String::from).collect())
    }

    fn get_window_names_in_session(&self, session_name: &str) -> Result<HashSet<String>> {
        let target = format!("={}:", session_name);
        let windows = self
            .tmux_query(&["list-windows", "-t", &target, "-F", "#{window_name}"])
            .unwrap_or_default();
        Ok(windows.lines().map(String::from).collect())
    }

    fn get_all_windows_with_sessions(&self) -> Result<HashSet<(String, String)>> {
        let windows = self
            .tmux_query(&[
                "list-windows",
                "-a",
                "-F",
                "#{window_name}\t#{session_name}",
            ])
            .unwrap_or_default();
        Ok(windows
            .lines()
            .filter_map(|line| {
                let (window, session) = line.split_once('\t')?;
                Some((window.to_string(), session.to_string()))
            })
            .collect())
    }

    fn get_all_session_names(&self) -> Result<HashSet<String>> {
        let sessions = self
            .tmux_query(&["list-sessions", "-F", "#{session_name}"])
            .unwrap_or_default();
        Ok(sessions.lines().map(String::from).collect())
    }

    fn wait_until_session_closed(&self, full_session_name: &str) -> Result<()> {
        println!("Waiting for session '{}' to close...", full_session_name);

        loop {
            if !self.is_running()? {
                return Ok(());
            }

            if !self.session_exists(full_session_name)? {
                return Ok(());
            }

            thread::sleep(Duration::from_millis(500));
        }
    }

    fn select_pane(&self, pane_id: &str) -> Result<()> {
        self.tmux_cmd(&["select-pane", "-t", pane_id])
    }

    fn zoom_pane(&self, pane_id: &str) -> Result<()> {
        self.tmux_cmd(&["resize-pane", "-Z", "-t", pane_id])
    }

    fn switch_to_pane(&self, pane_id: &str, _window_hint: Option<&str>) -> Result<()> {
        self.tmux_cmd(&["switch-client", "-t", pane_id])
    }

    fn kill_pane(&self, pane_id: &str) -> Result<()> {
        self.tmux_cmd(&["kill-pane", "-t", pane_id])
    }

    fn respawn_pane(&self, pane_id: &str, cwd: &Path, cmd: Option<&str>) -> Result<String> {
        let working_dir_str = cwd
            .to_str()
            .ok_or_else(|| anyhow!("Working directory path contains non-UTF8 characters"))?;

        let mut command =
            self.tmux_command()
                .args(&["respawn-pane", "-t", pane_id, "-c", working_dir_str, "-k"]);

        // Wrap in sh -c "..." to ensure POSIX evaluation even when tmux's
        // default-shell is a non-POSIX shell like nushell.
        let wrapped;
        if let Some(script) = cmd {
            wrapped = format!("sh -c \"{}\"", util::escape_for_double_quotes(script));
            command = command.arg(&wrapped);
        }

        command.run().context("Failed to respawn pane")?;

        Ok(pane_id.to_string())
    }

    fn respawn_pane_with_env(
        &self,
        pane_id: &str,
        cwd: &Path,
        cmd: Option<&str>,
        env: &[(&str, &str)],
    ) -> Result<String> {
        if env.is_empty() {
            return self.respawn_pane(pane_id, cwd, cmd);
        }
        let working_dir_str = cwd
            .to_str()
            .ok_or_else(|| anyhow!("Working directory path contains non-UTF8 characters"))?;
        let wrapped;
        let tail: Vec<&str> = match cmd {
            Some(script) => {
                wrapped = format!("sh -c \"{}\"", util::escape_for_double_quotes(script));
                vec![&wrapped]
            }
            None => Vec::new(),
        };
        self.run_tmux_with_pane_env(
            &["respawn-pane", "-t", pane_id, "-c", working_dir_str, "-k"],
            env,
            &tail,
            "respawn pane",
        )?;
        Ok(pane_id.to_string())
    }

    fn capture_pane(&self, pane_id: &str, lines: u16) -> Option<String> {
        let start_line = format!("-{}", lines);
        self.tmux_query(&["capture-pane", "-p", "-e", "-S", &start_line, "-t", pane_id])
            .ok()
    }

    fn capture_pane_joined(&self, pane_id: &str, lines: u16) -> Option<String> {
        let start_line = format!("-{}", lines);
        self.tmux_query(&[
            "capture-pane",
            "-p",
            "-e",
            "-J",
            "-S",
            &start_line,
            "-t",
            pane_id,
        ])
        .ok()
    }

    fn send_text_fragment(&self, pane_id: &str, text: &str) -> Result<()> {
        self.tmux_cmd(&["send-keys", "-t", pane_id, "-l", text])
    }

    fn send_enter(&self, pane_id: &str) -> Result<()> {
        self.tmux_cmd(&["send-keys", "-t", pane_id, "Enter"])
    }

    fn resize_window(&self, pane_id: &str, cols: u16, rows: u16) -> Result<()> {
        let (cols, rows) = (cols.to_string(), rows.to_string());
        self.tmux_cmd(&["resize-window", "-t", pane_id, "-x", &cols, "-y", &rows])
    }

    fn send_key(&self, pane_id: &str, key: &str) -> Result<()> {
        self.tmux_cmd(&["send-keys", "-t", pane_id, key])
    }

    fn pane_screen_mode(&self, pane_id: &str) -> PaneScreenMode {
        self.tmux_query(&[
            "display-message",
            "-t",
            pane_id,
            "-p",
            "#{alternate_on} #{mouse_any_flag} #{mouse_sgr_flag}",
        ])
        .ok()
        .map(|output| parse_pane_screen_mode(&output))
        .unwrap_or_default()
    }

    fn paste_text(&self, pane_id: &str, content: &str) -> Result<()> {
        self.load_buffer(content)?;
        self.tmux_cmd(&["paste-buffer", "-t", pane_id, "-p", "-d"])
    }

    fn paste_and_submit(&self, pane_id: &str, content: &str) -> Result<()> {
        self.paste_text(pane_id, content)?;
        self.submit_typed(pane_id, content)
    }

    fn send_prompt_to_agent(&self, pane_id: &str, prompt: &str, agent: Option<&str>) -> Result<()> {
        let profile = super::agent::resolve_profile(agent);
        if profile.uses_bracketed_paste_for_input() || prompt.contains('\n') {
            return self.paste_and_submit(pane_id, prompt);
        }
        if profile.needs_bang_delay() && prompt.starts_with('!') {
            self.type_bang_command(pane_id, prompt)?;
        } else {
            self.send_text_fragment(pane_id, prompt)?;
        }
        self.submit_typed(pane_id, prompt)
    }

    fn get_default_shell(&self) -> Result<String> {
        self.get_default_shell_internal()
    }

    fn create_handshake(&self) -> Result<Box<dyn PaneHandshake>> {
        Ok(Box::new(TmuxHandshake::new(self.socket_path.as_deref())?))
    }

    fn set_status(&self, pane_id: &str, icon: &str, auto_clear_on_focus: bool) -> Result<()> {
        if let Err(e) = self.tmux_cmd(&["set-option", "-w", "-t", pane_id, "@workmux_status", icon])
        {
            eprintln!("workmux: failed to set window status: {}", e);
        }

        let _ = self.tmux_cmd(&[
            "set-option",
            "-p",
            "-t",
            pane_id,
            "@workmux_pane_status",
            icon,
        ]);

        if auto_clear_on_focus {
            let _ = self.tmux_cmd(&[
                "set-option",
                "-p",
                "-t",
                pane_id,
                "@workmux_ack_status",
                icon,
            ]);
            let hook_cmd = auto_clear_status_hook();
            let _ = self.tmux_cmd(&["set-hook", "-w", "-t", pane_id, "pane-focus-in", &hook_cmd]);

            let _ = self.tmux_cmd(&[
                "if-shell",
                "-F",
                "-t",
                pane_id,
                FOCUSED_PANE_FORMAT,
                &hook_cmd,
            ]);
        } else {
            let _ = self.tmux_cmd(&["set-option", "-up", "-t", pane_id, "@workmux_ack_status"]);
        }

        Ok(())
    }

    fn clear_status(&self, pane_id: &str) -> Result<()> {
        self.clear_window_status_internal(pane_id);
        let _ = self.tmux_cmd(&["set-option", "-up", "-t", pane_id, "@workmux_pane_status"]);
        let _ = self.tmux_cmd(&["set-option", "-up", "-t", pane_id, "@workmux_ack_status"]);
        Ok(())
    }

    fn ensure_status_format(&self, pane_id: &str) -> Result<()> {
        self.update_format_option(pane_id, "window-status-format")?;
        self.update_format_option(pane_id, "window-status-current-format")?;
        Ok(())
    }

    fn split_pane(
        &self,
        target_pane_id: &str,
        direction: &crate::config::SplitDirection,
        cwd: &Path,
        size: Option<u16>,
        percentage: Option<u8>,
        command: Option<&str>,
    ) -> Result<String> {
        self.split_pane_internal(target_pane_id, direction, cwd, size, percentage, command)
    }

    fn split_pane_with_env(
        &self,
        target_pane_id: &str,
        direction: &crate::config::SplitDirection,
        cwd: &Path,
        size: Option<u16>,
        percentage: Option<u8>,
        command: Option<&str>,
        env: &[(&str, &str)],
    ) -> Result<String> {
        if env.is_empty() {
            return self.split_pane_internal(
                target_pane_id,
                direction,
                cwd,
                size,
                percentage,
                command,
            );
        }
        let split_arg = match direction {
            ConfigSplitDirection::Horizontal => "-h",
            ConfigSplitDirection::Vertical => "-v",
            ConfigSplitDirection::Stacked => {
                return Err(anyhow!(
                    "split: stacked is only supported by the Zellij backend"
                ));
            }
        };
        let working_dir_str = cwd
            .to_str()
            .ok_or_else(|| anyhow!("Working directory path contains non-UTF8 characters"))?;
        let mut args = vec![
            "split-window",
            split_arg,
            "-t",
            target_pane_id,
            "-c",
            working_dir_str,
            "-P",
            "-F",
            "#{pane_id}",
        ];
        let size_arg;
        if let Some(p) = percentage {
            size_arg = format!("{}%", p);
            args.extend(["-l", &size_arg]);
        } else if let Some(s) = size {
            size_arg = s.to_string();
            args.extend(["-l", &size_arg]);
        }
        let wrapped;
        let tail: Vec<&str> = match command {
            Some(script) => {
                wrapped = format!("sh -c \"{}\"", util::escape_for_double_quotes(script));
                vec![&wrapped]
            }
            None => Vec::new(),
        };
        self.run_tmux_with_pane_env(&args, env, &tail, "split pane")
    }

    fn instance_id(&self) -> String {
        self.resolve_instance_id()
            .unwrap_or_else(|_| "default".to_string())
    }

    fn resolve_instance_id(&self) -> Result<String> {
        if let Some(socket_path) = self.socket_path.as_ref() {
            return Ok(socket_path.clone());
        }

        if let Some(socket_path) = std::env::var("TMUX")
            .ok()
            .and_then(|tmux| tmux.split(',').next().map(String::from))
            .filter(|socket_path| !socket_path.is_empty())
        {
            return Ok(socket_path);
        }

        let socket_path = self
            .tmux_query(&["display-message", "-p", "#{socket_path}"])
            .context("failed to resolve tmux socket path")?;
        let socket_path = socket_path.trim();
        if socket_path.is_empty() {
            return Err(anyhow!("tmux returned an empty socket path"));
        }
        Ok(socket_path.to_string())
    }

    fn get_live_pane_info(&self, pane_id: &str) -> Result<Option<LivePaneInfo>> {
        let query_result =
            self.tmux_query(&["display-message", "-t", pane_id, "-p", LIVE_PANE_FORMAT]);

        classify_live_pane_query(pane_id, query_result, || {
            self.tmux_query(&["list-panes", "-a", "-F", "#{pane_id}"])
        })
    }

    fn get_live_pane_snapshot(&self, pane_id: &str) -> Result<Option<LivePaneSnapshot>> {
        let format = format!("{LIVE_PANE_FORMAT}\x1f{}", server_boot_format!());
        let query_result = self.tmux_query(&["display-message", "-t", pane_id, "-p", &format]);
        classify_pane_query(
            pane_id,
            query_result,
            || self.tmux_query(&["list-panes", "-a", "-F", "#{pane_id}"]),
            parse_live_pane_with_boot,
        )
    }

    fn server_boot_id(&self) -> Result<Option<String>> {
        self.tmux_query(&["display-message", "-p", server_boot_format!()])
            .map(|s| {
                let trimmed = s.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            })
    }

    fn get_all_live_pane_info(&self) -> Result<std::collections::HashMap<String, LivePaneInfo>> {
        let output = self.tmux_query(&["list-panes", "-a", "-F", LIVE_PANE_FORMAT])?;

        Ok(parse_live_pane_snapshot_lossy(&output))
    }

    fn get_all_live_pane_info_strict(
        &self,
    ) -> Result<std::collections::HashMap<String, LivePaneInfo>> {
        let output = self.tmux_query(&["list-panes", "-a", "-F", LIVE_PANE_FORMAT])?;
        parse_live_pane_snapshot(&output)
    }
}

fn marked_chat_pane(pane_id: &str, session_id: &str) -> ChatPane {
    ChatPane {
        pane_id: pane_id.to_string(),
        session_id: (session_id != CHAT_WITHOUT_SESSION_ID).then(|| session_id.to_string()),
    }
}

fn parse_bot_chat_panes(output: &str) -> HashMap<String, ChatPane> {
    output
        .lines()
        .filter_map(|line| {
            let (pane_id, mark) = line.trim().split_once(' ')?;
            let (bot_id, session_id) = mark.split_once(':')?;
            Some((bot_id.to_string(), marked_chat_pane(pane_id, session_id)))
        })
        .collect()
}

fn parse_bot_panes(output: &str) -> Result<Vec<BotPane>> {
    live_pane_records(output)
        .into_iter()
        .filter_map(|record| parse_bot_pane(record).transpose())
        .collect()
}

fn parse_bot_pane(record: &str) -> Result<Option<BotPane>> {
    let line = record
        .strip_prefix(LIVE_PANE_RECORD_SEPARATOR)
        .or_else(|| record.strip_prefix(LIVE_PANE_ESCAPED_RECORD_SEPARATOR))
        .unwrap_or(record);
    let [
        pane_id,
        dead,
        owner,
        orchestrator,
        window,
        dir,
        command,
        marked_at,
        asked,
    ] = live_pane_fields(line)[..]
    else {
        return Err(anyhow!("tmux returned malformed bot marks: {record:?}"));
    };
    if owner.is_empty() || dead == "1" {
        return Ok(None);
    }
    Ok(Some(BotPane {
        pane_id: pane_id.to_string(),
        window: window.to_string(),
        dir: PathBuf::from(dir),
        orchestrator: !orchestrator.is_empty(),
        owner: owner.to_string(),
        asked: asked == "1",
        command: nonempty(command),
        marked_at: marked_at.parse().ok(),
    }))
}

fn parse_agent_names(output: &str) -> HashMap<String, String> {
    output
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, name)| !name.is_empty())
        .map(|(pane_id, name)| (pane_id.to_string(), name.to_string()))
        .collect()
}

const FOCUSED_PANE_FORMAT: &str = "#{&&:#{pane_active},#{&&:#{window_active},#{session_attached}}}";

/// The id of a pane that a client shows live, empty for the others. A zoomed pane hides its
/// neighbours, and copy mode shows a still copy.
const DISPLAYED_PANE_FORMAT: &str = "#{?#{&&:#{&&:#{window_active},#{session_attached}},#{&&:#{==:#{pane_in_mode},0},#{||:#{pane_active},#{==:#{window_zoomed_flag},0}}}},#{pane_id},}";

fn auto_clear_status_hook() -> String {
    "if-shell -F \"#{&&:#{!=:#{@workmux_ack_status},},#{==:#{@workmux_status},#{@workmux_ack_status}}}\" \"set-option -uw @workmux_status\" ; set-option -up @workmux_pane_status ; set-option -up @workmux_ack_status ; run-shell -b 'kill -USR1 $(tmux show-option -gqv @workmux_sidebar_daemon_pid) 2>/dev/null || true'".to_string()
}

const WORKMUX_STATUS_FORMAT: &str = "#{?@workmux_status, #{@workmux_status},}";

fn inject_status_format(format: &str) -> String {
    let patterns = ["#{window_flags", "#{?window_flags", "#{F}"];
    let insert_pos = patterns.iter().filter_map(|p| format.find(p)).min();

    if let Some(pos) = insert_pos {
        let (before, after) = format.split_at(pos);
        format!("{}{}{}", before, WORKMUX_STATUS_FORMAT, after)
    } else {
        format!("{}{}", format, WORKMUX_STATUS_FORMAT)
    }
}

fn parse_codemaxxing_orchestrators(output: &str) -> HashSet<String> {
    output
        .lines()
        .filter_map(|line| {
            let (id, flag) = line.split_once(' ')?;
            let id = id.trim();
            (!id.is_empty() && flag.trim() == "1").then(|| id.to_string())
        })
        .collect()
}

fn parse_pane_screen_mode(output: &str) -> PaneScreenMode {
    let mut parts = output.split_whitespace();
    let alternate_screen = parts.next() == Some("1");
    let mouse_any = parts.next() == Some("1");
    let mouse_sgr = parts.next() == Some("1");
    PaneScreenMode {
        alternate_screen,
        mouse_sgr: alternate_screen && mouse_any && mouse_sgr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE_PANE_LINE: &str = "%7\t12345\tnode\t/repo\tWorking\tmain\twork\t$1\t@2\t4";

    #[test]
    fn bot_chats_are_read_by_bot_and_skip_dead_and_unmarked_panes() {
        let panes = parse_bot_chat_panes("%1 aaaaaaaaaaaa:s-1\n%2 \n\n%4 bbbbbbbbbbbb:1\n");
        let pane = |pane_id: &str, session_id: Option<&str>| ChatPane {
            pane_id: pane_id.to_string(),
            session_id: session_id.map(str::to_string),
        };
        assert_eq!(
            panes,
            HashMap::from([
                ("aaaaaaaaaaaa".to_string(), pane("%1", Some("s-1"))),
                ("bbbbbbbbbbbb".to_string(), pane("%4", None)),
            ])
        );
    }

    #[test]
    fn bot_work_is_read_from_live_marked_panes() {
        let output = "\x1e%1\x1f0\x1faaaa:direct:w1:acme/app#12\x1f\x1fwm-fix it\x1f/repo a\x1fclaude\x1f1700000000\x1f1\n\
                      \x1e%2\x1f0\x1f\x1f\x1fshell\x1f/home\x1fbash\x1f\x1f\n\
                      \x1e%3\x1f1\x1faaaa:direct:w2\x1f\x1fwm-dead\x1f/repo\x1fbash\x1f1700000000\x1f\n\
                      \x1e%4\x1f0\x1fbbbb:direct:w3\x1forch-1\x1fwm-orch\x1f/repo\x1f\x1f\x1f\n";
        let pane = |pane_id: &str,
                    window: &str,
                    dir: &str,
                    orchestrator,
                    owner: &str,
                    command: Option<&str>,
                    marked_at| BotPane {
            pane_id: pane_id.to_string(),
            window: window.to_string(),
            dir: PathBuf::from(dir),
            orchestrator,
            owner: owner.to_string(),
            asked: pane_id == "%1",
            command: command.map(str::to_string),
            marked_at,
        };
        let expected = vec![
            pane(
                "%1",
                "wm-fix it",
                "/repo a",
                false,
                "aaaa:direct:w1:acme/app#12",
                Some("claude"),
                Some(1_700_000_000),
            ),
            pane("%4", "wm-orch", "/repo", true, "bbbb:direct:w3", None, None),
        ];

        assert_eq!(parse_bot_panes(output).unwrap(), expected);
        let escaped = output.replace('\x1e', "\\036").replace('\x1f', "\\037");
        assert_eq!(parse_bot_panes(&escaped).unwrap(), expected);
        assert!(parse_bot_panes("\x1e%1\x1f0\x1faaaa:direct:w1\n").is_err());
    }

    #[test]
    fn agent_names_skip_panes_without_one() {
        let names = parse_agent_names("%1 shop:orchestrator-ui\n%2 \n%3 shop:feat x/2\n");
        assert_eq!(
            names,
            HashMap::from([
                ("%1".to_string(), "shop:orchestrator-ui".to_string()),
                ("%3".to_string(), "shop:feat x/2".to_string()),
            ])
        );
    }

    #[test]
    fn parses_pane_screen_mode_flags() {
        assert_eq!(
            parse_pane_screen_mode("1 1 1\n"),
            PaneScreenMode {
                alternate_screen: true,
                mouse_sgr: true,
            }
        );
        assert_eq!(
            parse_pane_screen_mode("1 0 1\n"),
            PaneScreenMode {
                alternate_screen: true,
                mouse_sgr: false,
            }
        );
        assert_eq!(
            parse_pane_screen_mode("1 1 0\n"),
            PaneScreenMode {
                alternate_screen: true,
                mouse_sgr: false,
            }
        );
        assert_eq!(
            parse_pane_screen_mode("0 1 1\n"),
            PaneScreenMode {
                alternate_screen: false,
                mouse_sgr: false,
            }
        );
        assert_eq!(parse_pane_screen_mode(""), PaneScreenMode::default());
    }

    #[test]
    fn run_shell_preserves_literal_tmux_formats() {
        if which::which("tmux").is_err() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let socket = temp.path().join("tmux socket ' quoted");
        let marker = temp.path().join("format-job-marker");
        let output = temp.path().join("format-output");
        let pending = temp.path().join("format-output.pending");
        let socket_text = socket.to_string_lossy();
        Cmd::new("tmux")
            .args(&[
                "-S",
                &socket_text,
                "-f",
                "/dev/null",
                "new-session",
                "-d",
                "-s",
                "literal-session",
            ])
            .run()
            .unwrap();
        let backend = TmuxBackend::for_socket(&socket_text);
        let literal = format!("#{{session_name}} #(touch {})", marker.display());
        let script = format!(
            "printf %s {} > {} && mv {} {}",
            crate::shell::shell_quote(&literal),
            crate::shell::shell_quote(&pending.to_string_lossy()),
            crate::shell::shell_quote(&pending.to_string_lossy()),
            crate::shell::shell_quote(&output.to_string_lossy())
        );

        let run_result = backend.run_shell(&script);
        for _ in 0..100 {
            if output.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let output_result = std::fs::read_to_string(&output);
        let marker_exists = marker.exists();
        let _ = Cmd::new("tmux")
            .args(&["-S", &socket_text, "kill-server"])
            .run();

        run_result.unwrap();
        assert_eq!(output_result.unwrap(), literal);
        assert!(!marker_exists);
    }

    fn live_pane(path: &str, session_id: &str) -> LivePaneInfo {
        let line = format!("%7\t12345\tnode\t{path}\tWorking\tmain\twork\t{session_id}\t@2");
        parse_live_pane_line(&line).unwrap().1
    }

    #[test]
    fn sidebar_snapshot_parses_one_server_observation() {
        let output = "\x1e%7\x1f12345\x1fnode\x1fAgent\x1fmain\x1fwork\x1f@2\x1f✓\x1f1\x1f1\x1f1\x1f4\x1f1700000000:42\x1ftop\x1fcompact\x1fsession\x1f%7 %8\x1fproject\x1fapi\tmobile\x1foff\x1f/repo\n\x1e%8\x1f12346\x1fbash\x1fShell\x1fmain\x1fwork\x1f@2\x1f\x1f1\x1f1\x1f0\x1f4\x1f1700000000:42\x1ftop\x1fcompact\x1fsession\x1f%7 %8\x1fproject\x1fapi\tmobile\x1foff\x1f/repo\n";

        let snapshot = parse_sidebar_snapshot(output).unwrap();

        assert_eq!(snapshot.live_panes.len(), 2);
        assert_eq!(snapshot.live_panes["%7"].pid, Some(12345));
        assert_eq!(
            snapshot.live_panes["%7"].working_dir,
            PathBuf::from("/repo")
        );
        assert_eq!(snapshot.window_statuses["%7"].as_deref(), Some("✓"));
        assert_eq!(snapshot.window_statuses["%8"], None);
        assert_eq!(snapshot.window_pane_counts["@2"], 2);
        assert_eq!(snapshot.pane_window_indexes["%7"], 4);
        assert!(
            snapshot
                .active_windows
                .contains(&("main".into(), "@2".into()))
        );
        assert!(snapshot.active_pane_ids.contains("%7"));
        assert!(!snapshot.active_pane_ids.contains("%8"));
        assert_eq!(snapshot.server_boot_id.as_deref(), Some("1700000000:42"));
        assert_eq!(snapshot.position.as_deref(), Some("top"));
        assert_eq!(snapshot.layout.as_deref(), Some("compact"));
        assert_eq!(snapshot.filter.as_deref(), Some("session"));
        assert_eq!(snapshot.views_enabled.as_deref(), Some("off"));
        assert_eq!(snapshot.sleeping_panes.as_deref(), Some("%7 %8"));
        assert_eq!(snapshot.group_by.as_deref(), Some("project"));
        assert_eq!(snapshot.expanded_groups.as_deref(), Some("api\tmobile"));
    }

    #[test]
    fn sidebar_snapshot_accepts_attached_client_counts() {
        for attached in [0, 1, 2, 10] {
            let output = format!(
                "\x1e%7\x1f12345\x1fnode\x1fAgent\x1fmain\x1fwork\x1f@2\x1f\x1f1\x1f{attached}\x1f1\x1f4\x1f1700000000\x1fleft\x1ftiles\x1fnone\x1f\x1f\x1f\x1f\x1f/repo\n"
            );
            let snapshot = parse_sidebar_snapshot(&output).unwrap();
            assert_eq!(snapshot.live_panes.len(), 1);
            assert_eq!(
                snapshot
                    .active_windows
                    .contains(&("main".into(), "@2".into())),
                attached > 0
            );
        }
    }

    #[test]
    fn sidebar_snapshot_counts_linked_panes_once_and_tracks_each_session() {
        let output = "\x1e%7\x1f12345\x1fnode\x1fAgent\x1fmain\x1fwork\x1f@2\x1f\x1f1\x1f1\x1f1\x1f4\x1f1700000000\x1fleft\x1ftiles\x1fnone\x1f\x1f\x1f\x1f\x1f/repo\n\x1e%8\x1f12346\x1fbash\x1fShell\x1fmain\x1fwork\x1f@2\x1f\x1f1\x1f1\x1f0\x1f4\x1f1700000000\x1fleft\x1ftiles\x1fnone\x1f\x1f\x1f\x1f\x1f/repo\n\x1e%7\x1f12345\x1fnode\x1fAgent\x1fother\x1fwork\x1f@2\x1f\x1f1\x1f2\x1f1\x1f9\x1f1700000000\x1fleft\x1ftiles\x1fnone\x1f\x1f\x1f\x1f\x1f/repo\n\x1e%8\x1f12346\x1fbash\x1fShell\x1fother\x1fwork\x1f@2\x1f\x1f1\x1f2\x1f0\x1f9\x1f1700000000\x1fleft\x1ftiles\x1fnone\x1f\x1f\x1f\x1f\x1f/repo\n";
        let snapshot = parse_sidebar_snapshot(output).unwrap();
        assert_eq!(snapshot.live_panes.len(), 2);
        assert_eq!(snapshot.window_pane_counts["@2"], 2);
        assert_eq!(snapshot.active_windows.len(), 2);
        assert!(
            snapshot
                .active_windows
                .contains(&("main".into(), "@2".into()))
        );
        assert!(
            snapshot
                .active_windows
                .contains(&("other".into(), "@2".into()))
        );
        assert_eq!(snapshot.live_panes["%7"].session.as_deref(), Some("other"));
        assert_eq!(snapshot.pane_window_indexes["%7"], 9);
    }

    #[test]
    fn sidebar_snapshot_rejects_malformed_records() {
        let error = parse_sidebar_snapshot("\x1e%7\x1f12345\n").unwrap_err();
        assert!(error.to_string().contains("malformed sidebar state"));

        let malformed_pid = "\x1e%7\x1fnot-a-pid\x1fnode\x1fAgent\x1fmain\x1fwork\x1f@2\x1f\x1f1\x1f1\x1f1\x1f4\x1f1700000000\x1fleft\x1ftiles\x1fnone\x1f\x1f\x1f\x1f\x1f/repo\n";
        let error = parse_sidebar_snapshot(malformed_pid).unwrap_err();
        assert!(error.to_string().contains("malformed sidebar pane PID"));

        for attached in ["", "-1", "invalid"] {
            let output = format!(
                "\x1e%7\x1f12345\x1fnode\x1fAgent\x1fmain\x1fwork\x1f@2\x1f\x1f1\x1f{attached}\x1f1\x1f4\x1f1700000000\x1fleft\x1ftiles\x1fnone\x1f\x1f\x1f\x1f\x1f/repo\n"
            );
            let error = parse_sidebar_snapshot(&output).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("malformed attached client count")
            );
        }
    }

    #[test]
    fn configured_socket_identifies_tmux_instance() {
        let backend = TmuxBackend::for_socket("/tmp/tmux socket");

        assert_eq!(backend.instance_id(), "/tmp/tmux socket");
        assert_eq!(backend.shell_tmux_command(), "tmux -S '/tmp/tmux socket'");
    }

    #[test]
    fn window_ownership_snapshot_parses_records() {
        let output = "\x1e@2\x1fwm-work\x1fmain\x1ftoken-1\x1f/repo/work\n\x1e@3\x1fwm-other\x1fmain\x1f\x1f/repo/other\n";

        let records = parse_window_ownership_records(output).unwrap();

        assert_eq!(records.len(), 2);
        assert_eq!(records[0].window_id, "@2");
        assert_eq!(records[0].token.as_deref(), Some("token-1"));
        assert_eq!(records[0].pane_path, PathBuf::from("/repo/work"));
        assert_eq!(records[1].token, None);
    }

    #[test]
    fn window_ownership_snapshot_rejects_malformed_rows() {
        let error = parse_window_ownership_records("@2\twm-work").unwrap_err();

        assert!(
            error
                .to_string()
                .contains("malformed window ownership data")
        );
    }

    #[test]
    fn live_pane_snapshot_rejects_malformed_rows() {
        let error = parse_live_pane_snapshot(&format!("{LIVE_PANE_LINE}\nmalformed")).unwrap_err();

        assert!(error.to_string().contains("malformed pane information"));
    }

    #[test]
    fn live_pane_snapshot_accepts_octal_escaped_separators() {
        let output = "\\036%7\\03712345\\037node\\037/repo/a\\037Working\\037main\\037work\\037$1\\037@2\\0373\n\\036%8\\03712346\\037bash\\037/repo/b\\037Shell\\037main\\037shell\\037$1\\037@3\\0374\n";

        let panes = parse_live_pane_snapshot(output).unwrap();

        assert_eq!(panes["%7"].working_dir, PathBuf::from("/repo/a"));
        assert_eq!(panes["%8"].window_id.as_deref(), Some("@3"));
        assert_eq!(panes["%8"].window_index, Some(4));
    }

    #[test]
    fn live_pane_snapshot_rejects_missing_or_extra_fields() {
        let missing = "%7\t12345\tnode\t/repo\tWorking\tmain\twork\t$1\t@2";
        let extra = format!("{LIVE_PANE_LINE}\textra");

        assert!(parse_live_pane_snapshot(missing).is_err());
        assert!(parse_live_pane_snapshot(&extra).is_err());
    }

    #[test]
    fn live_pane_snapshot_preserves_newlines_inside_records() {
        let output =
            "\x1e%7\x1f12345\x1fnode\x1f/repo/a\nb\x1fWorking\x1fmain\x1fwork\x1f$1\x1f@2\x1f3\n";

        let panes = parse_live_pane_snapshot(output).unwrap();

        assert_eq!(panes["%7"].working_dir, PathBuf::from("/repo/a\nb"));
    }

    #[test]
    fn live_pane_snapshot_preserves_tabs_inside_fields() {
        let output =
            "\x1e%7\x1f12345\x1fnode\x1f/repo/a\tb\x1fWorking\x1fmain\x1fwork\x1f$1\x1f@2\x1f3\n";

        let panes = parse_live_pane_snapshot(output).unwrap();

        assert_eq!(panes["%7"].working_dir, PathBuf::from("/repo/a\tb"));
    }

    #[test]
    fn live_pane_snapshot_rejects_invalid_pid() {
        let error =
            parse_live_pane_snapshot("%7\tnot-a-pid\tnode\t/repo\tWorking\tmain\twork\t$1\t@2\t3")
                .unwrap_err();

        assert!(error.to_string().contains("malformed pane PID"));
    }

    #[test]
    fn lossy_live_pane_snapshot_skips_malformed_rows() {
        let panes = parse_live_pane_snapshot_lossy(&format!("{LIVE_PANE_LINE}\nmalformed"));

        assert_eq!(panes.len(), 1);
        assert!(panes.contains_key("%7"));
    }

    #[test]
    fn live_pane_snapshot_accepts_empty_output() {
        assert!(parse_live_pane_snapshot("").unwrap().is_empty());
    }

    #[test]
    fn cwd_session_selection_accepts_multiple_panes_in_one_session() {
        let panes = HashMap::from([
            ("%1".to_string(), live_pane("/repo", "$1")),
            ("%2".to_string(), live_pane("/repo", "$1")),
        ]);

        assert_eq!(
            select_session_for_cwd(&panes, Path::new("/repo")),
            Some("$1".to_string())
        );
    }

    #[test]
    fn cwd_session_selection_prefers_closest_ancestor() {
        let panes = HashMap::from([
            ("%1".to_string(), live_pane("/repo", "$1")),
            ("%2".to_string(), live_pane("/repo/subdir", "$2")),
        ]);

        assert_eq!(
            select_session_for_cwd(&panes, Path::new("/repo/subdir/package")),
            Some("$2".to_string())
        );
    }

    #[test]
    fn cwd_session_selection_rejects_multiple_best_sessions() {
        let panes = HashMap::from([
            ("%1".to_string(), live_pane("/repo", "$1")),
            ("%2".to_string(), live_pane("/repo", "$2")),
        ]);

        assert_eq!(select_session_for_cwd(&panes, Path::new("/repo")), None);
    }

    #[test]
    fn window_target_prefers_stable_id() {
        let target = WindowTarget::with_id(
            "renamed".to_string(),
            Some("parent".to_string()),
            "@42".to_string(),
        );

        assert_eq!(TmuxBackend::window_target_arg(&target), "@42");
    }

    #[test]
    fn window_target_falls_back_to_parent_qualified_exact_name() {
        let target = WindowTarget::new("work".to_string(), Some("parent".to_string()));

        assert_eq!(TmuxBackend::window_target_arg(&target), "=parent:=work");
    }

    #[test]
    fn pane_snapshot_parses_boot_and_preserves_live_fields() {
        for separator in ["\x1f", "\\037", "\t"] {
            let line = [
                "%7",
                "12345",
                "node",
                "/repo",
                "Working",
                "main",
                "work",
                "$1",
                "@2",
                "4",
                "1700000000:42",
            ]
            .join(separator);
            let snapshot = classify_pane_query(
                "%7",
                Ok(line),
                || panic!("successful query must not list panes"),
                parse_live_pane_with_boot,
            )
            .unwrap()
            .unwrap();
            assert_eq!(snapshot.boot_id.as_deref(), Some("1700000000:42"));
            assert_eq!(snapshot.pane.pid, Some(12345));
            assert_eq!(snapshot.pane.current_command.as_deref(), Some("node"));
            assert_eq!(snapshot.pane.working_dir, PathBuf::from("/repo"));
            assert_eq!(snapshot.pane.title.as_deref(), Some("Working"));
            assert_eq!(snapshot.pane.session.as_deref(), Some("main"));
            assert_eq!(snapshot.pane.window.as_deref(), Some("work"));
            assert_eq!(snapshot.pane.session_id.as_deref(), Some("$1"));
            assert_eq!(snapshot.pane.window_id.as_deref(), Some("@2"));
            assert_eq!(snapshot.pane.window_index, Some(4));
        }
    }

    #[test]
    fn pane_snapshot_preserves_multiline_title() {
        let line = "\x1e%7\x1f12345\x1fnode\x1f/repo\x1fhello\nworld\t!\x1fmain\x1fwork\x1f$1\x1f@2\x1f4\x1f1700000000:42";
        let (_, snapshot) = parse_live_pane_with_boot(line).unwrap();
        assert_eq!(snapshot.pane.title.as_deref(), Some("hello\nworld\t!"));
        assert_eq!(snapshot.boot_id.as_deref(), Some("1700000000:42"));
    }

    #[test]
    fn pane_snapshot_rejects_incomplete_or_invalid_boot_identity() {
        let pane = "%7\t12345\tnode\t/repo\tWorking\tmain\twork\t$1\t@2\t4";
        assert!(parse_live_pane_with_boot(pane).is_none());
        for boot in [
            "",
            ":",
            "1700000000:",
            ":42",
            "unknown",
            "1700000000:unknown",
            "1700000000:42:3",
        ] {
            let error = classify_pane_query(
                "%7",
                Ok(format!("{pane}\t{boot}")),
                || Ok("%7".to_string()),
                parse_live_pane_with_boot,
            )
            .unwrap_err();
            assert!(error.to_string().contains("exists"));
        }
    }

    #[test]
    fn pane_snapshot_confirms_missing_pane_and_rejects_wrong_target() {
        let absent = classify_pane_query(
            "%7",
            Err(anyhow!("query failed")),
            || Ok("%1".to_string()),
            parse_live_pane_with_boot,
        )
        .unwrap();
        assert!(absent.is_none());
        let wrong_target = "%1\t12345\tnode\t/repo\tWorking\tmain\twork\t$1\t@2\t4\t1700000000:42";
        assert!(
            classify_pane_query(
                "%7",
                Ok(wrong_target.to_string()),
                || Ok("%7".to_string()),
                parse_live_pane_with_boot,
            )
            .is_err()
        );
    }

    #[test]
    fn live_pane_query_returns_parsed_pane() {
        let result = classify_live_pane_query("%7", Ok(LIVE_PANE_LINE.to_string()), || {
            panic!("pane listing should not run after a successful query")
        })
        .unwrap()
        .unwrap();

        assert_eq!(result.pid, Some(12345));
        assert_eq!(result.current_command.as_deref(), Some("node"));
        assert_eq!(result.working_dir, PathBuf::from("/repo"));
        assert_eq!(result.session.as_deref(), Some("main"));
        assert_eq!(result.window.as_deref(), Some("work"));
    }

    #[test]
    fn live_pane_query_returns_none_when_listing_confirms_absence() {
        let result = classify_live_pane_query("%7", Err(anyhow!("query failed")), || {
            Ok("%1\n%3".to_string())
        })
        .unwrap();

        assert!(result.is_none());
    }

    #[test]
    fn live_pane_query_preserves_error_when_listing_finds_pane() {
        let error = classify_live_pane_query("%7", Err(anyhow!("query failed")), || {
            Ok("%1\n%7".to_string())
        })
        .unwrap_err();

        assert!(error.to_string().contains("exists"));
    }

    #[test]
    fn live_pane_query_preserves_error_when_confirmation_fails() {
        let error = classify_live_pane_query("%7", Err(anyhow!("query failed")), || {
            Err(anyhow!("listing failed"))
        })
        .unwrap_err();

        assert!(error.to_string().contains("failed to confirm"));
    }

    #[test]
    fn live_pane_query_returns_none_when_empty_output_confirms_absence() {
        let result =
            classify_live_pane_query("%7", Ok(String::new()), || Ok("%1\n%3".to_string())).unwrap();

        assert!(result.is_none());
    }

    #[test]
    fn live_pane_query_preserves_malformed_error_when_listing_finds_pane() {
        let error = classify_live_pane_query("%7", Ok("unexpected output".to_string()), || {
            Ok("%1\n%7".to_string())
        })
        .unwrap_err();

        assert!(error.to_string().contains("exists"));
        assert!(format!("{error:#}").contains("malformed live pane information"));
    }

    #[test]
    fn live_pane_query_preserves_malformed_error_when_confirmation_fails() {
        let error =
            classify_live_pane_query("%7", Ok(String::new()), || Err(anyhow!("listing failed")))
                .unwrap_err();

        assert!(error.to_string().contains("failed to confirm"));
    }

    #[test]
    fn live_pane_query_rejects_malformed_confirmation_output() {
        let error = classify_live_pane_query("%7", Err(anyhow!("query failed")), || {
            Ok("not-a-pane-id".to_string())
        })
        .unwrap_err();

        assert!(error.to_string().contains("malformed pane identifier"));
    }

    #[test]
    fn auto_clear_status_hook_signals_daemon_after_clearing_status() {
        let hook = auto_clear_status_hook();
        let clear_window = hook.find("set-option -uw @workmux_status").unwrap();
        let clear_pane = hook.find("set-option -up @workmux_pane_status").unwrap();
        let clear_ack = hook.find("set-option -up @workmux_ack_status").unwrap();
        let signal_daemon = hook.find("kill -USR1").unwrap();

        assert!(hook.contains(
            "#{&&:#{!=:#{@workmux_ack_status},},#{==:#{@workmux_status},#{@workmux_ack_status}}}"
        ));
        assert!(clear_window < clear_pane);
        assert!(clear_pane < clear_ack);
        assert!(clear_ack < signal_daemon);
    }

    #[test]
    fn test_inject_status_format_standard() {
        let input = "#I:#W#{?window_flags,#{window_flags}, }";
        let result = inject_status_format(input);
        assert_eq!(
            result,
            "#I:#W#{?@workmux_status, #{@workmux_status},}#{?window_flags,#{window_flags}, }"
        );
    }

    #[test]
    fn test_inject_status_format_short_flags() {
        let input = "#I:#W#{F}";
        let result = inject_status_format(input);
        assert_eq!(result, "#I:#W#{?@workmux_status, #{@workmux_status},}#{F}");
    }

    #[test]
    fn test_inject_status_format_no_flags() {
        let input = "#I:#W";
        let result = inject_status_format(input);
        assert_eq!(result, "#I:#W#{?@workmux_status, #{@workmux_status},}");
    }

    #[test]
    fn test_inject_status_format_complex() {
        let input = "#[fg=blue]#I#[default] #{?window_flags,#{window_flags},}";
        let result = inject_status_format(input);
        assert_eq!(
            result,
            "#[fg=blue]#I#[default] #{?@workmux_status, #{@workmux_status},}#{?window_flags,#{window_flags},}"
        );
    }

    #[test]
    fn test_inject_status_format_preserves_whitespace() {
        let input = " #I:#W#{window_flags} ";
        let result = inject_status_format(input);
        assert_eq!(
            result,
            " #I:#W#{?@workmux_status, #{@workmux_status},}#{window_flags} "
        );
    }

    #[test]
    fn test_trim_end_newlines_preserves_spaces() {
        let raw_output = " #I:#W#{window_flags} \n";
        let processed = raw_output.trim_end_matches('\n').to_string();
        assert_eq!(processed, " #I:#W#{window_flags} ");

        let result = inject_status_format(&processed);
        assert_eq!(
            result,
            " #I:#W#{?@workmux_status, #{@workmux_status},}#{window_flags} "
        );
    }

    #[test]
    fn parse_codemaxxing_orchestrators_keeps_flagged_ids_only() {
        let output = "\
orch-1 1
orch-2 0
orch-3 
 1
orch-4 1
";
        let ids = parse_codemaxxing_orchestrators(output);
        assert_eq!(
            ids,
            HashSet::from(["orch-1".to_string(), "orch-4".to_string()])
        );
    }
}
