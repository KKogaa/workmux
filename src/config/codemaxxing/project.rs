use crate::config::CodemaxxingConfig;
use crate::config::CodemaxxingEnvConfig;
use crate::config::Config;
use crate::config::DenyRule;
use crate::config::GuardsConfig;
use crate::config::codemaxxing::yaml::is_inline_codemaxxing_mapping;
use crate::config::codemaxxing::yaml::update_codemaxxing_yaml;
use crate::config::find_project_config;
use crate::config::global_config_path;
use crate::config::projects::resolve_project_override;
use crate::git;
use crate::state::StateStore;
use anyhow::Context as _;
use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

fn project_root_of_common_dir(common_dir: &Path) -> PathBuf {
    let common_dir = common_dir
        .canonicalize()
        .unwrap_or_else(|_| common_dir.to_path_buf());
    match common_dir.parent() {
        Some(parent) if common_dir.ends_with(".git") => parent.to_path_buf(),
        _ => common_dir,
    }
}

fn codemaxxing_project_root(dir: &Path) -> anyhow::Result<PathBuf> {
    git::get_git_common_dir_in(Some(dir)).map(|common| project_root_of_common_dir(&common))
}

pub(in crate::config) fn local_codemaxxing(store: &StateStore, dir: &Path) -> Option<bool> {
    let overrides = match store.codemaxxing_overrides() {
        Ok(overrides) => overrides,
        Err(error) => {
            tracing::warn!(%error, "unreadable codemaxxing state; codemaxxing is off");
            return Some(false);
        }
    };
    if overrides.is_empty() {
        return None;
    }
    overrides.get(&codemaxxing_project_root(dir).ok()?).copied()
}

pub fn try_project_codemaxxing_enabled(
    start_dir: &Path,
) -> anyhow::Result<(bool, Option<PathBuf>)> {
    codemaxxing_enabled_in(&StateStore::open_read_only()?, start_dir)
}

pub(in crate::config) fn codemaxxing_enabled_in(
    store: &StateStore,
    start_dir: &Path,
) -> anyhow::Result<(bool, Option<PathBuf>)> {
    if let Some(enabled) = local_codemaxxing(store, start_dir) {
        return Ok((enabled, Some(store.codemaxxing_path())));
    }
    if let Some(global) = Config::load_global()?
        && let Some((_, ov)) = resolve_project_override(&global, start_dir)
        && let Some(enabled) = ov.codemaxxing.as_ref().and_then(|c| c.enabled)
    {
        return Ok((enabled, global_config_path()));
    }
    let path = main_worktree_codemaxxing_config_path(start_dir)?;
    if !path.is_file() {
        return Ok((false, None));
    }
    let enabled = Config::load_from_path(&path)?.is_some_and(|cfg| cfg.is_codemaxxing());
    Ok((enabled, Some(path)))
}

pub fn codemaxxing_accept(start_dir: &Path) -> anyhow::Result<Vec<String>> {
    accept_with_global(Config::load_global()?, start_dir)
}

pub(in crate::config) fn accept_with_global(
    global: Option<Config>,
    start_dir: &Path,
) -> anyhow::Result<Vec<String>> {
    let project = match main_worktree_codemaxxing_config_path(start_dir) {
        Ok(path) => Config::load_from_path(&path)?,
        Err(_) => None,
    };
    let project_override_accept = global
        .as_ref()
        .and_then(|g| resolve_project_override(g, start_dir))
        .and_then(|(_, ov)| ov.codemaxxing.as_ref())
        .map(|cm| cm.accept.clone())
        .unwrap_or_default();
    let mut accept: Vec<String> = [global, project]
        .into_iter()
        .flatten()
        .filter_map(|config| config.codemaxxing)
        .flat_map(|codemaxxing| codemaxxing.accept)
        .collect();
    accept.extend(project_override_accept);
    Ok(accept)
}

pub fn project_codemaxxing_enabled(start_dir: &Path) -> bool {
    StateStore::open_read_only()
        .ok()
        .and_then(|store| local_codemaxxing(&store, start_dir))
        .or_else(|| {
            let global = Config::load_global().ok().flatten()?;
            resolve_project_override(&global, start_dir)?
                .1
                .codemaxxing
                .as_ref()?
                .enabled
        })
        .unwrap_or_else(|| {
            main_worktree_codemaxxing_config_path(start_dir)
                .is_ok_and(|path| read_enabled_switch_only(&path))
        })
}

