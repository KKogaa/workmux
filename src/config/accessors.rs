use crate::config::AgentColumn;
use crate::config::AgentScope;
use crate::config::Config;
use crate::config::DEFAULT_STALE_AFTER_SECS;
use crate::config::MuxMode;
use crate::config::WindowPlacement;
use crate::nerdfont;
use anyhow::Context as _;

impl Config {
    pub fn workmux_only_agents(&self) -> bool {
        self.track_agents == Some(AgentScope::WorkmuxOnly)
    }

    pub fn prompt_capture_enabled(&self) -> bool {
        self.dashboard
            .agent_columns()
            .contains(&AgentColumn::Prompt)
            || self
                .sidebar
                .templates
                .as_ref()
                .is_some_and(crate::command::sidebar::templates_use_prompt)
    }

    pub fn is_codemaxxing(&self) -> bool {
        self.codemaxxing
            .as_ref()
            .and_then(|c| c.enabled)
            .unwrap_or(false)
    }

    pub fn stale_after_secs(&self) -> u64 {
        self.stale_after_secs.unwrap_or(DEFAULT_STALE_AFTER_SECS)
    }

    pub fn window_prefix(&self) -> &str {
        if let Some(ref prefix) = self.window_prefix {
            prefix
        } else if nerdfont::is_enabled() {
            "\u{f418} "
        } else {
            "wm-"
        }
    }

    pub fn mode(&self) -> MuxMode {
        self.mode.unwrap_or(MuxMode::Window)
    }

    pub fn default_session(&self) -> Option<&str> {
        self.default_session
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
    }

    pub fn parent_session(&self) -> anyhow::Result<Option<String>> {
        self.parent_session
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| {
                crate::naming::validate_parent_session(name)
                    .context("Invalid 'parent_session' in config")
            })
            .transpose()
    }

    pub fn window_placement(&self) -> WindowPlacement {
        self.window_placement.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn default_session_is_none_by_default() {
        assert_eq!(Config::default().default_session(), None);
    }

    #[test]
    fn default_session_parses_from_config() {
        let config: Config =
            serde_yaml::from_str("default_session: main\n").expect("config parses");
        assert_eq!(config.default_session(), Some("main"));
    }

    #[test]
    fn default_session_treats_blank_value_as_unset() {
        let config: Config =
            serde_yaml::from_str("default_session: \"   \"\n").expect("config parses");
        assert_eq!(config.default_session(), None);
    }

    #[test]
    fn default_session_trims_surrounding_whitespace() {
        let config: Config =
            serde_yaml::from_str("default_session: \" my main \"\n").expect("config parses");
        assert_eq!(config.default_session(), Some("my main"));
    }

    #[test]
    fn default_session_project_value_overrides_global() {
        let global: Config =
            serde_yaml::from_str("default_session: global-main\n").expect("global config parses");
        let project: Config =
            serde_yaml::from_str("default_session: project-main\n").expect("project config parses");
        assert_eq!(
            global.merge(project).default_session(),
            Some("project-main")
        );
    }

    #[test]
    fn default_session_inherits_global_value() {
        let global: Config =
            serde_yaml::from_str("default_session: global-main\n").expect("global config parses");
        assert_eq!(
            global.merge(Config::default()).default_session(),
            Some("global-main")
        );
    }

    #[test]
    fn parent_session_parses_and_treats_blank_as_unset() {
        for (yaml, expected) in [
            ("parent_session: agents", Some("agents")),
            ("parent_session: '  agents  '", Some("agents")),
            ("parent_session: '  '", None),
            ("{}", None),
        ] {
            let config: Config = serde_yaml::from_str(yaml).unwrap();
            assert_eq!(
                config.parent_session().unwrap().as_deref(),
                expected,
                "{yaml}"
            );
        }
    }

    #[test]
    fn parent_session_rejects_tmux_target_syntax() {
        let config: Config = serde_yaml::from_str("parent_session: 'a:b'").unwrap();
        let error = config.parent_session().unwrap_err();
        assert!(format!("{error:#}").contains("parent_session"), "{error:#}");
    }

    #[test]
    fn parent_session_project_overrides_global() {
        let global: Config = serde_yaml::from_str("parent_session: global").unwrap();
        let project: Config = serde_yaml::from_str("parent_session: project").unwrap();
        let merged = global.clone().merge(project);
        assert_eq!(merged.parent_session().unwrap().as_deref(), Some("project"));
        let merged = global.merge(Config::default());
        assert_eq!(merged.parent_session().unwrap().as_deref(), Some("global"));
    }

    #[test]
    fn prompt_capture_follows_prompt_display() {
        let enabled = |yaml: &str| {
            serde_yaml::from_str::<Config>(yaml)
                .expect("config parses")
                .prompt_capture_enabled()
        };

        assert!(!Config::default().prompt_capture_enabled());
        assert!(enabled("dashboard:\n  agent_columns: [title, prompt]\n"));
        assert!(!enabled("dashboard:\n  agent_columns: [title]\n"));
        assert!(enabled(
            "sidebar:\n  templates:\n    compact: '{primary} {prompt}'\n"
        ));
        assert!(enabled(
            "sidebar:\n  templates:\n    horizontal: ['{primary}', '{prompt}']\n"
        ));
        assert!(enabled(
            "sidebar:\n  templates:\n    grouped:\n      tiles: ['{primary}', '{prompt}']\n"
        ));
        assert!(enabled(
            "sidebar:\n  templates:\n    grouped:\n      compact: '{prompt}'\n"
        ));
        assert!(!enabled(
            "sidebar:\n  templates:\n    compact: '{{prompt}}'\n"
        ));
        assert!(!enabled(
            "sidebar:\n  templates:\n    grouped:\n      header: '{group} {prompt}'\n"
        ));
        assert!(!enabled(
            "sidebar:\n  templates:\n    tiles: ['{prompt}', '{unclosed']\n"
        ));
    }
}
