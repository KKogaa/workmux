use crate::config::Config;
use crate::config::ContainerConfig;
use crate::config::LimaConfig;
use crate::config::SandboxConfig;
use crate::config::SandboxRuntime;
use crate::config::SandboxTarget;
use crate::config::ToolchainMode;
use crate::config::testing::container_cfg;
use crate::config::testing::lima_cfg;
use crate::config::testing::sandbox_agent_config_dir;
use crate::config::testing::sandbox_cfg;
use std::collections::HashMap;

#[test]
fn sandbox_config_defaults() {
    let config = SandboxConfig::default();
    assert!(!config.is_enabled());
    assert_eq!(config.target(), SandboxTarget::Agent);
    assert!(config.env_passthrough().is_empty());
}

#[test]
fn sandbox_config_merge() {
    let global = Config {
        sandbox: SandboxConfig {
            enabled: Some(true),
            container: ContainerConfig {
                runtime: Some(SandboxRuntime::Docker),
                ..Default::default()
            },
            image: Some("global-image".to_string()),
            ..Default::default()
        },
        ..Default::default()
    };
    let project = Config {
        sandbox: SandboxConfig {
            image: Some("project-image".to_string()),
            container: ContainerConfig {
                runtime: Some(SandboxRuntime::Podman),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };

    let merged = global.merge(project);
    assert!(merged.sandbox.is_enabled());
    assert_eq!(merged.sandbox.resolved_image("claude"), "project-image");
    assert_eq!(merged.sandbox.runtime(), SandboxRuntime::Podman);
}

#[test]
fn sandbox_provision_merge_override() {
    let global = lima_cfg(|lima| lima.provision = Some("echo global".into()));
    let project = lima_cfg(|lima| lima.provision = Some("echo project".into()));
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.lima.provision_script(), Some("echo project"));
}

#[test]
fn sandbox_provision_merge_fallback() {
    let global = lima_cfg(|lima| lima.provision = Some("echo global".into()));
    let project = Config::default();
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.lima.provision_script(), Some("echo global"));
}

#[test]
fn sandbox_provision_empty_disables_global() {
    let global = lima_cfg(|lima| lima.provision = Some("echo global".into()));
    let project = lima_cfg(|lima| lima.provision = Some("".into()));
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.lima.provision, Some("".to_string()));
    assert_eq!(merged.sandbox.lima.provision_script(), None);
}

#[test]
fn sandbox_skip_default_provision_defaults_false() {
    let config = LimaConfig::default();
    assert!(!config.skip_default_provision());
}

#[test]
fn sandbox_skip_default_provision_merge() {
    let global = lima_cfg(|lima| lima.skip_default_provision = Some(true));
    let project = Config::default();
    let merged = global.merge(project);
    assert!(merged.sandbox.lima.skip_default_provision());
}

#[test]
fn sandbox_skip_default_provision_project_overrides() {
    let global = lima_cfg(|lima| lima.skip_default_provision = Some(true));
    let project = lima_cfg(|lima| lima.skip_default_provision = Some(false));
    let merged = global.merge(project);
    assert!(!merged.sandbox.lima.skip_default_provision());
}

#[test]
fn sandbox_toolchain_defaults_to_auto() {
    let config = SandboxConfig::default();
    assert_eq!(config.toolchain(), ToolchainMode::Auto);
}

#[test]
fn sandbox_toolchain_merge_project_overrides() {
    let global = Config {
        sandbox: SandboxConfig {
            toolchain: Some(ToolchainMode::Auto),
            ..Default::default()
        },
        ..Default::default()
    };
    let project = Config {
        sandbox: SandboxConfig {
            toolchain: Some(ToolchainMode::Off),
            ..Default::default()
        },
        ..Default::default()
    };
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.toolchain(), ToolchainMode::Off);
}

#[test]
fn sandbox_toolchain_merge_fallback_to_global() {
    let global = Config {
        sandbox: SandboxConfig {
            toolchain: Some(ToolchainMode::Devbox),
            ..Default::default()
        },
        ..Default::default()
    };
    let project = Config::default();
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.toolchain(), ToolchainMode::Devbox);
}

