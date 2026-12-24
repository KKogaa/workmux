use anyhow::{Context, Result, anyhow};

use std::path::Path;

use crate::{cmd, git, jj};
use tracing::{debug, info};

use super::cleanup::{self, get_worktree_mode};
use super::context::WorkflowContext;
use super::types::MergeResult;

#[derive(Debug)]
pub struct MergeConflict(pub String);

impl std::fmt::Display for MergeConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MergeConflict {}

#[allow(clippy::too_many_arguments)]
pub fn merge(
    name: &str,
    into_branch: Option<&str>,
    ignore_uncommitted: bool,
    rebase: bool,
    squash: bool,
    keep: bool,
    no_verify: bool,
    no_hooks: bool,
    notification: bool,
    context: &WorkflowContext,
) -> Result<MergeResult> {
    info!(
        name = name,
        into = into_branch,
        ignore_uncommitted,
        rebase,
        squash,
        keep,
        no_verify,
        no_hooks,
        "merge:start"
    );

    context.chdir_to_main_worktree()?;

    let (worktree_path, branch_to_merge) = git::find_worktree(name).map_err(|_| {
        anyhow!(
            "Worktree '{}' not found. Use 'workmux list' to see available worktrees.",
            name
        )
    })?;

    if context.is_main_worktree(&worktree_path) {
        return Err(anyhow!(
            "Cannot merge branch '{}' because it is checked out in the main worktree at '{}'. \
            Create a linked worktree for '{}' first.",
            branch_to_merge,
            context.main_worktree_root.display(),
            branch_to_merge
        ));
    }

    let handle = worktree_path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| {
            anyhow!(
                "Could not derive handle from worktree path: {}",
                worktree_path.display()
            )
        })?;

    let mode = get_worktree_mode(handle);
    let attachment = git::get_worktree_attachment_in(handle, Some(&context.execution_dir));

    debug!(
        name = name,
        handle = handle,
        branch = branch_to_merge,
        path = %worktree_path.display(),
        "merge:worktree resolved"
    );

    let detected_base: Option<String> = if into_branch.is_some() {
        None
    } else {
        match git::get_branch_base(&branch_to_merge) {
            Ok(base) => {
                if git::local_branch_exists(&base)? {
                    info!(
                        branch = %branch_to_merge,
                        base = %base,
                        "merge:auto-detected base branch"
                    );
                    Some(base)
                } else {
                    info!(
                        branch = %branch_to_merge,
                        base = %base,
                        "merge:base branch not found locally, defaulting to main"
                    );
                    None
                }
            }
            Err(_) => {
                debug!(
                    branch = %branch_to_merge,
                    "merge:no base config found, defaulting to main"
                );
                None
            }
        }
    };

    let target_branch = into_branch
        .map(|s| s.to_string())
        .or(detected_base)
        .unwrap_or_else(|| context.main_branch.clone());
    let target_branch = target_branch.as_str();

    if branch_to_merge == target_branch {
        return Err(anyhow!(
            "Cannot merge branch '{}' into itself.",
            branch_to_merge
        ));
    }

    let run_hooks = || {
        run_pre_merge_hooks(
            context,
            handle,
            &branch_to_merge,
            target_branch,
            &worktree_path,
            no_verify || no_hooks,
        )
    };

    if context.jj {
        let strategy = if rebase {
            jj::MergeStrategy::Rebase
        } else if squash {
            jj::MergeStrategy::Squash
        } else {
            jj::MergeStrategy::Merge
        };
        let request = jj::MergeRequest {
            main_root: &context.main_worktree_root,
            workspace_root: &worktree_path,
            workspace: handle,
            bookmark: &branch_to_merge,
            target: target_branch,
            strategy,
            ignore_uncommitted,
            keep,
        };
        jj::prepare_merge(&request)?;
        run_hooks()?;
        jj::merge(&request)?;
        info!(branch = %branch_to_merge, ?strategy, "merge:jj merge complete");
        return finish(
            context,
            &branch_to_merge,
            target_branch,
            handle,
            &worktree_path,
            context.main_branch.clone(),
            false,
            FinishOptions {
                keep,
                no_hooks,
                notification,
                mode,
                attachment,
            },
        );
    }

    // Prioritize an existing worktree for the target branch when 'main' is checked out in a linked worktree (issue #29).
    let (target_worktree_path, target_window_name) = match git::get_worktree_path(target_branch) {
        Ok(path) => {
            if path == context.main_worktree_root {
                (path, context.main_branch.clone())
            } else {
                let handle = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| anyhow!("Invalid worktree path for target branch"))?
                    .to_string();
                (path, handle)
            }
        }
        Err(_) => {
            debug!(
                target = target_branch,
                "merge:target branch has no worktree, using main worktree"
            );
            (
                context.main_worktree_root.clone(),
                context.main_branch.clone(),
            )
        }
    };

    let has_unstaged = !keep && git::has_unstaged_changes(&worktree_path)?;
    let has_untracked = !keep && git::has_untracked_files(&worktree_path)?;

    if (has_unstaged || has_untracked) && !ignore_uncommitted {
        let mut issues = Vec::new();
        if has_unstaged {
            issues.push("unstaged changes");
        }
        if has_untracked {
            issues.push("untracked files (will be lost)");
        }
        return Err(anyhow!(
            "Worktree for '{}' has {}. Please stage or stash them, or use --ignore-uncommitted.",
            branch_to_merge,
            issues.join(" and ")
        ));
    }

    let had_staged_changes = git::has_staged_changes(&worktree_path)?;
    if had_staged_changes && !ignore_uncommitted {
        info!(path = %worktree_path.display(), "merge:committing staged changes");
        git::commit_with_editor(&worktree_path).context("Failed to commit staged changes")?;
    }

    debug!(
        branch = %branch_to_merge,
        target = target_branch,
        "merge:target branch resolved"
    );

    if git::has_tracked_changes(&target_worktree_path)? {
        return Err(anyhow!(
            "Target worktree ({}) has uncommitted changes. Please commit or stash them before merging.",
            target_worktree_path.display()
        ));
    }

    git::switch_branch_in_worktree(&target_worktree_path, target_branch)?;

    run_hooks()?;

    let conflict_err = |branch: &str| -> anyhow::Error {
        let retry_cmd = if into_branch.is_some() {
            format!("workmux merge {} --into {}", branch, target_branch)
        } else {
            format!("workmux merge {}", branch)
        };
        anyhow::Error::new(MergeConflict(format!(
            "Merge failed due to conflicts. Target worktree kept clean.\n\n\
            To resolve, update your branch in worktree at {}:\n\
              git rebase {}  (recommended)\n\
            Or:\n\
              git merge {}\n\n\
            After resolving conflicts, retry: {}",
            worktree_path.display(),
            target_branch,
            target_branch,
            retry_cmd
        )))
    };

    if rebase {
        println!("Rebasing '{}' onto '{}'...", branch_to_merge, target_branch);
        info!(
            branch = %branch_to_merge,
            base = target_branch,
            "merge:rebase start"
        );
        git::rebase_branch_onto_base(&worktree_path, target_branch).with_context(|| {
            MergeConflict(format!(
                "Rebase failed, likely due to conflicts.\n\n\
                Please resolve them manually inside the worktree at '{}'.\n\
                Then, run 'git rebase --continue' to proceed or 'git rebase --abort' to cancel.",
                worktree_path.display()
            ))
        })?;

        git::merge_in_worktree(&target_worktree_path, &branch_to_merge)
            .context("Failed to merge rebased branch. This should have been a fast-forward.")?;
        info!(branch = %branch_to_merge, "merge:fast-forward complete");
    } else if squash {
        if let Err(e) = git::merge_squash_in_worktree(&target_worktree_path, &branch_to_merge) {
            info!(branch = %branch_to_merge, error = %e, "merge:squash merge failed, resetting target worktree");
            let _ = git::reset_hard(&target_worktree_path);
            return Err(conflict_err(&branch_to_merge));
        }

        println!("Staged squashed changes. Please provide a commit message in your editor.");
        git::commit_with_editor(&target_worktree_path)
            .context("Failed to commit squashed changes. You may need to commit them manually.")?;
        info!(branch = %branch_to_merge, "merge:squash merge committed");
    } else {
        if let Err(e) = git::merge_in_worktree(&target_worktree_path, &branch_to_merge) {
            info!(branch = %branch_to_merge, error = %e, "merge:standard merge failed, aborting merge in target worktree");
            let _ = git::abort_merge_in_worktree(&target_worktree_path);
            return Err(conflict_err(&branch_to_merge));
        }
        info!(branch = %branch_to_merge, "merge:standard merge complete");
    }

    finish(
        context,
        &branch_to_merge,
        target_branch,
        handle,
        &worktree_path,
        target_window_name,
        had_staged_changes,
        FinishOptions {
            keep,
            no_hooks,
            notification,
            mode,
            attachment,
        },
    )
}

