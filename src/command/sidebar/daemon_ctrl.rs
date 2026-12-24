use anyhow::{Result, anyhow};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::Duration;

use super::daemon;
use super::host::SidebarHost;
use super::tmux::hooks::{HookStatus, event_hooks_status, install_event_hooks, remove_event_hooks};

const DYING_DAEMON_LOCK_TIMEOUT: Duration = Duration::from_secs(1);
const DAEMON_START_TIMEOUT: Duration = Duration::from_secs(4);
const DAEMON_POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrokerSocketState {
    Listening,
    Stale,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DaemonStatus {
    pub pid: Option<u32>,
    pub pid_alive: bool,
    pub broker_socket: PathBuf,
    pub broker_state: BrokerSocketState,
    pub hooks: Option<HookStatus>,
    pub sidebar_active: bool,
}

fn require_broker_enabled() -> bool {
    crate::config::Config::load(None)
        .map(|cfg| cfg.events.broker)
        .unwrap_or(true)
}

fn ensure_hooks_on_tmux(host: &SidebarHost) -> Result<()> {
    if let SidebarHost::Tmux(tmux) = host {
        install_event_hooks(tmux)?;
    }
    Ok(())
}

fn daemon_listening(sidebar_sock: &Path) -> bool {
    UnixStream::connect(sidebar_sock).is_ok()
}

pub(super) fn ensure_daemon_running(host: &SidebarHost) -> Result<PathBuf> {
    let instance_id = host.instance_id();
    let sock_path = daemon::socket_path(&instance_id);
    crate::xdg::ensure_runtime_dir()?;

    let require_broker = require_broker_enabled();
    let healthy =
        || daemon_listening(&sock_path) && (!require_broker || crate::events::ping(&instance_id));
    if healthy() {
        ensure_hooks_on_tmux(host)?;
        return Ok(sock_path);
    }

    let _spawn = super::session_state::lock_spawn(&instance_id)?;
    if healthy() {
        ensure_hooks_on_tmux(host)?;
        return Ok(sock_path);
    }

    let released = wait_for_lock_release(&instance_id, DYING_DAEMON_LOCK_TIMEOUT)?;
    if daemon_listening(&sock_path) {
        ensure_hooks_on_tmux(host)?;
        return Ok(sock_path);
    }
    if !released {
        return Err(broker_unreachable());
    }

    let _ = std::fs::remove_file(&sock_path);
    let _ = std::fs::remove_file(crate::events::socket_path(&instance_id));
    let mut child = spawn_daemon(host)?;
    wait_for_daemon(
        &sock_path,
        &instance_id,
        require_broker,
        &mut child,
        DAEMON_START_TIMEOUT,
    )?;
    if !daemon_listening(&sock_path) {
        return Err(anyhow!("Sidebar daemon failed to start"));
    }
    ensure_hooks_on_tmux(host)?;
    Ok(sock_path)
}

pub(super) fn ensure_broker_reachable(host: &SidebarHost) -> Result<()> {
    let instance_id = host.instance_id();
    if require_broker_enabled() && !crate::events::ping(&instance_id) {
        return Err(broker_unreachable());
    }
    Ok(())
}

fn broker_unreachable() -> anyhow::Error {
    anyhow!(
        "Daemon is running but event broker socket is unreachable; run `workmux daemon off` then `workmux daemon on`"
    )
}

fn spawn_daemon(host: &SidebarHost) -> Result<Child> {
    let exe = std::env::current_exe()?;
    let mut command = std::process::Command::new(exe);
    command
        .arg("_sidebar-daemon")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    host.daemon_command(&mut command);
    Ok(command.spawn()?)
}

fn poll_until(timeout: Duration, mut check: impl FnMut() -> Result<bool>) -> Result<bool> {
    let attempts = (timeout.as_millis() / DAEMON_POLL_INTERVAL.as_millis()).max(1) as usize;
    for attempt in 0..attempts {
        if check()? {
            return Ok(true);
        }
        if attempt + 1 < attempts {
            std::thread::sleep(DAEMON_POLL_INTERVAL);
        }
    }
    Ok(false)
}

fn wait_for_daemon(
    sidebar_sock: &Path,
    instance_id: &str,
    require_broker: bool,
    child: &mut Child,
    timeout: Duration,
) -> Result<()> {
    poll_until(timeout, || {
        let ready =
            daemon_listening(sidebar_sock) && (!require_broker || crate::events::ping(instance_id));
        Ok(ready || child.try_wait()?.is_some())
    })?;
    Ok(())
}

fn process_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn send_sigterm(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-TERM", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn wait_for_lock_release(instance_id: &str, timeout: Duration) -> Result<bool> {
    poll_until(timeout, || {
        let Some(lock) = super::session_state::try_lock_daemon(instance_id)? else {
            return Ok(false);
        };
        drop(lock);
        Ok(true)
    })
}

pub(super) fn is_sidebar_active(host: &SidebarHost) -> bool {
    match host {
        SidebarHost::Tmux(tmux) => !matches!(
            super::tmux::current_scope(tmux),
            super::tmux::SidebarScope::Off
        ),
        SidebarHost::Zellij { .. } | SidebarHost::Rex(_) => {
            super::session_state::read(&host.instance_id())
                .map(|state| state.is_active())
                .unwrap_or(false)
        }
    }
}

pub(super) fn stop_daemon(host: &SidebarHost, timeout: Duration) -> Result<bool> {
    let instance_id = host.instance_id();
    let store = host.store();
    let mut signaled = false;
    if let Some(pid) = store.daemon_pid()
        && process_alive(&pid)
    {
        signaled = send_sigterm(&pid);
    }

    let released = wait_for_lock_release(&instance_id, timeout)?;
    if !released {
        return Err(anyhow!(
            "Timed out waiting for daemon to exit and release lock"
        ));
    }

    if let SidebarHost::Tmux(tmux) = host {
        remove_event_hooks(tmux);
    }
    let _ = std::fs::remove_file(crate::events::socket_path(&instance_id));
    let _ = std::fs::remove_file(daemon::socket_path(&instance_id));
    store.clear_daemon_pid();
    Ok(signaled)
}

pub(super) fn daemon_status(host: &SidebarHost) -> DaemonStatus {
    let instance_id = host.instance_id();
    let pid_str = host.store().daemon_pid();
    let pid = pid_str.as_deref().and_then(|s| s.parse::<u32>().ok());
    let pid_alive = pid_str.as_deref().is_some_and(process_alive);
    let broker_socket = crate::events::socket_path(&instance_id);
    let broker_state = if crate::events::ping(&instance_id) {
        BrokerSocketState::Listening
    } else if broker_socket.exists() {
        BrokerSocketState::Stale
    } else {
        BrokerSocketState::Missing
    };
    let hooks = match host {
        SidebarHost::Tmux(tmux) => Some(event_hooks_status(tmux)),
        SidebarHost::Zellij { .. } | SidebarHost::Rex(_) => None,
    };
    let sidebar_active = is_sidebar_active(host);
    DaemonStatus {
        pid,
        pid_alive,
        broker_socket,
        broker_state,
        hooks,
        sidebar_active,
    }
}

pub(super) fn kill_daemon(host: &SidebarHost) {
    let store = host.store();
    if let Some(pid) = store.daemon_pid() {
        let _ = send_sigterm(&pid);
    }
    store.clear_daemon_pid();
}

fn signal_pid(pid: &str) {
    let _ = std::process::Command::new("kill")
        .args(["-USR1", pid])
        .stderr(std::process::Stdio::null())
        .status();
}

pub(super) fn signal_daemon(host: &SidebarHost) {
    if let Some(pid) = host.store().daemon_pid() {
        signal_pid(&pid);
    }
}
