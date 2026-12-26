use crate::config::CodemaxxingConfig;
use crate::config::Config;
use crate::config::ForemanConfig;
use crate::config::global_config_path;
use crate::git;
use serde::Deserialize;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codemaxxing: Option<CodemaxxingConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreman: Option<ForemanConfig>,
}

fn is_path_project_key(key: &str) -> bool {
    key.starts_with('/') || key.starts_with('~') || key.starts_with("./")
}

fn validate_project_key(path: &Path, key: &str) -> anyhow::Result<()> {
    if key.trim().is_empty() {
        anyhow::bail!(
            "Failed to parse config at {}: projects.{:?}: key must not be empty",
            path.display(),
            key
        );
    }
    if is_path_project_key(key) {
        return Ok(());
    }
    let mut parts = key.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    if parts.next().is_some()
        || owner.is_empty()
        || repo.is_empty()
        || key.chars().any(char::is_whitespace)
    {
        anyhow::bail!(
            "Failed to parse config at {}: projects.{}: invalid project key (expected 'owner/repo' or path starting with '/', '~', or './')",
            path.display(),
            key
        );
    }
    Ok(())
}

pub(super) fn validate_projects_raw(path: &Path, contents: &str) -> anyhow::Result<()> {
    if !contents.contains("projects") {
        return Ok(());
    }
    let value: serde_yaml::Value = serde_yaml::from_str(contents)
        .map_err(|e| anyhow::anyhow!("Failed to parse config at {}: {}", path.display(), e))?;
    let Some(projects) = value
        .as_mapping()
        .and_then(|map| map.get("projects"))
        .and_then(serde_yaml::Value::as_mapping)
    else {
        return Ok(());
    };
    for (key_val, entry_val) in projects {
        let key = key_val.as_str().ok_or_else(|| {
            anyhow::anyhow!(
                "Failed to parse config at {}: projects: key must be a string",
                path.display()
            )
        })?;
        validate_project_key(path, key)?;
        serde_yaml::from_value::<ProjectOverride>(entry_val.clone()).map_err(|e| {
            anyhow::anyhow!(
                "Failed to parse config at {}: projects.{}: {}",
                path.display(),
                key,
                e
            )
        })?;
    }
    Ok(())
}

pub(super) fn resolve_project_override<'a>(
    global: &'a Config,
    dir: &Path,
) -> Option<(&'a str, &'a ProjectOverride)> {
    if global.projects.is_empty() {
        return None;
    }
    let main_root = git::get_main_worktree_root_in(Some(dir))
        .or_else(|_| git::get_repo_root_for(dir))
        .unwrap_or_else(|_| dir.to_path_buf());
    let canonical_root = main_root.canonicalize().unwrap_or(main_root);

    let config_dir = global_config_path().and_then(|p| p.parent().map(Path::to_path_buf));
    for (key, value) in &global.projects {
        if !is_path_project_key(key) {
            continue;
        }
        let expanded = if key.starts_with("./") {
            let Some(base) = config_dir.as_deref() else {
                continue;
            };
            base.join(key)
        } else {
            crate::util::expand_tilde(key)
        };
        let canonical_key = expanded.canonicalize().unwrap_or(expanded);
        if canonical_key == canonical_root {
            return Some((key.as_str(), value));
        }
    }

    let slug = git::get_repo_slug_in(Some(dir))?;
    global
        .projects
        .iter()
        .find(|(key, _)| !is_path_project_key(key) && key.eq_ignore_ascii_case(&slug))
        .map(|(key, value)| (key.as_str(), value))
}

