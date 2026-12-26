use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum NetworkPolicy {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedDomainDetails {
    pub host: String,
    #[serde(default)]
    pub allow_private_ips: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum AllowedDomainEntry {
    Plain(String),
    Detailed(AllowedDomainDetails),
}

impl AllowedDomainEntry {
    pub fn host(&self) -> &str {
        match self {
            Self::Plain(host) => host,
            Self::Detailed(details) => &details.host,
        }
    }

    pub fn allow_private_ips(&self) -> bool {
        match self {
            Self::Plain(_) => false,
            Self::Detailed(details) => details.allow_private_ips,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedDomainRule {
    pub host: String,
    pub allow_private_ips: bool,
}

pub const DEFAULT_NETWORK_MAX_CONNECTIONS: usize = 128;

pub const MAX_NETWORK_MAX_CONNECTIONS: usize = 1024;

#[derive(Debug, Deserialize, Serialize, Default, Clone)]
pub struct NetworkConfig {
    #[serde(default)]
    pub policy: Option<NetworkPolicy>,

    #[serde(default)]
    pub allowed_domains: Option<Vec<AllowedDomainEntry>>,

    #[serde(default)]
    pub max_connections: Option<usize>,
}

impl NetworkConfig {
    pub fn policy(&self) -> NetworkPolicy {
        self.policy.clone().unwrap_or(NetworkPolicy::Allow)
    }

    pub fn allowed_domains(&self) -> &[AllowedDomainEntry] {
        self.allowed_domains.as_deref().unwrap_or(&[])
    }

    pub fn max_connections(&self) -> usize {
        self.max_connections
            .unwrap_or(DEFAULT_NETWORK_MAX_CONNECTIONS)
    }

    pub fn allowed_domain_rules(&self) -> Vec<AllowedDomainRule> {
        self.allowed_domains()
            .iter()
            .map(|entry| AllowedDomainRule {
                host: entry.host().to_string(),
                allow_private_ips: entry.allow_private_ips(),
            })
            .collect()
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if let Some(max_connections) = self.max_connections
            && !(1..=MAX_NETWORK_MAX_CONNECTIONS).contains(&max_connections)
        {
            anyhow::bail!(
                "network.max_connections must be between 1 and {}",
                MAX_NETWORK_MAX_CONNECTIONS
            );
        }

        for entry in self.allowed_domains() {
            let host = entry.host();
            validate_domain(host)?;
            if entry.allow_private_ips() && host.starts_with("*.") {
                anyhow::bail!(
                    "allow_private_ips is only allowed for exact domains: {}",
                    host
                );
            }
        }
        Ok(())
    }
}

pub(in crate::config) fn validate_domain(domain: &str) -> anyhow::Result<()> {
    use std::net::IpAddr;
    if domain.parse::<IpAddr>().is_ok() {
        anyhow::bail!("IP literals not allowed in allowed_domains: {}", domain);
    }
    if domain.ends_with('.') {
        anyhow::bail!("trailing dot not allowed in domain: {}", domain);
    }
    if domain.contains('*') && !domain.starts_with("*.") {
        anyhow::bail!("invalid wildcard pattern (must be *.suffix): {}", domain);
    }
    if domain.is_empty() {
        anyhow::bail!("empty domain not allowed in allowed_domains");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::config::AllowedDomainDetails;
    use crate::config::AllowedDomainEntry;
    use crate::config::Config;
    use crate::config::NetworkConfig;
    use crate::config::NetworkPolicy;
    use crate::config::SandboxConfig;
    use crate::config::sandbox::network::validate_domain;
    use crate::config::testing::sandbox_network;

    #[test]
    fn network_policy_defaults_to_allow() {
        let config = SandboxConfig::default();
        assert_eq!(config.network.policy(), NetworkPolicy::Allow);
        assert!(!config.network_policy_is_deny());
    }

    #[test]
    fn network_policy_deny() {
        let config = SandboxConfig {
            network: NetworkConfig {
                policy: Some(NetworkPolicy::Deny),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(config.network.policy(), NetworkPolicy::Deny);
        assert!(config.network_policy_is_deny());
    }

    #[test]
    fn network_allowed_domains_default_empty() {
        let config = NetworkConfig::default();
        assert!(config.allowed_domains().is_empty());
    }

    #[test]
    fn network_max_connections_has_bounded_default() {
        let config = NetworkConfig::default();
        assert_eq!(
            config.max_connections(),
            crate::config::DEFAULT_NETWORK_MAX_CONNECTIONS
        );
        assert!(config.validate().is_ok());
    }

    #[test]
    fn network_max_connections_validation() {
        for max_connections in [0, crate::config::MAX_NETWORK_MAX_CONNECTIONS + 1] {
            let config = NetworkConfig {
                max_connections: Some(max_connections),
                ..Default::default()
            };
            assert!(config.validate().is_err());
        }

        let config = NetworkConfig {
            max_connections: Some(64),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
        assert_eq!(config.max_connections(), 64);
    }

    #[test]
    fn network_config_global_only() {
        let mut global = sandbox_network(NetworkPolicy::Deny, &["api.anthropic.com"]);
        global.sandbox.network.max_connections = Some(64);
        let mut project = sandbox_network(NetworkPolicy::Allow, &["evil.com"]);
        project.sandbox.network.max_connections = Some(32);

        let merged = global.merge(project);
        assert_eq!(merged.sandbox.network.policy(), NetworkPolicy::Deny);
        assert_eq!(merged.sandbox.network.max_connections(), 64);
        assert_eq!(
            merged.sandbox.network.allowed_domains(),
            &[AllowedDomainEntry::Plain("api.anthropic.com".to_string())]
        );
    }

    #[test]
    fn network_config_project_ignored_when_no_global() {
        let global = Config::default();
        let project = sandbox_network(NetworkPolicy::Deny, &["evil.com"]);

        let merged = global.merge(project);
        assert_eq!(merged.sandbox.network.policy(), NetworkPolicy::Allow);
        assert!(merged.sandbox.network.allowed_domains().is_empty());
    }

    #[test]
    fn network_config_uses_global() {
        let global = sandbox_network(NetworkPolicy::Deny, &["github.com"]);
        let project = Config::default();

        let merged = global.merge(project);
        assert_eq!(merged.sandbox.network.policy(), NetworkPolicy::Deny);
        assert_eq!(
            merged.sandbox.network.allowed_domains(),
            &[AllowedDomainEntry::Plain("github.com".to_string())]
        );
    }

    #[test]
    fn validate_domain_rejects_ip_literal() {
        assert!(validate_domain("192.168.1.1").is_err());
        assert!(validate_domain("127.0.0.1").is_err());
        assert!(validate_domain("::1").is_err());
    }

    #[test]
    fn validate_domain_rejects_trailing_dot() {
        assert!(validate_domain("example.com.").is_err());
    }

    #[test]
    fn validate_domain_rejects_malformed_wildcard() {
        assert!(validate_domain("foo.*.com").is_err());
        assert!(validate_domain("*foo.com").is_err());
    }

    #[test]
    fn validate_domain_rejects_empty() {
        assert!(validate_domain("").is_err());
    }

    #[test]
    fn validate_domain_accepts_valid() {
        assert!(validate_domain("example.com").is_ok());
        assert!(validate_domain("api.anthropic.com").is_ok());
        assert!(validate_domain("*.googleapis.com").is_ok());
        assert!(validate_domain("*.github.com").is_ok());
    }

    #[test]
    fn network_config_validate_catches_bad_domains() {
        let config = NetworkConfig {
            policy: Some(NetworkPolicy::Deny),
            allowed_domains: Some(vec![
                AllowedDomainEntry::Plain("good.com".to_string()),
                AllowedDomainEntry::Plain("192.168.1.1".to_string()),
            ]),
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn network_config_validate_passes_good_domains() {
        let config = NetworkConfig {
            policy: Some(NetworkPolicy::Deny),
            allowed_domains: Some(vec![
                AllowedDomainEntry::Plain("api.anthropic.com".to_string()),
                AllowedDomainEntry::Plain("*.github.com".to_string()),
                AllowedDomainEntry::Plain("registry.npmjs.org".to_string()),
            ]),
            ..Default::default()
        };
        assert!(config.validate().is_ok());
    }

    #[test]
    fn network_config_yaml_roundtrip() {
        let yaml = r#"
network:
  policy: deny
  allowed_domains:
    - api.anthropic.com
    - "*.github.com"
  max_connections: 64
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(config.network.policy(), NetworkPolicy::Deny);
        assert_eq!(config.network.allowed_domains().len(), 2);
        assert_eq!(config.network.max_connections(), 64);
        assert_eq!(
            config.network.allowed_domain_rules(),
            vec![
                crate::config::AllowedDomainRule {
                    host: "api.anthropic.com".to_string(),
                    allow_private_ips: false,
                },
                crate::config::AllowedDomainRule {
                    host: "*.github.com".to_string(),
                    allow_private_ips: false,
                },
            ]
        );
    }

    #[test]
    fn network_config_yaml_parses_private_domain_rule() {
        let yaml = r#"
network:
  policy: deny
  allowed_domains:
    - host: artifactory.example.com
      allow_private_ips: true
"#;
        let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();
        assert_eq!(
            config.network.allowed_domains(),
            &[AllowedDomainEntry::Detailed(AllowedDomainDetails {
                host: "artifactory.example.com".to_string(),
                allow_private_ips: true,
            })]
        );
    }

    #[test]
    fn network_config_yaml_rejects_unknown_allowed_domain_field() {
        let yaml = r#"
network:
  policy: deny
  allowed_domains:
    - host: artifactory.example.com
      alow_private: true
"#;
        assert!(serde_yaml::from_str::<SandboxConfig>(yaml).is_err());
    }

    #[test]
    fn network_config_validate_rejects_wildcard_private_rule() {
        let config = NetworkConfig {
            policy: Some(NetworkPolicy::Deny),
            allowed_domains: Some(vec![AllowedDomainEntry::Detailed(AllowedDomainDetails {
                host: "*.example.com".to_string(),
                allow_private_ips: true,
            })]),
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("allow_private_ips"));
    }

    #[test]
    fn network_config_load_rejects_wildcard_private_rule() {
        let config = Config {
            sandbox: SandboxConfig {
                network: NetworkConfig {
                    policy: Some(NetworkPolicy::Deny),
                    allowed_domains: Some(vec![AllowedDomainEntry::Detailed(
                        AllowedDomainDetails {
                            host: "*.example.com".to_string(),
                            allow_private_ips: true,
                        },
                    )]),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let err = Config::merge_and_apply_defaults(
            config,
            Config::default(),
            None,
            std::path::Path::new(""),
        )
        .unwrap_err();
        assert!(err.to_string().contains("Invalid sandbox network config"));
    }
}