pub(in crate::config) fn read_enabled_switch_only(path: &Path) -> bool {
    let Some(yaml) = std::fs::read_to_string(path)
        .ok()
        .and_then(|content| serde_yaml::from_str::<serde_yaml::Value>(&content).ok())
    else {
        return false;
    };
    yaml.get("codemaxxing")
        .and_then(|value| value.as_bool().or_else(|| value.get("enabled")?.as_bool()))
        .unwrap_or(false)
}

pub fn codemaxxing_deny_rules(start_dir: &Path) -> anyhow::Result<Vec<DenyRule>> {
    let global = Config::load_global()?;
    let project = match git::get_repo_root_for(start_dir) {
        Ok(_) => Config::load_from_path(&main_worktree_codemaxxing_config_path(start_dir)?)?,
        Err(_) => None,
    };
    let project_override_deny = global
        .as_ref()
        .and_then(|g| resolve_project_override(g, start_dir))
        .and_then(|(_, ov)| ov.codemaxxing.as_ref())
        .map(|cm| cm.deny.clone())
        .unwrap_or_default();
    let mut deny: Vec<DenyRule> = [global, project]
        .into_iter()
        .flatten()
        .filter_map(|config| config.codemaxxing)
        .flat_map(|codemaxxing| codemaxxing.deny)
        .collect();
    deny.extend(project_override_deny);
    Ok(deny)
}

pub(in crate::config) fn merge_codemaxxing(
    global: Option<CodemaxxingConfig>,
    project: Option<CodemaxxingConfig>,
) -> Option<CodemaxxingConfig> {
    if project.as_ref().is_some_and(|p| !p.guards.is_empty()) {
        tracing::warn!(
            "codemaxxing.guards in project config (.workmux.yaml) is ignored -- \
            move it to your global config (~/.config/workmux/config.yaml)"
        );
    }
    if project.as_ref().is_some_and(|p| !p.env.is_empty()) {
        tracing::warn!(
            "codemaxxing.env in project config (.workmux.yaml) is ignored -- \
            move it to your global config (~/.config/workmux/config.yaml)"
        );
    }
    if global.is_none() {
        return project.map(|mut p| {
            p.env = CodemaxxingEnvConfig::default();
            p.guards = GuardsConfig::default();
            p
        });
    }
    let global = global.unwrap_or_default();
    let project = project.unwrap_or_default();
    let mut deny = global.deny;
    deny.extend(project.deny);
    let mut accept = global.accept;
    accept.extend(project.accept);
    Some(CodemaxxingConfig {
        enabled: if global.enabled == Some(true) {
            Some(true)
        } else {
            project.enabled
        },
        deny,
        env: global.env,
        guards: global.guards,
        accept,
    })
}

pub fn project_codemaxxing_cached(
    global: Option<&Config>,
    overrides: &BTreeMap<PathBuf, bool>,
    dir: &Path,
    common_dir: Option<&Path>,
) -> bool {
    let key = common_dir
        .map(project_root_of_common_dir)
        .unwrap_or_else(|| dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()));
    overrides
        .get(&key)
        .copied()
        .or_else(|| {
            let global = global?;
            resolve_project_override(global, dir)?
                .1
                .codemaxxing
                .as_ref()?
                .enabled
        })
        .unwrap_or_else(|| {
            codemaxxing_in_config_dir(common_dir.and_then(Path::parent).unwrap_or(dir))
        })
}

fn codemaxxing_in_config_dir(dir: &Path) -> bool {
    for name in [".workmux.yaml", ".workmux.yml"] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Config::load_from_path(&candidate)
                .ok()
                .flatten()
                .is_some_and(|cfg| cfg.is_codemaxxing());
        }
    }
    false
}

pub fn set_project_codemaxxing(start_dir: &Path, enabled: bool) -> anyhow::Result<PathBuf> {
    set_codemaxxing_in(&StateStore::new()?, start_dir, enabled)
}