#[test]
fn test_sandbox_host_commands_default_empty() {
    let config = SandboxConfig::default();
    assert!(config.host_commands().is_empty());
}

#[test]
fn test_sandbox_host_commands_global_only() {
    let global = sandbox_cfg(|sandbox| {
        sandbox.host_commands = Some(vec!["just".into(), "cargo".into()]);
    });
    let project = sandbox_cfg(|sandbox| {
        sandbox.host_commands = Some(vec!["npm".into()]);
    });
    let merged = global.merge(project);
    assert_eq!(
        merged.sandbox.host_commands(),
        &["just".to_string(), "cargo".to_string()]
    );
}

#[test]
fn test_sandbox_host_commands_project_ignored_when_no_global() {
    let global = Config::default();
    let project = sandbox_cfg(|sandbox| sandbox.host_commands = Some(vec!["rm".into()]));
    let merged = global.merge(project);
    assert!(merged.sandbox.host_commands().is_empty());
}

#[test]
fn test_sandbox_host_commands_uses_global() {
    let global = sandbox_cfg(|sandbox| sandbox.host_commands = Some(vec!["just".into()]));
    let project = Config::default();
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.host_commands(), &["just".to_string()]);
}

#[test]
fn test_allow_unsandboxed_host_exec_defaults_false() {
    let config = SandboxConfig::default();
    assert!(!config.allow_unsandboxed_host_exec());
}

#[test]
fn test_allow_unsandboxed_host_exec_global_only() {
    let global = sandbox_cfg(|sandbox| {
        sandbox.dangerously_allow_unsandboxed_host_exec = Some(true);
    });
    let project = sandbox_cfg(|sandbox| {
        sandbox.dangerously_allow_unsandboxed_host_exec = Some(false);
    });
    let merged = global.merge(project);
    assert!(merged.sandbox.allow_unsandboxed_host_exec());
}

#[test]
fn test_allow_unsandboxed_host_exec_not_set_in_project() {
    let global = Config::default();
    let project = sandbox_cfg(|sandbox| {
        sandbox.dangerously_allow_unsandboxed_host_exec = Some(true);
    });
    let merged = global.merge(project);
    assert!(!merged.sandbox.allow_unsandboxed_host_exec());
}

#[test]
fn test_sandbox_rpc_host_global_only() {
    let global = sandbox_cfg(|sandbox| sandbox.rpc_host = Some("trusted.host".into()));
    let project = sandbox_cfg(|sandbox| sandbox.rpc_host = Some("evil.attacker.com".into()));
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.rpc_host, Some("trusted.host".to_string()));
}

#[test]
fn test_sandbox_rpc_host_project_ignored_when_no_global() {
    let global = Config::default();
    let project = sandbox_cfg(|sandbox| sandbox.rpc_host = Some("evil.attacker.com".into()));
    let merged = global.merge(project);
    assert!(merged.sandbox.rpc_host.is_none());
}

#[test]
fn test_sandbox_rpc_host_uses_global() {
    let global = sandbox_cfg(|sandbox| sandbox.rpc_host = Some("custom.host".into()));
    let project = Config::default();
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.rpc_host, Some("custom.host".to_string()));
}

#[test]
fn test_sandbox_image_project_overrides_global() {
    let global = sandbox_cfg(|sandbox| sandbox.image = Some("global:latest".into()));
    let project = sandbox_cfg(|sandbox| sandbox.image = Some("custom:latest".into()));
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.image, Some("custom:latest".to_string()));
}

#[test]
fn test_sandbox_image_project_used_when_no_global() {
    let global = Config::default();
    let project = sandbox_cfg(|sandbox| sandbox.image = Some("custom:latest".into()));
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.image, Some("custom:latest".to_string()));
}

#[test]
fn test_sandbox_image_falls_back_to_global() {
    let global = sandbox_cfg(|sandbox| sandbox.image = Some("global:latest".into()));
    let project = Config::default();
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.image, Some("global:latest".to_string()));
}

#[test]
fn test_excluded_files_default_empty() {
    let config = ContainerConfig::default();
    assert!(config.excluded_files().is_empty());
}