pub(super) fn apply_project_override(
    mut config: Config,
    project_override: &ProjectOverride,
    global_on: bool,
) -> Config {
    if let Some(override_cm) = &project_override.codemaxxing {
        let cm = config.codemaxxing.get_or_insert_default();
        if !global_on && let Some(enabled) = override_cm.enabled {
            cm.enabled = Some(enabled);
        }
        cm.accept.extend(override_cm.accept.iter().cloned());
        cm.deny.extend(override_cm.deny.iter().cloned());
        if override_cm.env.deny.is_some() {
            cm.env.deny = override_cm.env.deny.clone();
        }
        if override_cm.env.allow.is_some() {
            cm.env.allow = override_cm.env.allow.clone();
        }
        if override_cm.guards.work_cloud_cli {
            cm.guards.work_cloud_cli = true;
        }
        if override_cm.guards.work_gh_account.is_some() {
            cm.guards.work_gh_account = override_cm.guards.work_gh_account.clone();
        }
    }
    if let Some(f) = &project_override.foreman {
        if f.cycle_interval_secs.is_some() {
            config.foreman.cycle_interval_secs = f.cycle_interval_secs;
        }
        if f.watchdog_interval_secs.is_some() {
            config.foreman.watchdog_interval_secs = f.watchdog_interval_secs;
        }
        if f.boundary_poll_secs.is_some() {
            config.foreman.boundary_poll_secs = f.boundary_poll_secs;
        }
        if f.handover_timeout_secs.is_some() {
            config.foreman.handover_timeout_secs = f.handover_timeout_secs;
        }
        if f.idle_after_secs.is_some() {
            config.foreman.idle_after_secs = f.idle_after_secs;
        }
        if f.digest_at.is_some() {
            config.foreman.digest_at = f.digest_at.clone();
        }
        if f.window.is_some() {
            config.foreman.window = f.window;
        }
        if f.max_orchestrators.is_some() {
            config.foreman.max_orchestrators = f.max_orchestrators;
        }
        if f.policy_command.is_some() {
            config.foreman.policy_command = f.policy_command.clone();
        }
        if f.policy_timeout_secs.is_some() {
            config.foreman.policy_timeout_secs = f.policy_timeout_secs;
        }
        if f.breaker.max_attempts.is_some() {
            config.foreman.breaker.max_attempts = f.breaker.max_attempts;
        }
        if f.breaker.loop_failures.is_some() {
            config.foreman.breaker.loop_failures = f.breaker.loop_failures;
        }
        if f.thrash.same_output.is_some() {
            config.foreman.thrash.same_output = f.thrash.same_output;
        }
        if f.thrash.cycles_without_merge.is_some() {
            config.foreman.thrash.cycles_without_merge = f.thrash.cycles_without_merge;
        }
        if f.thrash.max_quota_per_merge.is_some() {
            config.foreman.thrash.max_quota_per_merge = f.thrash.max_quota_per_merge;
        }
    }
    config
}

#[cfg(test)]
mod tests {
    use crate::config::Config;
    use crate::config::codemaxxing::project::codemaxxing_enabled_in;
    use crate::config::testing::codemaxxing_project;
    use crate::config::testing::git_in;

    #[test]
    fn projects_empty_leaves_config_identical() {
        let dir = tempfile::tempdir().unwrap();
        let global: Config = serde_yaml::from_str("agent: claude\n").unwrap();
        let project: Config = serde_yaml::from_str("agent: codex\n").unwrap();
        assert!(global.projects.is_empty());
        assert!(super::resolve_project_override(&global, dir.path()).is_none());
        let merged = global.merge(project);
        assert!(merged.projects.is_empty());
        assert_eq!(merged.agent.as_deref(), Some("codex"));
    }

    #[test]
    fn projects_is_global_only() {
        let global: Config = serde_yaml::from_str(
            "projects:\n  ExampleOwner/repo:\n    foreman:\n      max_orchestrators: 4\n",
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            "projects:\n  OtherOwner/repo:\n    foreman:\n      max_orchestrators: 9\n",
        )
        .unwrap();

        let merged = global.merge(project);
        assert_eq!(merged.projects.len(), 1);
        assert!(merged.projects.contains_key("ExampleOwner/repo"));
        assert!(!merged.projects.contains_key("OtherOwner/repo"));
    }

    #[test]
    fn projects_slug_and_path_matching_and_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let clone_https = dir.path().join("clone-https");
        let clone_ssh = dir.path().join("clone-ssh");
        let linked = dir.path().join("linked");

        for (repo, url) in [
            (&clone_https, "https://github.com/Acme/Widget.git"),
            (&clone_ssh, "git@github.com:acme/widget.git"),
        ] {
            std::fs::create_dir_all(repo).unwrap();
            git_in(repo, &["init", "-b", "main"]);
            git_in(repo, &["config", "user.email", "t@example.com"]);
            git_in(repo, &["config", "user.name", "T"]);
            git_in(repo, &["remote", "add", "origin", url]);
            std::fs::write(repo.join("README.md"), "hi\n").unwrap();
            git_in(repo, &["add", "."]);
            git_in(repo, &["commit", "-m", "init"]);
        }
        git_in(
            &clone_https,
            &[
                "worktree",
                "add",
                "-b",
                "feat",
                linked.to_str().unwrap(),
                "HEAD",
            ],
        );

