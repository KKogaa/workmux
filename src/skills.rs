use anyhow::{Context, Result};
use console::style;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::agent_setup::Agent;

pub struct BundledSkill {
    pub name: &'static str,
    pub content: &'static str,
}

pub const BUNDLED_SKILLS: &[BundledSkill] = &[
    BundledSkill {
        name: "merge",
        content: include_str!("../skills/merge/SKILL.md"),
    },
    BundledSkill {
        name: "rebase",
        content: include_str!("../skills/rebase/SKILL.md"),
    },
    BundledSkill {
        name: "worktree",
        content: include_str!("../skills/worktree/SKILL.md"),
    },
    BundledSkill {
        name: "coordinator",
        content: include_str!("../skills/coordinator/SKILL.md"),
    },
    BundledSkill {
        name: "open-pr",
        content: include_str!("../skills/open-pr/SKILL.md"),
    },
    BundledSkill {
        name: "workmux",
        content: include_str!("../skills/workmux/SKILL.md"),
    },
];

pub fn instructions(name: &str, args: &str) -> Result<String> {
    let installed: Vec<PathBuf> = [
        Agent::Claude,
        Agent::Codex,
        Agent::Pi,
        Agent::Omp,
        Agent::OpenCode,
        Agent::Grok,
    ]
    .into_iter()
    .filter_map(skills_dir)
    .map(|dir| dir.join(name).join("SKILL.md"))
    .collect();
    instructions_from(name, args, &installed)
}

fn instructions_from(name: &str, args: &str, installed: &[PathBuf]) -> Result<String> {
    let skill = BUNDLED_SKILLS
        .iter()
        .find(|skill| skill.name == name)
        .ok_or_else(|| {
            let names: Vec<_> = BUNDLED_SKILLS.iter().map(|skill| skill.name).collect();
            anyhow::anyhow!(
                "no bundled skill named '{name}'; bundled skills: {}",
                names.join(", ")
            )
        })?;
    let customized = installed
        .iter()
        .filter_map(|path| fs::read_to_string(path).ok())
        .find(|content| content != skill.content);
    let content = customized.as_deref().unwrap_or(skill.content);
    let body = strip_frontmatter(content).trim_start();
    Ok(body.replace("$ARGUMENTS", args.trim()))
}

fn strip_frontmatter(content: &str) -> &str {
    let Some(rest) = content.strip_prefix("---\n") else {
        return content;
    };
    match rest.find("\n---\n") {
        Some(end) => &rest[end + "\n---\n".len()..],
        None => content,
    }
}

pub fn skills_dir(agent: Agent) -> Option<PathBuf> {
    let home = home::home_dir()?;
    skills_dir_with_env(agent, &home, |key| std::env::var_os(key))
}

