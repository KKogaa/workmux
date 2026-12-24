use super::*;

use tempfile::TempDir;

const TRANSCRIPT: &str = include_str!("testdata/claude_transcript.jsonl");

fn shown(after: &str) -> MessagesResponse {
    page(parse(TRANSCRIPT), after)
}

#[test]
fn prompts_replies_and_tool_calls_become_messages_in_order() {
    let response = shown("0");

    let rows: Vec<_> = response
        .messages
        .iter()
        .map(|m| (m.role, m.kind, m.tool.as_deref()))
        .collect();
    assert_eq!(
        rows,
        [
            (Role::User, Kind::Text, None),
            (Role::Assistant, Kind::Text, None),
            (Role::Assistant, Kind::Tool, Some("Edit")),
            (Role::User, Kind::Tool, Some("Edit")),
            (Role::Assistant, Kind::Tool, Some("Bash")),
            (Role::User, Kind::Tool, Some("Bash")),
            (Role::Assistant, Kind::Text, None),
        ]
    );
    assert_eq!(response.source, Source::Transcript);
    assert_eq!(response.cursor, "7");
}

#[test]
fn a_tool_call_names_its_target_on_the_first_line() {
    let messages = shown("0").messages;

    assert!(messages[2].text.starts_with("src/web/app.js\n"));
    assert_eq!(messages[4].text.lines().next(), Some("cargo test"));
    assert_eq!(
        messages[3].text,
        "The file src/web/app.js has been updated."
    );
    assert_eq!(messages[5].text, "ok");
}

#[test]
fn thinking_meta_subagent_unknown_and_torn_records_are_skipped() {
    let texts: Vec<_> = shown("0").messages.into_iter().map(|m| m.text).collect();

    assert!(
        !texts
            .iter()
            .any(|t| t.contains("hmm") || t.contains("skip"))
    );
    assert!(!texts.iter().any(|t| t.contains("subagent")));
}

#[test]
fn html_in_the_transcript_is_passed_through_as_plain_text() {
    let last = shown("0").messages.pop().unwrap();

    assert_eq!(last.text, "Done <script>alert(1)</script>");
}

#[test]
fn only_messages_after_the_cursor_come_back() {
    let response = shown("5");

    let ids: Vec<_> = response.messages.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["5", "6"]);
    assert_eq!(response.cursor, "7");
    assert!(shown("7").messages.is_empty());
}

#[test]
fn a_cursor_past_the_end_or_unparseable_starts_over() {
    assert_eq!(shown("99").messages.len(), 7);
    assert_eq!(shown("nonsense").messages.len(), 7);
    assert_eq!(shown("").messages.len(), 7);
}

#[test]
fn a_long_result_is_cut() {
    let long = "x".repeat(MAX_DETAIL_CHARS * 2);
    let record = serde_json::json!({"type": "user", "message": {"content": [
        {"type": "tool_result", "tool_use_id": "t", "content": long}
    ]}});

    let entries = parse(&record.to_string());

    assert_eq!(entries[0].text.chars().count(), MAX_DETAIL_CHARS + 1);
    assert!(entries[0].text.ends_with('…'));
}

#[test]
fn garbage_yields_no_messages_rather_than_an_error() {
    let entries = parse(
        "not json\n[1,2]\n{\"type\":\"user\"}\n{\"type\":\"assistant\",\"message\":{\"content\":7}}\n",
    );

    assert!(entries.is_empty());
}

fn projects(config: &TempDir, worktree: &Path) -> PathBuf {
    let dir = config
        .path()
        .join("projects")
        .join(worktree.to_string_lossy().replace(['/', '_'], "-"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_transcript_of_the_agents_own_worktree_is_read() {
    let config = TempDir::new().unwrap();
    let worktree = Path::new("/code/app__worktrees/feat-1");
    fs::write(projects(&config, worktree).join("s1.jsonl"), TRANSCRIPT).unwrap();
    let other = Path::new("/code/app__worktrees/feat-2");
    fs::write(projects(&config, other).join("s2.jsonl"), "{}").unwrap();
    let forker = ClaudeForker::with_config_dir(config.path().to_path_buf());

    let response = session_messages(&forker, worktree, Some("s1"), "0");

    assert_eq!(response.source, Source::Transcript);
    assert_eq!(response.messages.len(), 7);
}

fn two_sessions_in_one_folder(worktree: &Path) -> (TempDir, ClaudeForker) {
    let config = TempDir::new().unwrap();
    let dir = projects(&config, worktree);
    fs::write(dir.join("mine.jsonl"), TRANSCRIPT).unwrap();
    let theirs = serde_json::json!({"type": "user", "message": {"content": "theirs"}});
    let newer = dir.join("theirs.jsonl");
    fs::write(&newer, theirs.to_string()).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(newer)
        .unwrap()
        .set_modified(later)
        .unwrap();
    let forker = ClaudeForker::with_config_dir(config.path().to_path_buf());
    (config, forker)
}

#[test]
fn the_agents_own_session_is_read_though_another_wrote_last() {
    let worktree = Path::new("/code/app");
    let (_config, forker) = two_sessions_in_one_folder(worktree);

    let response = session_messages(&forker, worktree, Some("mine"), "0");

    assert_eq!(response.messages.len(), 7);
}

#[test]
fn an_agent_without_a_known_session_shows_the_pane() {
    let worktree = Path::new("/code/app");
    let (_config, forker) = two_sessions_in_one_folder(worktree);

    for unknown in [None, Some(""), Some("min"), Some("gone")] {
        let response = session_messages(&forker, worktree, unknown, "0");

        assert_eq!(response, MessagesResponse::pane(), "{unknown:?}");
    }
}

#[test]
fn a_missing_transcript_falls_back_to_the_pane() {
    let config = TempDir::new().unwrap();
    let forker = ClaudeForker::with_config_dir(config.path().to_path_buf());

    let response = session_messages(&forker, Path::new("/code/none"), Some("s1"), "0");

    assert_eq!(response, MessagesResponse::pane());
}

#[cfg(unix)]
#[test]
fn a_symlink_out_of_the_projects_directory_is_not_followed() {
    let config = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let secret = outside.path().join("secret.jsonl");
    fs::write(&secret, TRANSCRIPT).unwrap();
    let worktree = Path::new("/code/app__worktrees/feat-1");
    std::os::unix::fs::symlink(&secret, projects(&config, worktree).join("s1.jsonl")).unwrap();
    let forker = ClaudeForker::with_config_dir(config.path().to_path_buf());

    let response = session_messages(&forker, worktree, Some("s1"), "0");

    assert_eq!(response.source, Source::Pane);
}
