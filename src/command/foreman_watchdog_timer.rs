use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::Config;
use crate::util::write_atomic_durable;
use crate::xdg;

pub(crate) const SERVICE_UNIT: &str = "workmux-watchdog.service";
pub(crate) const TIMER_UNIT: &str = "workmux-watchdog.timer";

#[derive(Debug, Clone, PartialEq, Eq)]
struct CmdResult {
    success: bool,
    stdout: String,
    stderr: String,
}

struct TimerDeps<'a> {
    is_linux: bool,
    run_systemctl: &'a dyn Fn(&[&str]) -> Result<CmdResult>,
    run_loginctl: &'a dyn Fn(&[&str]) -> Result<CmdResult>,
    exe_path: &'a Path,
    path_env: &'a str,
    user: &'a str,
    interval_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InstallReport {
    already_installed: bool,
    rewrote_units: bool,
    next_run: Option<String>,
    linger_warning: Option<String>,
}

impl InstallReport {
    fn format(&self) -> String {
        let mut lines = Vec::new();
        if self.already_installed {
            lines.push(format!("already installed ({TIMER_UNIT})"));
        } else if self.rewrote_units {
            lines.push(format!("installed {TIMER_UNIT} and {SERVICE_UNIT}"));
        } else {
            lines.push(format!("enabled {TIMER_UNIT}"));
        }
        if let Some(next) = &self.next_run {
            lines.push(format!("next run: {next}"));
        }
        if let Some(warning) = &self.linger_warning {
            lines.push(warning.clone());
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StatusReport {
    installed: bool,
    enabled: String,
    last_run: String,
    next_run: String,
    last_result: String,
    linger: String,
}

impl StatusReport {
    fn format(&self) -> String {
        let installed = if self.installed { "yes" } else { "no" };
        format!(
            "installed: {installed}\nenabled: {}\nlast run: {}\nnext run: {}\nlast result: {}\nlinger: {}",
            self.enabled, self.last_run, self.next_run, self.last_result, self.linger
        )
    }
}

pub fn install() -> Result<()> {
    let config = Config::load(None)?;
    let units_dir = xdg::systemd_user_dir()?;
    let exe_path = std::env::current_exe().context("Failed to locate the workmux binary")?;
    let path_env = std::env::var("PATH").unwrap_or_default();
    let user = current_user();
    let deps = real_deps(
        &exe_path,
        &path_env,
        &user,
        config.foreman.watchdog_interval_secs(),
    );
    let report = install_with(&units_dir, &deps)?;
    println!("{}", report.format());
    Ok(())
}

pub fn uninstall() -> Result<()> {
    let units_dir = xdg::systemd_user_dir()?;
    let exe_path = std::env::current_exe().context("Failed to locate the workmux binary")?;
    let path_env = std::env::var("PATH").unwrap_or_default();
    let user = current_user();
    let deps = real_deps(&exe_path, &path_env, &user, 0);
    let message = uninstall_with(&units_dir, &deps)?;
    println!("{message}");
    Ok(())
}

pub fn status() -> Result<()> {
    let units_dir = xdg::systemd_user_dir()?;
    let exe_path = std::env::current_exe().context("Failed to locate the workmux binary")?;
    let path_env = std::env::var("PATH").unwrap_or_default();
    let user = current_user();
    let deps = real_deps(&exe_path, &path_env, &user, 0);
    let report = status_with(&units_dir, &deps)?;
    println!("{}", report.format());
    Ok(())
}

fn real_deps<'a>(
    exe_path: &'a Path,
    path_env: &'a str,
    user: &'a str,
    interval_secs: u64,
) -> TimerDeps<'a> {
    TimerDeps {
        is_linux: cfg!(target_os = "linux"),
        run_systemctl: &|args| run_command_capture("systemctl", args),
        run_loginctl: &|args| run_command_capture("loginctl", args),
        exe_path,
        path_env,
        user,
        interval_secs,
    }
}

fn current_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_default()
}