fn skills_dir_with_env(
    agent: Agent,
    home: &Path,
    get_env: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    match agent {
        Agent::Claude => {
            let base = get_env("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"));
            Some(base.join("skills"))
        }
        Agent::OpenCode => Some(home.join(".config/opencode/skills")),
        Agent::Grok => {
            let base = get_env("GROK_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".grok"));
            Some(base.join("skills"))
        }
        Agent::Pi => {
            let pi_dir = get_env("PI_CODING_AGENT_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".pi/agent"));
            Some(pi_dir.join("skills"))
        }
        Agent::Omp => {
            Some(crate::agent_setup::omp::omp_agent_dir_with_env(home, get_env).join("skills"))
        }
        // These four all read ~/.agents/skills, so one shared copy avoids duplicates.
        Agent::Antigravity | Agent::Codex => Some(home.join(".agents/skills")),
        // A relocated COPILOT_HOME stops Copilot from reading ~/.agents/skills.
        Agent::Copilot => Some(match get_env("COPILOT_HOME") {
            Some(base) => PathBuf::from(base).join("skills"),
            None => home.join(".agents/skills"),
        }),
        Agent::Gemini => {
            let base = get_env("GEMINI_CLI_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.to_path_buf());
            Some(base.join(".agents/skills"))
        }
    }
}

pub fn commands_dir(agent: Agent) -> Option<PathBuf> {
    let home = home::home_dir()?;
    commands_dir_in(agent, &home)
}

fn commands_dir_in(agent: Agent, home: &Path) -> Option<PathBuf> {
    match agent {
        Agent::OpenCode => Some(home.join(".config/opencode/command")),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    SkillDir,
    CommandFile,
}

impl Layout {
    fn noun(self) -> &'static str {
        match self {
            Layout::SkillDir => "Skills",
            Layout::CommandFile => "Commands",
        }
    }

    fn file(self, name: &str) -> PathBuf {
        match self {
            Layout::SkillDir => Path::new(name).join("SKILL.md"),
            Layout::CommandFile => PathBuf::from(format!("{name}.md")),
        }
    }
}

fn install_dirs(agent: Agent) -> Vec<(Layout, PathBuf)> {
    let skills = skills_dir(agent).map(|dir| (Layout::SkillDir, dir));
    let commands = commands_dir(agent).map(|dir| (Layout::CommandFile, dir));
    skills.into_iter().chain(commands).collect()
}

pub fn needs_install(agent: Agent) -> bool {
    install_dirs(agent).iter().any(|(layout, base_dir)| {
        BUNDLED_SKILLS
            .iter()
            .any(|skill| !base_dir.join(layout.file(skill.name)).exists())
    })
}

#[derive(Default, Serialize, Deserialize)]
struct Record(BTreeMap<PathBuf, String>);

impl Record {
    fn path() -> Result<PathBuf> {
        Ok(crate::state::store::get_state_dir()?.join("skills.json"))
    }

    fn load_or_empty(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|content| serde_json::from_str(&content).ok())
            .unwrap_or_default()
    }

    fn save(&self) -> Result<()> {
        let path = Self::path()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).context("Failed to create state directory")?;
        }
        fs::write(&path, serde_json::to_string_pretty(self)? + "\n")
            .with_context(|| format!("Failed to write {}", path.display()))
    }

    fn hash(content: impl AsRef<[u8]>) -> String {
        format!("{:x}", Sha256::digest(content))
    }

    fn matches(&self, path: &Path, content: &[u8]) -> bool {
        self.0.get(path) == Some(&Self::hash(content))
    }

    fn insert(&mut self, path: &Path, content: &str) {
        self.0.insert(path.to_path_buf(), Self::hash(content));
    }
}

const SHIPPED_BEFORE_RECORD: &str = include_str!("../skills/shipped-before-record.sha256");

fn shipped_before_record(skill: &str, content: &[u8]) -> bool {
    let line = format!("{}  {skill}", Record::hash(content));
    SHIPPED_BEFORE_RECORD.lines().any(|shipped| shipped == line)
}

#[derive(Clone, Copy, PartialEq)]
pub enum OnEdited {
    Ask,
    Keep,
}

struct Target {
    layout: Layout,
    dir: PathBuf,
    agents: Vec<&'static str>,
}

fn targets(dirs: impl IntoIterator<Item = (Agent, Layout, PathBuf)>) -> Vec<Target> {
    let mut targets: Vec<Target> = Vec::new();
    for (agent, layout, dir) in dirs {
        match targets
            .iter_mut()
            .find(|t| t.layout == layout && t.dir == dir)
        {
            Some(target) => target.agents.push(agent.name()),
            None => targets.push(Target {
                layout,
                dir,
                agents: vec![agent.name()],
            }),
        }
    }
    targets
}

pub fn install_skills(agents: &[Agent], on_edited: OnEdited) -> Result<()> {
    let mut record = Record::load_or_empty(&Record::path()?);
    let dirs = agents.iter().flat_map(|agent| {
        install_dirs(*agent)
            .into_iter()
            .map(|(layout, dir)| (*agent, layout, dir))
    });
    let mut any_failed = false;
    for target in targets(dirs) {
        let names = target.agents.join(", ");
        match install_at(target.layout, &target.dir, &names, &mut record, on_edited) {
            Ok(summary) => println!("  {summary}"),
            Err(e) => {
                println!("  {} {}: {e:#}", style("✗").red(), names);
                any_failed = true;
            }
        }
    }
    record.save()?;
    if any_failed {
        anyhow::bail!("Some skill installations failed");
    }
    Ok(())
}

