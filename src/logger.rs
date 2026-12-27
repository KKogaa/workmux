use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use nix::fcntl::{Flock, FlockArg};
use tracing_subscriber::prelude::*;
use tracing_subscriber::{EnvFilter, fmt};

use crate::sandbox::guest::is_sandbox_guest;

const DEFAULT_LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
const DEFAULT_LOG_MAX_BACKUPS: usize = 3;
const DEFAULT_ROTATION: RotationConfig = RotationConfig {
    max_bytes: DEFAULT_LOG_MAX_BYTES,
    max_backups: DEFAULT_LOG_MAX_BACKUPS,
};

static INIT: OnceLock<()> = OnceLock::new();

#[derive(Clone, Copy, Debug)]
struct RotationConfig {
    max_bytes: u64,
    max_backups: usize,
}

pub fn init() -> Result<()> {
    if INIT.get().is_some() {
        return Ok(());
    }

    if is_sandbox_guest() {
        let _ = INIT.set(());
        return Ok(());
    }

    init_inner()?;
    let _ = INIT.set(());
    Ok(())
}

fn init_inner() -> Result<()> {
    let log_path = determine_log_path()?;
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create log directory at {}", parent.display()))?;
    }

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    tracing_subscriber::registry()
        .with(env_filter)
        .with(
            fmt::layer()
                .with_writer(RotatingLogMakeWriter::new(log_path, DEFAULT_ROTATION))
                .with_ansi(false)
                .with_target(false),
        )
        .try_init()
        .context("Failed to initialize tracing subscriber")?;

    Ok(())
}

pub fn record_deferred_cleanup_failure(
    handle: &str,
    worktree_path: &Path,
    error: &anyhow::Error,
) -> Result<()> {
    let log_path = determine_log_path()?;
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create log directory at {}", parent.display()))?;
    }
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let cause = format!("{error:#}").replace(['\r', '\n'], " ");
    let mut record = Vec::new();
    write_deferred_cleanup_record(&mut record, timestamp, handle, worktree_path, &cause)?;
    append_record(&log_path, DEFAULT_ROTATION, &record, true)
        .with_context(|| format!("Failed to write log file at {}", log_path.display()))
}

#[derive(Clone, Debug)]
struct RotatingLogMakeWriter {
    log_path: PathBuf,
    config: RotationConfig,
}

impl RotatingLogMakeWriter {
    fn new(log_path: PathBuf, config: RotationConfig) -> Self {
        Self { log_path, config }
    }
}

impl<'a> fmt::MakeWriter<'a> for RotatingLogMakeWriter {
    type Writer = BufferedLogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        BufferedLogWriter {
            log_path: self.log_path.clone(),
            config: self.config,
            buf: Vec::new(),
        }
    }
}

struct BufferedLogWriter {
    log_path: PathBuf,
    config: RotationConfig,
    buf: Vec<u8>,
}

impl Write for BufferedLogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let result = append_record(&self.log_path, self.config, &self.buf, false);
        self.buf.clear();
        result
    }
}

impl Drop for BufferedLogWriter {
    fn drop(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let _ = append_record(&self.log_path, self.config, &self.buf, false);
    }
}

fn append_record(
    log_path: &Path,
    config: RotationConfig,
    record: &[u8],
    sync_data: bool,
) -> std::io::Result<()> {
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let _lock = lock_log(log_path)?;
    let current_len = fs::metadata(log_path).map(|m| m.len()).unwrap_or(0);
    if should_rotate(current_len, record.len() as u64, config.max_bytes) {
        rotate_locked(log_path, current_len, config)?;
    }

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)?;
    file.write_all(record)?;
    if sync_data {
        file.sync_data()?;
    }
    Ok(())
}

fn lock_log(log_path: &Path) -> std::io::Result<Flock<File>> {
    let lock_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(lock_path_for(log_path))?;
    Flock::lock(lock_file, FlockArg::LockExclusive)
        .map_err(|(_file, errno)| std::io::Error::from_raw_os_error(errno as i32))
}

