use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use crate::cmd::Cmd;
use crate::git;

const MIN_VERSION: (u32, u32) = (0, 46);

pub const BOOKMARK_META_KEY: &str = "bookmark";

pub fn detect(main_root: &Path, git_common_dir: &Path) -> Result<bool> {
    let store = main_root.join(".jj").join("repo").join("store");
    if !store.is_dir() {
        return Ok(false);
    }
    let target = std::fs::read_to_string(store.join("git_target")).unwrap_or_default();
    let colocated = store
        .join(target.trim())
        .canonicalize()
        .ok()
        .zip(git_common_dir.canonicalize().ok())
        .is_some_and(|(target, common)| target == common);
    if !colocated {
        bail!(
            "The jj repository at '{}' is not colocated with Git. workmux supports \
             colocated jj repositories only; run 'jj git colocation enable' to convert it.",
            main_root.display()
        );
    }
    ensure_supported_version()?;
    Ok(true)
}

pub fn repo_root_for_common_dir(git_common_dir: &Path) -> Option<PathBuf> {
    let root = git_common_dir.parent()?;
    root.join(".jj").is_dir().then(|| root.to_path_buf())
}

pub fn not_a_git_repository_error(dir: &Path) -> anyhow::Error {
    if dir.ancestors().any(|path| path.join(".jj").is_dir()) {
        anyhow!(
            "This jj repository is not colocated with Git. workmux supports colocated jj \
             repositories only; run 'jj git colocation enable' to convert it."
        )
    } else {
        anyhow!("Not in a git repository")
    }
}

fn ensure_supported_version() -> Result<()> {
    static VERSION: OnceLock<std::result::Result<(u32, u32), String>> = OnceLock::new();
    let version = VERSION.get_or_init(|| {
        let output = Command::new("jj")
            .arg("--version")
            .output()
            .map_err(|_| "jj is not installed or not on PATH".to_string())?;
        let text = String::from_utf8_lossy(&output.stdout);
        parse_version(&text)
            .ok_or_else(|| format!("Could not parse jj version from '{}'", text.trim()))
    });
    match version {
        Ok(version) if *version >= MIN_VERSION => Ok(()),
        Ok((major, minor)) => bail!(
            "workmux requires jj {}.{} or newer for jj repositories (found {}.{})",
            MIN_VERSION.0,
            MIN_VERSION.1,
            major,
            minor
        ),
        Err(message) => bail!("{message}"),
    }
}

fn parse_version(text: &str) -> Option<(u32, u32)> {
    let version = text.split_whitespace().nth(1)?;
    let mut parts = version.split(['.', '-', '+']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

fn working_copy(workspace: &str) -> String {
    format!("{}@", quoted(workspace))
}

fn jj<'a>(dir: &'a Path) -> Cmd<'a> {
    Cmd::new("jj").workdir(dir).args(&[
        "--no-pager",
        "--color=never",
        "--config=snapshot.auto-update-stale=true",
    ])
}

fn log(dir: &Path, revset: &str, template: &str) -> Result<Vec<String>> {
    let output = jj(dir)
        .args(&["log", "--no-graph", "-r", revset, "-T", template])
        .run_and_capture_stdout()?;
    Ok(output
        .lines()
        .map(str::to_string)
        .filter(|line| !line.is_empty())
        .collect())
}