pub(in crate::config) fn set_codemaxxing_in(
    store: &StateStore,
    start_dir: &Path,
    enabled: bool,
) -> anyhow::Result<PathBuf> {
    let root = codemaxxing_project_root(start_dir)
        .context("Not inside a git repository; cannot set codemaxxing")?;
    store.set_codemaxxing_override(root, enabled)?;
    Ok(store.codemaxxing_path())
}

fn write_codemaxxing(path: &Path, enabled: bool) -> anyhow::Result<()> {
    let existing = if path.exists() {
        std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read {}", path.display()))?
    } else {
        String::new()
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    anyhow::ensure!(
        !existing.lines().any(is_inline_codemaxxing_mapping),
        "{}: set codemaxxing.enabled by hand, or write the mapping in block form",
        path.display()
    );
    std::fs::write(path, update_codemaxxing_yaml(&existing, enabled))
        .with_context(|| format!("Failed to write {}", path.display()))
}

pub(crate) fn main_worktree_codemaxxing_config_path(start_dir: &Path) -> anyhow::Result<PathBuf> {
    let main = git::get_main_worktree_root_in(Some(start_dir))
        .or_else(|_| git::get_repo_root_for(start_dir))
        .context("Not inside a git repository; cannot locate a project .workmux.yaml")?;
    let relative = git::worktree_root_if_present(start_dir)
        .ok()
        .flatten()
        .and_then(|root| {
            let start = start_dir.canonicalize().ok()?;
            let root = root.canonicalize().ok()?;
            start.strip_prefix(root).ok().map(Path::to_path_buf)
        })
        .unwrap_or_default();
    let nested = main.join(relative);
    let probe = if nested.is_dir() {
        nested
    } else {
        main.clone()
    };
    if let Some(location) = find_project_config(&probe)? {
        return Ok(location.config_path);
    }
    Ok(main.join(".workmux.yaml"))
}

pub fn global_codemaxxing_enabled() -> bool {
    global_config_path().is_some_and(|path| read_enabled_switch_only(&path))
}

pub fn set_global_codemaxxing(enabled: bool) -> anyhow::Result<PathBuf> {
    let path = match global_config_path() {
        Some(path) => path,
        None => crate::xdg::config_dir()?.join("config.yaml"),
    };
    write_codemaxxing(&path, enabled)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use crate::config::Config;
    use crate::config::codemaxxing::project::codemaxxing_enabled_in;
    use crate::config::testing::codemaxxing_project;
    use crate::config::testing::git_in;

    #[test]
    fn codemaxxing_accept_lists_add_up() {
        let global: Config = serde_yaml::from_str("codemaxxing:\n  accept: [a]\n").unwrap();
        let project: Config =
            serde_yaml::from_str("codemaxxing:\n  enabled: true\n  accept: [b]\n").unwrap();

        let merged = global.merge(project);

        assert!(merged.is_codemaxxing());
        assert_eq!(merged.codemaxxing.unwrap().accept, ["a", "b"]);
    }

    #[test]
    fn codemaxxing_accept_reads_global_and_main_worktree_config() {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-b", "main"]);
        std::fs::write(
            dir.path().join(".workmux.yaml"),
            "codemaxxing:\n  accept: [env:PROJECT_TOKEN]\n",
        )
        .unwrap();
        let global = serde_yaml::from_str("codemaxxing:\n  accept: [aws:default]\n").unwrap();

        let accept = super::accept_with_global(Some(global), dir.path()).unwrap();

        assert_eq!(accept, ["aws:default", "env:PROJECT_TOKEN"]);
    }

    #[test]
    fn codemaxxing_defaults_off_and_global_on_wins_over_project() {
        assert!(!Config::default().is_codemaxxing());

        let global_on: Config = serde_yaml::from_str("codemaxxing: true\n").unwrap();
        assert!(global_on.clone().merge(Config::default()).is_codemaxxing());
        let off: Config = serde_yaml::from_str("codemaxxing: false\n").unwrap();
        assert!(global_on.merge(off.clone()).is_codemaxxing());

        let global_off: Config = serde_yaml::from_str("codemaxxing: false\n").unwrap();
        let project_on: Config = serde_yaml::from_str("codemaxxing: true\n").unwrap();
        assert!(global_off.merge(project_on).is_codemaxxing());
        assert!(!Config::default().merge(off).is_codemaxxing());
    }

    #[test]
    fn codemaxxing_project_setting_enables_for_that_project() {
        let global = Config::default();
        let project: Config = serde_yaml::from_str("codemaxxing: true\n").unwrap();
        let merged = global.merge(project);
        assert!(merged.is_codemaxxing());
    }

    fn porcelain(dir: &std::path::Path) -> String {
        crate::cmd::Cmd::new("git")
            .workdir(dir)
            .args(&["status", "--porcelain"])
            .run_and_capture_stdout()
            .unwrap()
    }

    fn assert_toggle_everywhere(
        store: &crate::state::StateStore,
        main: &std::path::Path,
        linked: &std::path::Path,
        enabled: bool,
    ) {
        super::set_codemaxxing_in(store, &linked.join("backend"), enabled).unwrap();
        for checkout in [main, linked, &main.join("backend")] {
            let (actual, source) = codemaxxing_enabled_in(store, checkout).unwrap();
            assert_eq!(actual, enabled);
            assert_eq!(source, Some(store.codemaxxing_path()));
            assert_eq!(porcelain(checkout), "");
        }
    }

    #[test]
    fn codemaxxing_toggle_applies_to_every_worktree_and_leaves_git_clean() {
        let (_dir, main, linked, store) = codemaxxing_project("agent: claude\n");

        assert_toggle_everywhere(&store, &main, &linked, true);
        assert_toggle_everywhere(&store, &main, &linked, false);
    }

    #[test]
    fn local_codemaxxing_toggle_overrides_the_loaded_config() {
        use crate::test_support::{ISOLATED_TEST_CANARY, is_isolated_child, run_isolated_test};
        const NAME: &str = "config::codemaxxing::project::tests::local_codemaxxing_toggle_overrides_the_loaded_config";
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
        let (_dir, _main, linked, _store) = codemaxxing_project("codemaxxing: true\n");
        let loaded = || {
            Config::load_with_location_from(&linked, None)
                .unwrap()
                .0
                .is_codemaxxing()
        };

        assert!(loaded());
        crate::config::set_project_codemaxxing(&linked, false).unwrap();
        assert!(!loaded());
    }

    #[test]
    fn committed_codemaxxing_setting_applies_until_toggled_locally() {
        let (_dir, main, linked, store) = codemaxxing_project("codemaxxing: true\n");
        let common_dir = main.join(".git");
        let cached = || {
            crate::config::project_codemaxxing_cached(
                None,
                &store.codemaxxing_overrides().unwrap(),
                &linked,
                Some(&common_dir),
            )
        };

        assert!(codemaxxing_enabled_in(&store, &linked).unwrap().0);
        assert!(cached());

        super::set_codemaxxing_in(&store, &main, false).unwrap();
        assert!(!codemaxxing_enabled_in(&store, &linked).unwrap().0);
        assert!(!cached());
    }

    #[test]
    fn committed_codemaxxing_setting_is_read_from_the_main_worktree() {
        let (_dir, main, linked, store) = codemaxxing_project("agent: claude\n");
        std::fs::write(linked.join(".workmux.yaml"), "codemaxxing: true\n").unwrap();

        let (enabled, source) = codemaxxing_enabled_in(&store, &linked).unwrap();

        assert!(!enabled);
        assert_eq!(
            source.unwrap().canonicalize().unwrap(),
            main.join(".workmux.yaml").canonicalize().unwrap()
        );
    }

    #[test]
    fn unreadable_codemaxxing_state_fails_safe_to_off() {
        let (_dir, _main, linked, store) = codemaxxing_project("codemaxxing: true\n");
        std::fs::write(store.codemaxxing_path(), "not json").unwrap();

        assert!(!codemaxxing_enabled_in(&store, &linked).unwrap().0);
        assert!(super::set_codemaxxing_in(&store, &linked, true).is_err());
    }

    #[test]
    fn codemaxxing_cannot_be_set_outside_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".git"), "gitdir: missing\n").unwrap();
        let store = crate::state::StateStore::with_path(dir.path().join("state")).unwrap();

        assert!(super::set_codemaxxing_in(&store, dir.path(), true).is_err());
    }
}
