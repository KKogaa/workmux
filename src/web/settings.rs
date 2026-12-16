//! The `web:` config section.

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
    pub max_header_bytes: Option<u32>,
    pub max_body_bytes: Option<u32>,
    pub max_prompt_bytes: Option<u32>,
    pub output_lines: Option<u16>,
    pub max_output_lines: Option<u16>,
    pub max_blank_lines: Option<usize>,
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
            output_lines: self.output_lines.or(fallback.output_lines),
            max_output_lines: self.max_output_lines.or(fallback.max_output_lines),
            max_blank_lines: self.max_blank_lines.or(fallback.max_blank_lines),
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

    pub fn max_header_bytes(&self) -> u32 {
        self.max_header_bytes.unwrap_or(16 * 1024)
    }

    pub fn max_body_bytes(&self) -> u32 {
        self.max_body_bytes.unwrap_or(4 * 1024)
    }

    pub fn max_prompt_bytes(&self) -> u32 {
        self.max_prompt_bytes.unwrap_or(64 * 1024)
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
}
