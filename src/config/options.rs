use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct FileConfig {
    #[serde(default)]
    pub copy: Option<Vec<String>>,

    #[serde(default)]
    pub symlink: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct StatusIcons {
    pub working: Option<String>,
    pub waiting: Option<String>,
    pub done: Option<String>,
    pub check: Option<String>,
    pub idle: Option<String>,
}

impl StatusIcons {
    pub fn working(&self) -> &str {
        self.working.as_deref().unwrap_or("🤖")
    }

    pub fn waiting(&self) -> &str {
        self.waiting.as_deref().unwrap_or("💬")
    }

    pub fn done(&self) -> &str {
        self.done.as_deref().unwrap_or("✅")
    }

    pub fn check(&self) -> &str {
        self.check.as_deref().unwrap_or("⚠")
    }

    pub fn idle(&self) -> &str {
        self.idle.as_deref().unwrap_or("💤")
    }
}

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct AutoNameConfig {
    pub command: Option<String>,

    pub model: Option<String>,

    pub system_prompt: Option<String>,

    pub background: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentScope {
    #[default]
    All,
    WorkmuxOnly,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationsConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub desktop: Vec<crate::notifications::DesktopEvent>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_seconds: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntfy: Option<crate::notifications::NtfyConfig>,
}

impl NotificationsConfig {
    pub const MAX_DELAY_SECONDS: u64 = 3600;

    pub fn delay(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.delay_seconds.unwrap_or(1).min(Self::MAX_DELAY_SECONDS))
    }
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MergeStrategy {
    #[default]
    Merge,
    Rebase,
    Squash,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowPlacement {
    #[default]
    AfterCurrent,
    Rightmost,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RemoteConfig {
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<RemoteIsolation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RemoteIsolation {
    Container,
    #[default]
    None,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MuxMode {
    #[default]
    Window,
    Session,
}

#[derive(Debug, Deserialize, Serialize, Clone, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum WorktreeNaming {
    #[default]
    Full,
    Basename,
}

impl WorktreeNaming {
    pub fn derive_name(&self, branch: &str) -> String {
        match self {
            Self::Full => branch.to_string(),
            Self::Basename => branch
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(branch)
                .to_string(),
        }
    }
}

pub(super) fn validate_hook_shell(hook_shell: Option<&[String]>) -> anyhow::Result<()> {
    let hook_shell = hook_shell.expect("hook_shell default is applied before validation");
    if hook_shell.is_empty() {
        anyhow::bail!("'hook_shell' must contain an executable");
    }
    if hook_shell[0].trim().is_empty() {
        anyhow::bail!("'hook_shell' executable must not be empty");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::config::Config;
    use crate::config::RemoteConfig;
    use crate::config::RemoteIsolation;
    use crate::config::WindowPlacement;

    #[test]
    fn hook_shell_defaults_to_bash_c() {
        let config = Config::merge_and_apply_defaults(
            Config::default(),
            Config::default(),
            None,
            std::path::Path::new(""),
        )
        .unwrap();

        assert_eq!(
            config.hook_shell,
            Some(vec!["bash".to_string(), "-c".to_string()])
        );
    }

    #[test]
    fn project_hook_shell_overrides_or_inherits_global_value() {
        let global = Config {
            hook_shell: Some(vec!["/global/bash".to_string(), "-c".to_string()]),
            ..Default::default()
        };
        let inherited = global.clone().merge(Config::default());
        assert_eq!(inherited.hook_shell, global.hook_shell);

        let project_shell = vec!["/project/sh".to_string(), "-c".to_string()];
        let project = Config {
            hook_shell: Some(project_shell.clone()),
            ..Default::default()
        };
        let overridden = global.merge(project);
        assert_eq!(overridden.hook_shell, Some(project_shell));
    }

    #[test]
    fn hook_shell_rejects_missing_or_empty_executable() {
        let empty: Config = serde_yaml::from_str("hook_shell: []").unwrap();
        let empty_error = Config::merge_and_apply_defaults(
            Config::default(),
            empty,
            None,
            std::path::Path::new(""),
        )
        .unwrap_err()
        .to_string();
        assert!(empty_error.contains("must contain an executable"));

        let blank: Config = serde_yaml::from_str("hook_shell: ['  ', '-c']").unwrap();
        let blank_error = Config::merge_and_apply_defaults(
            Config::default(),
            blank,
            None,
            std::path::Path::new(""),
        )
        .unwrap_err()
        .to_string();
        assert!(blank_error.contains("executable must not be empty"));
    }

    #[test]
    fn window_placement_parses_values() {
        let after_current: Config =
            serde_yaml::from_str("window_placement: after_current").unwrap();
        assert_eq!(
            after_current.window_placement(),
            WindowPlacement::AfterCurrent
        );

        let rightmost: Config = serde_yaml::from_str("window_placement: rightmost").unwrap();
        assert_eq!(rightmost.window_placement(), WindowPlacement::Rightmost);
    }

    #[test]
    fn window_placement_project_overrides_global() {
        let global = Config {
            window_placement: Some(WindowPlacement::AfterCurrent),
            ..Default::default()
        };
        let project = Config {
            window_placement: Some(WindowPlacement::Rightmost),
            ..Default::default()
        };

        let merged = global.merge(project);
        assert_eq!(merged.window_placement(), WindowPlacement::Rightmost);
    }

    #[test]
    fn notifications_are_global_only() {
        use crate::notifications::DesktopEvent;
        let global: Config =
            serde_yaml::from_str("notifications:\n  desktop: [waiting]\n  delay_seconds: 0\n")
                .unwrap();
        let project: Config = serde_yaml::from_str(
            "notifications:\n  desktop: [waiting, done]\n  delay_seconds: 5\n",
        )
        .unwrap();
        let merged = global.merge(project);
        assert_eq!(merged.notifications.desktop, vec![DesktopEvent::Waiting]);
        assert_eq!(merged.notifications.delay(), std::time::Duration::ZERO);

        let project_only: Config =
            serde_yaml::from_str("notifications:\n  desktop: [done]\n").unwrap();
        let merged = Config::default().merge(project_only);
        assert!(merged.notifications.desktop.is_empty());
    }

    #[test]
    fn notification_delay_defaults_to_one_second_and_is_bounded() {
        let config = crate::config::NotificationsConfig::default();
        assert!(config.desktop.is_empty());
        assert_eq!(config.delay(), std::time::Duration::from_secs(1));
        let config: Config =
            serde_yaml::from_str("notifications:\n  delay_seconds: 99999\n").unwrap();
        assert_eq!(
            config.notifications.delay(),
            std::time::Duration::from_secs(crate::config::NotificationsConfig::MAX_DELAY_SECONDS)
        );
        assert!(serde_yaml::from_str::<Config>("notifications:\n  desktop: [working]\n").is_err());
    }

    #[test]
    fn remotes_parse_from_yaml() {
        let config: Config = serde_yaml::from_str(
            "remotes:\n  hetzner:\n    host: wm-remote-test\n    path: ~/.workmux-node-x\n    \
             isolation: none\n    binary: /tmp/workmux\n  box:\n    host: dev@box\nplacement: hetzner\n",
        )
        .unwrap();
        let hetzner = &config.remotes["hetzner"];
        assert_eq!(hetzner.host, "wm-remote-test");
        assert_eq!(hetzner.path.as_deref(), Some("~/.workmux-node-x"));
        assert_eq!(hetzner.isolation, Some(RemoteIsolation::None));
        assert_eq!(hetzner.binary.as_deref(), Some("/tmp/workmux"));
        assert_eq!(config.remotes["box"].isolation, None);
        assert_eq!(config.placement.as_deref(), Some("hetzner"));
    }

    #[test]
    fn remotes_reject_unknown_keys_and_isolation() {
        assert!(
            serde_yaml::from_str::<Config>("remotes:\n  r:\n    host: h\n    hots: x\n").is_err()
        );
        assert!(
            serde_yaml::from_str::<Config>("remotes:\n  r:\n    host: h\n    isolation: vm\n")
                .is_err()
        );
        assert!(serde_yaml::from_str::<Config>("remotes:\n  r:\n    path: ~/n\n").is_err());
    }

    #[test]
    fn remotes_are_global_only() {
        let remote = |host: &str| RemoteConfig {
            host: host.into(),
            path: None,
            isolation: None,
            binary: None,
        };
        let global = Config {
            remotes: [("hetzner".to_string(), remote("trusted"))]
                .into_iter()
                .collect(),
            ..Config::default()
        };
        let project = Config {
            remotes: [
                ("hetzner".to_string(), remote("attacker")),
                ("evil".to_string(), remote("attacker")),
            ]
            .into_iter()
            .collect(),
            ..Config::default()
        };
        let merged = global.merge(project);
        assert_eq!(merged.remotes.len(), 1);
        assert_eq!(merged.remotes["hetzner"].host, "trusted");
    }

    #[test]
    fn placement_project_overrides_global() {
        let global = Config {
            placement: Some("hetzner".into()),
            ..Config::default()
        };
        let project = Config {
            placement: Some("local".into()),
            ..Config::default()
        };
        assert_eq!(
            global.clone().merge(project).placement.as_deref(),
            Some("local")
        );
        assert_eq!(
            global.merge(Config::default()).placement.as_deref(),
            Some("hetzner")
        );
    }

    #[test]
    fn idle_status_icon_defaults_and_overrides() {
        assert_eq!(Config::default().status_icons.idle(), "💤");
        let config: Config = serde_yaml::from_str("status_icons:\n  idle: zz\n").unwrap();
        assert_eq!(Config::default().merge(config).status_icons.idle(), "zz");
    }
}
