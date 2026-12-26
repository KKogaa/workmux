use std::path::Path;

use anyhow::{Result, anyhow};

use crate::events::{EventEnvelope, PaneLifecyclePayload, Topic, publish_best_effort};
use crate::shell::shell_quote;

use super::super::host::TmuxHost;

const SIDEBAR_HOOK_NAMES: &[&str] = &[
    "after-new-window[99]",
    "after-new-session[99]",
    "window-resized[99]",
    "after-kill-pane[99]",
];

const EVENT_HOOK_NAMES: &[&str] = &[
    "after-select-window[98]",
    "window-pane-changed[98]",
    "client-session-changed[98]",
    "after-kill-pane[98]",
    "pane-exited[98]",
    "pane-died[98]",
    "window-unlinked[98]",
    "session-closed[98]",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HookStatus {
    pub installed: usize,
    pub total: usize,
    pub missing: Vec<&'static str>,
}

const DIRTY_CMD_BODY: &str =
    "kill -USR1 $(tmux show-option -gqv @workmux_sidebar_daemon_pid) 2>/dev/null || true";

#[derive(Debug, Default, Clone)]
pub struct EmitEventArgs {
    pub kind: String,
    pub pane_id: Option<String>,
    pub pane_pid: Option<String>,
    pub window_id: Option<String>,
    pub session: Option<String>,
    pub command: Option<String>,
    pub exit_status: Option<String>,
    pub signal: Option<String>,
    pub boot_id: Option<String>,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

fn parse_opt<T: std::str::FromStr>(value: Option<String>) -> Option<T> {
    non_empty(value).and_then(|raw| raw.parse().ok())
}

fn build_lifecycle_envelope(args: EmitEventArgs) -> Option<EventEnvelope> {
    let kind = args.kind.trim();
    if kind.is_empty() {
        return None;
    }
    let payload = PaneLifecyclePayload {
        pane_id: non_empty(args.pane_id),
        pane_pid: parse_opt(args.pane_pid),
        window_id: non_empty(args.window_id),
        session: non_empty(args.session),
        command: non_empty(args.command),
        exit_status: parse_opt(args.exit_status),
        signal: non_empty(args.signal),
        reason: None,
    };
    let value = serde_json::to_value(payload).ok()?;
    Some(EventEnvelope::new(
        Topic::PaneLifecycle,
        kind,
        non_empty(args.boot_id),
        value,
    ))
}

pub(crate) fn emit_event_to_store(instance_id: &str, state_base: &Path, args: EmitEventArgs) {
    if let Some(envelope) = build_lifecycle_envelope(args) {
        publish_best_effort(instance_id, state_base, envelope);
    }
}

fn current_exe_arg() -> Result<String> {
    let exe = std::env::current_exe()?;
    let exe_str = exe.to_str().ok_or_else(|| anyhow!("exe path not UTF-8"))?;
    Ok(shell_quote(exe_str))
}

pub(crate) fn install_sidebar_hooks(tmux: &TmuxHost) -> Result<()> {
    let exe_arg = current_exe_arg()?;
    let sync_cmd = run_shell_hook(&format!("{exe_arg} _sidebar-sync --window #{{window_id}}"));
    let reflow_cmd = run_shell_hook(&format!(
        "{exe_arg} _sidebar-reflow --window #{{window_id}}"
    ));

    let hooks: &[(&str, &str)] = &[
        ("after-new-window[99]", &sync_cmd),
        ("after-new-session[99]", &sync_cmd),
        ("window-resized[99]", &reflow_cmd),
        ("after-kill-pane[99]", &reflow_cmd),
    ];

    let args = hook_install_args(hooks);
    tmux.cmd().args(&args).run()?;
    Ok(())
}

pub(crate) fn install_event_hooks(tmux: &TmuxHost) -> Result<()> {
    let exe_arg = current_exe_arg()?;
    let dirty_cmd = format!("run-shell -b '{DIRTY_CMD_BODY}'");
    let after_kill_pane_cmd = after_kill_pane_hook_command(&exe_arg);
    let pane_exited_cmd = pane_exited_hook_command(&exe_arg);
    let pane_died_cmd = pane_died_hook_command(&exe_arg);
    let window_unlinked_cmd = window_unlinked_hook_command(&exe_arg);
    let session_closed_cmd = session_closed_hook_command(&exe_arg);

    let hooks: &[(&str, &str)] = &[
        ("after-select-window[98]", &dirty_cmd),
        ("window-pane-changed[98]", &dirty_cmd),
        ("client-session-changed[98]", &dirty_cmd),
        ("after-kill-pane[98]", &after_kill_pane_cmd),
        ("pane-exited[98]", &pane_exited_cmd),
        ("pane-died[98]", &pane_died_cmd),
        ("window-unlinked[98]", &window_unlinked_cmd),
        ("session-closed[98]", &session_closed_cmd),
    ];

    let args = hook_install_args(hooks);
    tmux.cmd().args(&args).run()?;
    Ok(())
}

pub(crate) fn event_hooks_status(tmux: &TmuxHost) -> HookStatus {
    let global = tmux
        .cmd()
        .args(&["show-hooks", "-g"])
        .run_and_capture_stdout()
        .unwrap_or_default();
    let window = tmux
        .cmd()
        .args(&["show-hooks", "-gw"])
        .run_and_capture_stdout()
        .unwrap_or_default();
    parse_event_hooks_status(&format!("{global}\n{window}"))
}

fn parse_event_hooks_status(output: &str) -> HookStatus {
    let missing: Vec<&'static str> = EVENT_HOOK_NAMES
        .iter()
        .copied()
        .filter(|hook| !output.lines().any(|line| line.starts_with(hook)))
        .collect();
    let total = EVENT_HOOK_NAMES.len();
    HookStatus {
        installed: total - missing.len(),
        total,
        missing,
    }
}

fn hook_install_args<'a>(hooks: &[(&'a str, &'a str)]) -> Vec<&'a str> {
    let mut args = Vec::with_capacity(hooks.len() * 5);
    for (index, (hook, command)) in hooks.iter().enumerate() {
        if index > 0 {
            args.push(";");
        }
        args.extend_from_slice(&["set-hook", "-g", hook, command]);
    }
    args
}

fn run_shell_hook(command: &str) -> String {
    format!("run-shell -b {}", tmux_double_quote(command))
}

fn after_kill_pane_hook_command(exe_arg: &str) -> String {
    run_shell_hook(&format!(
        "{emit}; {DIRTY_CMD_BODY}",
        emit = format_emit_cmd(
            exe_arg,
            "pane-killed",
            &[
                ("--pane-id", EmitField::TmuxVar("hook_pane")),
                ("--window-id", EmitField::TmuxVar("hook_window")),
                ("--session", EmitField::TmuxVar("hook_session_name")),
                ("--boot-id", EmitField::Literal("#{start_time}:#{pid}")),
            ],
        )
    ))
}

fn pane_exited_hook_command(exe_arg: &str) -> String {
    run_shell_hook(&format!(
        "{emit}; {DIRTY_CMD_BODY}",
        emit = format_emit_cmd(
            exe_arg,
            "pane-exited",
            &[
                ("--pane-id", EmitField::TmuxVar("hook_pane")),
                ("--window-id", EmitField::TmuxVar("hook_window")),
                ("--boot-id", EmitField::Literal("#{start_time}:#{pid}")),
            ],
        )
    ))
}

fn pane_died_hook_command(exe_arg: &str) -> String {
    run_shell_hook(&format_emit_cmd(
        exe_arg,
        "pane-died",
        &[
            ("--pane-id", EmitField::TmuxVar("pane_id")),
            ("--pane-pid", EmitField::TmuxVar("pane_pid")),
            ("--window-id", EmitField::TmuxVar("window_id")),
            ("--session", EmitField::TmuxVar("session_name")),
            ("--command", EmitField::TmuxVar("pane_current_command")),
            ("--exit-status", EmitField::TmuxVar("pane_dead_status")),
            ("--signal", EmitField::TmuxVar("pane_dead_signal")),
            ("--boot-id", EmitField::Literal("#{start_time}:#{pid}")),
        ],
    ))
}

fn window_unlinked_hook_command(exe_arg: &str) -> String {
    run_shell_hook(&format_emit_cmd(
        exe_arg,
        "window-unlinked",
        &[
            ("--window-id", EmitField::TmuxVar("hook_window")),
            ("--session", EmitField::TmuxVar("hook_session_name")),
            ("--boot-id", EmitField::Literal("#{start_time}:#{pid}")),
        ],
    ))
}

fn session_closed_hook_command(exe_arg: &str) -> String {
    run_shell_hook(&format_emit_cmd(
        exe_arg,
        "session-closed",
        &[
            ("--session", EmitField::TmuxVar("hook_session_name")),
            ("--boot-id", EmitField::Literal("#{start_time}:#{pid}")),
        ],
    ))
}

enum EmitField<'a> {
    TmuxVar(&'a str),
    Literal(&'a str),
}

fn format_emit_cmd(exe_arg: &str, kind: &str, fields: &[(&str, EmitField<'_>)]) -> String {
    let mut parts = vec![
        exe_arg.to_string(),
        "_emit-event".to_string(),
        "--kind".to_string(),
        kind.to_string(),
    ];
    for (flag, field) in fields {
        parts.push((*flag).to_string());
        match field {
            EmitField::TmuxVar(var) => parts.push(format!("#{{?{var},#{{q:{var}}},''}}")),
            EmitField::Literal(lit) => parts.push(format!("'{lit}'")),
        }
    }
    parts.push("2>/dev/null || true".to_string());
    parts.join(" ")
}

fn tmux_double_quote(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(crate) fn remove_sidebar_hooks(tmux: &TmuxHost) {
    for hook in SIDEBAR_HOOK_NAMES {
        let _ = tmux.cmd().args(&["set-hook", "-gu", hook]).run();
    }
}

pub(crate) fn remove_event_hooks(tmux: &TmuxHost) {
    for hook in EVENT_HOOK_NAMES {
        let _ = tmux.cmd().args(&["set-hook", "-gu", hook]).run();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventLog;

    #[test]
    fn run_shell_hook_preserves_shell_quoted_executable() {
        let exe_arg = shell_quote("/tmp/work mux/workmux");
        let command = run_shell_hook(&format!(
            "{exe_arg} _sidebar-reflow --window #{{window_id}}"
        ));

        assert_eq!(
            command,
            "run-shell -b \"'/tmp/work mux/workmux' _sidebar-reflow --window #{window_id}\""
        );
    }

    #[test]
    fn run_shell_hook_escapes_tmux_double_quotes() {
        let command = run_shell_hook("printf \"ok\"");

        assert_eq!(command, "run-shell -b \"printf \\\"ok\\\"\"");
    }

    #[test]
    fn after_kill_pane_event_hook_emits_without_sidebar_reflow() {
        let exe_arg = shell_quote("/tmp/work mux/workmux");
        let command = after_kill_pane_hook_command(&exe_arg);

        assert!(!command.contains("_sidebar-reflow"));
        assert!(command.contains("_emit-event --kind pane-killed"));
        assert!(command.contains("kill -USR1"));
        assert!(!command.contains("_sidebar-reflow-all --exclude"));
        assert!(!command.contains("--pane-id '#{pane_id}'"));
        assert!(!command.contains("--pane-id #{?pane_id,#{q:pane_id},''}"));
        assert!(!command.contains("--pane-pid"));
    }

    #[test]
    fn parse_event_hooks_status_reports_installed_and_missing() {
        let output = "\
after-select-window[98] run-shell -b 'kill -USR1'
window-pane-changed[98] run-shell -b 'kill -USR1'
after-kill-pane[98] run-shell -b 'emit'
after-kill-pane[99] run-shell -b 'reflow'
";
        let status = parse_event_hooks_status(output);
        assert_eq!(status.installed, 3);
        assert_eq!(status.total, 8);
        assert_eq!(
            status.missing,
            vec![
                "client-session-changed[98]",
                "pane-exited[98]",
                "pane-died[98]",
                "window-unlinked[98]",
                "session-closed[98]",
            ]
        );
    }

    #[test]
    fn pane_exited_hook_emits_and_signals_daemon() {
        let command = pane_exited_hook_command("workmux");

        assert!(command.contains("_emit-event --kind pane-exited"));
        assert!(command.contains("--pane-id #{?hook_pane,#{q:hook_pane},''}"));
        assert!(command.contains("--window-id #{?hook_window,#{q:hook_window},''}"));
        assert!(command.contains("--boot-id '#{start_time}:#{pid}'"));
        assert!(command.contains("kill -USR1"));
    }

    #[test]
    fn pane_died_hook_includes_dead_status_and_signal() {
        let command = pane_died_hook_command("workmux");

        assert!(command.contains("_emit-event --kind pane-died"));
        assert!(command.contains("--pane-id #{?pane_id,#{q:pane_id},''}"));
        assert!(command.contains("--pane-pid #{?pane_pid,#{q:pane_pid},''}"));
        assert!(
            command.contains("--command #{?pane_current_command,#{q:pane_current_command},''}")
        );
        assert!(command.contains("--exit-status #{?pane_dead_status,#{q:pane_dead_status},''}"));
        assert!(command.contains("--signal #{?pane_dead_signal,#{q:pane_dead_signal},''}"));
        assert!(command.contains("--boot-id '#{start_time}:#{pid}'"));
    }

    #[test]
    fn emit_event_to_store_treats_empty_and_invalid_fields_as_none() {
        let dir = tempfile::tempdir().unwrap();
        emit_event_to_store(
            "missing-broker-test",
            dir.path(),
            EmitEventArgs {
                kind: "pane-died".to_string(),
                pane_id: Some("".to_string()),
                pane_pid: Some("not-a-pid".to_string()),
                window_id: Some("@2".to_string()),
                session: Some("  ".to_string()),
                command: Some("sh".to_string()),
                exit_status: Some("".to_string()),
                signal: Some("SIGTERM".to_string()),
                boot_id: Some("100:200".to_string()),
            },
        );

        let events = EventLog::new(dir.path(), 1024 * 1024).read_all(Topic::PaneLifecycle);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, "pane-died");
        assert_eq!(events[0].boot_id.as_deref(), Some("100:200"));
        let payload: PaneLifecyclePayload =
            serde_json::from_value(events[0].payload.clone()).unwrap();
        assert_eq!(payload.pane_id, None);
        assert_eq!(payload.pane_pid, None);
        assert_eq!(payload.window_id.as_deref(), Some("@2"));
        assert_eq!(payload.session, None);
        assert_eq!(payload.command.as_deref(), Some("sh"));
        assert_eq!(payload.exit_status, None);
        assert_eq!(payload.signal.as_deref(), Some("SIGTERM"));
    }

    #[test]
    fn install_args_separate_hook_commands() {
        let args = hook_install_args(&[("first", "one"), ("second", "two")]);

        assert_eq!(
            args,
            vec![
                "set-hook", "-g", "first", "one", ";", "set-hook", "-g", "second", "two"
            ]
        );
    }
}
