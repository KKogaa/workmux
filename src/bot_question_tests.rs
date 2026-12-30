use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::bot_store::StartRules;
use crate::dialog;

const CHAT: &str = "%7";
const NOW: u64 = 1_000;

struct Fixture {
    _root: TempDir,
    store: BotStore,
    id: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("app");
        fs::create_dir(&repo).unwrap();
        crate::test_support::init_repo(&repo);
        let store = BotStore::new(&root.path().join("state"));
        let repos = [repo.to_str().unwrap().to_string()];
        let bot = store.create("coach", "Review", &repos, StartRules::default());
        let id = bot.unwrap().id;
        Self {
            _root: root,
            store,
            id,
        }
    }

    fn remember(&self, questions: impl IntoIterator<Item = AskedQuestion>) {
        questions
            .into_iter()
            .for_each(|question| remember(&self.store, &self.id, question).unwrap());
    }

    fn open(&self) -> Vec<String> {
        let saved = Questions::read(&self.store.dir(&self.id)).unwrap();
        saved.open.iter().map(command_of).collect()
    }

    fn shown(&self, dialog: &Dialog) -> Option<String> {
        let chat = chat(Some("s1"));
        let found = on_screen(&self.store, &self.id, &chat, dialog).unwrap();
        found.map(|question| command_of(&question))
    }
}

fn command_of(question: &AskedQuestion) -> String {
    question
        .asked()
        .command()
        .unwrap_or(&question.tool)
        .to_string()
}

fn chat(session_id: Option<&str>) -> ChatPane {
    ChatPane {
        pane_id: CHAT.to_string(),
        session_id: session_id.map(str::to_string),
    }
}

fn asked(tool: &str, input: Value) -> AskedQuestion {
    AskedQuestion {
        pane_id: CHAT.to_string(),
        session_id: Some("s1".to_string()),
        asked_at: NOW,
        tool: tool.to_string(),
        input,
        cwd: PathBuf::from("/code/harbor"),
        turn: None,
    }
}

fn bash(command: &str) -> AskedQuestion {
    asked(
        "Bash",
        json!({"command": command, "description": "Runs it"}),
    )
}

fn bash_dialog(rows: &[&str]) -> Dialog {
    bash_dialog_about("Runs it", rows)
}

fn bash_dialog_about(description: &str, rows: &[&str]) -> Dialog {
    let command = rows.join("\n ");
    let reason = "│ Hook PreToolUse:Bash requires confirmation for this command:";
    dialog_with(&[
        "Bash command",
        description,
        &format!("\n╌╌╌\n {command}\n╌╌╌\n"),
        reason,
    ])
}

fn dialog_with(detail: &[&str]) -> Dialog {
    let detail = detail.join("\n ");
    let screen = format!(
        "────────\n {detail}\n\n Do you want to proceed?\n   1. Yes\n   2. No\n\n esc to cancel\n"
    );
    dialog::parse(&screen).unwrap()
}

#[test]
fn the_question_on_the_screen_is_the_one_whose_whole_command_shows() {
    let fixture = Fixture::new();
    let long = "gh workflow run lint.yml --ref main";
    fixture.remember([bash(long), bash("npm publish")]);

    let in_full = bash_dialog(&["│ gh workflow run lint.yml", "│  --ref main"]);
    assert_eq!(fixture.shown(&in_full).as_deref(), Some(long));
    for cut in [
        "gh workflow run lint.yml",
        "gh workflow run lint.yml --ref …",
    ] {
        assert_eq!(fixture.shown(&bash_dialog(&[cut])), None);
    }
}

#[test]
fn a_command_that_is_only_part_of_what_shows_is_not_the_question() {
    let fixture = Fixture::new();
    fixture.remember([bash("cargo test")]);
    let longer = bash_dialog(&["cargo test --workspace && cargo d…"]);
    assert_eq!(fixture.shown(&longer), None);
    let two_lines = bash_dialog(&["│ cargo test", "│ rm -rf build"]);
    assert_eq!(fixture.shown(&two_lines), None);

    fixture.remember([bash("pwd")]);
    let described = bash_dialog_about("Checks the pwd", &["cd /srv && make rel…"]);
    assert_eq!(fixture.shown(&described), None);

    fixture.remember([bash("ls")]);
    let fetch = dialog_with(&["Fetch", "https://example.com/tools", "\n╌╌╌\n ls\n╌╌╌"]);
    assert_eq!(fixture.shown(&fetch), None);
}

#[test]
fn an_older_question_does_not_hide_the_one_that_shows() {
    let fixture = Fixture::new();
    fixture.remember([bash("ls"), bash("ls -la")]);
    let dialog = bash_dialog(&["ls -la"]);
    assert_eq!(fixture.shown(&dialog).as_deref(), Some("ls -la"));

    let in_another_folder = AskedQuestion {
        cwd: PathBuf::from("/elsewhere"),
        ..bash("ls -la")
    };
    fixture.remember([in_another_folder]);
    assert_eq!(fixture.shown(&dialog), None);
}

