use std::process::{Command, Stdio};

use serde_json::json;
use tempfile::TempDir;

use super::*;
use crate::test_support::{ISOLATED_TEST_CANARY, ISOLATED_TEST_ENV, is_isolated_child};

const STATE_DIR_ENV: &str = "WM_TEST_BOARD_STATE_DIR";
const CLAIMER_ENV: &str = "WM_TEST_BOARD_CLAIMER";
const WON: &str = "CLAIM_WON";
const LOST: &str = "CLAIM_LOST";
const COMMITTED: &str = "COMMITTED_REV=";

fn store_in(state_dir: &Path) -> BoardStore {
    BoardStore::new(state_dir, "Acme/Widget".parse().unwrap())
}

fn seeded(numbers: std::ops::RangeInclusive<u64>) -> (TempDir, BoardStore) {
    let state_dir = TempDir::new().unwrap();
    let store = store_in(state_dir.path());
    let items: Vec<Value> = numbers.map(issue).collect();
    apply(&store, json!([{"op": "import", "items": items}]));
    (state_dir, store)
}

fn issue(number: u64) -> Value {
    json!({
        "item": number, "title": format!("Story {number}"), "url": "https://example.test",
        "open": true, "labels": [], "depends_on": [], "priority": "P1", "size": "S",
        "boundaries": [], "gh_status": "Todo", "gh_updated_at": "2026-12-22T10:00:00Z",
    })
}

fn claim(number: u64, by: &str) -> Value {
    json!({
        "op": "transition", "item": number, "from": ["todo"], "to": "claimed", "by": "foreman",
        "claim": {"by": by, "branch": format!("feat/{number}"), "run_id": "run-1"},
        "queue": [{"op": "status", "value": "In Progress"}, {"op": "assign", "value": "acme-bot"}],
    })
}

fn request(ops: Value) -> Request {
    serde_json::from_value(json!({"v": 1, "ops": ops})).unwrap()
}

fn apply(store: &BoardStore, ops: Value) -> Value {
    serde_json::to_value(store.apply(request(ops)).unwrap().results).unwrap()
}

fn states(board: &Board) -> Vec<(u64, ItemState)> {
    board
        .items
        .iter()
        .map(|(number, item)| (*number, item.state))
        .collect()
}

fn child(test_name: &str, state_dir: &Path, claimer: usize) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([test_name, "--exact", "--nocapture"])
        .env(ISOLATED_TEST_ENV, test_name)
        .env(STATE_DIR_ENV, state_dir)
        .env(CLAIMER_ENV, claimer.to_string())
        .stdout(Stdio::piped());
    command
}

fn child_store() -> BoardStore {
    println!("{ISOLATED_TEST_CANARY}");
    store_in(Path::new(&std::env::var_os(STATE_DIR_ENV).unwrap()))
}

#[test]
fn processes_claiming_one_item_get_one_success_and_the_rest_conflict() {
    const TEST_NAME: &str =
        "board_store::tests::processes_claiming_one_item_get_one_success_and_the_rest_conflict";
    if is_isolated_child(TEST_NAME) {
        let store = child_store();
        let claimer = std::env::var(CLAIMER_ENV).unwrap();
        let results = apply(&store, json!([claim(1, &claimer)]));
        match results[0]["status"].as_str().unwrap() {
            "ok" => println!("{WON}"),
            "conflict" => println!("{LOST}"),
            other => panic!("unexpected status {other}"),
        }
        return;
    }
    let (state_dir, store) = seeded(1..=1);

    let children: Vec<_> = (0..8)
        .map(|n| child(TEST_NAME, state_dir.path(), n).spawn().unwrap())
        .collect();
    let outputs: Vec<String> = children
        .into_iter()
        .map(|child| {
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        })
        .collect();

    let winners: Vec<usize> = (0..8).filter(|n| outputs[*n].contains(WON)).collect();
    let losers = outputs.iter().filter(|out| out.contains(LOST)).count();
    assert_eq!((winners.len(), losers), (1, 7), "{outputs:?}");
    let board = store.show().unwrap();
    let held = board.items[&1].claim.as_ref().unwrap();
    assert_eq!(held.by, winners[0].to_string());
    assert_eq!(board.outbox.len(), 2);
}

