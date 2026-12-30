use std::time::Duration;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    pub port: Option<u16>,
    pub tailscale_port: Option<u16>,
    pub max_connections: Option<usize>,
    pub request_timeout_secs: Option<u64>,
    pub command_timeout_secs: Option<u64>,
    pub ready_timeout_secs: Option<u64>,
    pub lock_wait_ms: Option<u64>,
    pub poll_interval_ms: Option<u64>,
    pub max_header_bytes: Option<u32>,
    pub max_body_bytes: Option<u32>,
    pub max_prompt_bytes: Option<u32>,
    pub refresh_after_input_ms: Option<u64>,
    pub input_timeout_secs: Option<u64>,
    pub output_lines: Option<u16>,
    pub max_output_lines: Option<u16>,
    pub max_blank_lines: Option<usize>,
    pub sse_max_clients: Option<usize>,
    pub sse_heartbeat_secs: Option<u64>,
    pub webhooks_over_tailscale: Option<bool>,
}

impl WebConfig {
    pub fn or(self, fallback: Self) -> Self {
        Self {
            port: self.port.or(fallback.port),
            tailscale_port: self.tailscale_port.or(fallback.tailscale_port),
            max_connections: self.max_connections.or(fallback.max_connections),
            request_timeout_secs: self.request_timeout_secs.or(fallback.request_timeout_secs),
            command_timeout_secs: self.command_timeout_secs.or(fallback.command_timeout_secs),
            max_header_bytes: self.max_header_bytes.or(fallback.max_header_bytes),
            max_body_bytes: self.max_body_bytes.or(fallback.max_body_bytes),
            max_prompt_bytes: self.max_prompt_bytes.or(fallback.max_prompt_bytes),
            ready_timeout_secs: self.ready_timeout_secs.or(fallback.ready_timeout_secs),
            lock_wait_ms: self.lock_wait_ms.or(fallback.lock_wait_ms),
            poll_interval_ms: self.poll_interval_ms.or(fallback.poll_interval_ms),
            refresh_after_input_ms: self
                .refresh_after_input_ms
                .or(fallback.refresh_after_input_ms),
            input_timeout_secs: self.input_timeout_secs.or(fallback.input_timeout_secs),
            output_lines: self.output_lines.or(fallback.output_lines),
            max_output_lines: self.max_output_lines.or(fallback.max_output_lines),
            max_blank_lines: self.max_blank_lines.or(fallback.max_blank_lines),
            sse_max_clients: self.sse_max_clients.or(fallback.sse_max_clients),
            sse_heartbeat_secs: self.sse_heartbeat_secs.or(fallback.sse_heartbeat_secs),
            webhooks_over_tailscale: self
                .webhooks_over_tailscale
                .or(fallback.webhooks_over_tailscale),
        }
    }

    pub fn tailscale_port(&self) -> u16 {
        self.tailscale_port.unwrap_or(8443)
    }

    pub fn max_connections(&self) -> usize {
        self.max_connections.unwrap_or(64).max(1)
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.request_timeout_secs.unwrap_or(5).max(1))
    }

    pub fn command_timeout(&self) -> Duration {
        Duration::from_secs(self.command_timeout_secs.unwrap_or(15))
    }

    pub fn ready_timeout(&self) -> Duration {
        Duration::from_secs(self.ready_timeout_secs.unwrap_or(5))
    }

    pub fn lock_wait(&self) -> Duration {
        Duration::from_millis(self.lock_wait_ms.unwrap_or(1000))
    }

    pub fn poll_interval(&self) -> Duration {
        Duration::from_millis(self.poll_interval_ms.unwrap_or(50).max(1))
    }

    pub fn max_header_bytes(&self) -> u32 {
        self.max_header_bytes.unwrap_or(16 * 1024)
    }

    pub fn max_body_bytes(&self) -> u32 {
        self.max_body_bytes.unwrap_or(4 * 1024)
    }

    pub fn max_prompt_bytes(&self) -> u32 {
        self.max_prompt_bytes.unwrap_or(64 * 1024)
    }

    pub fn refresh_after_input_ms(&self) -> u64 {
        self.refresh_after_input_ms.unwrap_or(300)
    }

    pub fn input_timeout_ms(&self) -> u64 {
        self.input_timeout_secs
            .unwrap_or(30)
            .max(1)
            .saturating_mul(1000)
    }

    pub fn max_output_lines(&self) -> u16 {
        self.max_output_lines.unwrap_or(1000).max(1)
    }

    pub fn output_lines(&self, requested: Option<u32>) -> u16 {
        let lines = requested.unwrap_or(u32::from(self.output_lines.unwrap_or(200)));
        lines.clamp(1, u32::from(self.max_output_lines())) as u16
    }

    pub fn max_blank_lines(&self) -> usize {
        self.max_blank_lines.unwrap_or(2)
    }

    pub fn sse_max_clients(&self) -> usize {
        self.sse_max_clients.unwrap_or(8).max(1)
    }

    pub fn sse_heartbeat(&self) -> Duration {
        Duration::from_secs(self.sse_heartbeat_secs.unwrap_or(15).max(1))
    }

    pub fn webhooks_over_tailscale(&self) -> bool {
        self.webhooks_over_tailscale.unwrap_or(false)
    }
}