fn run_command_capture(program: &str, args: &[&str]) -> Result<CmdResult> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("Failed to run {program}"))?;
    Ok(CmdResult {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

fn ensure_supported(deps: &TimerDeps<'_>) -> Result<()> {
    if !deps.is_linux {
        bail!(
            "systemd user timers are not supported on this platform.\n{}",
            cron_hint(deps.exe_path, deps.path_env, deps.interval_secs)
        );
    }
    match (deps.run_systemctl)(&["--user", "show-environment"]) {
        Ok(res) if res.success => Ok(()),
        Ok(res) => {
            let detail = res.stderr.trim();
            let reason = if detail.is_empty() {
                "systemd user session is not available".to_string()
            } else {
                format!("systemd user session is not available: {detail}")
            };
            bail!(
                "{reason}.\n{}",
                cron_hint(deps.exe_path, deps.path_env, deps.interval_secs)
            );
        }
        Err(err) => bail!(
            "systemctl is not available ({err:#}).\n{}",
            cron_hint(deps.exe_path, deps.path_env, deps.interval_secs)
        ),
    }
}

fn cron_hint(exe_path: &Path, path_env: &str, interval_secs: u64) -> String {
    let minutes = if interval_secs == 0 {
        5
    } else {
        (interval_secs / 60).max(1)
    };
    let schedule = if minutes < 60 && 60 % minutes == 0 {
        format!("*/{minutes} * * * *")
    } else {
        "*/5 * * * *".to_string()
    };
    format!(
        "Run `workmux foreman watchdog` from cron instead, for example:\n  {schedule} PATH={path_env} {} foreman watchdog",
        exe_path.display()
    )
}

fn format_interval(secs: u64) -> String {
    if secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else if secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

fn escape_systemd_value(value: &str) -> String {
    value
        .replace('%', "%%")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn format_systemd_exec_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let needs_quotes = raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | '\'' | '$' | ';'));
    let escaped = escape_systemd_value(&raw);
    if needs_quotes {
        format!("\"{escaped}\"")
    } else {
        escaped
    }
}

fn render_service_unit(exe_path: &Path, path_env: &str) -> String {
    let env_path = escape_systemd_value(path_env);
    let exec_path = format_systemd_exec_path(exe_path);
    format!(
        "[Unit]\n\
         Description=Workmux foreman watchdog\n\
         \n\
         [Service]\n\
         Type=oneshot\n\
         Environment=\"PATH={env_path}\"\n\
         ExecStart={exec_path} foreman watchdog\n"
    )
}

fn render_timer_unit(interval_secs: u64) -> String {
    let label = format_interval(interval_secs);
    let schedule = if interval_secs.is_multiple_of(60) {
        let minutes = interval_secs / 60;
        if (1..60).contains(&minutes) && 60 % minutes == 0 {
            format!("OnCalendar=*:0/{minutes}\nPersistent=true")
        } else {
            format!("OnBootSec={label}\nOnUnitActiveSec={label}")
        }
    } else {
        format!("OnBootSec={label}\nOnUnitActiveSec={label}")
    };
    format!(
        "[Unit]\n\
         Description=Run workmux foreman watchdog every {label}\n\
         \n\
         [Timer]\n\
         {schedule}\n\
         \n\
         [Install]\n\
         WantedBy=timers.target\n"
    )
}

fn read_existing(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Failed to read {}", path.display())),
    }
}

fn run_systemctl_checked(deps: &TimerDeps<'_>, args: &[&str]) -> Result<CmdResult> {
    let res = (deps.run_systemctl)(args)?;
    if !res.success {
        let detail = res.stderr.trim();
        let suffix = if detail.is_empty() {
            String::new()
        } else {
            format!(": {detail}")
        };
        bail!("systemctl {} failed{suffix}", args.join(" "));
    }
    Ok(res)
}

fn parse_key_values(output: &str) -> HashMap<String, String> {
    output
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect()
}

fn pick_next_run(props: &HashMap<String, String>) -> Option<String> {
    for key in ["NextElapseUSecRealtime", "NextElapseUSecMonotonic"] {
        if let Some(val) = props.get(key)
            && !val.is_empty()
            && val != "0"
            && val != "n/a"
            && val != "infinity"
        {
            return Some(val.clone());
        }
    }
    None
}

fn check_linger(deps: &TimerDeps<'_>) -> Option<bool> {
    if deps.user.is_empty() {
        return None;
    }
    let res = (deps.run_loginctl)(&["show-user", deps.user, "-p", "Linger"]).ok()?;
    if !res.success {
        return None;
    }
    let props = parse_key_values(&res.stdout);
    match props.get("Linger").map(String::as_str) {
        Some("yes") => Some(true),
        Some("no") => Some(false),
        _ => None,
    }
}

fn linger_warning(deps: &TimerDeps<'_>) -> Option<String> {
    if check_linger(deps) == Some(false) {
        Some(format!(
            "warning: linger is disabled for {}; the timer won't run after a reboot until you log in.\nRun: loginctl enable-linger {}",
            deps.user, deps.user
        ))
    } else {
        None
    }
}

