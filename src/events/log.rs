use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use tracing::warn;

use super::types::{EventEnvelope, MAX_ROW_BYTES, ServerMsg, Topic};

pub struct EventLog {
    dir: PathBuf,
    max_log_bytes: u64,
}

impl EventLog {
    pub fn new(state_base: &Path, max_log_bytes: u64) -> Self {
        Self {
            dir: state_base.join("events"),
            max_log_bytes,
        }
    }

    pub fn topic_path(&self, topic: Topic) -> PathBuf {
        self.dir.join(format!("{}.jsonl", topic.as_str()))
    }

    pub fn rotated_path(&self, topic: Topic) -> PathBuf {
        self.dir.join(format!("{}.1.jsonl", topic.as_str()))
    }

    pub fn append(&self, event: &EventEnvelope) -> Result<()> {
        let line = serialize_row(event)?;
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("Failed to create {}", self.dir.display()))?;
        let path = self.topic_path(event.topic);
        self.rotate_if_needed(&path, event.topic, line.len() as u64)?;
        append_row(&path, &line)
    }

    pub fn max_seq(&self, topic: Topic) -> u64 {
        [self.rotated_path(topic), self.topic_path(topic)]
            .into_iter()
            .map(|path| max_seq_in_file(&path))
            .max()
            .unwrap_or(0)
    }

    pub fn replay(
        &self,
        topic: Topic,
        since_seq: u64,
        limit: usize,
    ) -> (Vec<EventEnvelope>, Option<ServerMsg>) {
        let mut earliest_seq: Option<u64> = None;
        let mut matched = Vec::new();
        for path in [self.rotated_path(topic), self.topic_path(topic)] {
            replay_file(&path, since_seq, limit, &mut earliest_seq, &mut matched);
        }
        if since_seq > 0
            && let Some(earliest) = earliest_seq
            && earliest > since_seq.saturating_add(1)
        {
            return (
                Vec::new(),
                Some(ServerMsg::ResyncRequired {
                    topic,
                    earliest_seq: earliest,
                }),
            );
        }
        (matched, None)
    }

    /// Read all parseable rows across the rotated and current log files,
    /// including offline-appended unsequenced (`seq == 0`) rows.
    pub fn read_all(&self, topic: Topic) -> Vec<EventEnvelope> {
        let mut events = Vec::new();
        for path in [self.rotated_path(topic), self.topic_path(topic)] {
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            events.extend(
                content
                    .lines()
                    .filter_map(|line| serde_json::from_str::<EventEnvelope>(line).ok()),
            );
        }
        events
    }

    fn rotate_if_needed(&self, path: &Path, topic: Topic, incoming_bytes: u64) -> Result<()> {
        let current_len = match fs::metadata(path) {
            Ok(meta) => meta.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).context("Failed to stat event log"),
        };
        if current_len.saturating_add(incoming_bytes) <= self.max_log_bytes {
            return Ok(());
        }
        let rotated = self.rotated_path(topic);
        fs::rename(path, &rotated).with_context(|| {
            format!(
                "Failed to rotate {} to {}",
                path.display(),
                rotated.display()
            )
        })
    }
}

fn max_seq_in_file(path: &Path) -> u64 {
    let Ok(content) = fs::read_to_string(path) else {
        return 0;
    };
    content
        .lines()
        .filter_map(|line| serde_json::from_str::<EventEnvelope>(line).ok())
        .map(|event| event.seq)
        .max()
        .unwrap_or(0)
}

fn replay_file(
    path: &Path,
    since_seq: u64,
    limit: usize,
    earliest_seq: &mut Option<u64>,
    matched: &mut Vec<EventEnvelope>,
) {
    let Ok(content) = fs::read_to_string(path) else {
        return;
    };
    for line in content.lines() {
        let Ok(event) = serde_json::from_str::<EventEnvelope>(line) else {
            continue;
        };
        if event.seq == 0 {
            continue;
        }
        *earliest_seq = Some(match *earliest_seq {
            Some(cur) => cur.min(event.seq),
            None => event.seq,
        });
        if event.seq > since_seq && matched.len() < limit {
            matched.push(event);
        }
    }
}

pub fn append_unsequenced_best_effort(state_base: &Path, event: &EventEnvelope) {
    let mut unsequenced = event.clone();
    unsequenced.seq = 0;
    if let Err(error) = append_unsequenced(state_base, &unsequenced) {
        warn!(
            topic = event.topic.as_str(),
            error = format!("{error:#}"),
            "failed to append offline event"
        );
    }
}

fn append_unsequenced(state_base: &Path, event: &EventEnvelope) -> Result<()> {
    let line = serialize_row(event)?;
    let dir = state_base.join("events");
    fs::create_dir_all(&dir).with_context(|| format!("Failed to create {}", dir.display()))?;
    append_row(&dir.join(format!("{}.jsonl", event.topic.as_str())), &line)
}

fn serialize_row(event: &EventEnvelope) -> Result<Vec<u8>> {
    let mut line = serde_json::to_vec(event).context("Failed to serialize event envelope")?;
    line.push(b'\n');
    ensure!(
        line.len() <= MAX_ROW_BYTES,
        "event row is {} bytes, over the {MAX_ROW_BYTES} byte limit",
        line.len()
    );
    Ok(line)
}

pub(crate) fn append_row(path: &Path, line: &[u8]) -> Result<()> {
    ensure!(
        line.len() <= MAX_ROW_BYTES,
        "event row is {} bytes, over the {MAX_ROW_BYTES} byte limit",
        line.len()
    );
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    let written = file
        .write(line)
        .with_context(|| format!("Failed to append to {}", path.display()))?;
    ensure!(
        written == line.len(),
        "short write to {}: {written} of {} bytes",
        path.display(),
        line.len()
    );
    Ok(())
}