        let yaml = format!(
            "projects:\n  ACME/widget:\n    foreman:\n      max_orchestrators: 3\n  {}:\n    foreman:\n      max_orchestrators: 7\n",
            clone_https.display()
        );
        let global: Config = serde_yaml::from_str(&yaml).unwrap();

        let (ssh_key, ssh_ov) = super::resolve_project_override(&global, &clone_ssh).unwrap();
        assert_eq!(ssh_key, "ACME/widget");
        assert_eq!(ssh_ov.foreman.as_ref().unwrap().max_orchestrators, Some(3));

        let (https_key, https_ov) = super::resolve_project_override(&global, &clone_https).unwrap();
        assert_eq!(https_key, clone_https.to_str().unwrap());
        assert_eq!(
            https_ov.foreman.as_ref().unwrap().max_orchestrators,
            Some(7)
        );

        let (linked_key, linked_ov) = super::resolve_project_override(&global, &linked).unwrap();
        assert_eq!(linked_key, clone_https.to_str().unwrap());
        assert_eq!(
            linked_ov.foreman.as_ref().unwrap().max_orchestrators,
            Some(7)
        );
    }

    #[test]
    fn projects_foreman_overrides_win_over_repo_and_global_defaults() {
        let global: Config = serde_yaml::from_str(
            "foreman:\n  max_orchestrators: 2\n  policy_command: global-policy\nprojects:\n  acme/app:\n    foreman:\n      policy_command: user-project-policy\n      max_orchestrators: 6\n      cycle_interval: 15s\n      breaker:\n        max_attempts: 9\n      thrash:\n        same_output: 5\n",
        )
        .unwrap();
        let project: Config = serde_yaml::from_str(
            "foreman:\n  policy_command: repo-policy-ignored\n  max_orchestrators: 1\n  cycle_interval: 99s\n  breaker:\n    max_attempts: 2\n  thrash:\n    same_output: 2\n",
        )
        .unwrap();

        let ov = global.projects.get("acme/app").unwrap().clone();
        let merged = global.merge(project);
        assert_eq!(
            merged.foreman.policy_command.as_deref(),
            Some("global-policy")
        );

        let overridden = super::apply_project_override(merged, &ov, false);
        assert_eq!(
            overridden.foreman.policy_command.as_deref(),
            Some("user-project-policy")
        );
        assert_eq!(overridden.foreman.max_orchestrators, Some(6));
        assert_eq!(overridden.foreman.cycle_interval_secs, Some(15));
        assert_eq!(overridden.foreman.breaker.max_attempts(), 9);
        assert_eq!(overridden.foreman.thrash.same_output(), 5);
    }

    #[test]
    fn projects_codemaxxing_helpers_and_runtime_toggle() {
        use crate::test_support::{ISOLATED_TEST_CANARY, is_isolated_child, run_isolated_test};
        const NAME: &str =
            "config::projects::tests::projects_codemaxxing_helpers_and_runtime_toggle";
        if !is_isolated_child(NAME) {
            let home = tempfile::tempdir().unwrap();
            let envs = [
                ("HOME", home.path()),
                ("XDG_CONFIG_HOME", home.path()),
                ("XDG_STATE_HOME", home.path()),
            ];
            run_isolated_test(NAME, home.path(), &envs);
            return;
        }
        println!("{}", ISOLATED_TEST_CANARY);

        let (_dir, main, linked, store) = codemaxxing_project(
            "codemaxxing:\n  enabled: false\n  accept:\n    - repo-accept\n  deny:\n    - name: repo-deny\n      pattern: repo-deny\n",
        );
        git_in(
            &main,
            &["remote", "add", "origin", "https://github.com/Acme/App.git"],
        );

        let global_path = crate::config::global_config_path().unwrap();
        std::fs::create_dir_all(global_path.parent().unwrap()).unwrap();
        std::fs::write(
            &global_path,
            "codemaxxing:\n  accept:\n    - global-accept\n  deny:\n    - name: global-deny\n      pattern: global-deny\nprojects:\n  acme/app:\n    codemaxxing:\n      enabled: true\n      accept:\n        - override-accept\n      deny:\n        - name: override-deny\n          pattern: override-deny\n    foreman:\n      policy_command: override-policy\n      max_orchestrators: 5\n",
        )
        .unwrap();

        let (cfg, _) = Config::load_with_location_from(&linked, None).unwrap();
        assert!(cfg.is_codemaxxing());
        assert_eq!(
            cfg.foreman.policy_command.as_deref(),
            Some("override-policy")
        );
        assert_eq!(cfg.foreman.max_orchestrators, Some(5));
        assert_eq!(
            crate::config::codemaxxing_accept(&linked).unwrap(),
            vec!["global-accept", "repo-accept", "override-accept"]
        );
        let deny_names: Vec<_> = crate::config::codemaxxing_deny_rules(&linked)
            .unwrap()
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(
            deny_names,
            vec!["global-deny", "repo-deny", "override-deny"]
        );

        let (enabled, source) = codemaxxing_enabled_in(&store, &linked).unwrap();
        assert!(enabled);
        assert_eq!(source, Some(global_path.clone()));
        assert!(crate::config::project_codemaxxing_enabled(&linked));

        let loaded_global = Config::load_global().unwrap();
        assert!(crate::config::project_codemaxxing_cached(
            loaded_global.as_ref(),
            &store.codemaxxing_overrides().unwrap(),
            &linked,
            Some(&main.join(".git")),
        ));

        crate::config::set_project_codemaxxing(&linked, false).unwrap();
        let xdg_store = crate::state::StateStore::open_read_only().unwrap();
        assert!(!crate::config::project_codemaxxing_enabled(&linked));
        assert!(!crate::config::project_codemaxxing_cached(
            loaded_global.as_ref(),
            &xdg_store.codemaxxing_overrides().unwrap(),
            &linked,
            Some(&main.join(".git")),
        ));

        let global_on: Config = serde_yaml::from_str(
            "codemaxxing: true\nprojects:\n  acme/app:\n    codemaxxing:\n      enabled: false\n",
        )
        .unwrap();
        let ov = global_on.projects.get("acme/app").unwrap().clone();
        let applied = super::apply_project_override(global_on, &ov, true);
        assert!(applied.is_codemaxxing());

        let relative_repo = global_path.parent().unwrap().join("rel-repo");
        std::fs::create_dir_all(&relative_repo).unwrap();
        let rel_cfg: Config = serde_yaml::from_str(
            "projects:\n  ./rel-repo:\n    foreman:\n      max_orchestrators: 8\n",
        )
        .unwrap();
        let (rel_key, rel_ov) = super::resolve_project_override(&rel_cfg, &relative_repo).unwrap();
        assert_eq!(rel_key, "./rel-repo");
        assert_eq!(rel_ov.foreman.as_ref().unwrap().max_orchestrators, Some(8));
    }

    #[test]
    fn projects_validation_errors_name_file_and_key() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            (
                "unknown-field",
                "projects:\n  acme/app:\n    bogus: true\n",
                "acme/app",
            ),
            (
                "invalid-duration",
                "projects:\n  acme/app:\n    foreman:\n      cycle_interval: forever\n",
                "acme/app",
            ),
            (
                "invalid-deny",
                "projects:\n  acme/app:\n    codemaxxing:\n      deny:\n        - name: bad\n          pattern: '['\n",
                "acme/app",
            ),
            (
                "empty-key",
                "projects:\n  '':\n    codemaxxing: true\n",
                "projects.",
            ),
            (
                "malformed-slug",
                "projects:\n  not-a-slug:\n    codemaxxing: true\n",
                "not-a-slug",
            ),
        ];

        for (name, yaml, expected_key) in cases {
            let path = dir.path().join(format!("{name}.yaml"));
            std::fs::write(&path, yaml).unwrap();
            let err = Config::load_from_path(&path).unwrap_err().to_string();
            assert!(
                err.contains(&path.display().to_string()),
                "{name}: missing path in error: {err}"
            );
            assert!(
                err.contains(expected_key),
                "{name}: missing key '{expected_key}' in error: {err}"
            );
        }
    }
}
