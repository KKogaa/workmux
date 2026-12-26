use crate::config::Config;
use crate::config::ConfigLocation;
use crate::config::codemaxxing::project::local_codemaxxing;
use crate::config::find_project_config;
use crate::config::global_config_path;
use crate::config::projects::apply_project_override;
use crate::config::projects::resolve_project_override;
use crate::config::projects::validate_projects_raw;
use crate::git;
use crate::state::StateStore;
use crate::util::PROJECT_PLACEHOLDER;
use crate::util::expand_project_placeholder;
use anyhow::Context as _;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use tracing::debug;

impl Config {
    pub fn load(cli_agent: Option<&str>) -> anyhow::Result<Self> {
        Self::load_with_override(cli_agent, None)
    }

    pub fn load_with_override(
        cli_agent: Option<&str>,
        config_override: Option<&Path>,
    ) -> anyhow::Result<Self> {
        Self::load_with_location(cli_agent, config_override).map(|(cfg, _)| cfg)
    }

    pub fn load_with_location(
        cli_agent: Option<&str>,
        config_override: Option<&Path>,
    ) -> anyhow::Result<(Self, Option<ConfigLocation>)> {
        let start_dir = std::env::current_dir().unwrap_or_default();
        Self::load_with_location_from_override(&start_dir, cli_agent, config_override)
    }

    pub fn load_with_location_from(
        start_dir: &std::path::Path,
        cli_agent: Option<&str>,
    ) -> anyhow::Result<(Self, Option<ConfigLocation>)> {
        Self::load_with_location_from_override(start_dir, cli_agent, None)
    }

    pub fn load_with_location_from_override(
        start_dir: &std::path::Path,
        cli_agent: Option<&str>,
        config_override: Option<&Path>,
    ) -> anyhow::Result<(Self, Option<ConfigLocation>)> {
        let frozen_path = std::env::var_os(crate::frozen_config::FROZEN_CONFIG_ENV);
        Self::load_with_location_from_sources(
            start_dir,
            cli_agent,
            config_override,
            frozen_path.as_deref().map(Path::new),
            crate::sandbox::guest::is_sandbox_guest(),
        )
    }

    fn load_with_location_from_sources(
        start_dir: &std::path::Path,
        cli_agent: Option<&str>,
        config_override: Option<&Path>,
        frozen_path: Option<&Path>,
        is_sandbox_guest: bool,
    ) -> anyhow::Result<(Self, Option<ConfigLocation>)> {
        if let Some(path) = frozen_path {
            if is_sandbox_guest {
                anyhow::bail!("Frozen configuration is only valid for host commands");
            }
            if config_override.is_some() {
                anyhow::bail!("Frozen configuration cannot be combined with --config");
            }
            return crate::frozen_config::load(path);
        }

        debug!(start_dir = %start_dir.display(), "config:loading with location from");
        let global_config = Self::load_global()?.unwrap_or_default();

        let (project_config, location) = if let Some(path) = config_override {
            let meta = std::fs::metadata(path)
                .with_context(|| format!("Config file not found: {}", path.display()))?;
            if meta.is_dir() {
                anyhow::bail!(
                    "--config path must be a file, not a directory: {}",
                    path.display()
                );
            }
            if !meta.is_file() {
                anyhow::bail!("--config path must be a regular file: {}", path.display());
            }
            let abs_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            let config = Self::load_from_path(&abs_path)?
                .ok_or_else(|| anyhow::anyhow!("Config file not found: {}", path.display()))?;
            let config_dir = abs_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| start_dir.to_path_buf());
            let location = ConfigLocation {
                config_path: abs_path,
                config_dir: config_dir.clone(),
                rel_dir: PathBuf::new(),
            };
            (config, Some(location))
        } else {
            let location = find_project_config(start_dir)?;
            let project_config = if let Some(ref loc) = location {
                Self::load_from_path(&loc.config_path)?.unwrap_or_default()
            } else {
                Self::default()
            };
            (project_config, location)
        };

        let defaults_root = location
            .as_ref()
            .and_then(|loc| {
                let repo_root = git::get_repo_root_for(start_dir).ok()?;
                if loc.config_dir.starts_with(&repo_root) {
                    Some(loc.config_dir.clone())
                } else {
                    Some(repo_root)
                }
            })
            .or_else(|| git::get_repo_root_for(start_dir).ok())
            .unwrap_or_else(|| start_dir.to_path_buf());

        let global_on = global_config.is_codemaxxing();
        let project_override =
            resolve_project_override(&global_config, &defaults_root).map(|(_, ov)| ov.clone());
        let mut config = Self::merge_and_apply_defaults(
            global_config,
            project_config,
            cli_agent,
            &defaults_root,
        )?;
        if let Some(ov) = project_override.as_ref() {
            config = apply_project_override(config, ov, global_on);
        }