#[test]
fn killed_writers_leave_every_committed_change_readable() {
    const TEST_NAME: &str =
        "board_store::tests::killed_writers_leave_every_committed_change_readable";
    if is_isolated_child(TEST_NAME) {
        let store = child_store();
        for attempts in 0..100_000 {
            let note = json!([{"op": "note", "item": 1, "attempts": attempts}]);
            println!("{COMMITTED}{}", store.apply(request(note)).unwrap().rev);
        }
        return;
    }
    let (state_dir, store) = seeded(1..=1);

    for round in 0..5 {
        let mut writer = child(TEST_NAME, state_dir.path(), 0).spawn().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(150 + round * 37));
        writer.kill().unwrap();
        let output = writer.wait_with_output().unwrap().stdout;
        let committed = String::from_utf8(output)
            .unwrap()
            .lines()
            .filter_map(|line| line.split_once(COMMITTED)?.1.parse::<u64>().ok())
            .max()
            .unwrap_or_default();

        let shown = store.show().unwrap();
        assert!(shown.rev >= committed, "{} < {committed}", shown.rev);
        fs::remove_file(store.board_path()).unwrap();
        let rebuilt = store.show().unwrap();
        assert_eq!((rebuilt.rev, rebuilt.items), (shown.rev, shown.items));
    }
    assert!(store.show().unwrap().rev > 1);
}

#[test]
fn a_kill_between_temp_write_and_rename_keeps_the_logged_change() {
    let (_state_dir, store) = seeded(1..=2);
    let old_board = fs::read(store.board_path()).unwrap();
    apply(&store, json!([claim(1, "loop-a")]));
    let new_board = store.show().unwrap();
    fs::write(store.dir.join(".board.json.tmp.killed"), b"{\"v\":1,").unwrap();
    fs::write(store.board_path(), old_board).unwrap();

    assert_eq!(store.show().unwrap().items, new_board.items);
    assert_eq!(
        apply(&store, json!([claim(1, "loop-b")]))[0]["status"],
        "conflict"
    );
    assert_eq!(store.show().unwrap().outbox, new_board.outbox);
}

#[test]
fn a_torn_last_log_line_is_dropped_and_repaired() {
    let (_state_dir, store) = seeded(1..=2);
    let committed = store.show().unwrap();
    let mut log = fs::read(store.log_path()).unwrap();
    log.extend_from_slice("{\"rev\":2,\"at\":\"é".as_bytes().split_last().unwrap().1);
    fs::write(store.log_path(), log).unwrap();

    assert_eq!(store.show().unwrap(), committed);
    apply(&store, json!([claim(2, "loop-a")]));

    fs::remove_file(store.board_path()).unwrap();
    assert_eq!(
        states(&store.show().unwrap()),
        [(1, ItemState::Todo), (2, ItemState::Claimed)]
    );
}

#[test]
fn a_missing_or_unreadable_board_is_restored_from_the_log() {
    let (_state_dir, store) = seeded(1..=3);
    apply(&store, json!([claim(1, "loop-a"), claim(2, "loop-a")]));
    apply(
        &store,
        json!([{"op": "transition", "item": 2, "from": ["claimed"], "to": "in_review",
                "by": "worker", "pr": 130}]),
    );
    let before = store.show().unwrap();

    for damage in [
        None,
        Some("{\"v\":1,\"repo\":"),
        Some("[]"),
        Some("{\"v\":1}"),
    ] {
        match damage {
            Some(content) => fs::write(store.board_path(), content).unwrap(),
            None => fs::remove_file(store.board_path()).unwrap(),
        }
        let restored = store.show().unwrap();
        assert_eq!(restored.rev, before.rev, "{damage:?}");
        assert_eq!(restored.items, before.items, "{damage:?}");
        assert_eq!(restored.outbox, before.outbox, "{damage:?}");
        assert_eq!(restored.sync.imported_at, None, "{damage:?}");
    }

    let kept_aside = fs::read_dir(&store.dir)
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with("board.json.aside-")
        })
        .count();
    assert_eq!(kept_aside, 3);
}