fn lock_path_for(log_path: &Path) -> PathBuf {
    let mut os = log_path.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

fn backup_path(log_path: &Path, index: usize) -> PathBuf {
    let mut os = log_path.as_os_str().to_os_string();
    os.push(format!(".{index}"));
    PathBuf::from(os)
}

fn should_rotate(current_len: u64, incoming_len: u64, max_bytes: u64) -> bool {
    current_len > 0 && current_len.saturating_add(incoming_len) > max_bytes
}

fn rotate_locked(log_path: &Path, current_len: u64, config: RotationConfig) -> std::io::Result<()> {
    if config.max_backups == 0 {
        return remove_if_exists(log_path);
    }

    for index in (1..config.max_backups).rev() {
        let src = backup_path(log_path, index);
        if src.exists() {
            fs::rename(&src, backup_path(log_path, index + 1))?;
        }
    }

    let first_backup = backup_path(log_path, 1);
    if current_len > config.max_bytes {
        write_trimmed_tail(log_path, &first_backup, current_len, config.max_bytes)?;
        remove_if_exists(log_path)?;
    } else if log_path.exists() {
        fs::rename(log_path, &first_backup)?;
    }
    Ok(())
}

fn write_trimmed_tail(
    source_path: &Path,
    dest_path: &Path,
    current_len: u64,
    max_bytes: u64,
) -> std::io::Result<()> {
    let mut source = File::open(source_path)?;
    let start_offset = current_len.saturating_sub(max_bytes);
    source.seek(SeekFrom::Start(start_offset))?;

    let mut tail = Vec::with_capacity(max_bytes.min(current_len) as usize);
    source.read_to_end(&mut tail)?;

    let slice = if start_offset > 0 {
        tail.iter()
            .position(|&byte| byte == b'\n')
            .map_or(tail.as_slice(), |pos| &tail[pos + 1..])
    } else {
        tail.as_slice()
    };

    let parent = dest_path.parent().unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(slice)?;
    temp.flush()?;
    temp.persist(dest_path).map_err(|err| err.error)?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn write_deferred_cleanup_record(
    writer: &mut impl Write,
    timestamp: u64,
    handle: &str,
    worktree_path: &Path,
    cause: &str,
) -> std::io::Result<()> {
    let record = format!(
        "{timestamp} ERROR deferred cleanup worker failed handle={handle:?} worktree={worktree_path:?} cause={cause}\n"
    );
    writer.write_all(record.as_bytes())
}

fn determine_log_path() -> Result<PathBuf> {
    if let Ok(state_dir) = crate::xdg::state_dir() {
        return Ok(state_dir.join("workmux.log"));
    }

    Ok(std::env::current_dir()?.join("workmux.log"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Default)]
    struct RecordingWriter {
        writes: Vec<Vec<u8>>,
    }

    impl Write for RecordingWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.writes.push(bytes.to_vec());
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn total_log_bytes(log_path: &Path, max_backups: usize) -> u64 {
        let mut total = fs::metadata(log_path).map(|m| m.len()).unwrap_or(0);
        for index in 1..=max_backups {
            total += fs::metadata(backup_path(log_path, index))
                .map(|m| m.len())
                .unwrap_or(0);
        }
        total
    }

    #[test]
    fn deferred_cleanup_record_is_appended_in_one_write() {
        let mut writer = RecordingWriter::default();
        write_deferred_cleanup_record(
            &mut writer,
            123,
            "deferred-a",
            Path::new("/tmp/deferred-a"),
            "Worktree identity changed before quarantine",
        )
        .unwrap();
        assert_eq!(writer.writes.len(), 1);
        assert_eq!(
            String::from_utf8(writer.writes.pop().unwrap()).unwrap(),
            "123 ERROR deferred cleanup worker failed handle=\"deferred-a\" worktree=\"/tmp/deferred-a\" cause=Worktree identity changed before quarantine\n"
        );
    }

    #[test]
    fn rotation_bounds_total_size_across_backups() {
        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("workmux.log");
        let config = RotationConfig {
            max_bytes: 200,
            max_backups: 3,
        };

        for seq in 0..80 {
            let line = format!("line-{seq:03} INFO payload-0123456789\n");
            append_record(&log_path, config, line.as_bytes(), false).unwrap();
        }

        assert!(log_path.exists());
        assert!(backup_path(&log_path, 1).exists());
        assert!(backup_path(&log_path, 2).exists());
        assert!(backup_path(&log_path, 3).exists());
        assert!(!backup_path(&log_path, 4).exists());
        assert!(total_log_bytes(&log_path, config.max_backups) <= config.max_bytes * 4);

        let current = fs::read_to_string(&log_path).unwrap();
        assert!(current.contains("line-079"));
    }

    #[test]
    fn oversized_existing_log_is_trimmed_to_tail_preserving_recent_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("workmux.log");
        let config = RotationConfig {
            max_bytes: 256,
            max_backups: 3,
        };

        let mut initial = String::new();
        for seq in 0..100 {
            initial.push_str(&format!("old-{seq:03} INFO filler-padding-bytes\n"));
        }
        initial.push_str("999 ERROR recent-critical-failure\n");
        fs::write(&log_path, initial).unwrap();

        append_record(&log_path, config, b"new INFO after-upgrade\n", false).unwrap();

        assert!(total_log_bytes(&log_path, config.max_backups) <= config.max_bytes * 4);
        let backup_one = fs::read_to_string(backup_path(&log_path, 1)).unwrap();
        assert!(backup_one.len() as u64 <= config.max_bytes);
        assert!(backup_one.contains("999 ERROR recent-critical-failure"));
        assert!(!backup_one.contains("old-000"));
        assert!(backup_one.starts_with("old-") || backup_one.starts_with("999 "));
        assert_eq!(
            fs::read_to_string(&log_path).unwrap(),
            "new INFO after-upgrade\n"
        );
    }

    #[test]
    fn tracing_make_writer_buffers_whole_record_before_write() {
        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("workmux.log");
        let config = RotationConfig {
            max_bytes: 1024,
            max_backups: 2,
        };
        let make_writer = RotatingLogMakeWriter::new(log_path.clone(), config);

        {
            let mut writer = make_writer.make_writer();
            writer.write_all(b"2026-01-01T00:00:00Z ").unwrap();
            writer.write_all(b"ERROR ").unwrap();
            writer.write_all(b"something failed\n").unwrap();
        }

        assert_eq!(
            fs::read_to_string(&log_path).unwrap(),
            "2026-01-01T00:00:00Z ERROR something failed\n"
        );
    }

    #[test]
    fn concurrent_writers_rotate_safely_without_interleaving_or_stale_fds() {
        let dir = tempfile::TempDir::new().unwrap();
        let log_path = dir.path().join("workmux.log");
        let config = RotationConfig {
            max_bytes: 1024,
            max_backups: 3,
        };
        let make_writer = Arc::new(RotatingLogMakeWriter::new(log_path.clone(), config));
        let threads = 8;
        let lines_per_thread = 60;

        let handles: Vec<_> = (0..threads)
            .map(|tid| {
                let make_writer = Arc::clone(&make_writer);
                thread::spawn(move || {
                    for seq in 0..lines_per_thread {
                        let mut writer = make_writer.make_writer();
                        writer.write_all(b"[BEGIN ").unwrap();
                        writer
                            .write_all(format!("tid={tid:02} seq={seq:03} ").as_bytes())
                            .unwrap();
                        writer.write_all(b"END]\n").unwrap();
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().unwrap();
        }

        assert!(log_path.exists());
        assert!(total_log_bytes(&log_path, config.max_backups) <= config.max_bytes * 4);

        let mut all_paths = vec![log_path.clone()];
        for index in 1..=config.max_backups {
            let path = backup_path(&log_path, index);
            if path.exists() {
                all_paths.push(path);
            }
        }

        let seen: usize = all_paths
            .iter()
            .map(|path| count_valid_concurrent_lines(path))
            .sum();
        assert!(seen > 0);
        assert!(fs::metadata(&log_path).unwrap().len() > 0);
    }

    fn count_valid_concurrent_lines(path: &Path) -> usize {
        let content = fs::read_to_string(path).unwrap();
        let expected_len = "[BEGIN tid=00 seq=000 END]".len();
        content
            .lines()
            .inspect(|line| {
                assert!(
                    line.starts_with("[BEGIN tid=") && line.ends_with(" END]"),
                    "interleaved or corrupted line: {line:?}"
                );
                assert_eq!(line.len(), expected_len);
            })
            .count()
    }
}