fn non_empty(dir: &Path, revset: &str) -> Result<bool> {
    Ok(!log(dir, revset, r#"commit_id ++ "\n""#)?.is_empty())
}

fn commit_id(dir: &Path, revset: &str) -> Result<String> {
    let ids = log(dir, revset, r#"commit_id ++ "\n""#)?;
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        [] => bail!("Revision '{revset}' does not exist"),
        _ => bail!("Revision '{revset}' resolves to more than one commit"),
    }
}

fn ensure_not_conflicted(dir: &Path, bookmark: &str) -> Result<()> {
    let targets = log(
        dir,
        &format!("bookmarks(exact:{})", quoted(bookmark)),
        r#"commit_id.short() ++ "\n""#,
    )?;
    if targets.len() > 1 {
        bail!(
            "Bookmark '{bookmark}' is conflicted ({}). Choose its target with \
             'jj bookmark set {bookmark} -r <revision>' and retry.",
            targets.join(", ")
        );
    }
    Ok(())
}

fn bookmark_names(dir: &Path, revset: &str) -> Result<Vec<String>> {
    let mut names = log(
        dir,
        revset,
        r#"local_bookmarks.map(|b| b.name() ++ "\n").join("")"#,
    )?;
    names.sort();
    names.dedup();
    Ok(names)
}

pub fn add_workspace(main_root: &Path, path: &Path, workspace: &str, revision: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create '{}'", parent.display()))?;
    }
    let path = path
        .to_str()
        .ok_or_else(|| anyhow!("Invalid workspace path"))?;
    jj(main_root)
        .args(&[
            "workspace",
            "add",
            "--colocate",
            "--name",
            workspace,
            "-r",
            revision,
            path,
        ])
        .run()
        .context("Failed to create jj workspace")?;
    Ok(())
}

pub fn create_bookmark(dir: &Path, name: &str, revision: &str) -> Result<()> {
    jj(dir)
        .args(&["bookmark", "create", name, "-r", revision])
        .run()
        .with_context(|| format!("Failed to create bookmark '{name}'"))?;
    Ok(())
}

pub fn forget_workspace(main_root: &Path, workspace: &str) -> Result<()> {
    jj(main_root)
        .args(&["--ignore-working-copy", "workspace", "forget", workspace])
        .run()
        .with_context(|| format!("Failed to forget jj workspace '{workspace}'"))?;
    Ok(())
}

fn workspace_bookmarks(dir: &Path) -> HashSet<String> {
    git::get_all_worktree_meta_key_in(Some(dir), BOOKMARK_META_KEY)
        .into_values()
        .collect()
}

pub fn default_base(dir: &Path) -> Result<String> {
    if let Some(bookmark) = git::get_workspace_bookmark_in(dir) {
        return Ok(bookmark);
    }

    let owned = workspace_bookmarks(dir);
    let candidates = |revset: &str| -> Result<Vec<String>> {
        Ok(bookmark_names(dir, revset)?
            .into_iter()
            .filter(|name| !owned.contains(name))
            .collect())
    };

    let mut checked = "@";
    let mut names = candidates("@")?;
    if names.is_empty() && non_empty(dir, "@ & description(exact:\"\")")? {
        checked = "@ or @-";
        names = candidates("@-")?;
    }
    match names.as_slice() {
        [name] => Ok(name.clone()),
        [] => {
            let nearby = candidates("heads(::@ & bookmarks()) | roots(@-:: & bookmarks())")?;
            let hint = if nearby.is_empty() {
                String::new()
            } else {
                format!(" Nearest bookmarks: {}.", nearby.join(", "))
            };
            bail!("No bookmark on {checked} to use as the base. Use --base to choose one.{hint}")
        }
        _ => bail!(
            "Multiple bookmarks on {checked} ({}). Use --base to choose one.",
            names.join(", ")
        ),
    }
}

pub fn advance_base(dir: &Path, base: &str) -> Result<()> {
    match bookmark_workspace(dir, base) {
        Some(path) => advance_workspace_bookmark(&path, base),
        None => Ok(()),
    }
}

fn bookmark_workspace(dir: &Path, bookmark: &str) -> Option<PathBuf> {
    let bookmarks = git::get_all_worktree_meta_key_in(Some(dir), BOOKMARK_META_KEY);
    let handle = bookmarks
        .iter()
        .find_map(|(handle, name)| (name == bookmark).then_some(handle))?;
    git::find_worktree_in(handle, Some(dir))
        .ok()
        .map(|(path, _)| path)
        .filter(|path| path.exists())
}

fn workspace_tip(workspace_root: &Path) -> Result<WorkspaceTip> {
    let state = log(
        workspace_root,
        "@",
        r#"if(empty, "empty", "changed") ++ " " ++ if(description, "described", "undescribed") ++ "\n""#,
    )?;
    let state = state.first().map(String::as_str).unwrap_or_default();
    let uncommitted = state == "changed undescribed";

    let stacked = log(
        workspace_root,
        r#"heads((@:: ~ @) ~ ::(working_copies() ~ @) ~ (empty() & description(exact:"")))"#,
        r#"commit_id ++ "\n""#,
    )?;
    let commit = match stacked.as_slice() {
        [] if state == "changed described" => commit_id(workspace_root, "@")?,
        [] => commit_id(workspace_root, "@-")?,
        [head] => head.clone(),
        heads => bail!(
            "The workspace at '{}' has several stacks on top of its working-copy commit \
             (heads {}). Abandon or rebase all but one and retry.",
            workspace_root.display(),
            heads
                .iter()
                .map(|id| &id[..12.min(id.len())])
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    Ok(WorkspaceTip {
        commit,
        uncommitted,
    })
}

struct WorkspaceTip {
    commit: String,
    uncommitted: bool,
}

pub fn advance_workspace_bookmark(workspace_root: &Path, bookmark: &str) -> Result<()> {
    let tip = workspace_tip(workspace_root)?;
    let bookmark_rev = quoted(bookmark);
    if non_empty(
        workspace_root,
        &format!(
            "present({bookmark_rev}) & ::{} ~ {}",
            tip.commit, tip.commit
        ),
    )? {
        set_bookmark(workspace_root, bookmark, &tip.commit, false)?;
    }
    Ok(())
}

pub fn check_removal(path: &Path, bookmark: &str, keep: bool) -> Result<()> {
    let git = || Cmd::new("git").workdir(path);
    if !git()
        .args(&["diff", "--cached", "--quiet", "HEAD", "--"])
        .run_as_check()?
    {
        bail!("Workspace has staged changes");
    }
    let tip = workspace_tip(path)?;
    let wc = commit_id(path, "@")?;
    if tip.uncommitted
        || !git().args(&["diff", "--quiet", &wc, "--"]).run_as_check()?
        || !git()
            .args(&["ls-files", "--others", "--exclude-standard", "-z"])
            .run_and_capture_stdout()?
            .is_empty()
    {
        bail!("Workspace has uncommitted changes");
    }
    let base = git::get_branch_base_in(bookmark, Some(path))
        .or_else(|_| git::get_default_branch_in(Some(path)))?;
    ensure_not_conflicted(path, &base)?;
    if base == bookmark {
        bail!("Workspace cannot prove integration into its own bookmark");
    }
    let target = format!("bookmarks(exact:{})", quoted(&base));
    let history = format!(
        "({} | (@ ~ (empty() & description(exact:\"\") ~ merges())))",
        tip.commit
    );
    if non_empty(path, &format!("::{history} & divergent()"))? {
        bail!("Workspace has divergent changes");
    }
    if keep {
        ensure_not_conflicted(path, bookmark)?;
        advance_workspace_bookmark(path, bookmark)?;
    }
    let retained = if keep {
        format!("::{target} | ::bookmarks(exact:{})", quoted(bookmark))
    } else {
        format!("::{target}")
    };
    if non_empty(path, &format!("{history} ~ ({retained})"))? {
        bail!("Workspace has commits not merged into '{base}'. Use --force to discard them");
    }
    Ok(())
}

pub fn verify_workspace_path(main: &Path, handle: &str, expected: &Path) -> Result<()> {
    let recorded = jj(main)
        .args(&[
            "--ignore-working-copy",
            "workspace",
            "root",
            "--name",
            handle,
        ])
        .run_and_capture_stdout()?;
    if Path::new(&recorded) != expected {
        bail!("Workspace path changed for '{handle}'");
    }
    Ok(())
}

pub fn removal_ref(main: &Path, workspace: &str, bookmark: &str) -> Result<Option<String>> {
    let wc = working_copy(workspace);
    let name = format!("bookmarks(exact:{})", quoted(bookmark));
    let revs = log(main, &name, r#"commit_id ++ "\n""#)?;
    let [id] = revs.as_slice() else {
        return Ok(None);
    };
    let merged_source = git::get_worktree_meta_in(workspace, "merged-source", Some(main));
    if merged_source.as_ref() != Some(id) && !non_empty(main, &format!("{id} & ::{wc}"))? {
        return Ok(None);
    }
    let checked_out = Cmd::new("git")
        .workdir(main)
        .args(&[
            "for-each-ref",
            "--format=%(worktreepath)",
            &format!("refs/heads/{bookmark}"),
        ])
        .run_and_capture_stdout()?;
    Ok(checked_out.is_empty().then(|| id.clone()))
}

fn set_bookmark(dir: &Path, name: &str, revision: &str, allow_backwards: bool) -> Result<()> {
    let mut cmd = jj(dir).args(&["bookmark", "set", name, "-r", revision]);
    if allow_backwards {
        cmd = cmd.arg("--allow-backwards");
    }
    cmd.run()
        .with_context(|| format!("Failed to move bookmark '{name}'"))?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeStrategy {
    Merge,
    Rebase,
    Squash,
}

pub struct MergeRequest<'a> {
    pub main_root: &'a Path,
    pub workspace_root: &'a Path,
    pub workspace: &'a str,
    pub bookmark: &'a str,
    pub target: &'a str,
    pub strategy: MergeStrategy,
    pub ignore_uncommitted: bool,
    pub keep: bool,
}

pub fn prepare_merge(request: &MergeRequest<'_>) -> Result<()> {
    let MergeRequest {
        workspace_root,
        workspace,
        bookmark,
        target,
        ignore_uncommitted,
        keep,
        ..
    } = *request;

    let tip = workspace_tip(workspace_root)?;
    let divergent = log(
        workspace_root,
        &format!("(::{} | @) & divergent()", tip.commit),
        r#"commit_id.short() ++ "\n""#,
    )?;
    if !divergent.is_empty() {
        bail!(
            "Workspace for '{bookmark}' has divergent changes ({}), for example left by \
             updating a stale working copy that had unsaved edits. Keep one version (see \
             'jj log', 'jj abandon' and 'jj squash') and retry.",
            divergent.join(", ")
        );
    }
    if tip.uncommitted && !ignore_uncommitted && !keep {
        bail!(
            "Workspace for '{bookmark}' has uncommitted changes: its working-copy commit has \
             changes but no description. Describe it with 'jj describe' or 'jj commit', \
             or use --ignore-uncommitted."
        );
    }
    ensure_not_conflicted(workspace_root, target)?;
    ensure_not_conflicted(workspace_root, bookmark)?;
    let target_rev = quoted(target);
    if !non_empty(workspace_root, &format!("present({target_rev})"))? {
        bail!("Target bookmark '{target}' does not exist");
    }
    advance_base(workspace_root, target)?;

    let bookmark_rev = quoted(bookmark);
    if !non_empty(workspace_root, &format!("present({bookmark_rev})"))? {
        create_bookmark(workspace_root, bookmark, &tip.commit)?;
    } else if non_empty(
        workspace_root,
        &format!("{bookmark_rev} & ::{}", working_copy(workspace)),
    )? {
        set_bookmark(workspace_root, bookmark, &tip.commit, true)?;
    } else if !non_empty(
        workspace_root,
        &format!(
            "({} | {}) & ::{bookmark_rev}",
            tip.commit,
            working_copy(workspace)
        ),
    )? {
        bail!(
            "Bookmark '{bookmark}' is not on the history of workspace '{workspace}'. \
             Rebase the workspace onto it with 'jj rebase -b @ -d {bookmark}', or move it \
             with 'jj bookmark set {bookmark} -r <revision>', and retry."
        );
    }

    let conflicted = log(
        workspace_root,
        &format!("(::{bookmark_rev} ~ ::{target_rev}) & conflicts()"),
        r#"change_id.short() ++ "\n""#,
    )?;
    if !conflicted.is_empty() {
        bail!(
            "Bookmark '{bookmark}' has unresolved conflicts in {}. Resolve them in the \
             workspace at '{}' (see 'jj status'), then retry the merge.",
            conflicted.join(", "),
            workspace_root.display()
        );
    }
    Ok(())
}

pub fn merge(request: &MergeRequest<'_>) -> Result<()> {
    let MergeRequest {
        main_root,
        workspace_root,
        bookmark,
        target,
        strategy,
        keep,
        ..
    } = *request;
    let source = quoted(bookmark);
    let target_rev = quoted(target);
    let old_target = commit_id(main_root, &target_rev)?;
    let source_id = commit_id(main_root, &source)?;

    if non_empty(main_root, &format!("{source} & ::{target_rev}"))? {
        git::set_worktree_meta_in(
            request.workspace,
            "merged-source",
            &source_id,
            Some(main_root),
        )?;
        println!("Bookmark '{bookmark}' is already merged into '{target}'.");
        return Ok(());
    }

    let new_target = match strategy {
        MergeStrategy::Merge => {
            if non_empty(main_root, &format!("{target_rev} & ::{source}"))? {
                commit_id(main_root, &source)?
            } else {
                let message = format!("Merge bookmark '{bookmark}' into '{target}'");
                let merge = new_commit(main_root, &[&target_rev, &source], &message)?;
                abandon_if_conflicted(main_root, &merge, || {
                    conflict_error(request, &format!("jj rebase -b @ -d {target}"))
                })?;
                merge
            }
        }
        MergeStrategy::Rebase => {
            println!("Rebasing '{bookmark}' onto '{target}'...");
            jj(workspace_root)
                .args(&["rebase", "-b", &source, "-d", &target_rev])
                .run()
                .with_context(|| format!("Failed to rebase '{bookmark}' onto '{target}'"))?;
            if non_empty(
                main_root,
                &format!("({target_rev}..{source}) & conflicts()"),
            )? {
                bail!(
                    "Rebase produced conflicts in the workspace at '{}'.\n\n\
                     Resolve them there (see 'jj status'), then retry the merge.",
                    workspace_root.display()
                );
            }
            commit_id(main_root, &source)?
        }
        MergeStrategy::Squash => {
            let merge = new_commit(main_root, &[&target_rev, &source], "workmux squash")?;
            abandon_if_conflicted(main_root, &merge, || {
                conflict_error(request, &format!("jj rebase -b @ -d {target}"))
            })?;
            let squashed = new_commit(main_root, &[&target_rev], "")?;
            jj(main_root)
                .args(&["restore", "--from", &merge, "--into", &squashed])
                .run()
                .context("Failed to squash changes")?;
            abandon(main_root, &merge)?;

            let descriptions = jj(main_root)
                .args(&[
                    "log",
                    "--no-graph",
                    "-r",
                    &format!("{target_rev}..{source}"),
                    "--reversed",
                    "-T",
                    r#"if(description, description ++ "\n")"#,
                ])
                .run_and_capture_stdout()?;
            println!("Please provide a commit message for the squashed changes in your editor.");
            let status = Command::new("jj")
                .current_dir(main_root)
                .args(["describe", "-r", &squashed, "--editor", "-m", &descriptions])
                .status()
                .context("Failed to run jj describe")?;
            if !status.success() {
                abandon(main_root, &squashed)?;
                bail!("Describing the squashed commit was aborted or failed");
            }
            squashed
        }
    };

    set_bookmark(main_root, target, &new_target, false)?;
    let integrated_source = if strategy == MergeStrategy::Rebase {
        &new_target
    } else {
        &source_id
    };
    git::set_worktree_meta_in(
        request.workspace,
        "merged-source",
        integrated_source,
        Some(main_root),
    )?;
    match bookmark_workspace(main_root, target) {
        Some(owner) => {
            follow_target(&owner, &old_target, target)?;
            if !non_empty(&owner, &format!("{target_rev} & ::@"))? {
                println!(
                    "Note: the workspace at '{}' is not on top of '{target}' anymore; rebase it \
                     with 'jj rebase -b @ -d {target}' there before continuing.",
                    owner.display()
                );
            }
        }
        None => follow_target(main_root, &old_target, target)?,
    }
    if keep && strategy == MergeStrategy::Squash {
        println!(
            "Note: '{bookmark}' was squashed; rebase the workspace with 'jj rebase -b @ -d {target}' before continuing."
        );
    }
    Ok(())
}

fn conflict_error(request: &MergeRequest<'_>, resolve: &str) -> anyhow::Error {
    anyhow!(
        "Merge failed due to conflicts. Target bookmark '{}' kept unchanged.\n\n\
         To resolve, rebase the workspace at {}:\n  {}\n\
         After resolving conflicts, retry the merge.",
        request.target,
        request.workspace_root.display(),
        resolve
    )
}

fn abandon_if_conflicted(
    dir: &Path,
    commit: &str,
    error: impl FnOnce() -> anyhow::Error,
) -> Result<()> {
    if non_empty(dir, &format!("{commit} & conflicts()"))? {
        abandon(dir, commit)?;
        return Err(error());
    }
    Ok(())
}

fn abandon(dir: &Path, commit: &str) -> Result<()> {
    jj(dir)
        .args(&["abandon", commit])
        .run()
        .with_context(|| format!("Failed to abandon commit {commit}"))?;
    Ok(())
}

fn new_commit(dir: &Path, parents: &[&str], message: &str) -> Result<String> {
    let first = parents
        .first()
        .ok_or_else(|| anyhow!("A new commit needs a parent"))?;
    let children = format!("children({first})");
    let template = r#"change_id ++ " " ++ commit_id ++ "\n""#;
    let before: HashSet<String> = log(dir, &children, template)?
        .into_iter()
        .filter_map(|line| line.split_once(' ').map(|(change, _)| change.to_string()))
        .collect();

    let mut cmd = jj(dir).args(&["new", "--no-edit", "-m", message]);
    for parent in parents {
        cmd = cmd.args(&["-r", parent]);
    }
    cmd.run().context("Failed to create commit")?;

    let created: Vec<String> = log(dir, &children, template)?
        .into_iter()
        .filter_map(|line| {
            let (change, _) = line.split_once(' ')?;
            (!before.contains(change)).then(|| change.to_string())
        })
        .collect();
    match created.as_slice() {
        [commit] => Ok(commit.clone()),
        _ => bail!("Could not identify the commit created by 'jj new'"),
    }
}

fn follow_target(workspace_root: &Path, old_target: &str, target: &str) -> Result<()> {
    if non_empty(
        workspace_root,
        &format!("@ & children({old_target}) & empty() & description(exact:\"\") ~ merges()"),
    )? {
        jj(workspace_root)
            .args(&["rebase", "-r", "@", "-d", &quoted(target)])
            .run()
            .with_context(|| {
                format!(
                    "Failed to move the workspace at '{}' onto the merged target",
                    workspace_root.display()
                )
            })?;
    }
    Ok(())
}

pub fn exclude_ignored_symlinks(source_root: &Path, links: &[(PathBuf, PathBuf)]) -> Result<()> {
    let Some(link_dir) = links.first().and_then(|(_, link)| link.parent()) else {
        return Ok(());
    };
    let common_dir = git::get_git_common_dir_in(Some(link_dir))?;
    if repo_root_for_common_dir(&common_dir).is_none() {
        return Ok(());
    }
    let worktree_root = git::get_repo_root_in(Some(link_dir))?.canonicalize()?;

    let mut patterns = Vec::new();
    for (source, link) in links {
        let (Some(link_parent), Some(link_name)) = (link.parent(), link.file_name()) else {
            continue;
        };
        let Ok(relative) = link_parent
            .canonicalize()
            .map(|parent| parent.join(link_name))
            .and_then(|path| {
                path.strip_prefix(&worktree_root)
                    .map(Path::to_path_buf)
                    .map_err(std::io::Error::other)
            })
        else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let source_relative = source
            .strip_prefix(source_root)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !source_relative.is_empty()
            && git::is_path_ignored(source_root, &source_relative)
            && !git::is_path_ignored(&worktree_root, &relative)
        {
            patterns.push(format!("/{relative}"));
        }
    }
    if patterns.is_empty() {
        return Ok(());
    }

    let exclude = common_dir.join("info").join("exclude");
    let existing = std::fs::read_to_string(&exclude).unwrap_or_default();
    let missing: Vec<&String> = patterns
        .iter()
        .filter(|pattern| !existing.lines().any(|line| line.trim() == pattern.as_str()))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if let Some(parent) = exclude.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut content = existing;
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    for pattern in missing {
        content.push_str(pattern);
        content.push('\n');
    }
    std::fs::write(&exclude, content)
        .with_context(|| format!("Failed to update '{}'", exclude.display()))
}

pub fn rebase_workspace(workspace_root: &Path, base: &str) -> Result<()> {
    jj(workspace_root)
        .args(&["rebase", "-b", "@", "-d", &quoted(base)])
        .run()
        .with_context(|| format!("Failed to rebase onto '{base}'"))?;
    if non_empty(
        workspace_root,
        &format!("({}..@) & conflicts()", quoted(base)),
    )? {
        bail!(
            "Rebase produced conflicts in the workspace at '{}'. Resolve them there (see 'jj status').",
            workspace_root.display()
        );
    }
    let bookmark = git::get_current_branch_in(workspace_root).unwrap_or_default();
    if !bookmark.is_empty() {
        advance_workspace_bookmark(workspace_root, &bookmark)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_and_development_versions() {
        assert_eq!(parse_version("jj 0.46.0\n"), Some((0, 46)));
        assert_eq!(parse_version("jj 0.47.0-abcdef"), Some((0, 47)));
        assert_eq!(parse_version("jj 1.2.3+dirty"), Some((1, 2)));
        assert_eq!(parse_version("garbage"), None);
    }

    #[test]
    fn quotes_revset_string_literals() {
        assert_eq!(quoted("feature/x"), "\"feature/x\"");
        assert_eq!(quoted(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(working_copy("ws"), "\"ws\"@");
    }

    #[test]
    fn non_colocated_repository_is_named_in_error() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(
            not_a_git_repository_error(temp.path()).to_string(),
            "Not in a git repository"
        );
        std::fs::create_dir(temp.path().join(".jj")).unwrap();
        assert!(
            not_a_git_repository_error(temp.path())
                .to_string()
                .contains("not colocated")
        );
    }
}
