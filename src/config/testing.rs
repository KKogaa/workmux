use crate::config::AllowedDomainEntry;
use crate::config::Config;
use crate::config::ContainerConfig;
use crate::config::ExtraMount;
use crate::config::LimaConfig;
use crate::config::NetworkConfig;
use crate::config::NetworkPolicy;
use crate::config::PaneConfig;
use crate::config::SandboxConfig;
use crate::config::SplitDirection;
use crate::test_support;
use tempfile::TempDir;

pub(super) fn cfg(edit: impl FnOnce(&mut Config)) -> Config {
    let mut config = Config::default();
    edit(&mut config);
    config
}

pub(super) fn sandbox_cfg(edit: impl FnOnce(&mut SandboxConfig)) -> Config {
    cfg(|config| edit(&mut config.sandbox))
}

pub(super) fn lima_cfg(edit: impl FnOnce(&mut LimaConfig)) -> Config {
    sandbox_cfg(|sandbox| edit(&mut sandbox.lima))
}

pub(super) fn container_cfg(edit: impl FnOnce(&mut ContainerConfig)) -> Config {
    sandbox_cfg(|sandbox| edit(&mut sandbox.container))
}

pub(super) fn sandbox_extra_mounts(paths: &[&str]) -> Config {
    sandbox_cfg(|sandbox| {
        sandbox.extra_mounts = Some(
            paths
                .iter()
                .map(|path| ExtraMount::Path((*path).to_string()))
                .collect(),
        );
    })
}

pub(super) fn sandbox_agent_config_dir(dir: &str) -> Config {
    sandbox_cfg(|sandbox| sandbox.agent_config_dir = Some(dir.to_string()))
}

pub(super) fn sandbox_network(policy: NetworkPolicy, domains: &[&str]) -> Config {
    sandbox_cfg(|sandbox| {
        sandbox.network = NetworkConfig {
            policy: Some(policy),
            allowed_domains: if domains.is_empty() {
                None
            } else {
                Some(
                    domains
                        .iter()
                        .map(|domain| AllowedDomainEntry::Plain((*domain).to_string()))
                        .collect(),
                )
            },
            ..Default::default()
        };
    })
}

pub(super) fn theme_cfg(edit: impl FnOnce(&mut crate::config::ThemeConfig)) -> Config {
    cfg(|config| edit(&mut config.theme))
}

pub(super) fn pane(command: &str) -> PaneConfig {
    PaneConfig {
        command: Some(command.into()),
        ..Default::default()
    }
}

pub(super) fn split_pane(command: &str) -> PaneConfig {
    PaneConfig {
        command: Some(command.into()),
        split: Some(SplitDirection::Horizontal),
        ..Default::default()
    }
}

pub(super) fn git_tempdir() -> TempDir {
    let temp = TempDir::new().unwrap();
    let mut command = std::process::Command::new("git");
    test_support::clear_local_git_env(&mut command);
    command
        .args(["init"])
        .current_dir(temp.path())
        .output()
        .unwrap();
    temp
}

pub(super) fn git_in(dir: &std::path::Path, args: &[&str]) {
    crate::cmd::Cmd::new("git")
        .workdir(dir)
        .args(args)
        .run()
        .unwrap();
}

pub(super) fn codemaxxing_project(
    yaml: &str,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    std::path::PathBuf,
    crate::state::StateStore,
) {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    let linked = dir.path().join("linked");
    std::fs::create_dir_all(main.join("backend")).unwrap();
    std::fs::write(main.join(".workmux.yaml"), yaml).unwrap();
    std::fs::write(main.join("backend/.workmux.yaml"), yaml).unwrap();
    git_in(&main, &["init", "-b", "main"]);
    git_in(&main, &["config", "user.email", "t@example.com"]);
    git_in(&main, &["config", "user.name", "t"]);
    git_in(&main, &["add", "."]);
    git_in(&main, &["commit", "-m", "init"]);
    git_in(&main, &["worktree", "add", "../linked", "-b", "wt"]);
    let store = crate::state::StateStore::with_path(dir.path().join("state")).unwrap();
    (dir, main, linked, store)
}
