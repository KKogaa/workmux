use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tracing::debug;

use crate::command::foreman_store::Store;
use crate::config::ReposConfig;
use crate::git;
use crate::util::{expand_tilde, write_atomic_durable};

pub const REGISTRY_VERSION: u32 = 1;

const REGISTRY_FILE: &str = "repos.json";
const SKIP_DIRS: &[&str] = &["node_modules", "target", ".cache", ".git"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRegistry {
    pub v: u32,
    pub repos: Vec<RepoEntry>,
}

impl Default for RepoRegistry {
    fn default() -> Self {
        Self {
            v: REGISTRY_VERSION,
            repos: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoEntry {
    pub path: PathBuf,
    pub last_seen: String,
    pub source: RepoSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepoSource {
    Manual,
    Remembered,
    Foreman,
    Discovered,
}

impl RepoSource {
    fn priority(self) -> u8 {
        match self {
            Self::Manual => 4,
            Self::Foreman => 3,
            Self::Remembered => 2,
            Self::Discovered => 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownRepo {
    pub name: String,
    pub path: PathBuf,
    pub focused: bool,
    pub source: RepoSource,
}

pub fn registry_path(state_dir: &Path) -> PathBuf {
    state_dir.join(REGISTRY_FILE)
}

fn now_rfc3339() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

fn normalize_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn repo_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

pub fn load(state_dir: &Path) -> Result<RepoRegistry> {
    let path = registry_path(state_dir);
    if !path.exists() {
        return Ok(RepoRegistry::default());
    }
    let content = fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?;
    let registry: RepoRegistry = serde_json::from_slice(&content)
        .with_context(|| format!("Invalid repo registry {}", path.display()))?;
    Ok(registry)
}

pub fn save(state_dir: &Path, registry: &RepoRegistry) -> Result<()> {
    fs::create_dir_all(state_dir)
        .with_context(|| format!("Failed to create {}", state_dir.display()))?;
    let path = registry_path(state_dir);
    let mut bytes = serde_json::to_vec_pretty(registry)?;
    bytes.push(b'\n');
    write_atomic_durable(&path, &bytes)
        .with_context(|| format!("Failed to write {}", path.display()))
}

pub fn upsert_entry(registry: &mut RepoRegistry, repo: &Path, source: RepoSource) {
    let path = normalize_path(repo);
    let now = now_rfc3339();
    if let Some(entry) = registry
        .repos
        .iter_mut()
        .find(|e| normalize_path(&e.path) == path)
    {
        entry.path = path;
        entry.last_seen = now;
        if source.priority() >= entry.source.priority() {
            entry.source = source;
        }
        return;
    }
    registry.repos.push(RepoEntry {
        path,
        last_seen: now,
        source,
    });
}

pub fn remember(state_dir: &Path, repo: &Path, source: RepoSource) {
    let mut registry = match load(state_dir) {
        Ok(reg) => reg,
        Err(err) => {
            debug!("ignoring unreadable repo registry: {err:#}");
            return;
        }
    };
    upsert_entry(&mut registry, repo, source);
    if let Err(err) = save(state_dir, &registry) {
        debug!("failed to save repo registry: {err:#}");
    }
}

fn should_skip_dir(name: &str) -> bool {
    name.starts_with('.') || name.ends_with("__worktrees") || SKIP_DIRS.contains(&name)
}

fn scan_directory_step(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    next_frontier: &mut Vec<PathBuf>,
    found: &mut Vec<PathBuf>,
) {
    if dir.join(".git").is_dir() {
        found.push(normalize_path(dir));
        return;
    }
    if depth >= max_depth {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if should_skip_dir(name_str) {
            continue;
        }
        next_frontier.push(entry.path());
    }
}

pub fn discover(roots: &[PathBuf], max_depth: usize) -> Vec<PathBuf> {
    let mut visited = HashSet::new();
    let mut frontier: Vec<PathBuf> = roots
        .iter()
        .filter(|root| root.is_dir())
        .map(|root| normalize_path(root))
        .filter(|norm| visited.insert(norm.clone()))
        .collect();

    let mut found = Vec::new();
    for depth in 0..=max_depth {
        if frontier.is_empty() {
            break;
        }
        let mut next_frontier = Vec::new();
        for dir in frontier {
            scan_directory_step(&dir, depth, max_depth, &mut next_frontier, &mut found);
        }
        frontier = next_frontier;
    }

    found.sort();
    found.dedup();
    found
}

pub fn sync_discovered(state_dir: &Path, repos_config: &ReposConfig) -> Result<Vec<PathBuf>> {
    let roots = repos_config.expanded_roots();
    let discovered = discover(&roots, repos_config.max_depth());
    let mut registry = load(state_dir)?;
    registry
        .repos
        .retain(|entry| entry.source != RepoSource::Discovered);
    for path in &discovered {
        upsert_entry(&mut registry, path, RepoSource::Discovered);
    }
    save(state_dir, &registry)?;
    Ok(discovered)
}

fn focus_match_set(focus: &[String]) -> (HashSet<PathBuf>, HashSet<String>) {
    let mut paths = HashSet::new();
    let mut names = HashSet::new();
    for item in focus {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.contains('/') || trimmed.starts_with('~') {
            paths.insert(normalize_path(&expand_tilde(trimmed)));
        } else {
            names.insert(trimmed.to_string());
        }
    }
    (paths, names)
}

fn insert_candidate(map: &mut BTreeMap<PathBuf, RepoSource>, path: PathBuf, source: RepoSource) {
    let key = normalize_path(&path);
    match map.get_mut(&key) {
        Some(existing) => {
            if source.priority() > existing.priority() {
                *existing = source;
            }
        }
        None => {
            map.insert(key, source);
        }
    }
}

pub fn list_known(
    state_dir: &Path,
    repos_config: &ReposConfig,
    include_missing: bool,
) -> Result<Vec<KnownRepo>> {
    let mut merged: BTreeMap<PathBuf, RepoSource> = BTreeMap::new();

    if let Ok(stores) = Store::all(state_dir) {
        for store in stores {
            if let Ok(Some(record)) = store.load() {
                insert_candidate(&mut merged, record.repo, RepoSource::Foreman);
            }
        }
    }

    match load(state_dir) {
        Ok(registry) => {
            for entry in registry.repos {
                insert_candidate(&mut merged, entry.path, entry.source);
            }
        }
        Err(err) => {
            debug!("ignoring unreadable repo registry in list_known: {err:#}");
        }
    }

    for item in &repos_config.focus {
        let expanded = expand_tilde(item.trim());
        if expanded.is_dir() {
            insert_candidate(&mut merged, expanded, RepoSource::Remembered);
        }
    }

    let (focus_paths, focus_names) = focus_match_set(&repos_config.focus);
    let mut repos: Vec<KnownRepo> = merged
        .into_iter()
        .filter(|(path, _)| include_missing || path.is_dir())
        .map(|(path, source)| {
            let name = repo_name(&path);
            let focused = focus_paths.contains(&path) || focus_names.contains(&name);
            KnownRepo {
                name,
                path,
                focused,
                source,
            }
        })
        .collect();

    repos.sort_by(|a, b| {
        b.focused
            .cmp(&a.focused)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });

    Ok(repos)
}

pub fn resolve_focus_repos(state_dir: &Path, repos_config: &ReposConfig) -> Vec<KnownRepo> {
    let known = list_known(state_dir, repos_config, false).unwrap_or_default();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in &repos_config.focus {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let matched = if trimmed.contains('/') || trimmed.starts_with('~') {
            let target = normalize_path(&expand_tilde(trimmed));
            known.iter().find(|r| r.path == target)
        } else {
            known
                .iter()
                .find(|r| r.name == trimmed)
                .or_else(|| known.iter().find(|r| r.name.eq_ignore_ascii_case(trimmed)))
        };
        if let Some(repo) = matched
            && seen.insert(repo.path.clone())
        {
            out.push(repo.clone());
        }
    }
    out
}

pub fn resolve_repo(query: &str, state_dir: &Path, repos_config: &ReposConfig) -> Result<PathBuf> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        bail!("repository path or name cannot be empty");
    }

    let expanded = expand_tilde(trimmed);
    if expanded.exists() {
        return git::get_main_worktree_root_in(Some(&expanded))
            .with_context(|| format!("{} is not a git repository", expanded.display()));
    }

    let known = list_known(state_dir, repos_config, false)?;
    let exact: Vec<&KnownRepo> = known.iter().filter(|r| r.name == trimmed).collect();
    if exact.len() == 1 {
        return Ok(exact[0].path.clone());
    }
    if exact.len() > 1 {
        let choices = exact
            .iter()
            .map(|r| format!("  {}", r.path.display()))
            .collect::<Vec<_>>()
            .join("\n");
        bail!("repository name '{trimmed}' is ambiguous:\n{choices}");
    }

    let ci: Vec<&KnownRepo> = known
        .iter()
        .filter(|r| r.name.eq_ignore_ascii_case(trimmed))
        .collect();
    if ci.len() == 1 {
        return Ok(ci[0].path.clone());
    }
    if ci.len() > 1 {
        let choices = ci
            .iter()
            .map(|r| format!("  {}", r.path.display()))
            .collect::<Vec<_>>()
            .join("\n");
        bail!("repository name '{trimmed}' is ambiguous:\n{choices}");
    }

    bail!(
        "repository '{trimmed}' not found (run `workmux repos list` or `workmux repos add <path>`)"
    )
}

pub fn remove(
    state_dir: &Path,
    path_or_name: &str,
    repos_config: &ReposConfig,
) -> Result<Option<PathBuf>> {
    let mut registry = load(state_dir)?;
    let trimmed = path_or_name.trim();
    let expanded = normalize_path(&expand_tilde(trimmed));

    let path_idx = registry
        .repos
        .iter()
        .position(|entry| normalize_path(&entry.path) == expanded);
    if let Some(i) = path_idx {
        let path = registry.repos.remove(i).path;
        save(state_dir, &registry)?;
        return Ok(Some(path));
    }

    let matches: Vec<usize> = registry
        .repos
        .iter()
        .enumerate()
        .filter(|(_, entry)| repo_name(&normalize_path(&entry.path)) == trimmed)
        .map(|(i, _)| i)
        .collect();
    if matches.len() > 1 {
        let choices = matches
            .iter()
            .map(|&i| format!("  {}", registry.repos[i].path.display()))
            .collect::<Vec<_>>()
            .join("\n");
        bail!("repository name '{trimmed}' is ambiguous:\n{choices}");
    }
    if let Some(&i) = matches.first() {
        let path = registry.repos.remove(i).path;
        save(state_dir, &registry)?;
        return Ok(Some(path));
    }

    if let Ok(resolved) = resolve_repo(trimmed, state_dir, repos_config) {
        let idx = registry
            .repos
            .iter()
            .position(|entry| normalize_path(&entry.path) == normalize_path(&resolved));
        if let Some(i) = idx {
            let path = registry.repos.remove(i).path;
            save(state_dir, &registry)?;
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn format_focus_yaml(focus: &[String], indent: &str) -> Vec<String> {
    if focus.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!("{indent}focus:")];
    for item in focus {
        let quoted = if item.contains(':') || item.contains('#') || item.contains(' ') {
            format!("\"{}\"", item.replace('"', "\\\""))
        } else {
            item.clone()
        };
        out.push(format!("{indent}  - {quoted}"));
    }
    out
}

fn find_block_end(lines: &[&str], start: usize, base_indent: usize) -> usize {
    lines
        .iter()
        .enumerate()
        .skip(start)
        .find(|(_, line)| {
            let trimmed = line.trim_start();
            !trimmed.is_empty()
                && !trimmed.starts_with('#')
                && (line.len() - trimmed.len()) <= base_indent
        })
        .map_or(lines.len(), |(idx, _)| idx)
}

fn find_subkey_span(lines: &[&str], start: usize, end: usize, key: &str) -> Option<(usize, usize)> {
    let prefix = format!("{key}:");
    lines
        .iter()
        .enumerate()
        .take(end)
        .skip(start)
        .find(|(_, line)| line.trim_start().starts_with(&prefix))
        .map(|(idx, line)| {
            let key_indent = line.len() - line.trim_start().len();
            let sub_end = find_block_end(lines, idx + 1, key_indent).min(end);
            (idx, sub_end)
        })
}

pub fn update_focus_in_config(contents: &str, focus: &[String]) -> Result<String> {
    let lines: Vec<&str> = contents.lines().collect();
    let repos_idx = lines.iter().position(|line| {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        indent == 0 && trimmed.starts_with("repos:")
    });

    let mut out: Vec<String> = Vec::with_capacity(lines.len() + focus.len() + 2);
    let Some(start_idx) = repos_idx else {
        out.extend(lines.iter().map(|s| (*s).to_string()));
        if !focus.is_empty() {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push("repos:".to_string());
            out.extend(format_focus_yaml(focus, "  "));
        }
        return Ok(join_lines(
            out,
            contents.ends_with('\n') || !focus.is_empty(),
        ));
    };

    let after_colon = lines[start_idx]
        .trim_start()
        .strip_prefix("repos:")
        .unwrap_or("")
        .trim();
    if !after_colon.is_empty() && !after_colon.starts_with('#') {
        bail!(
            "cannot auto-update inline `repos: {after_colon}` in config.yaml; \
             convert it to block YAML or edit `repos.focus` directly"
        );
    }

    let block_end = find_block_end(&lines, start_idx + 1, 0);
    let focus_lines = format_focus_yaml(focus, "  ");

    out.extend(lines[..=start_idx].iter().map(|s| (*s).to_string()));
    if let Some((f_start, f_end)) = find_subkey_span(&lines, start_idx + 1, block_end, "focus") {
        out.extend(
            lines[start_idx + 1..f_start]
                .iter()
                .map(|s| (*s).to_string()),
        );
        out.extend(focus_lines);
        out.extend(lines[f_end..block_end].iter().map(|s| (*s).to_string()));
    } else {
        out.extend(
            lines[start_idx + 1..block_end]
                .iter()
                .map(|s| (*s).to_string()),
        );
        out.extend(focus_lines);
    }
    out.extend(lines[block_end..].iter().map(|s| (*s).to_string()));

    Ok(join_lines(out, contents.ends_with('\n')))
}

fn join_lines(lines: Vec<String>, trailing_newline: bool) -> String {
    let mut result = lines.join("\n");
    if trailing_newline && !result.is_empty() {
        result.push('\n');
    }
    result
}

pub fn set_focus(config_path: &Path, path_or_name: &str, focused: bool) -> Result<Vec<String>> {
    let contents = if config_path.exists() {
        fs::read_to_string(config_path)
            .with_context(|| format!("Failed to read {}", config_path.display()))?
    } else {
        String::new()
    };

    let mut focus = parse_existing_focus(&contents)?;
    let target_norm = normalize_path(&expand_tilde(path_or_name));
    let target_name = repo_name(&target_norm);

    if focused {
        let already = focus.iter().any(|item| {
            let trimmed = item.trim();
            if trimmed.contains('/') || trimmed.starts_with('~') {
                normalize_path(&expand_tilde(trimmed)) == target_norm
            } else {
                trimmed == path_or_name || trimmed == target_name
            }
        });
        if !already {
            focus.push(path_or_name.to_string());
        }
    } else {
        focus.retain(|item| {
            let trimmed = item.trim();
            if trimmed.contains('/') || trimmed.starts_with('~') {
                normalize_path(&expand_tilde(trimmed)) != target_norm
            } else {
                trimmed != path_or_name && trimmed != target_name
            }
        });
    }

    let updated = update_focus_in_config(&contents, &focus)?;
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    write_atomic_durable(config_path, updated.as_bytes())
        .with_context(|| format!("Failed to write {}", config_path.display()))?;
    Ok(focus)
}

fn parse_existing_focus(contents: &str) -> Result<Vec<String>> {
    if contents.trim().is_empty() {
        return Ok(Vec::new());
    }
    #[derive(Deserialize)]
    struct Partial {
        #[serde(default)]
        repos: ReposConfig,
    }
    let parsed: Partial = serde_yaml::from_str(contents).context("Failed to parse config.yaml")?;
    Ok(parsed.repos.focus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_git_dir(path: &Path) {
        fs::create_dir_all(path.join(".git")).unwrap();
    }

    #[test]
    fn remember_dedups_and_preserves_manual_priority() {
        let tmp = TempDir::new().unwrap();
        let repo = tmp.path().join("alpha");
        make_git_dir(&repo);

        remember(tmp.path(), &repo, RepoSource::Discovered);
        remember(tmp.path(), &repo, RepoSource::Manual);
        remember(tmp.path(), &repo, RepoSource::Remembered);

        let reg = load(tmp.path()).unwrap();
        assert_eq!(reg.repos.len(), 1);
        assert_eq!(reg.repos[0].source, RepoSource::Manual);
        assert_eq!(reg.v, REGISTRY_VERSION);
    }

    #[test]
    fn discover_respects_depth_skips_noise_and_stops_at_repo_root() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("projects");
        let r1 = root.join("alpha");
        let nested = r1.join("subrepo");
        let r2 = root.join("org").join("beta");
        let too_deep = root.join("a").join("b").join("c").join("gamma");
        let wt_parent = root.join("alpha__worktrees").join("feat");
        let hidden = root.join(".hidden").join("repo");
        let node_mod = root.join("node_modules").join("pkg");
        let target = root.join("target").join("dep");
        let linked = root.join("linked-wt");

        for dir in [
            &r1, &nested, &r2, &too_deep, &wt_parent, &hidden, &node_mod, &target,
        ] {
            make_git_dir(dir);
        }
        fs::create_dir_all(&linked).unwrap();
        fs::write(linked.join(".git"), "gitdir: /somewhere").unwrap();

        let found = discover(&[root], 2);
        assert_eq!(found, vec![normalize_path(&r1), normalize_path(&r2)]);
    }

    #[test]
    fn sync_discovered_replaces_stale_discovered_only() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("roots");
        let manual = tmp.path().join("manual-repo");
        let stale = root.join("old");
        let fresh = root.join("new");
        make_git_dir(&manual);
        make_git_dir(&fresh);

        remember(tmp.path(), &manual, RepoSource::Manual);
        remember(tmp.path(), &stale, RepoSource::Discovered);

        let cfg = ReposConfig {
            roots: vec![root.to_string_lossy().into_owned()],
            focus: Vec::new(),
            max_depth: Some(2),
        };
        let found = sync_discovered(tmp.path(), &cfg).unwrap();
        assert_eq!(found, vec![normalize_path(&fresh)]);

        let reg = load(tmp.path()).unwrap();
        assert_eq!(reg.repos.len(), 2);
        assert!(
            reg.repos
                .iter()
                .any(|e| e.source == RepoSource::Manual && e.path == normalize_path(&manual))
        );
        assert!(
            reg.repos
                .iter()
                .any(|e| e.source == RepoSource::Discovered && e.path == normalize_path(&fresh))
        );
    }

    #[test]
    fn list_known_merges_and_marks_focus() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let r1 = tmp.path().join("zeta");
        let r2 = tmp.path().join("alpha");
        make_git_dir(&r1);
        make_git_dir(&r2);

        remember(&state, &r1, RepoSource::Remembered);
        remember(&state, &r2, RepoSource::Manual);

        let cfg = ReposConfig {
            roots: Vec::new(),
            focus: vec!["zeta".to_string()],
            max_depth: None,
        };
        let list = list_known(&state, &cfg, false).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "zeta");
        assert!(list[0].focused);
        assert_eq!(list[1].name, "alpha");
        assert!(!list[1].focused);
    }

    #[test]
    fn resolve_repo_handles_path_unique_ambiguous_and_missing() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let a = tmp.path().join("d1").join("dup");
        let b = tmp.path().join("d2").join("dup");
        let u = tmp.path().join("unique");
        make_git_dir(&a);
        make_git_dir(&b);
        make_git_dir(&u);

        remember(&state, &a, RepoSource::Manual);
        remember(&state, &b, RepoSource::Manual);
        remember(&state, &u, RepoSource::Manual);

        let cfg = ReposConfig::default();
        assert_eq!(
            resolve_repo("unique", &state, &cfg).unwrap(),
            normalize_path(&u)
        );
        let ambig = resolve_repo("dup", &state, &cfg).unwrap_err();
        assert!(ambig.to_string().contains("ambiguous"));
        let missing = resolve_repo("nope", &state, &cfg).unwrap_err();
        assert!(missing.to_string().contains("not found"));
    }

    #[test]
    fn remove_rejects_ambiguous_name() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let a = tmp.path().join("d1").join("dup");
        let b = tmp.path().join("d2").join("dup");
        make_git_dir(&a);
        make_git_dir(&b);
        remember(&state, &a, RepoSource::Manual);
        remember(&state, &b, RepoSource::Manual);

        let err = remove(&state, "dup", &ReposConfig::default()).unwrap_err();
        assert!(err.to_string().contains("ambiguous"));
        assert_eq!(load(&state).unwrap().repos.len(), 2);

        let removed = remove(&state, a.to_str().unwrap(), &ReposConfig::default()).unwrap();
        assert_eq!(removed, Some(normalize_path(&a)));
        assert_eq!(load(&state).unwrap().repos.len(), 1);
    }

    #[test]
    fn update_focus_in_config_preserves_comments_and_refuses_inline() {
        let empty = update_focus_in_config("", &["/a".into()]).unwrap();
        assert_eq!(empty, "repos:\n  focus:\n    - /a\n");

        let with_roots = "# top comment\nrepos:\n  roots:\n    - ~/projects\n# tail\n";
        let added = update_focus_in_config(with_roots, &["/a".into()]).unwrap();
        assert!(added.contains("# top comment"));
        assert!(added.contains("roots:\n    - ~/projects"));
        assert!(added.contains("focus:\n    - /a"));
        assert!(added.contains("# tail"));

        let replaced = update_focus_in_config(&added, &["/b".into()]).unwrap();
        assert!(!replaced.contains("- /a"));
        assert!(replaced.contains("- /b"));

        let cleared = update_focus_in_config(&replaced, &[]).unwrap();
        assert!(!cleared.contains("focus:"));
        assert!(cleared.contains("roots:"));

        let inline = "repos: { roots: [~/projects] }\n";
        assert!(update_focus_in_config(inline, &["/a".into()]).is_err());
    }

    #[test]
    fn set_focus_round_trips_config_file() {
        let tmp = TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.yaml");
        let repo = tmp.path().join("demo");
        make_git_dir(&repo);
        let repo_str = repo.to_string_lossy().into_owned();

        let added = set_focus(&cfg_path, &repo_str, true).unwrap();
        assert_eq!(added, vec![repo_str.clone()]);

        let dup = set_focus(&cfg_path, &repo_str, true).unwrap();
        assert_eq!(dup.len(), 1);

        let removed = set_focus(&cfg_path, &repo_str, false).unwrap();
        assert!(removed.is_empty());
    }
}
