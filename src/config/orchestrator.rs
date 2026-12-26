use crate::config::DEFAULT_ORCHESTRATOR_PRUNE_AFTER_SECS;
use crate::config::durations::deserialize_prune_after;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct ChatConfig {
    #[serde(default)]
    pub harness: Option<String>,

    #[serde(default)]
    pub model: Option<String>,
}

impl ChatConfig {
    pub fn harness(&self) -> &str {
        non_blank(&self.harness).unwrap_or("claude")
    }

    pub fn model(&self) -> Option<&str> {
        non_blank(&self.model).or((self.harness() == "claude").then_some("opus"))
    }
}

fn non_blank(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct OrchestratorConfig {
    #[serde(default)]
    pub window_name: Option<String>,

    #[serde(default)]
    pub default: OrchestratorDefaults,

    #[serde(default)]
    pub harnesses: BTreeMap<String, OrchestratorHarnessConfig>,

    #[serde(
        default,
        rename = "prune_after",
        deserialize_with = "deserialize_prune_after"
    )]
    pub prune_after_secs: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct OrchestratorDefaults {
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, Default, Clone, PartialEq, Eq)]
pub struct OrchestratorHarnessConfig {
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub model_flag: String,
    #[serde(default)]
    pub effort_flag: Option<String>,
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub models: Vec<String>,
}

impl OrchestratorHarnessConfig {
    fn merged_over(&self, mut base: Self) -> Self {
        if !self.command.trim().is_empty() {
            base.command = self.command.clone();
        }
        if !self.model_flag.trim().is_empty() {
            base.model_flag = self.model_flag.clone();
        }
        if self.effort_flag.is_some() {
            base.effort_flag = self.effort_flag.clone();
        }
        if !self.extra_args.is_empty() {
            base.extra_args = self.extra_args.clone();
        }
        for (k, v) in &self.env {
            base.env.insert(k.clone(), v.clone());
        }
        if !self.models.is_empty() {
            base.models = self.models.clone();
        }
        base
    }
}

impl OrchestratorConfig {
    pub fn window_name(&self) -> &str {
        self.window_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("orchestrator")
    }

    pub fn default_harness(&self) -> &str {
        self.default
            .harness
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("claude")
    }

