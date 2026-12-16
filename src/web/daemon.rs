//! The detached server: starting it, stopping it, and its own process.

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};

use super::state::{StateDir, WebServerState, poll};
use super::tailscale::{self, SystemTailscale, TailscaleRunner};
use crate::config::Config;

pub const SERVE_COMMAND: &str = "_web-serve";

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
    // A route that cannot be removed now is reported through the new server,
    // whose record replaces the old one.
    let leftover = dir
        .read()?
        .and_then(|old| release_route(&old, &runner(config)).err());
    dir.remove()?;
    // With Tailscale the server is ready only after three `tailscale` commands,
    // each of which may time out before it falls back to localhost.
    let tailscale_wait = listen
        .tailscale_port
        .map_or(Duration::ZERO, |_| config.web.command_timeout() * 3);
    let wait = config.web.ready_timeout() + tailscale_wait;
    let mut server = spawn_server(&dir, listen)
        .and_then(|child| await_ready(&dir, child, wait, config.web.poll_interval()))
        .map_err(|error| {
            leftover
                .iter()
                .fold(error, |error, warning| error.context(warning.clone()))
        })?;
    if let Some(warning) = leftover {
        server.notice = Some(match server.notice.take() {
            Some(notice) => format!("{warning}. {notice}"),
            None => warning,
        });
        dir.write(&server)?;
    }
    Ok(Started {
        server,
        already_running: false,
    })
}

pub fn stop(config: &Config) -> Result<Stopped> {
    let dir = StateDir::open()?;
    let _control = dir.control_lock()?;
    if !dir.server_is_alive()? {
        return Ok(if remove_stale(&dir, &runner(config))? {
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
    let wait = config.web.command_timeout() * 2 + config.web.ready_timeout();
    poll(wait, config.web.poll_interval(), || {
        Ok((!dir.server_is_alive()?).then_some(()))
    })?
    .with_context(|| format!("web server {pid} did not stop"))?;
    // A record that is still there means the server could not remove its route.
    remove_stale(&dir, &runner(config))?;
    Ok(Stopped::Server)
}

/// Clean up after a dead server, for a caller that is about to serve itself.
pub fn clean_stale(config: &Config) -> Result<()> {
    let dir = StateDir::open()?;
    let _control = dir.control_lock()?;
    if !dir.server_is_alive()? {
        remove_stale(&dir, &runner(config))?;
    }
    Ok(())
}

fn runner(config: &Config) -> SystemTailscale {
    SystemTailscale {
        timeout: config.web.command_timeout(),
    }
}

fn release_route(server: &WebServerState, tailscale: &dyn TailscaleRunner) -> Result<(), String> {
    server.tailscale_port.map_or(Ok(()), |port| {
        tailscale::remove_route(tailscale, port, server.local_port)
    })
}

/// Drop what a server that died without cleaning up left behind; false when
/// there was nothing. The record stays when its route cannot be removed, so a
/// later call can retry. The caller holds the control lock and has seen that no
/// server is alive.
fn remove_stale(dir: &StateDir, tailscale: &dyn TailscaleRunner) -> Result<bool> {
    let Some(server) = dir.read()? else {
        return Ok(false);
    };
    release_route(&server, tailscale).map_err(|reason| anyhow!(reason))?;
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

fn await_ready(
    dir: &StateDir,
    mut child: Child,
    wait: Duration,
    interval: Duration,
) -> Result<WebServerState> {
    let outcome = poll(wait, interval, || {
        if let Some(server) = dir.read()?
            && server.ready
            && server.pid == child.id()
        {
            return Ok(Some(Ok(server)));
        }
        Ok(child
            .try_wait()?
            .map(|status| Err(format!("exited with {status}"))))
    })?;
    if outcome.is_none() {
        // SIGTERM rather than SIGKILL, so it can remove its route.
        terminate(child.id())?;
    }
    // The dashboard stays around, so it must not collect zombies.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    let failure = match outcome {
        Some(Ok(server)) => return Ok(server),
        Some(Err(failure)) => failure,
        None => format!("was not ready within {}s", wait.as_secs()),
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
    let _alive = dir.server_lock(config.web.lock_wait(), config.web.poll_interval())?;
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
    if let Some(exposure) = exposure {
        // The record is kept on failure, so `web stop` can retry.
        exposure.release().map_err(|reason| anyhow!(reason))?;
    }
    dir.remove()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Unreachable;

    impl TailscaleRunner for Unreachable {
        fn run(&self, _args: &[&str]) -> std::io::Result<tailscale::CommandOutput> {
            Err(std::io::ErrorKind::TimedOut.into())
        }
    }

    #[test]
    fn a_record_outlives_a_route_that_cannot_be_removed() {
        let temp = tempfile::tempdir().unwrap();
        let dir = StateDir::at(temp.path().to_path_buf()).unwrap();
        dir.write(&crate::web::state::tests::sample(1)).unwrap();

        let error = remove_stale(&dir, &Unreachable).unwrap_err();

        assert!(
            error
                .to_string()
                .contains("tailscale serve --https=8443 off")
        );
        assert!(dir.read().unwrap().is_some());
    }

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