        if !global_on
            && let Ok(store) = StateStore::open_read_only()
            && let Some(enabled) = local_codemaxxing(&store, start_dir)
        {
            config.codemaxxing.get_or_insert_default().enabled = Some(enabled);
        }

        if let Some(prefix) = config.window_prefix.as_deref()
            && prefix.contains(PROJECT_PLACEHOLDER)
            && let Ok(project_name) = git::config_project_name_in(Some(start_dir))
        {
            config.window_prefix = Some(expand_project_placeholder(prefix, &project_name));
        }

        debug!(
            agent = ?config.agent,
            has_location = location.is_some(),
            "config:loaded with location from"
        );
        Ok((config, location))
    }

    pub(super) fn load_from_path(path: &Path) -> anyhow::Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        debug!(path = %path.display(), "config:reading file");
        let contents = fs::read_to_string(path)?;
        validate_projects_raw(path, &contents)?;
        let config: Config = serde_yaml::from_str(&contents)
            .map_err(|e| anyhow::anyhow!("Failed to parse config at {}: {}", path.display(), e))?;
        Ok(Some(config))
    }

    pub(crate) fn load_global() -> anyhow::Result<Option<Self>> {
        if let Some(path) = global_config_path()
            && path.exists()
        {
            return Self::load_from_path(&path);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    #[test]
    fn frozen_source_bypasses_live_config_discovery() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".workmux.yaml"),
            "status_icons:\n  working: hostile\n",
        )
        .unwrap();

        let trusted = Config {
            selected_agent: Some("trusted-agent".to_string()),
            agent_type: Some("claude".to_string()),
            status_icons: crate::config::StatusIcons {
                working: Some("trusted".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let snapshot =
            crate::frozen_config::FrozenConfigGuard::capture_in(&trusted, None, root.path())
                .unwrap();

        let (loaded, location) = Config::load_with_location_from_sources(
            root.path(),
            Some("guest-agent"),
            None,
            Some(snapshot.path()),
            false,
        )
        .unwrap();

        assert_eq!(loaded.status_icons.working.as_deref(), Some("trusted"));
        assert_eq!(loaded.selected_agent.as_deref(), Some("trusted-agent"));
        assert_eq!(loaded.agent_type.as_deref(), Some("claude"));
        assert!(location.is_none());
    }

    #[test]
    fn frozen_source_rejects_config_override() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = crate::frozen_config::FrozenConfigGuard::capture_in(
            &Config::default(),
            None,
            root.path(),
        )
        .unwrap();
        let override_path = root.path().join("other.yaml");
        std::fs::write(&override_path, "{}").unwrap();

        let error = Config::load_with_location_from_sources(
            root.path(),
            None,
            Some(&override_path),
            Some(snapshot.path()),
            false,
        )
        .unwrap_err();

        assert!(error.to_string().contains("cannot be combined"));
    }

    #[test]
    fn frozen_source_rejects_guest_mode() {
        let root = tempfile::tempdir().unwrap();
        let snapshot = crate::frozen_config::FrozenConfigGuard::capture_in(
            &Config::default(),
            None,
            root.path(),
        )
        .unwrap();

        let error = Config::load_with_location_from_sources(
            root.path(),
            None,
            None,
            Some(snapshot.path()),
            true,
        )
        .unwrap_err();

        assert!(error.to_string().contains("only valid for host commands"));
    }

    #[test]
    fn frozen_source_env_is_authoritative_in_child_process() {
        const OUTPUT_ENV: &str = "WORKMUX_FROZEN_CONFIG_TEST_OUTPUT";

        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join(".workmux.yaml"),
            "status_icons:\n  working: hostile\n",
        )
        .unwrap();
        let trusted = Config {
            status_icons: crate::config::StatusIcons {
                working: Some("trusted".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let snapshot =
            crate::frozen_config::FrozenConfigGuard::capture_in(&trusted, None, root.path())
                .unwrap();
        let output_path = root.path().join("loaded-icon");

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "config::load::tests::frozen_source_env_subprocess_helper",
                "--nocapture",
            ])
            .env(crate::frozen_config::FROZEN_CONFIG_ENV, snapshot.path())
            .env(OUTPUT_ENV, &output_path)
            .env_remove("WM_SANDBOX_GUEST")
            .current_dir(root.path())
            .output()
            .unwrap();

        assert!(
            output.status.success(),
            "child test failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(std::fs::read_to_string(output_path).unwrap(), "trusted");
    }

    #[test]
    fn frozen_source_env_subprocess_helper() {
        const OUTPUT_ENV: &str = "WORKMUX_FROZEN_CONFIG_TEST_OUTPUT";
        let Some(output_path) = std::env::var_os(OUTPUT_ENV) else {
            return;
        };

        let config = Config::load(None).unwrap();
        std::fs::write(
            output_path,
            config
                .status_icons
                .working
                .expect("working icon in snapshot"),
        )
        .unwrap();
    }
}