#[test]
fn a_deleted_directory_starts_empty_and_takes_a_first_import() {
    let (_state_dir, store) = seeded(1..=2);
    fs::remove_dir_all(&store.dir).unwrap();

    let empty = store.show().unwrap();
    assert_eq!((empty.rev, empty.items.len()), (0, 0));
    assert!(!store.dir.exists());
    assert!(store.rebuild().is_err());

    apply(
        &store,
        json!([
            {"op": "import", "items": [issue(1), issue(2)]},
            {"op": "transition", "item": 1, "from": ["todo"], "to": "in_review", "by": "import",
             "claim": {"by": "worker", "branch": "feat/1"}, "pr": 7},
        ]),
    );
    let board = store.show().unwrap();
    assert_eq!(
        states(&board),
        [(1, ItemState::InReview), (2, ItemState::Todo)]
    );
    assert_eq!(board.items[&1].pr, Some(7));
}

#[test]
fn rebuild_restores_a_wrong_board_but_never_erases_one_without_a_log() {
    let (_state_dir, store) = seeded(1..=1);
    apply(&store, json!([claim(1, "loop-a")]));
    let before = store.show().unwrap();
    let mut wrong = before.clone();
    wrong.items.clear();
    store.save(&wrong).unwrap();

    assert_eq!(store.rebuild().unwrap().items, before.items);

    fs::remove_file(store.log_path()).unwrap();
    assert!(store.rebuild().is_err());
    assert_eq!(store.show().unwrap().items, before.items);
}

#[test]
fn a_newer_board_version_is_refused_and_left_alone() {
    let (_state_dir, store) = seeded(1..=1);
    let newer = br#"{"v":2,"items":[]}"#;
    fs::write(store.board_path(), newer).unwrap();

    assert!(store.show().is_err());
    assert!(store.apply(request(json!([]))).is_err());
    assert!(store.rebuild().is_err());
    assert_eq!(fs::read(store.board_path()).unwrap(), newer);
}

#[test]
fn a_log_line_longer_than_the_tail_window_still_rolls_forward() {
    let (_state_dir, store) = seeded(1..=1);
    let old_board = fs::read(store.board_path()).unwrap();
    let mut long = issue(1);
    long["title"] = json!("x".repeat(LOG_TAIL_BYTES as usize + 1));
    apply(&store, json!([{"op": "import", "items": [long]}]));
    fs::write(store.board_path(), old_board).unwrap();

    assert_eq!(store.show().unwrap().rev, 2);
}

#[test]
fn import_takes_github_fields_and_keeps_local_state() {
    let (_state_dir, store) = seeded(1..=1);
    apply(
        &store,
        json!([claim(1, "loop-a"), {"op": "retry", "delay_secs": 60}]),
    );
    assert_eq!(store.show().unwrap().sync.failures, 1);
    let mut edited = issue(1);
    edited["title"] = json!("Renamed");
    edited["labels"] = json!(["blocked"]);

    apply(
        &store,
        json!([{"op": "import", "items": [edited], "project": {"number": 6}, "etags": {"items": "abc"}}]),
    );
    apply(&store, json!([{"op": "import", "items": []}]));

    let board = store.show().unwrap();
    let item = &board.items[&1];
    assert_eq!(item.issue.title, "Renamed");
    assert_eq!(item.issue.labels, ["blocked"]);
    assert_eq!(item.state, ItemState::Claimed);
    assert_eq!(item.claim.as_ref().unwrap().by, "loop-a");
    assert_eq!(board.project, Some(json!({"number": 6})));
    assert_eq!(board.sync.etags["items"], "abc");
    assert_eq!((board.sync.failures, &board.sync.retry_at), (0, &None));
}

#[test]
fn queued_writes_are_retried_then_acknowledged_once() {
    let (_state_dir, store) = seeded(1..=1);
    apply(&store, json!([claim(1, "loop-a")]));
    let queued = store.show().unwrap().outbox;
    let status = &queued[0];

    apply(
        &store,
        json!([{"op": "retry", "id": status.id, "delay_secs": 600}]),
    );
    let retried = store.show().unwrap().outbox;
    assert_eq!(retried[0].tries, 1);
    assert!(retried[0].next_at > status.next_at);

    let ack = json!([{"op": "ack", "id": status.id}]);
    assert_eq!(apply(&store, ack.clone())[0]["status"], "ok");
    assert_eq!(apply(&store, ack)[0]["status"], "not_found");
    let board = store.show().unwrap();
    assert_eq!(board.outbox, queued[1..]);
    assert_eq!(
        board.items[&1].issue.gh_status.as_deref(),
        Some("In Progress")
    );
}

