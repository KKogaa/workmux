use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use serde::Serialize;

use crate::command::foreman_store::Store;
use crate::config::{Config, ReposConfig, global_config_path};
use crate::repos::{self, RepoSource};
use crate::util::expand_tilde;
use crate::{git, xdg};

#[derive(Args, Debug)]
pub struct ReposArgs {
    #[command(subcommand)]
    pub action: ReposAction,
}

#[derive(Subcommand, Debug)]
pub enum ReposAction {
    /// List known repositories
    List {
        /// Show only focused repositories
        #[arg(long)]
        focused: bool,
        /// Include missing directories
        #[arg(long)]
        all: bool,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Scan configured repos.roots and update repos.json
    Scan,
    /// Add a git repository to the registry
    Add {
        /// Path to the git repository
        path: String,
    },
    /// Remove a repository from repos.json
    Rm {
        /// Repository path or known name
        repo: String,
    },
    /// Pin a repository to repos.focus in global config.yaml
    Focus {
        /// Repository path or known name
        repo: String,
    },
    /// Remove a repository from repos.focus in global config.yaml
    Unfocus {
        /// Repository path or known name
        repo: String,
    },
}

#[derive(Debug, Serialize)]
struct RepoListItem {
    name: String,
    path: PathBuf,
    focused: bool,
    source: RepoSource,
    foreman: String,
}

pub fn run(args: ReposArgs) -> Result<()> {
    let state_dir = xdg::state_dir()?;
    let config = Config::load_global()?.unwrap_or_default();
    let cfg_path = global_config_path().context("could not determine global config path")?;
    run_with_paths(args, &state_dir, &cfg_path, &config.repos)
}

fn foreman_summary(state_dir: &Path, repo: &Path) -> String {
    let store = Store::for_repo(state_dir, repo);
    match store.load() {
        Ok(Some(record)) => {
            let alive = store.loop_alive().unwrap_or(false);
            if alive {
                record.state.to_string()
            } else {
                format!("{} (stopped)", record.state)
            }
        }
        Ok(None) => "none".to_string(),
        Err(_) => "unreadable".to_string(),
    }
}

fn build_list_items(
    state_dir: &Path,
    repos_config: &ReposConfig,
    focused_only: bool,
    include_missing: bool,
) -> Result<Vec<RepoListItem>> {
    let known = repos::list_known(state_dir, repos_config, include_missing)?;
    Ok(known
        .into_iter()
        .filter(|r| !focused_only || r.focused)
        .map(|r| {
            let foreman = foreman_summary(state_dir, &r.path);
            RepoListItem {
                name: r.name,
                path: r.path,
                focused: r.focused,
                source: r.source,
                foreman,
            }
        })
        .collect())
}

fn run_with_paths(
    args: ReposArgs,
    state_dir: &Path,
    config_path: &Path,
    repos_config: &ReposConfig,
) -> Result<()> {
    match args.action {
        ReposAction::List { focused, all, json } => {
            let items = build_list_items(state_dir, repos_config, focused, all)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&items)?);
                return Ok(());
            }
            if items.is_empty() {
                println!("No repositories found.");
                return Ok(());
            }
            for item in items {
                let marker = if item.focused { "*" } else { " " };
                let source = match item.source {
                    RepoSource::Manual => "manual",
                    RepoSource::Remembered => "remembered",
                    RepoSource::Foreman => "foreman",
                    RepoSource::Discovered => "discovered",
                };
                println!(
                    "{marker} {:<24} {:<10} {:<16} {}",
                    item.name,
                    source,
                    item.foreman,
                    item.path.display()
                );
            }
        }
        ReposAction::Scan => {
            let found = repos::sync_discovered(state_dir, repos_config)?;
            let total = repos::list_known(state_dir, repos_config, false)?.len();
            println!(
                "Scanned {} root(s): {} discovered, {} known.",
                repos_config.roots.len(),
                found.len(),
                total
            );
        }
        ReposAction::Add { path } => {
            let expanded = expand_tilde(&path);
            let root = git::get_main_worktree_root_in(Some(&expanded))
                .with_context(|| format!("{} is not a git repository", expanded.display()))?;
            let mut registry = repos::load(state_dir)?;
            repos::upsert_entry(&mut registry, &root, RepoSource::Manual);
            repos::save(state_dir, &registry)?;
            println!("Added {}", root.display());
        }
        ReposAction::Rm { repo } => {
            let removed = repos::remove(state_dir, &repo, repos_config)?;
            match removed {
                Some(path) => {
                    println!("Removed {} from repos.json", path.display());
                    let still_known = repos::list_known(state_dir, repos_config, true)?
                        .into_iter()
                        .find(|r| r.path == path);
                    if let Some(entry) = still_known {
                        println!(
                            "Note: still present from {:?} (or repos.focus/repos.roots).",
                            entry.source
                        );
                    }
                }
                None => {
                    bail!("repository '{repo}' was not found in repos.json");
                }
            }
        }
        ReposAction::Focus { repo } => {
            let resolved = repos::resolve_repo(&repo, state_dir, repos_config)?;
            let path_str = resolved.to_string_lossy().into_owned();
            let focus = repos::set_focus(config_path, &path_str, true)?;
            println!(
                "Focused {} ({} focus repo(s) in {}).",
                resolved.display(),
                focus.len(),
                config_path.display()
            );
        }
        ReposAction::Unfocus { repo } => {
            let target = repos::resolve_repo(&repo, state_dir, repos_config)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(repo);
            let focus = repos::set_focus(config_path, &target, false)?;
            println!(
                "Unfocused {} ({} focus repo(s) in {}).",
                target,
                focus.len(),
                config_path.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::fs;
    use std::process::Command;
    use tempfile::TempDir;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        args: ReposArgs,
    }

    fn init_repo(dir: &Path) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let status = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(status.success());
        fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn parses_all_subcommands() {
        assert!(Wrapper::try_parse_from(["repos", "list", "--focused", "--all", "--json"]).is_ok());
        assert!(Wrapper::try_parse_from(["repos", "scan"]).is_ok());
        assert!(Wrapper::try_parse_from(["repos", "add", "/tmp/r"]).is_ok());
        assert!(Wrapper::try_parse_from(["repos", "rm", "r"]).is_ok());
        assert!(Wrapper::try_parse_from(["repos", "focus", "r"]).is_ok());
        assert!(Wrapper::try_parse_from(["repos", "unfocus", "r"]).is_ok());
    }

    #[test]
    fn add_focus_unfocus_rm_and_scan_work_end_to_end() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let cfg_path = tmp.path().join("config.yaml");
        let root = tmp.path().join("root");
        let r1 = init_repo(&root.join("one"));
        let r2 = init_repo(&tmp.path().join("two"));

        let repos_cfg = ReposConfig {
            roots: vec![root.to_string_lossy().into_owned()],
            focus: Vec::new(),
            max_depth: Some(2),
        };

        run_with_paths(
            Wrapper::try_parse_from(["repos", "add", r2.to_str().unwrap()])
                .unwrap()
                .args,
            &state,
            &cfg_path,
            &repos_cfg,
        )
        .unwrap();
        run_with_paths(
            Wrapper::try_parse_from(["repos", "scan"]).unwrap().args,
            &state,
            &cfg_path,
            &repos_cfg,
        )
        .unwrap();

        let known = repos::list_known(&state, &repos_cfg, false).unwrap();
        assert_eq!(known.len(), 2);
        assert!(known.iter().any(|r| r.path == r1));
        assert!(known.iter().any(|r| r.path == r2));

        run_with_paths(
            Wrapper::try_parse_from(["repos", "focus", "one"])
                .unwrap()
                .args,
            &state,
            &cfg_path,
            &repos_cfg,
        )
        .unwrap();
        let cfg_contents = fs::read_to_string(&cfg_path).unwrap();
        assert!(cfg_contents.contains(&r1.to_string_lossy().into_owned()));

        run_with_paths(
            Wrapper::try_parse_from(["repos", "unfocus", "one"])
                .unwrap()
                .args,
            &state,
            &cfg_path,
            &repos_cfg,
        )
        .unwrap();
        let cfg_contents = fs::read_to_string(&cfg_path).unwrap();
        assert!(!cfg_contents.contains(&r1.to_string_lossy().into_owned()));

        run_with_paths(
            Wrapper::try_parse_from(["repos", "rm", "two"])
                .unwrap()
                .args,
            &state,
            &cfg_path,
            &repos_cfg,
        )
        .unwrap();
        let reg = repos::load(&state).unwrap();
        assert!(!reg.repos.iter().any(|e| e.path == r2));
    }
}