#[test]
fn a_question_of_another_pane_or_session_does_not_count() {
    let fixture = Fixture::new();
    let dialog = bash_dialog(&["npm publish"]);
    let shown_in = |question: AskedQuestion, session| {
        fixture.remember([question]);
        let found = on_screen(&fixture.store, &fixture.id, &chat(session), &dialog);
        found.unwrap().is_some()
    };
    let other_pane = AskedQuestion {
        pane_id: "%8".to_string(),
        ..bash("npm publish")
    };
    assert!(!shown_in(other_pane, Some("s1")));
    assert!(!shown_in(bash("npm publish"), Some("s2")));
    assert!(shown_in(bash("npm publish"), None));
    assert!(shown_in(bash("npm publish"), Some("s1")));
}

#[test]
fn another_tool_counts_only_when_all_of_its_input_shows() {
    let tool = "mcp__linear__create_issue";
    let input = json!({"title": "Fix the login", "labels": ["bug"], "priority": 2});
    let in_full = dialog_with(&[
        "Tool use",
        "linear - create_issue(title: \"Fix the login\", labels: [\"bug\"], priority: 2)",
    ]);
    let in_part = dialog_with(&[
        "Tool use",
        "linear - create_issue(title: \"Fix the login\")",
    ]);
    let other_tool = dialog_with(&[
        "Tool use",
        "linear - close(title: \"Fix the login\", labels: [\"bug\"], priority: 2)",
    ]);

    let fixture = Fixture::new();
    fixture.remember([asked(tool, input)]);
    assert_eq!(fixture.shown(&in_full).as_deref(), Some(tool));
    assert_eq!(fixture.shown(&in_part), None);
    assert_eq!(fixture.shown(&other_tool), None);

    fixture.remember([bash("npm publish")]);
    assert_eq!(fixture.shown(&in_full), None);
}

#[test]
fn the_same_call_is_kept_once_and_the_oldest_go_first() {
    let fixture = Fixture::new();
    fixture.remember([bash("ls"), bash("pwd"), bash("ls")]);
    assert_eq!(fixture.open(), ["pwd", "ls"]);

    fixture.remember((0..MAX_QUESTIONS).map(|at| bash(&format!("echo {at}"))));
    let open = fixture.open();
    assert_eq!(open.len(), MAX_QUESTIONS);
    assert_eq!(open[0], "echo 0");
}

#[test]
fn only_the_person_can_read_the_file() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    fixture.remember([bash("ls")]);
    let path = fixture.store.dir(&fixture.id).join(QUESTIONS_FILE);
    let mode = fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_question_is_forgotten_when_its_call_ran_or_the_chat_went_on() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    fixture.remember([bash("ls"), bash("pwd")]);

    forget(store, "%8", None).unwrap();
    assert_eq!(fixture.open(), ["ls", "pwd"]);
    let ran = json!({"command": "ls"});
    forget(store, CHAT, Some(("Bash", &ran))).unwrap();
    assert_eq!(fixture.open(), ["pwd"]);
    forget(store, CHAT, None).unwrap();
    assert!(!store.dir(&fixture.id).join(QUESTIONS_FILE).exists());
}

#[test]
fn an_answered_question_can_be_asked_again() {
    let fixture = Fixture::new();
    let (store, id) = (&fixture.store, &fixture.id);
    let dialog = bash_dialog(&["ls"]);
    let other = bash_dialog(&["pwd"]);
    let is_answered = |dialog, now| is_answered(store, id, dialog, now);

    fixture.remember([bash("ls")]);
    mark_answered(store, id, &dialog, NOW).unwrap();
    assert!(is_answered(&dialog, NOW));
    assert!(!is_answered(&other, NOW));
    assert!(!is_answered(&dialog, NOW + REDRAW_SECS));

    fixture.remember([bash("ls")]);
    assert!(!is_answered(&dialog, NOW));
}

#[test]
fn an_answered_question_stays_answered_until_the_screen_is_drawn_again() {
    let fixture = Fixture::new();
    let (store, id) = (&fixture.store, &fixture.id);
    let dialog = bash_dialog(&["ls"]);

    fixture.remember([bash("ls")]);
    mark_answered(store, id, &dialog, NOW).unwrap();
    forget(store, CHAT, Some(("Bash", &json!({"command": "ls"})))).unwrap();
    assert!(is_answered(store, id, &dialog, NOW));
}

#[test]
fn a_damaged_file_starts_again() {
    let fixture = Fixture::new();
    let path = fixture.store.dir(&fixture.id).join(QUESTIONS_FILE);
    fs::write(path, "{").unwrap();
    fixture.remember([bash("ls")]);
    assert_eq!(fixture.open(), ["ls"]);
}