#[test]
fn one_holder_has_the_lease_until_it_expires_or_is_released() {
    let (_state_dir, store) = seeded(1..=1);
    let lease = |holder: &str, ttl: u32| {
        let ops = json!([{"op": "lease", "holder": holder, "ttl_secs": ttl}]);
        apply(&store, ops)[0].clone()
    };

    assert_eq!(lease("a", 60)["status"], "ok");
    let refused = lease("b", 60);
    assert_eq!(refused["status"], "conflict");
    assert_eq!(refused["current"]["lease"]["holder"], "a");
    assert_eq!(lease("b", 0)["status"], "conflict");
    assert_eq!(lease("a", 60)["status"], "ok");
    assert_eq!(lease("a", 0)["status"], "ok");
    assert_eq!(lease("b", 60)["status"], "ok");

    let mut board = store.show().unwrap();
    board.sync.lease.as_mut().unwrap().until = "2020-01-01T00:00:00Z".into();
    store.save(&board).unwrap();
    assert_eq!(lease("a", 60)["status"], "ok");
}

#[test]
fn notes_set_and_clear_only_the_fields_they_name() {
    let (_state_dir, store) = seeded(1..=1);
    apply(
        &store,
        json!([{"op": "note", "item": 1, "attempts": 2, "parked": "3 failures", "conflict": "Done"}]),
    );
    apply(
        &store,
        json!([{"op": "note", "item": 1, "conflict": null}, {"op": "note", "item": 9}]),
    );

    let board = store.show().unwrap();
    let item = &board.items[&1];
    assert_eq!(item.attempts, 2);
    assert_eq!(item.parked.as_deref(), Some("3 failures"));
    assert_eq!(item.conflict, None);
}

#[test]
fn releasing_an_item_drops_its_claim_and_pr() {
    let (_state_dir, store) = seeded(1..=1);
    apply(
        &store,
        json!([
            claim(1, "loop-a"),
            {"op": "transition", "item": 1, "from": ["claimed"], "to": "in_review", "by": "worker", "pr": 130},
            {"op": "transition", "item": 1, "from": ["in_review"], "to": "todo", "by": "human"},
        ]),
    );
    let released = store.show().unwrap().items[&1].clone();
    assert_eq!((released.claim, released.pr), (None, None));
    assert_eq!(
        apply(&store, json!([claim(1, "loop-b"), claim(9, "loop-b")])),
        json!([{"status": "ok"}, {"status": "not_found"}])
    );
    assert_eq!(store.show().unwrap().items[&1].pr, None);
}

#[test]
fn a_bad_op_saves_nothing_from_its_request() {
    let (_state_dir, store) = seeded(1..=2);
    let before = store.show().unwrap();
    let mut unclaimed = claim(2, "loop-a");
    unclaimed["claim"] = Value::Null;
    let mut claimed_todo = claim(2, "loop-a");
    claimed_todo["to"] = json!("todo");
    let mut misspelled = issue(1);
    let status = misspelled["gh_status"].take();
    misspelled.as_object_mut().unwrap().remove("gh_status");
    misspelled["gh_statuss"] = status;

    for bad in [unclaimed, claimed_todo] {
        let ops = json!([claim(1, "loop-a"), bad]);
        assert!(store.apply(request(ops)).is_err());
    }
    assert_eq!(store.show().unwrap(), before);
    for malformed in [
        json!({"v": 1, "ops": [{"op": "note", "item": 1, "attempt": 2}]}),
        json!({"v": 1, "ops": [{"op": "import", "items": [misspelled]}]}),
        json!({"v": 1, "ops": [{"op": "erase", "item": 1}]}),
        json!({"v": 1, "ops": [{"op": "import", "items": [{"item": 1, "title": "x"}]}]}),
    ] {
        assert!(serde_json::from_value::<Request>(malformed).is_err());
    }
    let newer = Request {
        v: 2,
        ops: Vec::new(),
    };
    assert!(store.apply(newer).is_err());
}

#[test]
fn repo_ids_are_lowercase_and_cannot_leave_the_board_directory() {
    let state_dir = Path::new("/state");
    assert_eq!(
        store_in(state_dir).dir,
        Path::new("/state/board/acme/widget")
    );
    for bad in [
        "",
        "acme",
        "acme/",
        "/widget",
        "../widget",
        "acme/..",
        "a/b/c",
        "a/b c",
    ] {
        assert!(bad.parse::<RepoId>().is_err(), "{bad}");
    }
}