fn install_at(
    layout: Layout,
    base_dir: &Path,
    agent_names: &str,
    record: &mut Record,
    on_edited: OnEdited,
) -> Result<String> {
    let mut installed = 0u32;
    let mut up_to_date = 0u32;
    let mut updated = 0u32;
    let mut skipped = Vec::new();

    for skill in BUNDLED_SKILLS {
        let file = layout.file(skill.name);
        let label = file.display().to_string();
        let path = base_dir.join(&file);

        // Writing through a dangling link would create a file outside the skills directory.
        if path.is_symlink() && !path.exists() {
            skipped.push(label);
            continue;
        }

        let existing = match path.exists() {
            true => Some(
                fs::read(&path).with_context(|| format!("Failed to read {}", path.display()))?,
            ),
            false => None,
        };
        let bundled = skill.content.as_bytes();

        match &existing {
            Some(content) if content == bundled => up_to_date += 1,
            Some(content)
                if record.matches(&path, content) || shipped_before_record(skill.name, content) =>
            {
                updated += 1
            }
            Some(content) => {
                let old = String::from_utf8_lossy(content);
                if !replace_edited(&label, &old, skill.content, on_edited)? {
                    skipped.push(label);
                    continue;
                }
                updated += 1;
            }
            None => installed += 1,
        }

        if existing.as_deref() != Some(bundled) {
            let dir = path.parent().unwrap_or(base_dir);
            fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create {}", dir.display()))?;
            fs::write(&path, skill.content)
                .with_context(|| format!("Failed to write {}", path.display()))?;
        }
        record.insert(&path, skill.content);
    }

    let mut parts = Vec::new();
    if installed > 0 {
        parts.push(format!("{installed} installed"));
    }
    if updated > 0 {
        parts.push(format!("{updated} updated"));
    }
    if up_to_date > 0 {
        parts.push(format!("{up_to_date} up to date"));
    }
    if !skipped.is_empty() {
        parts.push(format!(
            "{} skipped (edited or not installed by workmux: {})",
            skipped.len(),
            skipped.join(", ")
        ));
    }

    Ok(format!(
        "{} for {} ({}): {}",
        layout.noun(),
        agent_names,
        base_dir.display(),
        parts.join(", ")
    ))
}

fn replace_edited(label: &str, old: &str, new: &str, on_edited: OnEdited) -> Result<bool> {
    if on_edited == OnEdited::Keep {
        return Ok(false);
    }
    print_skill_diff(label, old, new);
    confirm_overwrite(label)
}

fn print_skill_diff(label: &str, old: &str, new: &str) {
    println!();
    println!(
        "  {} {} differs from bundled version:",
        style("~").yellow(),
        label
    );
    println!();

    let diff = TextDiff::from_lines(old, new);
    for (idx, group) in diff.grouped_ops(3).iter().enumerate() {
        if idx > 0 {
            println!("    {}", style("~~~").dim());
        }
        for op in group {
            for change in diff.iter_changes(op) {
                let line = change.value().trim_end_matches('\n');
                match change.tag() {
                    ChangeTag::Insert => {
                        println!("    {}", style(format!("+{line}")).green());
                    }
                    ChangeTag::Delete => {
                        println!("    {}", style(format!("-{line}")).red());
                    }
                    ChangeTag::Equal => {
                        println!("    {}", style(format!(" {line}")).dim());
                    }
                }
            }
        }
    }
    println!();
}

pub fn remove_skills(agent: Agent) -> Result<String> {
    let mut record = Record::load_or_empty(&Record::path()?);
    let summaries = install_dirs(agent)
        .into_iter()
        .map(|(layout, base_dir)| remove_at(layout, base_dir, agent.name(), &record))
        .collect::<Result<Vec<_>>>()?;
    record.0.retain(|path, _| path.exists());
    record.save()?;
    Ok(summaries.join("\n  "))
}