struct FinishOptions {
    keep: bool,
    no_hooks: bool,
    notification: bool,
    mode: crate::config::MuxMode,
    attachment: git::WorktreeAttachment,
}

#[allow(clippy::too_many_arguments)]
fn finish(
    context: &WorkflowContext,
    branch_to_merge: &str,
    target_branch: &str,
    handle: &str,
    worktree_path: &Path,
    target_window_name: String,
    had_staged_changes: bool,
    options: FinishOptions,
) -> Result<MergeResult> {
    let FinishOptions {
        keep,
        no_hooks,
        notification,
        mode,
        attachment,
    } = options;
    let branch_to_merge = branch_to_merge.to_string();
    if notification {
        crate::notifications::show_notification(
            "workmux",
            &format!("Merged '{}' into '{}'", branch_to_merge, target_branch),
        );
    }

    if keep {
        info!(branch = %branch_to_merge, "merge:skipping cleanup");
        return Ok(MergeResult {
            branch_merged: branch_to_merge,
            main_branch: target_branch.to_string(),
            had_staged_changes,
            cleanup_scheduled: false,
            cleanup_error: None,
        });
    }

    info!(branch = %branch_to_merge, "merge:cleanup start");
    let cleanup_result = match cleanup::cleanup(
        context,
        &branch_to_merge,
        handle,
        worktree_path,
        cleanup::CleanupOptions {
            force: true,
            keep_branch: false,
            no_hooks,
            show_hook_output: true,
        },
    ) {
        Ok(result) => result,
        Err(error) => {
            return Ok(MergeResult {
                branch_merged: branch_to_merge,
                main_branch: target_branch.to_string(),
                had_staged_changes,
                cleanup_scheduled: false,
                cleanup_error: Some(error),
            });
        }
    };

    let cleanup_scheduled = cleanup_result.deferred_cleanup.is_some();
    let cleanup_error = if attachment.manages_mux() {
        cleanup::navigate_to_target_and_close(
            context.mux.as_ref(),
            &context.prefix,
            &target_window_name,
            handle,
            &cleanup_result,
            mode,
            context.config.default_session(),
        )
        .err()
    } else {
        None
    };

    Ok(MergeResult {
        branch_merged: branch_to_merge,
        main_branch: target_branch.to_string(),
        had_staged_changes,
        cleanup_scheduled,
        cleanup_error,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_pre_merge_hooks(
    context: &WorkflowContext,
    handle: &str,
    branch_to_merge: &str,
    target_branch: &str,
    worktree_path: &Path,
    skip: bool,
) -> Result<()> {
    let Some(hooks) = context
        .config
        .pre_merge
        .as_ref()
        .filter(|hooks| !hooks.is_empty())
    else {
        return Ok(());
    };
    if skip {
        return Ok(());
    }
    info!(count = hooks.len(), "merge:running pre-merge hooks");

    let abs_worktree_path = worktree_path
        .canonicalize()
        .unwrap_or_else(|_| worktree_path.to_path_buf());
    let abs_project_root = context
        .main_worktree_root
        .canonicalize()
        .unwrap_or_else(|_| context.main_worktree_root.clone());
    let worktree_path_str = abs_worktree_path.to_string_lossy();
    let project_root_str = abs_project_root.to_string_lossy();

    let hook_env = [
        ("WORKMUX_HANDLE", handle),
        ("WM_BRANCH_NAME", branch_to_merge),
        ("WM_TARGET_BRANCH", target_branch),
        ("WM_WORKTREE_PATH", worktree_path_str.as_ref()),
        ("WM_PROJECT_ROOT", project_root_str.as_ref()),
        ("WM_HANDLE", handle),
    ];

    for command in hooks {
        cmd::shell_command_with_env(
            context.config.hook_shell.as_deref(),
            command,
            worktree_path,
            &hook_env,
        )
        .with_context(|| format!("Pre-merge hook failed: '{}'", command))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::multiplexer::{BackendType, create_backend};
    use crate::test_support::{self, run_git, run_git_output};

    fn refusal(pre_merge: Option<&str>) -> String {
        let config = Config {
            pre_merge: pre_merge.map(|command| vec![command.to_string()]),
            ..Config::default()
        };
        let repo = std::env::current_dir().unwrap();
        let ctx = WorkflowContext::new_in(&repo, config, create_backend(BackendType::Tmux), None)
            .unwrap();
        let result = merge(
            "feature", None, false, false, false, false, false, false, false, &ctx,
        );
        format!("{:#}", result.err().unwrap())
    }

    fn commit_file(dir: &Path, content: &str) {
        std::fs::write(dir.join("shared"), content).unwrap();
        run_git(dir, &["add", "shared"]);
        run_git(dir, &["commit", "-m", content]);
    }

    #[test]
    fn refused_merges_leave_both_branches_untouched() {
        const TEST_NAME: &str =
            "workflow::merge::tests::refused_merges_leave_both_branches_untouched";
        if !test_support::is_isolated_child(TEST_NAME) {
            test_support::run_in_temp_repo(TEST_NAME);
            return;
        }

        println!("{}", test_support::ISOLATED_TEST_CANARY);
        let repo = std::env::current_dir().unwrap();
        commit_file(&repo, "base");
        let worktree = test_support::add_headless_worktree(&repo, "feature");
        commit_file(&worktree, "theirs");
        let main_head = || run_git_output(&repo, &["rev-parse", "main"]);
        let before = main_head();

        std::fs::write(worktree.join("unsaved"), "work").unwrap();
        assert!(refusal(None).contains("untracked files"));
        std::fs::remove_file(worktree.join("unsaved")).unwrap();

        std::fs::write(worktree.join("shared"), "edited").unwrap();
        assert!(refusal(None).contains("unstaged changes"));
        run_git(&worktree, &["checkout", "shared"]);

        std::fs::write(repo.join("shared"), "edited").unwrap();
        assert!(refusal(None).contains("has uncommitted changes"));
        run_git(&repo, &["checkout", "shared"]);

        assert!(refusal(Some("false")).contains("Pre-merge hook failed"));
        assert_eq!(main_head(), before);

        commit_file(&repo, "ours");
        let before = main_head();
        assert!(refusal(None).contains("Merge failed due to conflicts"));
        assert_eq!(main_head(), before);
        assert_eq!(run_git_output(&repo, &["status", "--porcelain"]), "");
        assert!(worktree.exists());
        assert!(git::branch_exists_in("feature", Some(&repo)).unwrap());
    }
}
