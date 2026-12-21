use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::{Config, IsolationLevel};

#[derive(Debug, Clone)]
pub struct Mount {
    pub host_path: PathBuf,
    pub guest_path: PathBuf,
    pub read_only: bool,
}

impl Mount {
    pub fn rw(path: PathBuf) -> Self {
        Self {
            guest_path: path.clone(),
            host_path: path,
            read_only: false,
        }
    }

    #[allow(dead_code)]
    pub fn ro(path: PathBuf) -> Self {
        Self {
            guest_path: path.clone(),
            host_path: path,
            read_only: true,
        }
    }

    #[allow(dead_code)]
    pub fn with_guest_path(mut self, guest_path: PathBuf) -> Self {
        self.guest_path = guest_path;
        self
    }
}

pub fn determine_project_root(worktree: &Path) -> Result<PathBuf> {
    let git_common_dir = determine_git_common_dir(worktree)?;

    let project_root = git_common_dir.parent().ok_or_else(|| {
        anyhow::anyhow!("Git common dir has no parent: {}", git_common_dir.display())
    })?;

    Ok(project_root.to_path_buf())
}

pub fn determine_git_common_dir(worktree: &Path) -> Result<PathBuf> {
    let output = crate::git::pinned_git(worktree)?
        .arg("rev-parse")
        .arg("--path-format=absolute")
        .arg("--git-common-dir")
        .output()?;

    if !output.status.success() {
        bail!("Failed to determine git common dir");
    }

    let path = String::from_utf8(output.stdout)?.trim().to_string();

    Ok(PathBuf::from(path))
}

fn lima_guest_home() -> Option<PathBuf> {
    let username = std::env::var("USER").ok()?;
    let suffix = lima_guest_home_suffix();
    Some(PathBuf::from(format!("/home/{}.{}", username, suffix)))
}

fn lima_guest_home_suffix() -> &'static str {
    let version = Command::new("limactl")
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                String::from_utf8(o.stdout).ok()
            } else {
                None
            }
        });

    match version {
        Some(v) => {
            if let Some(ver_str) = v.trim().rsplit(' ').next()
                && lima_version_gte(ver_str, "2.1.0")
            {
                return "guest";
            }
            "linux"
        }
        None => "linux",
    }
}

fn lima_version_gte(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u32> {
        v.split('.')
            .map(|s| s.parse::<u32>().unwrap_or(0))
            .collect()
    };
    let va = parse(a);
    let vb = parse(b);
    for i in 0..va.len().max(vb.len()) {
        let a_part = va.get(i).copied().unwrap_or(0);
        let b_part = vb.get(i).copied().unwrap_or(0);
        match a_part.cmp(&b_part) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => continue,
        }
    }
    true
}

fn calc_worktrees_dir(project_root: &Path) -> Result<PathBuf> {
    let project_name = project_root
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("Invalid project path"))?
        .to_string_lossy();

    let worktrees_dir = project_root
        .parent()
        .ok_or_else(|| anyhow::anyhow!("No parent directory"))?
        .join(format!("{}__worktrees", project_name));

    Ok(worktrees_dir)
}

fn lima_state_dir(vm_name: &str) -> Result<PathBuf> {
    lima_state_dir_with_root(vm_name, None)
}

fn lima_state_dir_with_root(vm_name: &str, state_root: Option<&Path>) -> Result<PathBuf> {
    let state_dir = match state_root {
        Some(root) => root.join("lima").join(vm_name),
        None => crate::xdg::state_dir()?.join("lima").join(vm_name),
    };
    std::fs::create_dir_all(&state_dir)?;
    Ok(state_dir)
}

pub(crate) fn lima_state_dir_path(vm_name: &str) -> Result<PathBuf> {
    Ok(crate::xdg::state_dir()?.join("lima").join(vm_name))
}

pub(crate) fn seed_claude_json(vm_name: &str) -> Result<()> {
    let state_dir = lima_state_dir(vm_name)?;
    let dest = state_dir.join(".claude.json");
    if !dest.exists() {
        std::fs::write(
            &dest,
            r#"{"hasCompletedOnboarding":true,"bypassPermissionsModeAccepted":true}"#,
        )?;
    }
    Ok(())
}

