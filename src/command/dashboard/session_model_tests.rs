use std::fs;
use std::io::Write;

use super::*;

fn reply(model: &str) -> String {
    format!(
        "{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"model\":\"{model}\",\"content\":[]}}}}\n"
    )
}

fn transcript(config: &Path, project: &str, session: &str, text: &str) -> PathBuf {
    let dir = config.join("projects").join(project);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{session}.jsonl"));
    fs::write(&path, text).unwrap();
    path
}

fn append(path: &Path, text: &str) {
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn tracked(config: &Path, panes: &[(&str, &str)]) -> SessionModels {
    let mut models = SessionModels::new(ClaudeForker::with_config_dir(config.to_path_buf()));
    models.track(
        panes
            .iter()
            .map(|(pane, session)| {
                let session = SessionRef {
                    session_id: session.to_string(),
                    cwd: PathBuf::from("/work/app"),
                };
                (pane.to_string(), session)
            })
            .collect(),
    );
    models
}

#[test]
fn model_ids_are_shown_as_family_and_version() {
    for (id, name) in [
        ("claude-sonnet-5-6", "sonnet 5.6"),
        ("claude-opus-5-6[1m]", "opus 5.6"),
        ("claude-haiku-4-5-20251001", "haiku 4.5"),
        ("claude-3-5-sonnet-20241022", "sonnet 3.5"),
        ("us.anthropic.claude-sonnet-4-5-20250929-v1:0", "sonnet 4.5"),
        ("glm-4.6", "glm-4.6"),
    ] {
        assert_eq!(display_model_name(id), name, "{id}");
    }
}

#[test]
fn panes_sharing_a_directory_each_get_their_own_session() {
    let config = tempfile::tempdir().unwrap();
    transcript(
        config.path(),
        "-work-app",
        "one",
        &reply("claude-sonnet-5-6"),
    );
    transcript(config.path(), "-work-app", "two", &reply("claude-opus-5-6"));
    let models = tracked(
        config.path(),
        &[("%1", "one"), ("%2", "two"), ("%3", "new")],
    );

    models.scan_blocking();

    assert_eq!(models.model("%1").as_deref(), Some("sonnet 5.6"));
    assert_eq!(models.model("%2").as_deref(), Some("opus 5.6"));
    assert_eq!(models.model("%3"), None);
    assert_eq!(models.model("%4"), None);
}

#[test]
fn model_changes_are_followed_and_synthetic_and_subagent_entries_ignored() {
    let config = tempfile::tempdir().unwrap();
    let prompt = "{\"type\":\"user\",\"message\":{\"content\":\"hi\"}}\n";
    let path = transcript(config.path(), "-work-app", "one", prompt);
    let models = tracked(config.path(), &[("%1", "one")]);
    models.scan_blocking();
    assert_eq!(models.model("%1"), None);

    append(&path, &reply("claude-sonnet-5-6"));
    models.scan_blocking();
    assert_eq!(models.model("%1").as_deref(), Some("sonnet 5.6"));

    append(&path, &reply("claude-opus-5-6"));
    append(&path, &reply("<synthetic>"));
    append(
        &path,
        &reply("claude-haiku-5-5").replacen('{', "{\"isSidechain\":true,", 1),
    );
    models.scan_blocking();
    assert_eq!(models.model("%1").as_deref(), Some("opus 5.6"));
}

#[test]
fn a_line_still_being_written_is_read_once_complete() {
    let config = tempfile::tempdir().unwrap();
    let line = reply("claude-sonnet-5-6");
    let (head, tail) = line.split_at(20);
    let path = transcript(config.path(), "-work-app", "one", head);
    let models = tracked(config.path(), &[("%1", "one")]);
    models.scan_blocking();

    append(&path, tail);
    models.scan_blocking();

    assert_eq!(models.model("%1").as_deref(), Some("sonnet 5.6"));
}

#[test]
fn a_session_started_elsewhere_is_found_only_when_unambiguous() {
    let config = tempfile::tempdir().unwrap();
    transcript(
        config.path(),
        "-elsewhere",
        "one",
        &reply("claude-sonnet-5-6"),
    );
    transcript(
        config.path(),
        "-elsewhere",
        "forked",
        &reply("claude-sonnet-5-6"),
    );
    transcript(config.path(), "-other", "forked", &reply("claude-opus-5-6"));
    let models = tracked(config.path(), &[("%1", "one"), ("%2", "forked")]);

    models.scan_blocking();

    assert_eq!(models.model("%1").as_deref(), Some("sonnet 5.6"));
    assert_eq!(models.model("%2"), None);
}