fn remove_at(
    layout: Layout,
    base_dir: PathBuf,
    agent_name: &str,
    record: &Record,
) -> Result<String> {
    if !base_dir.exists() {
        return Ok(format!(
            "No {} directory found at {}",
            layout.noun().to_lowercase(),
            base_dir.display()
        ));
    }

    let mut removed = 0u32;
    let mut skipped = 0u32;

    for skill in BUNDLED_SKILLS {
        let path = base_dir.join(layout.file(skill.name));
        if !path.exists() {
            continue;
        }
        match fs::read(&path) {
            Ok(content)
                if content == skill.content.as_bytes()
                    || record.matches(&path, &content)
                    || shipped_before_record(skill.name, &content) =>
            {
                fs::remove_file(&path)?;
                if let (Layout::SkillDir, Some(dir)) = (layout, path.parent()) {
                    remove_dir_if_empty(dir);
                }
                removed += 1;
            }
            Ok(_) => {
                skipped += 1;
            }
            Err(_) => continue,
        }
    }

    remove_dir_if_empty(&base_dir);

    let mut parts = Vec::new();
    if removed > 0 {
        parts.push(format!("{removed} removed"));
    }
    if skipped > 0 {
        parts.push(format!("{skipped} skipped (modified)"));
    }
    if removed == 0 && skipped == 0 {
        parts.push("none found".to_string());
    }

    Ok(format!(
        "{} for {} ({}): {}",
        layout.noun(),
        agent_name,
        base_dir.display(),
        parts.join(", ")
    ))
}

fn remove_dir_if_empty(dir: &Path) {
    // remove_dir refuses a directory with entries, which keeps the user's files.
    let _ = fs::remove_dir(dir);
}