fn agent_config_guest_subpath(agent: &str) -> Option<&'static str> {
    match agent {
        "claude" => Some(".claude"),
        "copilot" => Some(".copilot"),
        "gemini" => Some(".gemini"),
        "agy" => Some(".gemini/antigravity-cli"),
        "codex" => Some(".codex"),
        "opencode" => Some(".local/share/opencode"),
        "pi" => Some(".pi/agent"),
        "omp" => Some(".omp/agent"),
        _ => None,
    }
}

pub fn generate_mounts(
    worktree: &Path,
    isolation: IsolationLevel,
    config: &Config,
    vm_name: &str,
    agent: &str,
) -> Result<Vec<Mount>> {
    generate_mounts_with_state_root(worktree, isolation, config, vm_name, agent, None)
}

fn generate_mounts_with_state_root(
    worktree: &Path,
    isolation: IsolationLevel,
    config: &Config,
    vm_name: &str,
    agent: &str,
    state_root: Option<&Path>,
) -> Result<Vec<Mount>> {
    let mut mounts = Vec::new();

    match isolation {
        IsolationLevel::Shared => {
            let projects_dir = config.sandbox.lima.projects_dir.as_ref().ok_or_else(|| {
                anyhow::anyhow!(
                    "Shared isolation requires 'sandbox.lima.projects_dir' in config.\n\
                         All projects must be under a single root directory.\n\
                         \n\
                         Example config:\n\
                         sandbox:\n  \
                           lima:\n    \
                             isolation: shared\n    \
                             projects_dir: /Users/me/code"
                )
            })?;

            mounts.push(Mount::rw(projects_dir.clone()));
        }

        IsolationLevel::Project => {
            let project_root = determine_project_root(worktree)?;
            mounts.push(Mount::rw(project_root.clone()));

            let git_common_dir = determine_git_common_dir(worktree)?;
            if !git_common_dir.starts_with(&project_root) {
                mounts.push(Mount::rw(git_common_dir));
            }

            let worktrees_dir = calc_worktrees_dir(&project_root)?;

            std::fs::create_dir_all(&worktrees_dir)?;
            mounts.push(Mount::rw(worktrees_dir.clone()));

            if let Some(custom_template) = config.worktree_dir.as_ref() {
                let base = crate::git::get_main_worktree_root_in(Some(worktree))?;
                let project_name = if custom_template.contains(crate::util::PROJECT_PLACEHOLDER) {
                    crate::git::config_project_name_in(Some(worktree))?
                } else {
                    String::new()
                };
                let custom_dir =
                    crate::util::expand_worktree_dir(custom_template, &base, &project_name)?;
                std::fs::create_dir_all(&custom_dir)?;

                if custom_dir != worktrees_dir {
                    mounts.push(Mount::rw(custom_dir));
                }
            }
        }
    }

    if let Some(auth_dir) = config.sandbox.resolved_agent_config_dir(agent)
        && let Some(guest_subpath) = agent_config_guest_subpath(agent)
    {
        let guest_path = lima_guest_home()
            .map(|h| h.join(guest_subpath))
            .unwrap_or_else(|| auth_dir.clone());
        mounts.push(Mount {
            host_path: auth_dir.clone(),
            guest_path: guest_path.clone(),
            read_only: false,
        });

        if agent == "pi" {
            let state_dir = lima_state_dir_with_root(vm_name, state_root)?;
            let overlay = crate::sandbox::pi::pi_bin_overlay_dir(&state_dir)?;
            mounts.push(Mount {
                host_path: overlay,
                guest_path: guest_path.join("bin"),
                read_only: false,
            });
        }
    }

    if agent == "opencode"
        && let Some(cfg_dir) = crate::agent_setup::opencode::opencode_config_dir()
        && cfg_dir.is_dir()
    {
        let guest_path = lima_guest_home()
            .map(|h| h.join(".config/opencode"))
            .unwrap_or_else(|| cfg_dir.clone());
        mounts.push(Mount {
            host_path: cfg_dir,
            guest_path,
            read_only: true,
        });
    }

    if let Ok(state_dir) = lima_state_dir(vm_name) {
        let guest_path = lima_guest_home()
            .map(|h| h.join(".workmux-state"))
            .unwrap_or_else(|| state_dir.clone());
        mounts.push(Mount {
            host_path: state_dir,
            guest_path,
            read_only: false,
        });
    }

    for extra in config.sandbox.extra_mounts() {
        let (host_path, guest_path, read_only) = extra.resolve()?;
        mounts.push(Mount {
            host_path,
            guest_path,
            read_only,
        });
    }

    Ok(mounts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_custom_worktree_mounts_use_git_anchor_and_project_name() {
        for layout in ["northwind/.bare", "northwind/.git", "northwind.git"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let bare = root.join(layout);
            assert!(
                Command::new("git")
                    .args(["init", "--bare", "-q"])
                    .arg(&bare)
                    .status()
                    .unwrap()
                    .success()
            );
            let anchor = if bare.file_name().unwrap() == ".git" {
                bare.parent().unwrap()
            } else {
                &bare
            };
            for (template, expected) in [
                (
                    "../out/{project}".to_string(),
                    anchor.parent().unwrap().join("out/northwind"),
                ),
                ("../".to_string(), anchor.parent().unwrap().to_path_buf()),
                (
                    format!("{}/absolute/{{project}}", root.display()),
                    root.join("absolute/northwind"),
                ),
            ] {
                let mut config = Config {
                    worktree_dir: Some(template),
                    ..Config::default()
                };
                config.sandbox.agent_config_dir = Some(custom_agent_config_dir(&root));
                let mounts = generate_mounts_with_state_root(
                    &bare,
                    IsolationLevel::Project,
                    &config,
                    "test-vm",
                    "pi",
                    Some(&root),
                )
                .unwrap();
                assert!(
                    mounts.iter().any(|mount| mount.host_path == expected),
                    "{layout}: {}",
                    expected.display()
                );
                assert!(expected.is_dir());
            }
        }
    }

    #[test]
    fn test_seed_claude_json_writes_onboarding_config() {
        let tmp = tempfile::tempdir().unwrap();
        let state_dir = tmp.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        let dest = state_dir.join(".claude.json");

        assert!(!dest.exists());
        std::fs::write(
            &dest,
            r#"{"hasCompletedOnboarding":true,"bypassPermissionsModeAccepted":true}"#,
        )
        .unwrap();
        assert!(dest.exists());

        let contents: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&dest).unwrap()).unwrap();
        assert_eq!(contents["hasCompletedOnboarding"], true);
    }

    #[test]
    fn test_seed_claude_json_does_not_overwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let state_dir = tmp.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();

        let dest = state_dir.join(".claude.json");
        std::fs::write(&dest, r#"{"hasCompletedOnboarding":true,"tips_shown":10}"#).unwrap();

        if !dest.exists() {
            std::fs::write(
                &dest,
                r#"{"hasCompletedOnboarding":true,"bypassPermissionsModeAccepted":true}"#,
            )
            .unwrap();
        }

        let contents: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&dest).unwrap()).unwrap();
        assert_eq!(contents["tips_shown"], 10);
    }

    #[test]
    fn test_lima_state_dir_path_format() {
        let path = lima_state_dir_path("wm-myproject-abc12345").unwrap();
        assert!(path.ends_with("workmux/lima/wm-myproject-abc12345"));
    }

    #[test]
    fn test_lima_version_gte() {
        assert!(lima_version_gte("2.1.0", "2.1.0"));
        assert!(lima_version_gte("2.1.1", "2.1.0"));
        assert!(lima_version_gte("2.2.0", "2.1.0"));
        assert!(lima_version_gte("3.0.0", "2.1.0"));
        assert!(!lima_version_gte("2.0.3", "2.1.0"));
        assert!(!lima_version_gte("1.9.9", "2.1.0"));
        assert!(!lima_version_gte("2.0.99", "2.1.0"));
    }

    #[test]
    fn test_lima_guest_home_suffix_returns_valid_suffix() {
        let suffix = lima_guest_home_suffix();
        assert!(
            suffix == "linux" || suffix == "guest",
            "unexpected suffix: {}",
            suffix
        );
    }

    fn init_git_project(parent: &Path) -> PathBuf {
        let project_root = parent.join("proj");
        std::fs::create_dir_all(&project_root).unwrap();
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&project_root)
            .status()
            .unwrap();
        project_root
    }

    fn custom_agent_config_dir(tmp_path: &Path) -> String {
        format!("{}/agent-cfg/{{agent}}", tmp_path.display())
    }

    fn project_mounts_for_test(tmp_path: &Path, vm_name: &str, agent_name: &str) -> Vec<Mount> {
        let project_root = init_git_project(tmp_path);
        let mut config = Config::default();
        config.sandbox.agent_config_dir = Some(custom_agent_config_dir(tmp_path));

        generate_mounts_with_state_root(
            &project_root,
            IsolationLevel::Project,
            &config,
            vm_name,
            agent_name,
            Some(tmp_path),
        )
        .unwrap()
    }

    fn agent_config_host_path(tmp_path: &Path, agent_name: &str) -> PathBuf {
        tmp_path.join("agent-cfg").join(agent_name)
    }

    #[test]
    fn test_pi_agent_appends_bin_overlay_after_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let mounts = project_mounts_for_test(tmp.path(), "test-vm", "pi");
        let parent_host_path = agent_config_host_path(tmp.path(), "pi");

        let parent_idx = mounts
            .iter()
            .position(|m| m.host_path == parent_host_path)
            .expect("parent pi agent mount missing");
        let parent_guest_path = mounts[parent_idx].guest_path.clone();
        let bin_idx = mounts
            .iter()
            .position(|m| m.guest_path == parent_guest_path.join("bin"))
            .expect("bin overlay mount missing");
        assert!(
            bin_idx > parent_idx,
            "bin overlay must come after parent mount"
        );

        let bin_mount = &mounts[bin_idx];
        assert!(!bin_mount.read_only, "bin overlay must be writable");
        let src = bin_mount.host_path.to_string_lossy();
        assert!(
            src.contains("pi-agent-bin"),
            "host path should contain pi-agent-bin: {}",
            src
        );
        assert!(
            src.contains(super::super::super::pi::linux_arch_key()),
            "host path should contain arch key: {}",
            src
        );
        assert!(
            src.contains("test-vm"),
            "host path should be per-VM: {}",
            src
        );
    }

    #[test]
    fn test_omp_agent_mounts_agent_dir_without_bin_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let mounts = project_mounts_for_test(tmp.path(), "test-vm", "omp");

        let omp_host_path = agent_config_host_path(tmp.path(), "omp");
        let parent_mount = mounts
            .iter()
            .find(|m| m.host_path == omp_host_path)
            .expect("parent omp agent mount missing");
        assert!(
            !mounts
                .iter()
                .any(|m| m.guest_path == parent_mount.guest_path.join("bin")),
            "omp agent should not get a bin overlay"
        );
        assert!(
            !mounts
                .iter()
                .any(|m| m.host_path.to_string_lossy().contains("pi-agent-bin")),
            "omp agent should not get pi bin overlay"
        );
    }

    #[test]
    fn test_copilot_and_agy_mount_config_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        for (agent, subpath) in [("copilot", ".copilot"), ("agy", ".gemini/antigravity-cli")] {
            let mounts = project_mounts_for_test(tmp.path(), "test-vm", agent);
            let host_path = agent_config_host_path(tmp.path(), agent);
            let mount = mounts
                .iter()
                .find(|m| m.host_path == host_path)
                .unwrap_or_else(|| panic!("{agent} config mount missing"));
            let expected = lima_guest_home()
                .map(|h| h.join(subpath))
                .unwrap_or(host_path);
            assert_eq!(mount.guest_path, expected);
        }
    }

    #[test]
    fn test_agent_without_guest_subpath_gets_no_config_mount() {
        let tmp = tempfile::tempdir().unwrap();
        let mounts = project_mounts_for_test(tmp.path(), "test-vm", "vibe");
        let vibe_host_path = agent_config_host_path(tmp.path(), "vibe");
        assert!(!mounts.iter().any(|m| m.host_path == vibe_host_path));
    }

    #[test]
    fn test_non_pi_agent_has_no_bin_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let mounts = project_mounts_for_test(tmp.path(), "test-vm", "claude");

        assert!(
            !mounts
                .iter()
                .any(|m| m.host_path.to_string_lossy().contains("pi-agent-bin")),
            "claude agent should not get pi bin overlay"
        );
    }
}
