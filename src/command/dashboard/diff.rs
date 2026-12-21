use std::path::{Path, PathBuf};

use super::ansi::strip_ansi_escapes;
use super::diff_render::DiffCanvas;

#[derive(Debug, Clone, PartialEq)]
pub struct FileEntry {
    pub filename: String,
    pub lines_added: usize,
    pub lines_removed: usize,
    pub start_line: usize,
    pub is_new: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiffHunk {
    pub file_header: String,
    pub hunk_body: String,
    pub filename: String,
    pub lines_added: usize,
    pub lines_removed: usize,
}

impl DiffHunk {
    pub fn split(&self) -> Option<Vec<DiffHunk>> {
        let lines: Vec<&str> = self.hunk_body.lines().collect();
        if lines.is_empty() {
            return None;
        }

        let header_line = lines.first()?;
        let (old_start, new_start) = parse_hunk_header(header_line)?;

        let content_lines = &lines[1..];

        let change_indices: Vec<usize> = content_lines
            .iter()
            .enumerate()
            .filter(|(_, line)| {
                matches!(
                    classify_diff_line(line),
                    DiffLineClass::Added | DiffLineClass::Removed
                )
            })
            .map(|(i, _)| i)
            .collect();

        if change_indices.is_empty() {
            return None;
        }

        let mut split_ranges = Vec::new();
        for window in change_indices.windows(2) {
            let prev_change = window[0];
            let next_change = window[1];
            if next_change > prev_change + 1 {
                split_ranges.push((next_change, prev_change + 1));
            }
        }

        if split_ranges.is_empty() {
            return None;
        }

        let mut hunks = Vec::new();
        let mut start_idx = 0;

        for (end_idx, next_start) in &split_ranges {
            let sub_lines = &content_lines[start_idx..*end_idx];
            if let Some(h) =
                self.create_sub_hunk(sub_lines, old_start, new_start, start_idx, content_lines)
            {
                hunks.push(h);
            }
            start_idx = *next_start;
        }

        let sub_lines = &content_lines[start_idx..];
        if let Some(h) =
            self.create_sub_hunk(sub_lines, old_start, new_start, start_idx, content_lines)
        {
            hunks.push(h);
        }

        if hunks.len() > 1 { Some(hunks) } else { None }
    }

    fn create_sub_hunk(
        &self,
        lines: &[&str],
        base_old_start: usize,
        base_new_start: usize,
        offset: usize,
        all_lines: &[&str],
    ) -> Option<DiffHunk> {
        if lines.is_empty() {
            return None;
        }

        let mut current_old = base_old_start;
        let mut current_new = base_new_start;

        for line in &all_lines[0..offset] {
            match classify_diff_line(line) {
                DiffLineClass::Removed => {
                    current_old += 1;
                }
                DiffLineClass::Added => {
                    current_new += 1;
                }
                DiffLineClass::Context => {
                    current_old += 1;
                    current_new += 1;
                }
            }
        }

        let mut count_old = 0;
        let mut count_new = 0;
        let mut added = 0;
        let mut removed = 0;

        for line in lines {
            match classify_diff_line(line) {
                DiffLineClass::Removed => {
                    count_old += 1;
                    removed += 1;
                }
                DiffLineClass::Added => {
                    count_new += 1;
                    added += 1;
                }
                DiffLineClass::Context => {
                    count_old += 1;
                    count_new += 1;
                }
            }
        }

        let new_header = format!(
            "@@ -{},{} +{},{} @@",
            current_old, count_old, current_new, count_new
        );

        let hunk_body = std::iter::once(new_header.as_str())
            .chain(lines.iter().copied())
            .collect::<Vec<_>>()
            .join("\n");

        Some(DiffHunk {
            file_header: self.file_header.clone(),
            hunk_body,
            filename: self.filename.clone(),
            lines_added: added,
            lines_removed: removed,
        })
    }
}

#[derive(Debug, PartialEq)]
pub struct DiffView {
    pub content: String,
    pub canvas: DiffCanvas,
    pub scroll: usize,
    pub line_count: usize,
    pub viewport_height: u16,
    pub title: String,
    pub worktree_path: PathBuf,
    pub pane_id: String,
    pub is_branch_diff: bool,
    pub lines_added: usize,
    pub lines_removed: usize,
    pub patch_mode: bool,
    pub hunks: Vec<DiffHunk>,
    pub current_hunk: usize,
    pub hunks_total: usize,
    pub hunks_processed: usize,
    pub staged_hunks: Vec<DiffHunk>,
    pub comment_input: Option<String>,
    pub file_list: Vec<FileEntry>,
    pub remote: Option<RemoteDiff>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RemoteDiff {
    pub at: crate::multiplexer::RemoteRef,
    pub title: String,
}

impl DiffView {
    pub fn scroll_up(&mut self) {
        self.scroll = self.scroll.saturating_sub(1);
    }

