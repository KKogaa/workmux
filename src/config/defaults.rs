use crate::config::Config;
use crate::config::PaneConfig;
use crate::config::SplitDirection;
use crate::config::options::validate_hook_shell;
use crate::config::validate_sidebar_views;
use anyhow::Context as _;
use std::fs;
use std::path::Path;

pub(super) const NODE_MODULES_CLEANUP_SCRIPT: &str =
    include_str!("../scripts/cleanup_node_modules.sh");

pub(super) const CLEANUP_NODE_MODULES_PLACEHOLDER: &str = "<cleanup-node-modules>";

const NODE_LOCKFILES: [&str; 3] = ["pnpm-lock.yaml", "package-lock.json", "yarn.lock"];

fn has_node_lockfile(root: &Path) -> bool {
    fn has_lockfile_in(dir: &Path) -> bool {
        NODE_LOCKFILES.iter().any(|name| dir.join(name).is_file())
    }

    if has_lockfile_in(root) {
        return true;
    }

    let Ok(entries) = fs::read_dir(root) else {
        return false;
    };

    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "node_modules" {
            return false;
        }
        entry.file_type().is_ok_and(|t| t.is_dir()) && has_lockfile_in(&entry.path())
    })
}

impl Config {
    pub(super) fn merge_and_apply_defaults(
        global_config: Self,
        project_config: Self,
        cli_agent: Option<&str>,
        defaults_root: &std::path::Path,
    ) -> anyhow::Result<Self> {
        let has_explicit_agent =
            cli_agent.is_some() || project_config.agent.is_some() || global_config.agent.is_some();

        let final_agent = cli_agent
            .map(|s| s.to_string())
            .or_else(|| project_config.agent.clone())
            .or_else(|| global_config.agent.clone())
            .unwrap_or_else(|| "claude".to_string());

        let mut config = global_config.merge(project_config);

        config.selected_agent = Some(final_agent.clone());

        if let Some(entry) = config.agents.get(&final_agent) {
            config.agent_type = entry.agent_type.clone();
            config.agent = Some(entry.command_or_default(&final_agent));
        } else {
            config.agent = Some(final_agent);
        }

        if !defaults_root.as_os_str().is_empty() {
            let has_node_modules = has_node_lockfile(defaults_root);

            if config.panes.is_none() && config.windows.is_none() {
                if defaults_root.join("CLAUDE.md").exists() || has_explicit_agent {
                    config.panes = Some(Self::agent_default_panes());
                } else {
                    config.panes = Some(Self::default_panes());
                }
            }

            if config.pre_remove.is_none() && has_node_modules {
                config.pre_remove = Some(vec![NODE_MODULES_CLEANUP_SCRIPT.to_string()]);
            }
        } else if config.panes.is_none() && config.windows.is_none() {
            if has_explicit_agent {
                config.panes = Some(Self::agent_default_panes());
            } else {
                config.panes = Some(Self::default_panes());
            }
        }

        if let Some(hooks) = config.pre_remove.as_mut() {
            for hook in hooks.iter_mut() {
                if hook.trim() == CLEANUP_NODE_MODULES_PLACEHOLDER {
                    *hook = NODE_MODULES_CLEANUP_SCRIPT.to_string();
                }
            }
        }

        if config.hook_shell.is_none() {
            config.hook_shell = Some(vec!["bash".to_string(), "-c".to_string()]);
        }
        validate_sidebar_views(config.sidebar.views.as_deref().unwrap_or_default())?;
        validate_hook_shell(config.hook_shell.as_deref())?;

        config
            .sandbox
            .network
            .validate()
            .context("Invalid sandbox network config")?;
        config
            .sandbox
            .container
            .validate()
            .context("Invalid sandbox container config")?;

        Ok(config)
    }

    fn default_panes_with_primary(command: Option<&str>) -> Vec<PaneConfig> {
        vec![
            PaneConfig {
                command: command.map(str::to_string),
                focus: true,
                ..Default::default()
            },
            PaneConfig {
                command: Some("clear".to_string()),
                split: Some(SplitDirection::Horizontal),
                ..Default::default()
            },
        ]
    }

    fn default_panes() -> Vec<PaneConfig> {
        Self::default_panes_with_primary(None)
    }

    fn agent_default_panes() -> Vec<PaneConfig> {
        Self::default_panes_with_primary(Some("<agent>"))
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;
    use crate::config::defaults::CLEANUP_NODE_MODULES_PLACEHOLDER;
    use crate::config::defaults::NODE_MODULES_CLEANUP_SCRIPT;

    fn pre_remove_default_for_root(root: &std::path::Path) -> Option<Vec<String>> {
        Config::merge_and_apply_defaults(Config::default(), Config::default(), None, root)
            .unwrap()
            .pre_remove
    }

    #[test]
    fn node_modules_cleanup_detects_lockfile_at_root() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("pnpm-lock.yaml"), "").unwrap();

