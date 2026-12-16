//! The detached server: starting it, stopping it, and its own process.

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};

use super::state::{StateDir, WebServerState};
use super::tailscale::{self, SystemTailscale, TailscaleRunner};
use crate::config::Config;

pub const SERVE_COMMAND: &str = "_web-serve";
const READY_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);

/// Where the server is asked to listen.
#[derive(Debug, Clone, Copy)]
pub struct Listen {
    pub port: u16,
    /// `None` serves on localhost only.
    pub tailscale_port: Option<u16>,
}

pub struct Started {
    pub server: WebServerState,
    pub already_running: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    /// The running server was terminated.
    Server,
    /// Only the record of a dead server was left, and it is now gone.
    Stale,
    NotRunning,
}

pub fn running() -> Result<Option<WebServerState>> {
    StateDir::open()?.running()
}

/// Start a detached server, or return the one that already runs.
pub fn start(listen: Listen, config: &Config) -> Result<Started> {
    let dir = StateDir::open()?;
    let _control = dir.control_lock()?;
    if let Some(server) = dir.running()? {
        return Ok(Started {
            server,
            already_running: true,
        });
    }
    if dir.server_is_alive()? {
        bail!("a web server is still starting or stopping; try again");
    }
    remove_stale(&dir, &runner(config))?;
    let child = spawn_server(&dir, listen)?;
    Ok(Started {
        server: await_ready(&dir, child)?,
        already_running: false,
    })
}

pub fn stop(config: &Config) -> Result<Stopped> {
    let dir = StateDir::open()?;
    let _control = dir.control_lock()?;
    if !dir.server_is_alive()? {
        let removed = remove_stale(&dir, &runner(config))?;
        return Ok(if removed {
            Stopped::Stale
        } else {
            Stopped::NotRunning
        });
    }
    let server = dir
        .read()?
        .context("a web server runs but web.json is missing; stop it by hand")?;
    let pid = server.pid;
    let command = process_command(pid)?;
    if !is_server_command(&command) {
        bail!("not signalling process {pid}: it is not a workmux {SERVE_COMMAND} process");
    }
    terminate(pid)?;
    // The server removes its Tailscale route before it lets go of the lock.
    let deadline = Instant::now() + config.web.command_timeout() + READY_TIMEOUT;
    while dir.server_is_alive()? {
        if Instant::now() >= deadline {
            bail!("web server {pid} did not stop");
        }
        std::thread::sleep(POLL);
    }
    dir.remove()?;
    Ok(Stopped::Server)
}

fn runner(config: &Config) -> SystemTailscale {
    SystemTailscale {
        timeout: config.web.command_timeout(),
    }
}

/// Drop what a server that died without cleaning up left behind. The caller
/// holds the control lock and has seen that no server is alive.
fn remove_stale(dir: &StateDir, tailscale: &dyn TailscaleRunner) -> Result<bool> {
    let Some(server) = dir.read()? else {
        return Ok(false);
    };
    if let Some(port) = server.tailscale_port
        && let Err(reason) = tailscale::remove_route(tailscale, port, server.local_port)
    {
        eprintln!("Warning: {reason}");
    }
    dir.remove()?;
    Ok(true)
}

fn spawn_server(dir: &StateDir, listen: Listen) -> Result<Child> {
    let log = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(dir.log_path())
        .context("Failed to open the web server log")?;
    let mut command = Command::new(std::env::current_exe().context("no workmux executable")?);
    command
        .arg(SERVE_COMMAND)
        .args(["--port", &listen.port.to_string()])
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if let Some(port) = listen.tailscale_port {
        command.args(["--ts-port", &port.to_string()]);
    }
    // The server outlives the directory it was started from, which may be a
    // worktree that gets removed.
    if let Some(home) = home::home_dir() {
        command.current_dir(home);
    }
    // It must also outlive the terminal, popup or dashboard that started it.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn().context("Failed to start the web server")
}

fn await_ready(dir: &StateDir, mut child: Child) -> Result<WebServerState> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let failure = loop {
        if let Some(server) = dir.read()?
            && server.ready
            && server.pid == child.id()
        {
            // The dashboard stays around, so it must not collect zombies.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return Ok(server);
        }
        if let Some(status) = child.try_wait()? {
            break format!("exited with {status}");
        }
        if Instant::now() >= deadline {
            // SIGTERM rather than SIGKILL, so it can remove its route.
            terminate(child.id())?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            break format!("was not ready within {}s", READY_TIMEOUT.as_secs());
        }
        std::thread::sleep(POLL);
    };
    let log = std::fs::read_to_string(dir.log_path()).unwrap_or_default();
    Err(anyhow!("the web server {failure}: {}", log.trim()))
}

fn terminate(pid: u32) -> Result<()> {
    let pid = libc::pid_t::try_from(pid).context("invalid process id")?;
    // A pid of 0 or less would signal a whole process group.
    if pid <= 0 {
        bail!("invalid process id");
    }
    if unsafe { libc::kill(pid, libc::SIGTERM) } == -1 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("Failed to stop process {pid}"));
    }
    Ok(())
}

fn process_command(pid: u32) -> Result<String> {
    let output = Command::new("ps")
        .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
        .output()
        .context("Failed to run ps")?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn is_server_command(command: &str) -> bool {
    // The executable path may contain spaces, so it is not split off.
    command.contains(&format!(" {SERVE_COMMAND} --port "))
}

/// Body of `_web-serve`: serve until signalled, recording where.
pub fn serve(config: Config, listen: Listen) -> Result<()> {
    let dir = StateDir::open()?;
    let _alive = dir.server_lock()?;
    let mut signals = super::signals()?;
    let tailscale = runner(&config);
    let panel = super::Panel::listen(config, listen.port)?;
    let mut server = WebServerState {
        pid: std::process::id(),
        local_port: panel.port,
        local_url: panel.local_url.clone(),
        public_url: None,
        tailscale_port: listen.tailscale_port,
        token: panel.app.token.expose().to_string(),
        started_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        ready: false,
        notice: None,
    };
    // Recorded before the route exists, so a server killed here leaves a trace.
    dir.write(&server)?;
    let exposure = listen.tailscale_port.and_then(|ts_port| {
        tailscale::expose(&tailscale, panel.port, ts_port)
            .inspect_err(|reason| {
                server.notice = Some(format!(
                    "Tailscale is unavailable, serving on localhost only: {reason}"
                ));
            })
            .ok()
    });
    server.public_url = exposure.as_ref().map(|e| e.url.clone());
    server.tailscale_port = exposure.as_ref().and(listen.tailscale_port);
    server.ready = true;
    dir.write(&server)?;

    signals.forever().next();
    drop(exposure);
    dir.remove()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_web_serve_process_may_be_signalled() {
        assert!(is_server_command("/usr/bin/workmux _web-serve --port 0"));
        assert!(is_server_command("/My Tools/workmux _web-serve --port 0"));
        assert!(!is_server_command("/usr/bin/workmux web"));
        assert!(!is_server_command("vim _web-serve.rs"));
        assert!(!is_server_command("rg -n _web-serve"));
        assert!(!is_server_command(""));
    }
}
