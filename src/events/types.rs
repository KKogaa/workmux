use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_ROW_BYTES: usize = 4096;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;
pub const DEFAULT_MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Topic {
    AgentStatus,
    PaneLifecycle,
    GitPr,
    Foreman,
    CostsRuns,
}

impl Topic {
    pub const ALL: &'static [Topic] = &[
        Topic::AgentStatus,
        Topic::PaneLifecycle,
        Topic::GitPr,
        Topic::Foreman,
        Topic::CostsRuns,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Topic::AgentStatus => "agent-status",
            Topic::PaneLifecycle => "pane-lifecycle",
            Topic::GitPr => "git-pr",
            Topic::Foreman => "foreman",
            Topic::CostsRuns => "costs-runs",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub schema_version: u32,
    pub seq: u64,
    pub event_id: String,
    pub ts: String,
    pub boot_id: Option<String>,
    pub topic: Topic,
    pub kind: String,
    pub payload: serde_json::Value,
}

impl EventEnvelope {
    pub fn new(
        topic: Topic,
        kind: impl Into<String>,
        boot_id: Option<String>,
        payload: serde_json::Value,
    ) -> Self {
        let ts = OffsetDateTime::now_utc()
            .replace_nanosecond(0)
            .ok()
            .and_then(|dt| dt.format(&Rfc3339).ok())
            .unwrap_or_default();
        Self {
            schema_version: SCHEMA_VERSION,
            seq: 0,
            event_id: new_event_id(),
            ts,
            boot_id,
            topic,
            kind: kind.into(),
            payload,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum ClientMsg {
    Subscribe {
        topics: Vec<Topic>,
        #[serde(default)]
        since: HashMap<Topic, u64>,
    },
    Publish {
        event: EventEnvelope,
    },
    Ping,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum ServerMsg {
    Event { event: EventEnvelope },
    ResyncRequired { topic: Topic, earliest_seq: u64 },
    Pong,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SubscriptionItem {
    Event(EventEnvelope),
    ResyncRequired { topic: Topic, earliest_seq: u64 },
    Disconnected,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentStatusPayload {
    pub pane_key: crate::state::PaneKey,
    pub status: String,
    pub previous: Option<String>,
    pub token: String,
    pub workdir: String,
    pub agent_kind: Option<String>,
    pub label: Option<String>,
    pub waiting_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaneLifecyclePayload {
    pub pane_id: Option<String>,
    pub pane_pid: Option<u32>,
    pub window_id: Option<String>,
    pub session: Option<String>,
    pub command: Option<String>,
    pub exit_status: Option<i32>,
    pub signal: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GitPrPayload {
    pub path: String,
    pub branch: Option<String>,
    pub git_changed: bool,
    pub pr_changed: bool,
    pub checks_changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<MergedPrPayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fact: Option<GithubFactPayload>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergedPrPayload {
    pub project: String,
    pub number: u64,
    pub url: String,
    pub merged_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GithubFactPayload {
    pub project: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub url: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForemanPayload {
    pub repo: String,
    pub state: String,
    pub cycle: u64,
    pub action: Option<String>,
    pub item: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostsRunsPayload {
    pub run_id: String,
    pub workdir: String,
    pub from: Option<String>,
    pub to: String,
}

/// Kind `clock` on the `costs-runs` topic: the time of a time trigger came.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClockPayload {
    pub bot_id: String,
    pub trigger_id: String,
    pub due: u64,
}

/// Kind `webhook` on the `costs-runs` topic: a signed webhook request arrived.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebhookPayload {
    pub bot_id: String,
    pub trigger_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunEndedPayload {
    pub run_id: String,
    pub project: String,
    pub ended_at: u64,
}

pub fn socket_path(instance_id: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(instance_id.as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    crate::xdg::runtime_dir().join(format!("workmux-events-{hex}.sock"))
}

pub fn stream_is_connected(stream: &UnixStream) -> bool {
    let mut byte = 0u8;
    // SAFETY: recv receives a valid stream fd and a writable one-byte buffer.
    let result = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            (&mut byte as *mut u8).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    if result >= 0 {
        if result > 0 {
            tracing::warn!("socket client sent unexpected data");
        }
        return false;
    }

    matches!(
        io::Error::last_os_error().kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> io::Result<()> {
    let data = serde_json::to_vec(msg)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if data.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("event frame exceeds {MAX_FRAME_BYTES} bytes"),
        ));
    }
    let len = (data.len() as u32).to_be_bytes();
    writer.write_all(&len)?;
    writer.write_all(&data)?;
    writer.flush()
}

pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> io::Result<T> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid event frame length: {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn new_event_id() -> String {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = OffsetDateTime::now_utc().unix_timestamp_nanos() as u64;
        bytes = (nanos ^ u64::from(std::process::id())).to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