fn install_with(units_dir: &Path, deps: &TimerDeps<'_>) -> Result<InstallReport> {
    ensure_supported(deps)?;

    let service_path = units_dir.join(SERVICE_UNIT);
    let timer_path = units_dir.join(TIMER_UNIT);
    let service_content = render_service_unit(deps.exe_path, deps.path_env);
    let timer_content = render_timer_unit(deps.interval_secs);

    let service_changed =
        read_existing(&service_path)?.as_deref() != Some(service_content.as_str());
    let timer_changed = read_existing(&timer_path)?.as_deref() != Some(timer_content.as_str());
    let rewrote_units = service_changed || timer_changed;

    let mut already_installed = false;
    if rewrote_units {
        fs::create_dir_all(units_dir)
            .with_context(|| format!("Failed to create {}", units_dir.display()))?;
        if service_changed {
            write_atomic_durable(&service_path, service_content.as_bytes())?;
        }
        if timer_changed {
            write_atomic_durable(&timer_path, timer_content.as_bytes())?;
        }
        run_systemctl_checked(deps, &["--user", "daemon-reload"])?;
        if timer_changed {
            run_systemctl_checked(deps, &["--user", "enable", TIMER_UNIT])?;
            run_systemctl_checked(deps, &["--user", "restart", TIMER_UNIT])?;
        } else {
            run_systemctl_checked(deps, &["--user", "enable", "--now", TIMER_UNIT])?;
        }
    } else {
        let state = (deps.run_systemctl)(&[
            "--user",
            "show",
            TIMER_UNIT,
            "-p",
            "UnitFileState",
            "-p",
            "ActiveState",
        ])?;
        let props = if state.success {
            parse_key_values(&state.stdout)
        } else {
            HashMap::new()
        };
        let is_enabled = props.get("UnitFileState").map(String::as_str) == Some("enabled");
        let is_active = props.get("ActiveState").map(String::as_str) == Some("active");
        if is_enabled && is_active {
            already_installed = true;
        } else {
            run_systemctl_checked(deps, &["--user", "enable", "--now", TIMER_UNIT])?;
        }
    }

    let next_run = (deps.run_systemctl)(&[
        "--user",
        "show",
        TIMER_UNIT,
        "-p",
        "NextElapseUSecRealtime",
        "-p",
        "NextElapseUSecMonotonic",
    ])
    .ok()
    .filter(|res| res.success)
    .and_then(|res| pick_next_run(&parse_key_values(&res.stdout)));

    Ok(InstallReport {
        already_installed,
        rewrote_units,
        next_run,
        linger_warning: linger_warning(deps),
    })
}

fn uninstall_with(units_dir: &Path, deps: &TimerDeps<'_>) -> Result<String> {
    ensure_supported(deps)?;

    let _ = (deps.run_systemctl)(&["--user", "disable", "--now", TIMER_UNIT]);

    let mut removed_any = false;
    for unit in [TIMER_UNIT, SERVICE_UNIT] {
        let path = units_dir.join(unit);
        match fs::remove_file(&path) {
            Ok(()) => removed_any = true,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("Failed to remove {}", path.display()));
            }
        }
    }

    if removed_any {
        run_systemctl_checked(deps, &["--user", "daemon-reload"])?;
        Ok(format!("uninstalled {TIMER_UNIT} and {SERVICE_UNIT}"))
    } else {
        Ok(format!("{TIMER_UNIT} is not installed"))
    }
}

fn status_with(units_dir: &Path, deps: &TimerDeps<'_>) -> Result<StatusReport> {
    ensure_supported(deps)?;

    let installed = units_dir.join(SERVICE_UNIT).exists() && units_dir.join(TIMER_UNIT).exists();

    let timer_props = (deps.run_systemctl)(&[
        "--user",
        "show",
        TIMER_UNIT,
        "-p",
        "UnitFileState",
        "-p",
        "ActiveState",
        "-p",
        "LastTriggerUSec",
        "-p",
        "NextElapseUSecRealtime",
        "-p",
        "NextElapseUSecMonotonic",
    ])
    .ok()
    .filter(|res| res.success)
    .map(|res| parse_key_values(&res.stdout))
    .unwrap_or_default();

    let service_props = (deps.run_systemctl)(&["--user", "show", SERVICE_UNIT, "-p", "Result"])
        .ok()
        .filter(|res| res.success)
        .map(|res| parse_key_values(&res.stdout))
        .unwrap_or_default();

    let enabled = timer_props
        .get("UnitFileState")
        .filter(|v| !v.is_empty())
        .cloned()
        .unwrap_or_else(|| "not-found".to_string());

    let last_run = timer_props
        .get("LastTriggerUSec")
        .filter(|v| !v.is_empty() && *v != "0" && *v != "n/a")
        .cloned()
        .unwrap_or_else(|| "never".to_string());

    let next_run = pick_next_run(&timer_props).unwrap_or_else(|| "none".to_string());

    let last_result = if last_run == "never" {
        "none".to_string()
    } else {
        match service_props.get("Result").map(String::as_str) {
            Some(res) if !res.is_empty() => res.to_string(),
            _ => "unknown".to_string(),
        }
    };

    let linger = match check_linger(deps) {
        Some(true) => "yes".to_string(),
        Some(false) => "no".to_string(),
        None => "unknown".to_string(),
    };

    Ok(StatusReport {
        installed,
        enabled,
        last_run,
        next_run,
        last_result,
        linger,
    })
}

#[cfg(test)]
#[path = "foreman_watchdog_timer_tests.rs"]
mod tests;