fn confirm_overwrite(label: &str) -> Result<bool> {
    let prompt = format!(
        "  Overwrite {} with bundled version? {}{}{} ",
        label,
        style("[").bold().cyan(),
        style("y/N").bold(),
        style("]").bold().cyan(),
    );

    loop {
        print!("{}", prompt);
        io::stdout().flush()?;

        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        let answer = input.trim().to_lowercase();

        match answer.as_str() {
            "" | "n" | "no" => return Ok(false),
            "y" | "yes" => return Ok(true),
            _ => println!("    {}", style("Please enter y or n").dim()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bundled_skills_not_empty() {
        assert_eq!(BUNDLED_SKILLS.len(), 6);
        for skill in BUNDLED_SKILLS {
            assert!(!skill.name.is_empty(), "skill name should not be empty");
            assert!(
                !skill.content.is_empty(),
                "skill {} content should not be empty",
                skill.name
            );
            assert!(
                skill.content.starts_with("---"),
                "skill {} should start with YAML frontmatter",
                skill.name
            );
        }
    }

    #[test]
    fn test_skills_dir_claude() {
        let dir = skills_dir(Agent::Claude);
        assert!(dir.is_some());
        let path = dir.unwrap();
        assert!(path.ends_with("skills"));
    }

    #[test]
    fn test_skills_dir_claude_respects_env() {
        // Safety: serial within this test; we restore the original value.
        let prev = std::env::var_os("CLAUDE_CONFIG_DIR");
        // SAFETY: tests in this module that read CLAUDE_CONFIG_DIR are
        // intentionally isolated; cargo test runs may interleave, but no
        // other test in this crate mutates this var.
        unsafe {
            std::env::set_var("CLAUDE_CONFIG_DIR", "/tmp/workmux-test-claude-cfg");
        }
        let dir = skills_dir(Agent::Claude).unwrap();
        assert_eq!(dir, PathBuf::from("/tmp/workmux-test-claude-cfg/skills"));
        match prev {
            Some(v) => unsafe {
                std::env::set_var("CLAUDE_CONFIG_DIR", v);
            },
            None => unsafe {
                std::env::remove_var("CLAUDE_CONFIG_DIR");
            },
        }
    }

    #[test]
    fn test_skills_dir_opencode() {
        let dir = skills_dir(Agent::OpenCode);
        assert!(dir.is_some());
    }

    #[test]
    fn test_skills_dir_pi() {
        let dir = skills_dir_with_env(Agent::Pi, Path::new("/home/test"), |_| None).unwrap();

        assert_eq!(dir, PathBuf::from("/home/test/.pi/agent/skills"));
    }

    #[test]
    fn test_skills_dir_omp() {
        let dir = skills_dir_with_env(Agent::Omp, Path::new("/home/test"), |_| None).unwrap();

        assert_eq!(dir, PathBuf::from("/home/test/.omp/agent/skills"));
    }

    #[test]
    fn test_skills_dir_omp_respects_pi_config_dir() {
        let dir = skills_dir_with_env(Agent::Omp, Path::new("/home/test"), |key| {
            (key == "PI_CONFIG_DIR").then(|| OsString::from("custom-omp"))
        })
        .unwrap();

        assert_eq!(dir, PathBuf::from("/home/test/custom-omp/agent/skills"));
    }

    #[test]
    fn test_skills_dir_omp_respects_pi_coding_agent_dir() {
        let dir = skills_dir_with_env(Agent::Omp, Path::new("/home/test"), |key| {
            (key == "PI_CODING_AGENT_DIR").then(|| OsString::from("/tmp/omp-agent"))
        })
        .unwrap();

        assert_eq!(dir, PathBuf::from("/tmp/omp-agent/skills"));
    }

    #[test]
    fn test_skills_dir_shared_by_agents_dir_readers() {
        for agent in [
            Agent::Antigravity,
            Agent::Codex,
            Agent::Copilot,
            Agent::Gemini,
        ] {
            let dir = skills_dir_with_env(agent, Path::new("/home/test"), |_| None).unwrap();

            assert_eq!(dir, PathBuf::from("/home/test/.agents/skills"));
        }
    }

    #[test]
    fn test_skills_dir_copilot_and_gemini_respect_home_overrides() {
        let home = Path::new("/home/test");
        let env = |key: &str| match key {
            "COPILOT_HOME" => Some(OsString::from("/tmp/copilot")),
            "GEMINI_CLI_HOME" => Some(OsString::from("/tmp/gemini")),
            _ => None,
        };

        assert_eq!(
            skills_dir_with_env(Agent::Copilot, home, env),
            Some(PathBuf::from("/tmp/copilot/skills"))
        );
        assert_eq!(
            skills_dir_with_env(Agent::Gemini, home, env),
            Some(PathBuf::from("/tmp/gemini/.agents/skills"))
        );
    }

    #[test]
    fn test_targets_group_agents_sharing_a_directory() {
        let dir = PathBuf::from("/home/test/.agents/skills");
        let targets = targets([
            (Agent::Codex, Layout::SkillDir, dir.clone()),
            (Agent::Gemini, Layout::SkillDir, dir),
        ]);

        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].agents, ["Codex", "Gemini CLI"]);
    }

    fn install_keeping_edits(base: &Path, record: &mut Record) -> String {
        install_at(Layout::SkillDir, base, "Codex", record, OnEdited::Keep).unwrap()
    }

    #[test]
    fn test_install_updates_unedited_files_and_keeps_others() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("skills");
        let merge = base.join("merge/SKILL.md");
        let rebase = base.join("rebase/SKILL.md");
        let foreign = base.join("worktree/SKILL.md");
        fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        fs::write(&foreign, "someone else's").unwrap();
        let mut record = Record::default();

        let first = install_keeping_edits(&base, &mut record);
        assert!(first.contains("5 installed"), "{first}");
        fs::write(&merge, "old bundled version").unwrap();
        record.insert(&merge, "old bundled version");
        fs::write(&rebase, "my edit").unwrap();

        let second = install_keeping_edits(&base, &mut record);
        assert!(second.contains("1 updated"), "{second}");
        assert!(second.contains("3 up to date"), "{second}");
        assert!(second.contains("2 skipped"), "{second}");
        assert_eq!(
            fs::read_to_string(&merge).unwrap(),
            BUNDLED_SKILLS[0].content
        );
        assert_eq!(fs::read_to_string(&rebase).unwrap(), "my edit");
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "someone else's");
    }

    #[test]
    fn test_updates_copy_shipped_before_the_record() {
        let tmp = tempfile::tempdir().unwrap();
        let merge = tmp.path().join("merge/SKILL.md");
        fs::create_dir_all(merge.parent().unwrap()).unwrap();
        fs::write(&merge, include_str!("testdata/shipped-merge-skill.md")).unwrap();

        let result = install_keeping_edits(tmp.path(), &mut Record::default());

        assert!(result.contains("1 updated"), "{result}");
    }

    #[cfg(unix)]
    #[test]
    fn test_skips_non_utf8_file_and_dangling_link() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("skills");
        let outside = tmp.path().join("outside.md");
        let merge = base.join("merge/SKILL.md");
        let rebase = base.join("rebase/SKILL.md");
        fs::create_dir_all(merge.parent().unwrap()).unwrap();
        fs::create_dir_all(rebase.parent().unwrap()).unwrap();
        fs::write(&merge, [0xff, 0xfe]).unwrap();
        std::os::unix::fs::symlink(&outside, &rebase).unwrap();

        let result = install_keeping_edits(&base, &mut Record::default());

        assert!(result.contains("4 installed"), "{result}");
        assert!(result.contains("2 skipped"), "{result}");
        assert!(!outside.exists());
    }

    #[test]
    fn test_corrupt_record_keeps_existing_files() {
        let tmp = tempfile::tempdir().unwrap();
        let record_path = tmp.path().join("skills.json");
        let base = tmp.path().join("skills");
        let merge = base.join("merge/SKILL.md");
        fs::create_dir_all(merge.parent().unwrap()).unwrap();
        fs::write(&merge, "my edit").unwrap();
        fs::write(&record_path, "{not json").unwrap();

        let mut record = Record::load_or_empty(&record_path);
        let result = install_keeping_edits(&base, &mut record);

        assert!(result.contains("1 skipped"), "{result}");
        assert_eq!(fs::read_to_string(&merge).unwrap(), "my edit");
    }

    #[test]
    fn test_remove_takes_outdated_copies_but_leaves_user_files() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("skills");
        let merge = base.join("merge/SKILL.md");
        let notes = base.join("merge/notes.md");
        let mut record = Record::default();
        install_keeping_edits(&base, &mut record);
        fs::write(&merge, "old bundled version").unwrap();
        record.insert(&merge, "old bundled version");
        fs::write(&notes, "mine").unwrap();

        let result = remove_at(Layout::SkillDir, base.clone(), "Codex", &record).unwrap();

        assert!(result.contains("6 removed"), "{result}");
        assert!(!merge.exists());
        assert!(notes.exists());
    }

    #[test]
    fn test_bundled_skill_names() {
        let names: Vec<_> = BUNDLED_SKILLS.iter().map(|s| s.name).collect();
        assert!(names.contains(&"merge"));
        assert!(names.contains(&"rebase"));
        assert!(names.contains(&"worktree"));
        assert!(names.contains(&"coordinator"));
        assert!(names.contains(&"open-pr"));
        assert!(names.contains(&"workmux"));
    }

    #[test]
    fn test_remove_skills_none_found() {
        let tmp = tempfile::tempdir().unwrap();
        let skills_base = tmp.path().join("skills");
        std::fs::create_dir_all(&skills_base).unwrap();

        let result = remove_at(
            Layout::SkillDir,
            skills_base,
            "Claude Code",
            &Record::default(),
        )
        .unwrap();
        assert!(result.contains("none found"));
    }

    #[test]
    fn test_remove_skills_removes_bundled_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let skills_base = tmp.path().join("skills");
        std::fs::create_dir_all(&skills_base).unwrap();

        let skill = &BUNDLED_SKILLS[0];
        let skill_dir = skills_base.join(skill.name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), skill.content).unwrap();

        let result = remove_at(
            Layout::SkillDir,
            skills_base,
            "Claude Code",
            &Record::default(),
        )
        .unwrap();
        assert!(result.contains("1 removed"));
        assert!(!skill_dir.exists());
    }

    #[test]
    fn test_remove_skills_skips_modified_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let skills_base = tmp.path().join("skills");
        std::fs::create_dir_all(&skills_base).unwrap();

        let skill = &BUNDLED_SKILLS[0];
        let skill_dir = skills_base.join(skill.name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "modified content").unwrap();

        let result = remove_at(
            Layout::SkillDir,
            skills_base,
            "Claude Code",
            &Record::default(),
        )
        .unwrap();
        assert!(result.contains("1 skipped (modified)"));
        assert!(skill_dir.exists());
    }

    #[test]
    fn test_remove_skills_mixed_bundled_and_modified() {
        let tmp = tempfile::tempdir().unwrap();
        let skills_base = tmp.path().join("skills");
        std::fs::create_dir_all(&skills_base).unwrap();

        let s1 = &BUNDLED_SKILLS[0];
        let d1 = skills_base.join(s1.name);
        std::fs::create_dir_all(&d1).unwrap();
        std::fs::write(d1.join("SKILL.md"), s1.content).unwrap();

        let s2 = &BUNDLED_SKILLS[1];
        let d2 = skills_base.join(s2.name);
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::write(d2.join("SKILL.md"), "modified content").unwrap();

        let result = remove_at(
            Layout::SkillDir,
            skills_base,
            "Claude Code",
            &Record::default(),
        )
        .unwrap();
        assert!(result.contains("1 removed"));
        assert!(result.contains("1 skipped (modified)"));
        assert!(!d1.exists());
        assert!(d2.exists());
    }

    #[test]
    fn test_remove_skills_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let skills_base = tmp.path().join("skills");
        let result1 = remove_at(
            Layout::SkillDir,
            skills_base.clone(),
            "Claude Code",
            &Record::default(),
        )
        .unwrap();
        assert!(
            result1.contains("No skills directory found"),
            "result1: {result1}"
        );
        let result2 = remove_at(
            Layout::SkillDir,
            skills_base,
            "Claude Code",
            &Record::default(),
        )
        .unwrap();
        assert!(
            result2.contains("No skills directory found"),
            "result2: {result2}"
        );
    }

    #[test]
    fn test_commands_dir_only_for_opencode() {
        let home = Path::new("/home/test");
        assert_eq!(
            commands_dir_in(Agent::OpenCode, home),
            Some(PathBuf::from("/home/test/.config/opencode/command"))
        );
        assert_eq!(commands_dir_in(Agent::Claude, home), None);
        assert_eq!(commands_dir_in(Agent::Pi, home), None);
    }

    #[test]
    fn test_commands_install_and_remove_as_files() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("command");

        let mut record = Record::default();
        let mut install = || {
            install_at(
                Layout::CommandFile,
                &base,
                "OpenCode",
                &mut record,
                OnEdited::Keep,
            )
            .unwrap()
        };
        let result = install();
        assert!(result.contains("6 installed"), "{result}");
        let merge = std::fs::read_to_string(base.join("merge.md")).unwrap();
        assert_eq!(merge, BUNDLED_SKILLS[0].content);

        let result = install();
        assert!(result.contains("6 up to date"), "{result}");

        let result = remove_at(
            Layout::CommandFile,
            base.clone(),
            "OpenCode",
            &Record::default(),
        )
        .unwrap();
        assert!(result.contains("6 removed"), "{result}");
        assert!(!base.exists());
    }

    #[test]
    fn test_instructions_drop_frontmatter_and_fill_arguments() {
        let merge = instructions_from("merge", "--keep", &[]).unwrap();
        assert!(!merge.starts_with("---"), "{merge}");
        assert!(!merge.contains("disable-model-invocation"));
        assert!(!merge.contains("$ARGUMENTS"));
        assert!(merge.contains("`--keep`"));

        for skill in BUNDLED_SKILLS {
            let body = instructions_from(skill.name, "", &[]).unwrap();
            assert!(!body.starts_with("---"), "{}", skill.name);
            assert!(!body.is_empty(), "{}", skill.name);
        }
    }

    #[test]
    fn test_instructions_prefer_a_customized_installed_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let unmodified = tmp.path().join("a/merge/SKILL.md");
        let customized = tmp.path().join("b/merge/SKILL.md");
        let missing = tmp.path().join("c/merge/SKILL.md");
        let bundled = BUNDLED_SKILLS.iter().find(|s| s.name == "merge").unwrap();
        fs::create_dir_all(unmodified.parent().unwrap()).unwrap();
        fs::create_dir_all(customized.parent().unwrap()).unwrap();
        fs::write(&unmodified, bundled.content).unwrap();
        fs::write(
            &customized,
            "---\nname: merge\n---\nSquash first. $ARGUMENTS\n",
        )
        .unwrap();

        let paths = [missing.clone(), unmodified.clone(), customized];
        assert_eq!(
            instructions_from("merge", "-k", &paths).unwrap(),
            "Squash first. -k\n"
        );
        assert_eq!(
            instructions_from("merge", "", &[missing, unmodified]).unwrap(),
            instructions_from("merge", "", &[]).unwrap()
        );
    }

    #[test]
    fn test_instructions_of_unknown_skill_lists_bundled_ones() {
        let err = instructions("nope", "").unwrap_err().to_string();
        assert!(err.contains("merge, rebase"), "{err}");
    }

    #[test]
    fn test_bundled_skills_have_no_command_shell_interpolation() {
        for skill in BUNDLED_SKILLS {
            assert!(!skill.content.contains("!`"), "{}", skill.name);
        }
    }
}