        assert_eq!(
            pre_remove_default_for_root(root.path()),
            Some(vec![NODE_MODULES_CLEANUP_SCRIPT.to_string()])
        );
    }

    #[test]
    fn node_modules_cleanup_detects_lockfile_in_subdirectory() {
        let root = tempfile::tempdir().unwrap();
        let dashboard = root.path().join("dashboard");
        std::fs::create_dir(&dashboard).unwrap();
        std::fs::write(dashboard.join("pnpm-lock.yaml"), "").unwrap();

        assert_eq!(
            pre_remove_default_for_root(root.path()),
            Some(vec![NODE_MODULES_CLEANUP_SCRIPT.to_string()])
        );
    }

    #[test]
    fn node_modules_cleanup_ignores_lockfiles_below_depth_one() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("packages").join("app");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("yarn.lock"), "").unwrap();

        assert_eq!(pre_remove_default_for_root(root.path()), None);
    }

    #[test]
    fn node_modules_cleanup_ignores_lockfiles_in_hidden_dirs_and_node_modules() {
        let root = tempfile::tempdir().unwrap();
        for dir in [".cache", "node_modules"] {
            let dir = root.path().join(dir);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("package-lock.json"), "").unwrap();
        }

        assert_eq!(pre_remove_default_for_root(root.path()), None);
    }

    #[test]
    fn node_modules_cleanup_does_not_override_configured_pre_remove() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("yarn.lock"), "").unwrap();
        let project = Config {
            pre_remove: Some(vec![]),
            ..Default::default()
        };

        let config =
            Config::merge_and_apply_defaults(Config::default(), project, None, root.path())
                .unwrap();

        assert_eq!(config.pre_remove, Some(vec![]));
    }

    #[test]
    fn cleanup_node_modules_placeholder_expands_to_builtin_script() {
        let root = tempfile::tempdir().unwrap();
        let project = Config {
            pre_remove: Some(vec![
                "cp -r test-results/ /tmp/out".to_string(),
                CLEANUP_NODE_MODULES_PLACEHOLDER.to_string(),
            ]),
            ..Default::default()
        };

        let config =
            Config::merge_and_apply_defaults(Config::default(), project, None, root.path())
                .unwrap();

        assert_eq!(
            config.pre_remove,
            Some(vec![
                "cp -r test-results/ /tmp/out".to_string(),
                NODE_MODULES_CLEANUP_SCRIPT.to_string(),
            ])
        );
    }

    #[test]
    fn cleanup_node_modules_placeholder_expands_when_inherited_from_global() {
        let root = tempfile::tempdir().unwrap();
        let global = Config {
            pre_remove: Some(vec![CLEANUP_NODE_MODULES_PLACEHOLDER.to_string()]),
            ..Default::default()
        };
        let project = Config {
            pre_remove: Some(vec!["<global>".to_string(), "echo done".to_string()]),
            ..Default::default()
        };

        let config = Config::merge_and_apply_defaults(global, project, None, root.path()).unwrap();

        assert_eq!(
            config.pre_remove,
            Some(vec![
                NODE_MODULES_CLEANUP_SCRIPT.to_string(),
                "echo done".to_string(),
            ])
        );
    }

    #[cfg(unix)]
    fn wait_until_dir_has_only(dir: &std::path::Path, expected_names: &[&str]) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        // lint-allow(unbounded-loop): polls until background rm finishes, bounded by deadline
        loop {
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            if names == expected_names || std::time::Instant::now() >= deadline {
                assert_eq!(names, expected_names);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    fn run_cleanup_script(worktree: &std::path::Path, tmpdir: &std::path::Path) {
        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg(NODE_MODULES_CLEANUP_SCRIPT)
            .current_dir(worktree)
            .env("TMPDIR", tmpdir)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "cleanup script failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_node_modules_moves_to_parent_and_removes_trash_dir() {
        let parent = tempfile::tempdir().unwrap();
        let tmpdir = tempfile::tempdir().unwrap();
        let worktree = parent.path().join("wt");
        let root_nm = worktree.join("node_modules/pkg");
        let nested_nm = worktree.join("packages/app/node_modules/dep");
        std::fs::create_dir_all(&root_nm).unwrap();
        std::fs::create_dir_all(&nested_nm).unwrap();
        std::fs::write(root_nm.join("index.js"), "ok").unwrap();
        std::fs::write(nested_nm.join("index.js"), "ok").unwrap();

        run_cleanup_script(&worktree, tmpdir.path());

        assert!(!worktree.join("node_modules").exists());
        assert!(!worktree.join("packages/app/node_modules").exists());
        assert_eq!(std::fs::read_dir(tmpdir.path()).unwrap().count(), 0);
        wait_until_dir_has_only(parent.path(), &["wt"]);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_node_modules_leaves_no_trash_dir_when_empty() {
        let parent = tempfile::tempdir().unwrap();
        let tmpdir = tempfile::tempdir().unwrap();
        let worktree = parent.path().join("wt");
        std::fs::create_dir_all(worktree.join("src")).unwrap();

        run_cleanup_script(&worktree, tmpdir.path());

        wait_until_dir_has_only(parent.path(), &["wt"]);
        assert_eq!(std::fs::read_dir(tmpdir.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_node_modules_falls_back_to_tmpdir_when_parent_readonly() {
        use std::os::unix::fs::PermissionsExt;

        let parent = tempfile::tempdir().unwrap();
        let tmpdir = tempfile::tempdir().unwrap();
        let worktree = parent.path().join("wt");
        let nm = worktree.join("node_modules/pkg");
        std::fs::create_dir_all(&nm).unwrap();
        std::fs::write(nm.join("index.js"), "ok").unwrap();

        let original_mode = std::fs::metadata(parent.path()).unwrap().permissions();
        let mut readonly = original_mode.clone();
        readonly.set_mode(0o555);
        std::fs::set_permissions(parent.path(), readonly).unwrap();

        let can_write = std::fs::File::create(parent.path().join(".probe")).is_ok();
        let result = if can_write {
            let _ = std::fs::remove_file(parent.path().join(".probe"));
            Ok(())
        } else {
            std::panic::catch_unwind(|| run_cleanup_script(&worktree, tmpdir.path()))
        };

        std::fs::set_permissions(parent.path(), original_mode).unwrap();
        if can_write {
            return;
        }
        result.unwrap_or_else(|e| std::panic::resume_unwind(e));

        assert!(!worktree.join("node_modules").exists());
        wait_until_dir_has_only(parent.path(), &["wt"]);
        wait_until_dir_has_only(tmpdir.path(), &[]);
    }
}
