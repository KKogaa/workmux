use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::marker::PhantomData;
use std::path::PathBuf;

use anyhow::{Context, Result};
use nix::fcntl::{Flock, FlockArg};
use serde::{Serialize, de::DeserializeOwned};

use crate::util::write_atomic_durable;

pub struct RecordStore<T> {
    path: PathBuf,
    kept_secs: u64,
    _marker: PhantomData<fn() -> T>,
}

impl<T: Clone + Serialize + DeserializeOwned> RecordStore<T> {
    pub fn new(path: PathBuf, kept_secs: u64) -> Self {
        Self {
            path,
            kept_secs,
            _marker: PhantomData,
        }
    }

    pub fn load(&self) -> Result<Vec<T>> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error).with_context(|| self.unreadable()),
        };
        serde_json::from_str(&text).with_context(|| self.unreadable())
    }

    pub fn record(
        &self,
        mut found: Vec<T>,
        now: u64,
        is_same: impl Fn(&T, &T) -> bool,
        seen_at: impl Fn(&T) -> u64,
    ) -> Result<Vec<T>> {
        if found.is_empty() {
            return Ok(found);
        }
        self.update(|known| {
            found.retain(|item| !known.iter().any(|old| is_same(old, item)));
            if found.is_empty() {
                return Ok((false, found));
            }
            known.retain(|item| now.saturating_sub(seen_at(item)) <= self.kept_secs);
            known.extend(found.iter().cloned());
            Ok((true, found))
        })
    }

    pub fn update<R>(&self, change: impl FnOnce(&mut Vec<T>) -> Result<(bool, R)>) -> Result<R> {
        let _lock = self.lock()?;
        let mut known = self.load()?;
        let (changed, result) = change(&mut known)?;
        if changed {
            write_atomic_durable(&self.path, &serde_json::to_vec(&known)?)?;
        }
        Ok(result)
    }

    fn unreadable(&self) -> String {
        format!("Failed to read {}", self.path.display())
    }

    fn lock(&self) -> Result<Flock<File>> {
        let path = self.lock_path();
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .with_context(|| format!("Failed to open {}", path.display()))?;
        Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_, errno)| errno)
            .with_context(|| format!("Failed to lock {}", path.display()))
    }

    fn lock_path(&self) -> PathBuf {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        self.path.with_file_name(format!("{name}.lock"))
    }
}
