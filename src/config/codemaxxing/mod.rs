use serde::Deserialize;
use serde::Serialize;
pub(super) mod project;
pub use project::*;
pub(super) mod yaml;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodemaxxingEnvConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
}

impl CodemaxxingEnvConfig {
    pub fn is_empty(&self) -> bool {
        self.deny.is_none() && self.allow.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuardsConfig {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub work_cloud_cli: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_gh_account: Option<String>,
}

impl GuardsConfig {
    pub fn is_empty(&self) -> bool {
        !self.work_cloud_cli && self.work_gh_account.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CodemaxxingConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,

    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<DenyRule>,

    #[serde(default, skip_serializing_if = "CodemaxxingEnvConfig::is_empty")]
    pub env: CodemaxxingEnvConfig,

    #[serde(default, skip_serializing_if = "GuardsConfig::is_empty")]
    pub guards: GuardsConfig,

    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub accept: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodemaxxingMapping {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    deny: Vec<DenyRule>,
    #[serde(default)]
    env: CodemaxxingEnvConfig,
    #[serde(default)]
    guards: GuardsConfig,
    #[serde(default)]
    accept: Vec<String>,
}

impl<'de> Deserialize<'de> for CodemaxxingConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        match serde_yaml::Value::deserialize(deserializer)? {
            serde_yaml::Value::Bool(enabled) => Ok(Self {
                enabled: Some(enabled),
                ..Self::default()
            }),
            serde_yaml::Value::Mapping(mapping) => {
                if let Some((key, _)) = mapping.iter().find(|(_, value)| value.is_null()) {
                    let key = key.as_str().unwrap_or("?");
                    return Err(D::Error::custom(format!("codemaxxing.{key} has no value")));
                }
                let blank = mapping
                    .get("deny")
                    .and_then(serde_yaml::Value::as_sequence)
                    .into_iter()
                    .flatten()
                    .filter_map(serde_yaml::Value::as_mapping)
                    .flat_map(|rule| rule.iter())
                    .find(|(_, value)| value.is_null());
                if let Some((key, _)) = blank {
                    let key = key.as_str().unwrap_or("?");
                    return Err(D::Error::custom(format!(
                        "codemaxxing.deny: {key} has no value"
                    )));
                }
                let raw: CodemaxxingMapping =
                    serde_yaml::from_value(serde_yaml::Value::Mapping(mapping))
                        .map_err(|e| D::Error::custom(format!("codemaxxing: {e}")))?;
                for rule in &raw.deny {
                    rule.validate().map_err(D::Error::custom)?;
                }
                Ok(Self {
                    enabled: raw.enabled,
                    deny: raw.deny,
                    env: raw.env,
                    guards: raw.guards,
                    accept: raw.accept,
                })
            }
            _ => Err(D::Error::custom(
                "codemaxxing must be true, false or a mapping",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DenyRule {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

impl DenyRule {
    fn validate(&self) -> Result<(), String> {
        let name = &self.name;
        if name.trim().is_empty() {
            return Err("codemaxxing.deny: a rule has an empty name".to_string());
        }
        if self.tool.is_none() && self.pattern.is_none() {
            return Err(format!(
                "codemaxxing.deny: rule '{name}' needs a tool or a pattern"
            ));
        }
        for regex in [&self.tool, &self.pattern].into_iter().flatten() {
            if regex.is_empty() {
                return Err(format!(
                    "codemaxxing.deny: rule '{name}' has an empty regex"
                ));
            }
            regex::Regex::new(regex)
                .map_err(|e| format!("codemaxxing.deny: rule '{name}': {e}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn codemaxxing_mapping_parses_and_deny_rules_add_up() {
        let global: Config = serde_yaml::from_str(
            "codemaxxing:\n  enabled: true\n  deny:\n    - name: a\n      pattern: x\n",
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            "codemaxxing:\n  enabled: false\n  deny:\n    - name: b\n      tool: Bash\n",
        )
        .unwrap();
        let merged = global.merge(project);
        assert!(merged.is_codemaxxing());
        let names: Vec<_> = merged.codemaxxing.unwrap().deny;
        let names: Vec<_> = names.iter().map(|rule| rule.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn invalid_codemaxxing_config_is_an_error() {
        for yaml in [
            "codemaxxing: yes please\n",
            "codemaxxing:\n  deny:\n",
            "codemaxxing:\n  denny: []\n",
            "codemaxxing:\n  deny:\n    - name: a\n",
            "codemaxxing:\n  deny:\n    - name: a\n      tool: ^Bash$\n      pattern:\n",
            "codemaxxing:\n  deny:\n    - pattern: x\n",
            "codemaxxing:\n  deny:\n    - name: a\n      pattern: '('\n",
            "codemaxxing:\n  deny:\n    - name: a\n      pattern: ''\n",
        ] {
            assert!(serde_yaml::from_str::<Config>(yaml).is_err(), "{yaml}");
        }
    }

    #[test]
    fn invalid_deny_list_leaves_codemaxxing_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, "codemaxxing:\n  enabled: true\n  deny:\n").unwrap();
        assert!(super::read_enabled_switch_only(&path));
    }

    #[test]
    fn codemaxxing_mapping_parses_env_and_is_global_only() {
        let global_yaml = r#"
codemaxxing:
  enabled: true
  env:
    deny: ["*_TOKEN", "AWS_*"]
    allow: ["ANTHROPIC_AUTH_TOKEN"]
"#;
        let project_yaml = r#"
codemaxxing:
  enabled: false
  env:
    deny: []
    allow: ["*"]
"#;
        let global: Config = serde_yaml::from_str(global_yaml).unwrap();
        let global_env = &global.codemaxxing.as_ref().unwrap().env;
        assert!(global.is_codemaxxing());
        assert_eq!(
            global_env.deny.as_deref(),
            Some(&["*_TOKEN".to_string(), "AWS_*".to_string()][..])
        );
        assert_eq!(
            global_env.allow.as_deref(),
            Some(&["ANTHROPIC_AUTH_TOKEN".to_string()][..])
        );

        let project: Config = serde_yaml::from_str(project_yaml).unwrap();
        let merged = global.clone().merge(project.clone());
        assert!(merged.is_codemaxxing());
        assert_eq!(
            merged.codemaxxing.as_ref().unwrap().env,
            global.codemaxxing.as_ref().unwrap().env
        );

        let merged_no_global = Config::default().merge(project);
        assert!(
            merged_no_global
                .codemaxxing
                .as_ref()
                .unwrap()
                .env
                .is_empty()
        );
    }
}
