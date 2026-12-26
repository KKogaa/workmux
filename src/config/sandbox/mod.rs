use serde::Deserialize;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
mod runtime;
pub use runtime::*;
mod mounts;
pub use mounts::*;
mod lima;
pub use lima::*;
mod container;
pub use container::*;
pub(super) mod network;
pub use network::*;

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SandboxBackend {
    #[default]
    Container,
    Lima,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum IsolationLevel {
    Shared,
    #[default]
    Project,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SandboxTarget {
    #[default]
    Agent,
    All,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ToolchainMode {
    #[default]
    Auto,
    Off,
    Devbox,
    Flake,
}

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct SandboxConfig {
    #[serde(default)]
    pub enabled: Option<bool>,

    #[serde(default)]
    pub backend: Option<SandboxBackend>,

    #[serde(default)]
    pub target: Option<SandboxTarget>,

    #[serde(default)]
    pub image: Option<String>,

    #[serde(default)]
    pub env_passthrough: Option<Vec<String>>,

    #[serde(default)]
    pub env: Option<HashMap<String, String>>,

    #[serde(default)]
    pub rpc_host: Option<String>,

    #[serde(default)]
    pub toolchain: Option<ToolchainMode>,

    #[serde(default)]
    pub host_commands: Option<Vec<String>>,

    #[serde(default)]
    pub extra_mounts: Option<Vec<ExtraMount>>,

    #[serde(default)]
    pub agent_config_dir: Option<String>,

    #[serde(default)]
    pub lima: LimaConfig,

    #[serde(default)]
    pub container: ContainerConfig,

    #[serde(default)]
    pub network: NetworkConfig,

    #[serde(default)]
    pub dangerously_allow_unsandboxed_host_exec: Option<bool>,
}

impl SandboxConfig {
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(false)
    }

    pub fn backend(&self) -> SandboxBackend {
        self.backend.clone().unwrap_or_default()
    }

    pub fn runtime(&self) -> SandboxRuntime {
        self.container.runtime()
    }

    pub fn target(&self) -> SandboxTarget {
        self.target.clone().unwrap_or_default()
    }

    pub fn resolved_image(&self, agent: &str) -> String {
        match &self.image {
            Some(image) => image.clone(),
            None => format!("{}:{}", crate::sandbox::DEFAULT_IMAGE_REGISTRY, agent),
        }
    }

    pub fn env_passthrough(&self) -> Vec<&str> {
        self.env_passthrough
            .as_ref()
            .map(|v| v.iter().map(|s| s.as_str()).collect())
            .unwrap_or_default()
    }

    pub fn env_vars(&self) -> Vec<(&str, &str)> {
        self.env
            .as_ref()
            .map(|m| m.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect())
            .unwrap_or_default()
    }

    pub fn resolved_rpc_host(&self) -> String {
        self.rpc_host
            .clone()
            .unwrap_or_else(|| self.runtime().rpc_host_address().to_string())
    }

    pub fn toolchain(&self) -> ToolchainMode {
        self.toolchain.clone().unwrap_or_default()
    }

    pub fn host_commands(&self) -> &[String] {
        self.host_commands.as_deref().unwrap_or(&[])
    }

    pub fn extra_mounts(&self) -> &[ExtraMount] {
        self.extra_mounts.as_deref().unwrap_or(&[])
    }

    pub fn allow_unsandboxed_host_exec(&self) -> bool {
        self.dangerously_allow_unsandboxed_host_exec
            .unwrap_or(false)
    }

    pub fn network_policy_is_deny(&self) -> bool {
        self.network.policy() == NetworkPolicy::Deny
    }

    pub fn resolved_agent_config_dir(&self, agent: &str) -> Option<PathBuf> {
        self.resolved_agent_config_dir_with_env(agent, |key| std::env::var_os(key))
    }

    fn resolved_agent_config_dir_with_env(
        &self,
        agent: &str,
        get_env: impl Fn(&str) -> Option<std::ffi::OsString>,
    ) -> Option<PathBuf> {
        if let Some(ref dir) = self.agent_config_dir {
            let expanded = dir.replace("{agent}", agent);
            Some(crate::util::expand_tilde(&expanded))
        } else {
            let home = home::home_dir()?;
            match agent {
                "claude" => Some(home.join(".claude")),
                "copilot" => Some(home.join(".copilot")),
                "gemini" => Some(home.join(".gemini")),
                "agy" => Some(home.join(".gemini/antigravity-cli")),
                "codex" => Some(home.join(".codex")),
                "opencode" => Some(home.join(".local/share/opencode")),
                "pi" => Some(home.join(".pi/agent")),
                "omp" => Some(crate::agent_setup::omp::omp_agent_dir_with_env(
                    &home, get_env,
                )),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests;