    pub fn scroll_down(&mut self) {
        let max_scroll = self
            .line_count
            .saturating_sub(self.viewport_height as usize);
        if self.scroll < max_scroll {
            self.scroll += 1;
        }
    }

    pub fn scroll_page_up(&mut self) {
        let page = self.viewport_height as usize;
        self.scroll = self.scroll.saturating_sub(page);
    }

    pub fn scroll_page_down(&mut self) {
        let page = self.viewport_height as usize;
        let max_scroll = self
            .line_count
            .saturating_sub(self.viewport_height as usize);
        self.scroll = (self.scroll + page).min(max_scroll);
    }
}

#[derive(Clone, Copy)]
enum DiffLineClass {
    Added,
    Removed,
    Context,
}

fn classify_diff_line(line: &str) -> DiffLineClass {
    let stripped = strip_ansi_escapes(line);
    if stripped.starts_with('+') && !stripped.starts_with("+++") {
        DiffLineClass::Added
    } else if stripped.starts_with('-') && !stripped.starts_with("---") {
        DiffLineClass::Removed
    } else {
        DiffLineClass::Context
    }
}

pub fn parse_hunk_header(header: &str) -> Option<(usize, usize)> {
    let stripped = strip_ansi_escapes(header);

    let mut parts = stripped.split("@@");
    parts.next()?;
    let meta = parts.next()?;

    let mut old_start = None;
    let mut new_start = None;

    for part in meta.split_whitespace() {
        if let Some(rest) = part.strip_prefix('-') {
            old_start = rest.split(',').next()?.parse().ok();
        } else if let Some(rest) = part.strip_prefix('+') {
            new_start = rest.split(',').next()?.parse().ok();
        }
    }

    Some((old_start?, new_start?))
}

pub fn count_hunk_stats(hunk_body: &str) -> (usize, usize) {
    let mut added = 0;
    let mut removed = 0;
    for line in hunk_body.lines() {
        match classify_diff_line(line) {
            DiffLineClass::Added => added += 1,
            DiffLineClass::Removed => removed += 1,
            DiffLineClass::Context => {}
        }
    }
    (added, removed)
}

pub fn count_diff_stats(content: &[u8]) -> (usize, usize) {
    let text = String::from_utf8_lossy(content);
    let mut added = 0;
    let mut removed = 0;
    for line in text.lines() {
        match classify_diff_line(line) {
            DiffLineClass::Added => added += 1,
            DiffLineClass::Removed => removed += 1,
            DiffLineClass::Context => {}
        }
    }
    (added, removed)
}

pub fn parse_diff_into_hunks(raw_diff: &str) -> Vec<DiffHunk> {
    let mut hunks = Vec::new();
    let mut current_file_header = String::new();
    let mut current_filename = String::new();
    let mut current_hunk_lines: Vec<&str> = Vec::new();
    let mut in_hunk = false;
    let finalize_hunk = |hunks: &mut Vec<DiffHunk>,
                         current_file_header: &str,
                         current_filename: &str,
                         current_hunk_lines: &mut Vec<&str>| {
        let hunk_body = current_hunk_lines.join("\n");
        let (added, removed) = count_hunk_stats(&hunk_body);
        hunks.push(DiffHunk {
            file_header: current_file_header.to_string(),
            hunk_body,
            filename: current_filename.to_string(),
            lines_added: added,
            lines_removed: removed,
        });
        current_hunk_lines.clear();
    };

    for line in raw_diff.lines() {
        let stripped = strip_ansi_escapes(line);

        if stripped.starts_with("diff --git") {
            if in_hunk && !current_hunk_lines.is_empty() {
                finalize_hunk(
                    &mut hunks,
                    &current_file_header,
                    &current_filename,
                    &mut current_hunk_lines,
                );
            }

            current_file_header = line.to_string();
            in_hunk = false;

            if let Some(last_part) = stripped.split_whitespace().last()
                && let Some((prefix, path)) = last_part.split_once('/')
                && prefix.len() == 1
            {
                current_filename = path.to_string();
            }
        } else if stripped.starts_with("@@") {
            if in_hunk && !current_hunk_lines.is_empty() {
                finalize_hunk(
                    &mut hunks,
                    &current_file_header,
                    &current_filename,
                    &mut current_hunk_lines,
                );
            }

            in_hunk = true;
            current_hunk_lines.push(line);
        } else if in_hunk {
            current_hunk_lines.push(line);
        } else {
            current_file_header.push('\n');
            current_file_header.push_str(line);
        }
    }

    if in_hunk && !current_hunk_lines.is_empty() {
        finalize_hunk(
            &mut hunks,
            &current_file_header,
            &current_filename,
            &mut current_hunk_lines,
        );
    }

    hunks
}

pub fn extract_file_list(hunks: &[DiffHunk]) -> Vec<FileEntry> {
    let mut files: Vec<FileEntry> = Vec::new();
    for hunk in hunks {
        match files.iter_mut().find(|f| f.filename == hunk.filename) {
            Some(file) => {
                file.lines_added += hunk.lines_added;
                file.lines_removed += hunk.lines_removed;
            }
            None => files.push(FileEntry {
                filename: hunk.filename.clone(),
                lines_added: hunk.lines_added,
                lines_removed: hunk.lines_removed,
                start_line: 0,
                is_new: false,
            }),
        }
    }
    files
}

pub fn get_file_list_numstat(
    path: &Path,
    diff_arg: &str,
    include_untracked: bool,
) -> Vec<FileEntry> {
    use std::collections::HashMap;

    let mut file_map: HashMap<String, FileEntry> = HashMap::new();

    let Ok(mut cmd) = crate::git::unattended_git(Some(path)) else {
        return Vec::new();
    };
    cmd.args([
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--numstat",
        "--summary",
    ]);
    if !diff_arg.is_empty() {
        cmd.arg(diff_arg);
    }

    if let Ok(output) = cmd.output() {
        let output_str = String::from_utf8_lossy(&output.stdout);
        for line in output_str.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }

            if let Some(rest) = trimmed.strip_prefix("create mode ") {
                if let Some(filename) = rest.split_once(' ').map(|(_, f)| f) {
                    file_map
                        .entry(filename.to_string())
                        .or_insert_with(|| FileEntry {
                            filename: filename.to_string(),
                            lines_added: 0,
                            lines_removed: 0,
                            start_line: 0,
                            is_new: true,
                        })
                        .is_new = true;
                }
            } else if !trimmed.starts_with("delete mode")
                && !trimmed.starts_with("rename")
                && !trimmed.starts_with("copy")
                && !trimmed.starts_with("mode change")
            {
                let parts: Vec<&str> = line.split('\t').collect();
                if parts.len() >= 3 {
                    let added = parts[0].parse().unwrap_or(0);
                    let removed = parts[1].parse().unwrap_or(0);
                    let filename = parts[2].to_string();

                    let entry = file_map.entry(filename.clone()).or_insert(FileEntry {
                        filename,
                        lines_added: 0,
                        lines_removed: 0,
                        start_line: 0,
                        is_new: false,
                    });
                    entry.lines_added = added;
                    entry.lines_removed = removed;
                }
            }
        }
    }

