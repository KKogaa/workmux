use crate::config::IsolationLevel;
use serde::Deserialize;
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct LimaConfig {
    #[serde(default)]
    pub isolation: Option<IsolationLevel>,

    #[serde(default)]
    pub projects_dir: Option<PathBuf>,

    #[serde(default)]
    pub cpus: Option<u32>,

    #[serde(default)]
    pub memory: Option<String>,

    #[serde(default)]
    pub disk: Option<String>,

    #[serde(default)]
    pub provision: Option<String>,

    #[serde(default)]
    pub skip_default_provision: Option<bool>,

    #[serde(default)]
    pub accept_reduced_git_metadata_isolation: Option<bool>,
}

impl LimaConfig {
    pub fn isolation(&self) -> IsolationLevel {
        self.isolation.clone().unwrap_or_default()
    }

    pub fn cpus(&self) -> u32 {
        self.cpus.unwrap_or(4)
    }

    pub fn memory(&self) -> &str {
        self.memory.as_deref().unwrap_or("4GiB")
    }

    pub fn disk(&self) -> &str {
        self.disk.as_deref().unwrap_or("100GiB")
    }

    pub fn provision_script(&self) -> Option<&str> {
        self.provision.as_deref().filter(|s| !s.trim().is_empty())
    }

    pub fn skip_default_provision(&self) -> bool {
        self.skip_default_provision.unwrap_or(false)
    }

    pub fn accepts_reduced_git_metadata_isolation(&self) -> bool {
        self.accept_reduced_git_metadata_isolation.unwrap_or(false)
    }

    pub(in crate::config) fn merge(global: Self, project: Self) -> Self {
        Self {
            isolation: project.isolation.or(global.isolation),
            projects_dir: project.projects_dir.or(global.projects_dir),
            cpus: project.cpus.or(global.cpus),
            memory: project.memory.or(global.memory),
            disk: project.disk.or(global.disk),
            provision: project.provision.or(global.provision),
            skip_default_provision: project
                .skip_default_provision
                .or(global.skip_default_provision),
            accept_reduced_git_metadata_isolation: project
                .accept_reduced_git_metadata_isolation
                .or(global.accept_reduced_git_metadata_isolation),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::config::LimaConfig;

    #[test]
    fn sandbox_lima_config_merge() {
        let global = LimaConfig {
            isolation: Some(crate::config::IsolationLevel::Shared),
            accept_reduced_git_metadata_isolation: Some(true),
            cpus: Some(4),
            memory: Some("4GiB".to_string()),
            ..Default::default()
        };
        let project = LimaConfig {
            cpus: Some(8),
            provision: Some("echo project".to_string()),
            ..Default::default()
        };

        let merged = LimaConfig::merge(global, project);
        assert_eq!(merged.cpus(), 8);
        assert_eq!(merged.provision_script(), Some("echo project"));
        assert_eq!(merged.isolation(), crate::config::IsolationLevel::Shared);
        assert_eq!(merged.memory(), "4GiB");
        assert!(merged.accepts_reduced_git_metadata_isolation());
    }

    #[test]
    fn lima_reduced_git_metadata_acceptance_defaults_to_false() {
        let default = LimaConfig::default();
        assert!(!default.accepts_reduced_git_metadata_isolation());

        let accepted: LimaConfig =
            serde_yaml::from_str("accept_reduced_git_metadata_isolation: true\n").unwrap();
        assert!(accepted.accepts_reduced_git_metadata_isolation());
    }
}