#[test]
fn test_excluded_files_accessor() {
    let config = ContainerConfig {
        excluded_files: Some(vec![".env".into(), ".env.local".into()]),
        ..Default::default()
    };
    assert_eq!(config.excluded_files(), &[".env", ".env.local"]);
}

#[test]
fn test_excluded_files_merge_project_is_ignored() {
    let global = container_cfg(|container| {
        container.excluded_files = Some(vec![".env".into()]);
    });
    let project = container_cfg(|container| {
        container.excluded_files = Some(vec![".env.production".into()]);
    });
    let merged = global.merge(project);
    assert_eq!(
        merged.sandbox.container.excluded_files,
        Some(vec![".env".into()])
    );
}

#[test]
fn test_excluded_files_merge_project_only_is_ignored() {
    let global = Config::default();
    let project = container_cfg(|container| {
        container.excluded_files = Some(vec![".env".into()]);
    });
    let merged = global.merge(project);
    assert_eq!(merged.sandbox.container.excluded_files, None);
}

#[test]
fn test_excluded_files_merge_inherits_global() {
    let global = container_cfg(|container| {
        container.excluded_files = Some(vec![".env".into()]);
    });
    let merged = global.merge(Config::default());
    assert_eq!(
        merged.sandbox.container.excluded_files,
        Some(vec![".env".into()])
    );
}

#[test]
fn test_sandbox_env_passthrough_global_only() {
    let global = sandbox_cfg(|sandbox| {
        sandbox.env_passthrough = Some(vec!["GITHUB_TOKEN".into()]);
    });
    let project = sandbox_cfg(|sandbox| {
        sandbox.env_passthrough = Some(vec!["AWS_SECRET_ACCESS_KEY".into()]);
    });
    let merged = global.merge(project);
    assert_eq!(
        merged.sandbox.env_passthrough,
        Some(vec!["GITHUB_TOKEN".to_string()])
    );
}

#[test]
fn test_sandbox_env_passthrough_project_ignored_when_no_global() {
    let global = Config::default();
    let project = sandbox_cfg(|sandbox| {
        sandbox.env_passthrough = Some(vec!["AWS_SECRET_ACCESS_KEY".into()]);
    });
    let merged = global.merge(project);
    assert!(merged.sandbox.env_passthrough.is_none());
}

#[test]
fn test_sandbox_env_passthrough_uses_global() {
    let global = sandbox_cfg(|sandbox| {
        sandbox.env_passthrough = Some(vec!["GITHUB_TOKEN".into()]);
    });
    let project = Config::default();
    let merged = global.merge(project);
    assert_eq!(
        merged.sandbox.env_passthrough,
        Some(vec!["GITHUB_TOKEN".to_string()])
    );
}

#[test]
fn sandbox_env_global_only() {
    let global = sandbox_cfg(|sandbox| {
        sandbox.env = Some(HashMap::from([("GH_TOKEN".into(), "global_token".into())]));
    });
    let project = sandbox_cfg(|sandbox| {
        sandbox.env = Some(HashMap::from([("GH_TOKEN".into(), "project_token".into())]));
    });
    let merged = global.merge(project);
    let env = merged.sandbox.env.unwrap();
    assert_eq!(env.get("GH_TOKEN").unwrap(), "global_token");
}

#[test]
fn sandbox_env_project_ignored_when_no_global() {
    let global = Config::default();
    let project = sandbox_cfg(|sandbox| {
        sandbox.env = Some(HashMap::from([("GH_TOKEN".into(), "project_token".into())]));
    });
    let merged = global.merge(project);
    assert!(merged.sandbox.env.is_none());
}

#[test]
fn sandbox_env_uses_global() {
    let global = sandbox_cfg(|sandbox| {
        sandbox.env = Some(HashMap::from([("GH_TOKEN".into(), "global_token".into())]));
    });
    let project = Config::default();
    let merged = global.merge(project);
    let env = merged.sandbox.env.unwrap();
    assert_eq!(env.get("GH_TOKEN").unwrap(), "global_token");
}

