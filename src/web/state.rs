//! The record of the detached web server, and the locks around it.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use nix::errno::Errno;
use nix::fcntl::{Flock, FlockArg};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
pub struct WebServerState {
    pub pid: u32,
    pub local_port: u16,
    pub local_url: String,
    pub public_url: Option<String>,
    /// The port of the `tailscale serve` route this server set up.
    pub tailscale_port: Option<u16>,
    pub token: String,
    pub started_at: u64,
    pub ready: bool,
    /// Why the server is on localhost only, when Tailscale was wanted.
    pub notice: Option<String>,
}

impl WebServerState {
    pub fn url(&self) -> &str {
        self.public_url.as_deref().unwrap_or(&self.local_url)
    }

    pub fn pairing_url(&self) -> String {
        format!("{}/auth?token={}", self.url(), self.token)
    }

    pub fn mode(&self) -> &'static str {
        if self.public_url.is_some() {
            "tailscale"
        } else {
            "localhost"
        }
    }
}

impl fmt::Debug for WebServerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebServerState")
            .field("pid", &self.pid)
            .field("url", &self.url())
            .field("ready", &self.ready)
            .finish_non_exhaustive()
    }
}

/// The directory holding `web.json` and its locks.
#[derive(Clone)]
pub struct StateDir(PathBuf);

impl StateDir {
    pub fn open() -> Result<Self> {
        Self::at(crate::xdg::state_dir()?)
    }

    pub fn at(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
        Ok(Self(dir))
    }

    pub fn log_path(&self) -> PathBuf {
        self.0.join("web-serve.log")
    }

    fn state_path(&self) -> PathBuf {
        self.0.join("web.json")
    }

    /// Held while the server is started or stopped, so only one caller does it.
    pub fn control_lock(&self) -> Result<Flock<File>> {
        let file = private_file(&self.0.join("web.lock"))?;
        Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_, errno)| errno)
            .context("Failed to lock web.lock")
    }

    /// Held by the server for as long as it runs.
    pub fn server_lock(&self, wait: Duration, interval: Duration) -> Result<Flock<File>> {
        poll(wait, interval, || {
            self.try_server_lock(FlockArg::LockExclusiveNonblock)
        })?
        .context("another web server is already running")
    }

    /// Probing takes the lock shared, so two probes do not see each other.
    pub fn server_is_alive(&self) -> Result<bool> {
        Ok(self
            .try_server_lock(FlockArg::LockSharedNonblock)?
            .is_none())
    }

    fn try_server_lock(&self, kind: FlockArg) -> Result<Option<Flock<File>>> {
        let file = private_file(&self.0.join("web-serve.lock"))?;
        match Flock::lock(file, kind) {
            Ok(lock) => Ok(Some(lock)),
            Err((_, Errno::EWOULDBLOCK)) => Ok(None),
            Err((_, errno)) => Err(errno).context("Failed to lock web-serve.lock"),
        }
    }

    /// The recorded server, whether or not it still runs.
    pub fn read(&self) -> Result<Option<WebServerState>> {
        let path = self.state_path();
        let content = match fs::read(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| format!("Failed to read {}", path.display()));
            }
        };
        match serde_json::from_slice(&content) {
            Ok(state) => Ok(Some(state)),
            Err(error) => {
                tracing::warn!(%error, "web: ignoring an unreadable web.json");
                Ok(None)
            }
        }
    }

    /// The server that is running and accepting connections.
    pub fn running(&self) -> Result<Option<WebServerState>> {
        if !self.server_is_alive()? {
            return Ok(None);
        }
        Ok(self.read()?.filter(|state| state.ready))
    }

    pub fn write(&self, state: &WebServerState) -> Result<()> {
        let path = self.state_path();
        crate::util::write_atomic(&path, &serde_json::to_vec_pretty(state)?)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("Failed to protect {}", path.display()))
    }

    pub fn remove(&self) -> Result<()> {
        match fs::remove_file(self.state_path()) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(error).context("Failed to remove web.json")
            }
            _ => Ok(()),
        }
    }
}

/// Ask until the probe finds something, or `wait` has passed.
pub(super) fn poll<T>(
    wait: Duration,
    interval: Duration,
    mut probe: impl FnMut() -> Result<Option<T>>,
) -> Result<Option<T>> {
    let deadline = Instant::now() + wait;
    std::iter::repeat_with(&mut probe)
        .inspect(|found| {
            if matches!(found, Ok(None)) {
                std::thread::sleep(interval);
            }
        })
        .take_while(|found| !matches!(found, Ok(None)) || Instant::now() < deadline)
        .find_map(Result::transpose)
        .transpose()
}

fn private_file(path: &Path) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn sample(pid: u32) -> WebServerState {
        WebServerState {
            pid,
            local_port: 4000,
            local_url: "http://127.0.0.1:4000".to_string(),
            public_url: Some("https://box.tail0.ts.net:8443".to_string()),
            tailscale_port: Some(8443),
            token: "s3cret-token".to_string(),
            started_at: 100,
            ready: true,
            notice: None,
        }
    }

    fn state_dir() -> (tempfile::TempDir, StateDir) {
        let temp = tempfile::tempdir().unwrap();
        let dir = StateDir::at(temp.path().join("workmux")).unwrap();
        (temp, dir)
    }

    #[test]
    fn the_record_is_readable_by_its_owner_only() {
        let (_temp, dir) = state_dir();

        dir.write(&sample(1)).unwrap();
        dir.write(&sample(2)).unwrap();

        let mode = fs::metadata(dir.state_path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(dir.read().unwrap().unwrap().pid, 2);
    }

    #[test]
    fn a_record_counts_as_running_only_while_the_server_lock_is_held() {
        let (_temp, dir) = state_dir();
        dir.write(&sample(1)).unwrap();
        assert!(dir.running().unwrap().is_none());

        let lock = dir.server_lock(Duration::ZERO, Duration::ZERO).unwrap();
        assert!(dir.running().unwrap().is_some());

        dir.write(&WebServerState {
            ready: false,
            ..sample(1)
        })
        .unwrap();
        assert!(dir.running().unwrap().is_none());
        drop(lock);
        assert!(!dir.server_is_alive().unwrap());
    }

    #[test]
    fn debug_output_hides_the_token() {
        assert!(!format!("{:?}", sample(1)).contains("s3cret-token"));
    }
}