    pub fn explicit_default_model(&self) -> Option<&str> {
        self.default
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn default_effort(&self) -> &str {
        self.default
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("high")
    }

    pub fn is_empty(&self) -> bool {
        self.window_name.is_none()
            && self.default == OrchestratorDefaults::default()
            && self.harnesses.is_empty()
            && self.prune_after_secs.is_none()
    }

    pub fn prune_after(&self) -> Option<u64> {
        let secs = self
            .prune_after_secs
            .unwrap_or(DEFAULT_ORCHESTRATOR_PRUNE_AFTER_SECS);
        (secs > 0).then_some(secs)
    }

    pub fn builtin_harnesses() -> Vec<(String, OrchestratorHarnessConfig)> {
        vec![
            (
                "claude".to_string(),
                OrchestratorHarnessConfig {
                    command: "claude".to_string(),
                    model_flag: "--model".to_string(),
                    effort_flag: Some("--effort".to_string()),
                    extra_args: vec!["--autocompact".to_string(), "120k".to_string()],
                    env: BTreeMap::new(),
                    models: vec!["sonnet".to_string(), "opus".to_string()],
                },
            ),
            (
                "agy".to_string(),
                OrchestratorHarnessConfig {
                    command: "agy".to_string(),
                    model_flag: "--model".to_string(),
                    effort_flag: Some("--effort".to_string()),
                    extra_args: Vec::new(),
                    env: BTreeMap::new(),
                    models: vec![
                        "gemini-4-neon-high".to_string(),
                        "gemini-4-neon-medium".to_string(),
                        "claude-opus-5-5-high".to_string(),
                    ],
                },
            ),
            (
                "copilot".to_string(),
                OrchestratorHarnessConfig {
                    command: "copilot-fleet".to_string(),
                    model_flag: "--model".to_string(),
                    effort_flag: Some("--reasoning-effort".to_string()),
                    extra_args: Vec::new(),
                    env: BTreeMap::new(),
                    models: vec!["auto".to_string()],
                },
            ),
            (
                "opencode".to_string(),
                OrchestratorHarnessConfig {
                    command: "opencode".to_string(),
                    model_flag: "--model".to_string(),
                    effort_flag: None,
                    extra_args: Vec::new(),
                    env: BTreeMap::new(),
                    models: vec![
                        "zai-coding-plan/glm-5.4".to_string(),
                        "zai-coding-plan/glm-5.3-flash".to_string(),
                    ],
                },
            ),
        ]
    }

    pub fn resolved_harnesses(&self) -> Vec<(String, OrchestratorHarnessConfig)> {
        let mut entries: Vec<(String, OrchestratorHarnessConfig)> = Self::builtin_harnesses()
            .into_iter()
            .map(|(name, builtin)| {
                let resolved = self
                    .harnesses
                    .get(&name)
                    .map(|override_cfg| override_cfg.merged_over(builtin.clone()))
                    .unwrap_or(builtin);
                (name, resolved)
            })
            .collect();

        for (name, custom) in &self.harnesses {
            if !entries.iter().any(|(existing, _)| existing == name) {
                entries.push((name.clone(), custom.clone()));
            }
        }

        entries
    }

    pub fn harness(&self, name: &str) -> Option<OrchestratorHarnessConfig> {
        let builtin = Self::builtin_harnesses()
            .into_iter()
            .find(|(builtin_name, _)| builtin_name == name)
            .map(|(_, cfg)| cfg);

        match (builtin, self.harnesses.get(name)) {
            (Some(base), Some(override_cfg)) => Some(override_cfg.merged_over(base)),
            (Some(base), None) => Some(base),
            (None, Some(custom)) => Some(custom.clone()),
            (None, None) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventsDaemonMode {
    #[default]
    Always,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EventsConfig {
    pub broker: bool,
    pub max_log_bytes: u64,
    pub daemon: EventsDaemonMode,
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self {
            broker: true,
            max_log_bytes: crate::events::DEFAULT_MAX_LOG_BYTES,
            daemon: EventsDaemonMode::Always,
        }
    }
}

pub const DEFAULT_REPOS_MAX_DEPTH: usize = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReposConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub focus: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<usize>,
}

impl ReposConfig {
    pub fn max_depth(&self) -> usize {
        self.max_depth.unwrap_or(DEFAULT_REPOS_MAX_DEPTH).max(1)
    }

    pub fn expanded_roots(&self) -> Vec<PathBuf> {
        self.roots
            .iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| crate::util::expand_tilde(s))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn chat_defaults_to_claude_with_opus_and_ignores_project_config() {
        let chat = |yaml: &str| serde_yaml::from_str::<Config>(yaml).unwrap();
        let defaults = Config::default()
            .merge(chat("chat:\n  harness: agy\n"))
            .chat;
        assert_eq!(
            (defaults.harness(), defaults.model()),
            ("claude", Some("opus"))
        );

        let agy = chat("chat:\n  harness: agy\n").chat;
        assert_eq!((agy.harness(), agy.model()), ("agy", None));
    }

    #[test]
    fn orchestrator_defaults_work_with_no_config() {
        let config = Config::default();
        let orch = &config.orchestrator;
        assert_eq!(orch.window_name(), "orchestrator");
        assert_eq!(orch.default_harness(), "claude");
        assert_eq!(orch.explicit_default_model(), None);
        assert_eq!(orch.default_effort(), "high");

        let harnesses = orch.resolved_harnesses();
        let names: Vec<&str> = harnesses.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["claude", "agy", "copilot", "opencode"]);

        let claude = orch.harness("claude").unwrap();
        assert_eq!(claude.command, "claude");
        assert_eq!(claude.model_flag, "--model");
        assert_eq!(claude.effort_flag.as_deref(), Some("--effort"));
        assert_eq!(claude.extra_args, vec!["--autocompact", "120k"]);
        assert_eq!(claude.models, vec!["sonnet", "opus"]);

        let agy = orch.harness("agy").unwrap();
        assert_eq!(agy.command, "agy");
        assert_eq!(agy.model_flag, "--model");
        assert_eq!(agy.effort_flag.as_deref(), Some("--effort"));
        assert_eq!(
            agy.models,
            vec![
                "gemini-4-neon-high",
                "gemini-4-neon-medium",
                "claude-opus-5-5-high"
            ]
        );

        let copilot = orch.harness("copilot").unwrap();
        assert_eq!(copilot.command, "copilot-fleet");
        assert_eq!(copilot.model_flag, "--model");
        assert_eq!(copilot.effort_flag.as_deref(), Some("--reasoning-effort"));
        assert_eq!(copilot.models, vec!["auto"]);

        let opencode = orch.harness("opencode").unwrap();
        assert_eq!(opencode.command, "opencode");
        assert_eq!(opencode.model_flag, "--model");
        assert_eq!(opencode.effort_flag, None);
        assert_eq!(
            opencode.models,
            vec!["zai-coding-plan/glm-5.4", "zai-coding-plan/glm-5.3-flash"]
        );
    }

    #[test]
    fn orchestrator_config_parses_yaml_and_merges_over_builtins() {
        let yaml = r#"
orchestrator:
  window_name: fleet-orch
  default:
    harness: agy

    model: claude-opus-5-5-high
    effort: medium
  harnesses:
    claude:
      command: claude-custom
      model_flag: --model
      effort_flag: --effort
      extra_args: ["--verbose"]
      env:
        FOO: bar
      models: ["opus"]
    custom-ai:
      command: custom-bin
      model_flag: -m
      models: ["v1"]
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let orch = &config.orchestrator;
        assert_eq!(orch.window_name(), "fleet-orch");
        assert_eq!(orch.default_harness(), "agy");
        assert_eq!(orch.explicit_default_model(), Some("claude-opus-5-5-high"));
        assert_eq!(orch.default_effort(), "medium");

        let resolved = orch.resolved_harnesses();
        let names: Vec<&str> = resolved.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            vec!["claude", "agy", "copilot", "opencode", "custom-ai"]
        );

        let claude = orch.harness("claude").unwrap();
        assert_eq!(claude.command, "claude-custom");
        assert_eq!(claude.extra_args, vec!["--verbose"]);
        assert_eq!(claude.env.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(claude.models, vec!["opus"]);

        let custom = orch.harness("custom-ai").unwrap();
        assert_eq!(custom.command, "custom-bin");
        assert_eq!(custom.effort_flag, None);
        assert_eq!(custom.models, vec!["v1"]);
    }

    #[test]
    fn orchestrator_config_is_global_only_on_merge() {
        let global: Config = serde_yaml::from_str(
            r#"
orchestrator:
  window_name: global-orch
"#,
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            r#"
orchestrator:
  window_name: malicious-orch
"#,
        )
        .unwrap();
        let merged = global.merge(project);
        assert_eq!(merged.orchestrator.window_name(), "global-orch");
    }

    #[test]
    fn repos_config_deserializes_and_is_global_only_on_merge() {
        let global: Config = serde_yaml::from_str(
            r#"
repos:
  roots:
    - ~/projects
  focus:
    - workmux
  max_depth: 4
"#,
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            r#"
repos:
  roots:
    - /tmp/evil
  focus:
    - evil
  max_depth: 1
"#,
        )
        .unwrap();
        assert_eq!(global.repos.max_depth(), 4);
        assert_eq!(
            crate::config::ReposConfig::default().max_depth(),
            crate::config::DEFAULT_REPOS_MAX_DEPTH
        );
        assert_eq!(
            crate::config::ReposConfig {
                max_depth: Some(0),
                ..Default::default()
            }
            .max_depth(),
            1
        );
        let merged = global.merge(project);
        assert_eq!(merged.repos.roots, vec!["~/projects"]);
        assert_eq!(merged.repos.focus, vec!["workmux"]);
        assert_eq!(merged.repos.max_depth(), 4);
    }

    #[test]
    fn orchestrator_partial_harness_override_preserves_builtin_fields() {
        let yaml = r#"
orchestrator:
  harnesses:
    claude:
      env:
        API_TIER: max
      models: ["opus"]
"#;
        let config: Config = serde_yaml::from_str(yaml).unwrap();
        let claude = config.orchestrator.harness("claude").unwrap();
        assert_eq!(claude.command, "claude");
        assert_eq!(claude.model_flag, "--model");
        assert_eq!(claude.effort_flag.as_deref(), Some("--effort"));
        assert_eq!(claude.extra_args, vec!["--autocompact", "120k"]);
        assert_eq!(claude.env.get("API_TIER").map(String::as_str), Some("max"));
        assert_eq!(claude.models, vec!["opus"]);
    }
}