#[test]
fn sandbox_env_vars_accessor() {
    let config = SandboxConfig {
        env: Some(HashMap::from([("KEY".to_string(), "VALUE".to_string())])),
        ..Default::default()
    };
    let vars = config.env_vars();
    assert_eq!(vars.len(), 1);
    assert_eq!(vars[0], ("KEY", "VALUE"));
}

#[test]
fn sandbox_env_vars_accessor_empty() {
    let config = SandboxConfig::default();
    assert!(config.env_vars().is_empty());
}

#[test]
fn test_resolved_agent_config_dir_with_placeholder() {
    let config = SandboxConfig {
        agent_config_dir: Some("~/sandbox/{agent}".to_string()),
        ..Default::default()
    };
    let dir = config.resolved_agent_config_dir("claude").unwrap();
    let home = home::home_dir().unwrap();
    assert_eq!(dir, home.join("sandbox/claude"));
}

#[test]
fn test_resolved_agent_config_dir_without_placeholder() {
    let config = SandboxConfig {
        agent_config_dir: Some("~/my-config".to_string()),
        ..Default::default()
    };
    let dir = config.resolved_agent_config_dir("claude").unwrap();
    let home = home::home_dir().unwrap();
    assert_eq!(dir, home.join("my-config"));
}

#[test]
fn test_resolved_agent_config_dir_default() {
    let config = SandboxConfig::default();
    let dir = config
        .resolved_agent_config_dir_with_env("claude", |_| None)
        .unwrap();
    let home = home::home_dir().unwrap();
    assert_eq!(dir, home.join(".claude"));
    let dir = config
        .resolved_agent_config_dir_with_env("agy", |_| None)
        .unwrap();
    assert_eq!(dir, home.join(".gemini/antigravity-cli"));
    let dir = config
        .resolved_agent_config_dir_with_env("omp", |_| None)
        .unwrap();
    assert_eq!(dir, home.join(".omp/agent"));
}

#[test]
fn test_resolved_agent_config_dir_omp_with_pi_config_dir() {
    let config = SandboxConfig::default();
    let dir = config
        .resolved_agent_config_dir_with_env("omp", |key| {
            (key == "PI_CONFIG_DIR").then(|| std::ffi::OsString::from("custom-omp"))
        })
        .unwrap();
    let home = home::home_dir().unwrap();
    assert_eq!(dir, home.join("custom-omp/agent"));
}

#[test]
fn test_resolved_agent_config_dir_unknown_agent_default() {
    let config = SandboxConfig::default();
    assert!(config.resolved_agent_config_dir("unknown").is_none());
}

#[test]
fn test_resolved_agent_config_dir_unknown_agent_custom() {
    let config = SandboxConfig {
        agent_config_dir: Some("/custom/{agent}".to_string()),
        ..Default::default()
    };
    let dir = config.resolved_agent_config_dir("unknown").unwrap();
    assert_eq!(dir, std::path::PathBuf::from("/custom/unknown"));
}

#[test]
fn test_agent_config_dir_global_only() {
    let global = sandbox_agent_config_dir("~/global/{agent}");
    let project = sandbox_agent_config_dir("~/project/{agent}");
    let merged = global.merge(project);
    assert_eq!(
        merged.sandbox.agent_config_dir,
        Some("~/global/{agent}".to_string())
    );
}

#[test]
fn test_agent_config_dir_project_ignored_when_no_global() {
    let global = Config::default();
    let project = sandbox_agent_config_dir("~/project/{agent}");
    let merged = global.merge(project);
    assert!(merged.sandbox.agent_config_dir.is_none());
}

#[test]
fn sandbox_nested_yaml_format() {
    let yaml = r#"
enabled: true
backend: lima
lima:
  isolation: shared
  cpus: 16
  memory: 16GiB
container:
  runtime: podman
"#;
    let config: SandboxConfig = serde_yaml::from_str(yaml).unwrap();

    assert!(config.is_enabled());
    assert_eq!(
        config.lima.isolation(),
        crate::config::IsolationLevel::Shared
    );
    assert_eq!(config.lima.cpus(), 16);
    assert_eq!(config.lima.memory(), "16GiB");
    assert_eq!(config.container.runtime(), SandboxRuntime::Podman);
}