    let mut entries: Vec<FileEntry> = file_map.into_values().collect();

    if include_untracked
        && let Ok(mut command) = crate::git::unattended_git(Some(path))
        && let Ok(out) = command
            .args(["ls-files", "--others", "--exclude-standard"])
            .output()
    {
        for file in String::from_utf8_lossy(&out.stdout).lines() {
            if !file.trim().is_empty() {
                let file_path = path.join(file);
                let lines_added = std::fs::read_to_string(&file_path)
                    .map(|c| c.lines().count())
                    .unwrap_or(0);
                entries.push(FileEntry {
                    filename: file.to_string(),
                    lines_added,
                    lines_removed: 0,
                    start_line: 0,
                    is_new: true,
                });
            }
        }
    }

    entries
}

pub fn get_diff_content(
    path: &Path,
    diff_arg: &str,
    include_untracked: bool,
    parse_hunks: bool,
) -> Result<(String, usize, usize, Vec<DiffHunk>), String> {
    let diff_content = raw_diff(path, diff_arg, include_untracked)?;
    Ok(summarize_diff(&diff_content, parse_hunks))
}

const PARSEABLE_DIFF_ARGS: [&str; 5] = [
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

pub fn raw_diff(path: &Path, diff_arg: &str, include_untracked: bool) -> Result<Vec<u8>, String> {
    let mut cmd =
        crate::git::pinned_git(path).map_err(|e| format!("Cannot validate Git metadata: {e}"))?;
    cmd.arg("diff").args(PARSEABLE_DIFF_ARGS);

    if !diff_arg.is_empty() {
        cmd.arg(diff_arg);
    }

    let git_output = cmd
        .output()
        .map_err(|e| format!("Error running git diff: {}", e))?;

    let mut diff_content = git_output.stdout;

    if include_untracked {
        let untracked_diff = get_untracked_files_diff(path)?;
        if !untracked_diff.is_empty() {
            diff_content.extend_from_slice(untracked_diff.as_bytes());
        }
    }
    Ok(diff_content)
}

pub fn summarize_diff(
    diff_content: &[u8],
    parse_hunks: bool,
) -> (String, usize, usize, Vec<DiffHunk>) {
    let (lines_added, lines_removed) = count_diff_stats(diff_content);
    let raw_diff = String::from_utf8_lossy(diff_content).to_string();
    let hunks = if parse_hunks {
        parse_diff_into_hunks(&raw_diff)
    } else {
        Vec::new()
    };
    (raw_diff, lines_added, lines_removed, hunks)
}

pub fn get_untracked_files_diff(path: &Path) -> Result<String, String> {
    let output = crate::git::pinned_git(path)
        .map_err(|e| format!("Cannot validate Git metadata: {e}"))?
        .arg("ls-files")
        .arg("--others")
        .arg("--exclude-standard")
        .output()
        .map_err(|e| format!("Error listing untracked files: {}", e))?;

    let output_str = String::from_utf8_lossy(&output.stdout).to_string();
    let untracked_files: Vec<&str> = output_str.lines().filter(|l| !l.is_empty()).collect();

    if untracked_files.is_empty() {
        return Ok(String::new());
    }

    let mut result = String::new();
    for file in untracked_files {
        let file_path = path.join(file);
        if !file_path.is_file() {
            continue;
        }

        let diff_output = crate::git::pinned_git(path).and_then(|mut command| {
            command
                .arg("diff")
                .args(PARSEABLE_DIFF_ARGS)
                .args(["--no-index", "/dev/null"])
                .arg(file);
            command.output().map_err(anyhow::Error::from)
        });

        if let Ok(output) = diff_output {
            let diff_text = String::from_utf8_lossy(&output.stdout);
            if !diff_text.is_empty() {
                result.push_str(&diff_text);
            }
        }
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_diff_ignores_forced_color_and_custom_prefixes() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let status = crate::git::pinned_git(repo.path())
                .unwrap()
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        git(&["config", "color.diff", "always"]);
        git(&["config", "diff.noprefix", "true"]);
        std::fs::write(repo.path().join("tracked"), "one\n").unwrap();
        git(&["add", "tracked"]);
        std::fs::write(repo.path().join("tracked"), "two\n").unwrap();
        std::fs::write(repo.path().join("untracked"), "new\n").unwrap();

        let diff = String::from_utf8(raw_diff(repo.path(), "", true).unwrap()).unwrap();

        assert!(!diff.contains('\u{1b}'));
        assert!(diff.contains("diff --git a/tracked b/tracked"));
        assert!(diff.contains("diff --git a/untracked b/untracked"));
    }

    #[test]
    fn test_parse_hunk_header() {
        assert_eq!(parse_hunk_header("@@ -10,5 +12,7 @@"), Some((10, 12)));
        assert_eq!(parse_hunk_header("@@ -1,3 +1,4 @@ fn main()"), Some((1, 1)));
        assert_eq!(parse_hunk_header("invalid"), None);
    }

    #[test]
    fn test_count_hunk_stats() {
        let hunk = "@@ -1,3 +1,4 @@\n context\n+added\n-removed\n context";
        let (added, removed) = count_hunk_stats(hunk);
        assert_eq!(added, 1);
        assert_eq!(removed, 1);
    }

    #[test]
    fn test_count_diff_stats() {
        let diff = b"diff --git a/file.rs b/file.rs\n--- a/file.rs\n+++ b/file.rs\n+new line\n-old line\n context";
        let (added, removed) = count_diff_stats(diff);
        assert_eq!(added, 1);
        assert_eq!(removed, 1);
    }

    #[test]
    fn test_extract_file_list() {
        let hunks = vec![
            DiffHunk {
                file_header: String::new(),
                hunk_body: String::new(),
                filename: "file1.rs".to_string(),
                lines_added: 5,
                lines_removed: 2,
            },
            DiffHunk {
                file_header: String::new(),
                hunk_body: String::new(),
                filename: "file1.rs".to_string(),
                lines_added: 3,
                lines_removed: 1,
            },
            DiffHunk {
                file_header: String::new(),
                hunk_body: String::new(),
                filename: "earlier.rs".to_string(),
                lines_added: 10,
                lines_removed: 0,
            },
        ];

        let files = extract_file_list(&hunks);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].filename, "file1.rs");
        assert_eq!(files[0].lines_added, 8);
        assert_eq!(files[0].lines_removed, 3);
        assert_eq!(files[1].filename, "earlier.rs");
        assert_eq!(files[1].lines_added, 10);
    }

    #[test]
    fn test_diff_hunk_split_no_context_gap() {
        let hunk = DiffHunk {
            file_header: "diff --git a/test.rs b/test.rs".to_string(),
            hunk_body: "@@ -1,3 +1,4 @@\n+line1\n+line2\n+line3".to_string(),
            filename: "test.rs".to_string(),
            lines_added: 3,
            lines_removed: 0,
        };
        assert!(hunk.split().is_none());
    }

    #[test]
    fn test_diff_hunk_split_with_context_gap() {
        let hunk = DiffHunk {
            file_header: "diff --git a/test.rs b/test.rs".to_string(),
            hunk_body: "@@ -1,5 +1,6 @@\n+added1\n context\n+added2".to_string(),
            filename: "test.rs".to_string(),
            lines_added: 2,
            lines_removed: 0,
        };
        let result = hunk.split();
        assert!(result.is_some());
        let hunks = result.unwrap();
        assert_eq!(hunks.len(), 2);
    }
}
