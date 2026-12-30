use std::fs;

use serde_json::json;

use super::*;
use crate::bot_store::StartRules;
use crate::bot_trigger::tests::{OWN_REPO, SINCE, bot, run, trigger};
use crate::merged_prs::tests::{merge, merge_trigger};

const NOW: u64 = SINCE + 100;

fn merged(number: u64, merged_at: u64) -> MergedPr {
    let merge = merge(number, merged_at);
    MergedPr {
        number,
        url: merge.url,
        branch: merge.branch,
        merged_at,
    }
}

pub(crate) fn ci_trigger(id: &str, projects: serde_json::Value) -> Trigger {
    let mut saved = json!(trigger(id, 1));
    saved["on"] = json!({"event": "ci-failed", "every": 1});
    saved["projects"] = projects;
    serde_json::from_value(saved).unwrap()
}

fn watch(state: &Path) -> GithubWatch {
    GithubWatch::new(BotStore::new(state), RunLedger::at(state.to_path_buf()))
}

fn app_merges() -> WatchedProject {
    WatchedProject {
        root: PathBuf::from(OWN_REPO),
        since: BTreeMap::from([(Wanted::Merged, SINCE)]),
    }
}

fn app_ci() -> WatchedProject {
    WatchedProject {
        root: PathBuf::from(OWN_REPO),
        since: BTreeMap::from([(Wanted::Fact(FactKind::CiFailed), SINCE)]),
    }
}

fn noted_merges(state: &Path, merged: Vec<MergedPr>, now: u64) -> Vec<u64> {
    let merges = watch(state)
        .note_merges(&app_merges(), merged, now)
        .unwrap();
    merges.iter().map(|merge| merge.number).collect()
}

fn ci_fact(number: Option<u64>, branch: &str, oid: &str, at: u64) -> FoundFact {
    let url = match number {
        Some(n) => format!("https://github.com/me/app/pull/{n}"),
        None => format!("https://github.com/me/app/commit/{oid}"),
    };
    FoundFact {
        kind: FactKind::CiFailed,
        number,
        branch: Some(branch.to_string()),
        url,
        at,
        mark: oid.to_string(),
        result: None,
    }
}

#[test]
fn a_merge_is_noted_once_even_after_a_restart() {
    let state = tempfile::tempdir().unwrap();

    let first = noted_merges(state.path(), vec![merged(7, SINCE + 5)], NOW);
    let after_restart = noted_merges(
        state.path(),
        vec![merged(8, SINCE + 6), merged(7, SINCE + 5)],
        NOW + 30,
    );

    assert_eq!((first, after_restart), (vec![7], vec![8]));
    let known = MergeStore::new(state.path()).load().unwrap();
    let seen: Vec<(u64, u64)> = known
        .iter()
        .map(|merge| (merge.number, merge.seen_at))
        .collect();
    assert_eq!(seen, [(7, NOW), (8, NOW + 30)]);
}

#[test]
fn a_merge_from_before_the_trigger_is_not_noted() {
    let state = tempfile::tempdir().unwrap();

    assert!(noted_merges(state.path(), vec![merged(7, SINCE - 1)], NOW).is_empty());
    assert!(!state.path().join("merged-prs.json").exists());
}

#[test]
fn a_forgotten_merge_is_not_new_again() {
    let state = tempfile::tempdir().unwrap();
    let later = NOW + KEPT_SECS + 1;
    noted_merges(state.path(), vec![merged(7, NOW)], NOW);

    let again = noted_merges(state.path(), vec![merged(8, later), merged(7, NOW)], later);

    assert_eq!(again, [8]);
    assert_eq!(MergeStore::new(state.path()).load().unwrap().len(), 1);
}

#[test]
fn a_damaged_record_is_left_as_it_is() {
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("merged-prs.json");
    fs::write(&path, "[{").unwrap();

    let noted = watch(state.path()).note_merges(&app_merges(), vec![merged(7, NOW)], NOW);

    assert!(noted.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "[{");
}

#[test]
fn a_merge_keeps_its_place_when_the_repository_gets_a_new_name() {
    let state = tempfile::tempdir().unwrap();
    noted_merges(state.path(), vec![merged(7, SINCE + 5)], NOW);
    let renamed = MergedPr {
        url: "https://github.com/me/renamed/pull/7".to_string(),
        ..merged(7, SINCE + 5)
    };

    assert!(noted_merges(state.path(), vec![renamed], NOW + 30).is_empty());
}

#[test]
fn ci_failure_is_noted_once_per_commit_and_again_for_new_commit() {
    let state = tempfile::tempdir().unwrap();
    let project = app_ci();
    let first = watch(state.path())
        .note_facts(
            &project,
            vec![ci_fact(Some(42), "feat/a", "aaa111", SINCE + 10)],
            NOW,
        )
        .unwrap();
    let rerun = watch(state.path())
        .note_facts(
            &project,
            vec![ci_fact(Some(42), "feat/a", "aaa111", SINCE + 20)],
            NOW + 30,
        )
        .unwrap();
    let new_commit = watch(state.path())
        .note_facts(
            &project,
            vec![ci_fact(Some(42), "feat/a", "bbb222", SINCE + 30)],
            NOW + 60,
        )
        .unwrap();

    assert_eq!(first.len(), 1);
    assert!(rerun.is_empty());
    assert_eq!(new_commit.len(), 1);
    assert_eq!(new_commit[0].mark, "bbb222");
    assert_eq!(FactStore::new(state.path()).load().unwrap().len(), 2);
}

#[test]
fn ci_failure_before_trigger_or_unasked_kind_is_dropped() {
    let state = tempfile::tempdir().unwrap();
    let old = watch(state.path())
        .note_facts(
            &app_ci(),
            vec![ci_fact(Some(1), "feat/old", "old111", SINCE - 1)],
            NOW,
        )
        .unwrap();
    let unasked = watch(state.path())
        .note_facts(
            &app_merges(),
            vec![ci_fact(Some(2), "feat/x", "xxx111", SINCE + 5)],
            NOW,
        )
        .unwrap();

    assert!(old.is_empty());
    assert!(unasked.is_empty());
    assert!(!state.path().join(FACTS_FILE).exists());
}

#[test]
fn only_projects_of_running_triggers_are_watched_by_wanted_kind() {
    let mut later = merge_trigger("t1", json!("bot"));
    later.since = SINCE + 50;
    let named = merge_trigger("t2", json!({"named": [OWN_REPO, "/repos/web"]}));
    let mut paused = merge_trigger("t3", json!({"named": ["/repos/paused"]}));
    paused.paused = true;
    let mut all = merge_trigger("t4", json!("all"));
    all.since = SINCE + 70;
    let mut ci = ci_trigger("t5", json!({"named": ["/repos/web"]}));
    ci.since = SINCE + 80;
    let runs_only = trigger("t6", 1);
    let bots = [bot(vec![later, named, paused, all, ci, runs_only])];
    let recent = RunRecord {
        repo: Some(PathBuf::from("/repos/recent")),
        ..run("r1", NOW)
    };

    let watched = watched_projects(&bots, &[recent], NOW);

    assert_eq!(
        watched,
        BTreeMap::from([
            (
                PathBuf::from(OWN_REPO),
                BTreeMap::from([(Wanted::Merged, SINCE)])
            ),
            (
                PathBuf::from("/repos/recent"),
                BTreeMap::from([(Wanted::Merged, SINCE + 70)]),
            ),
            (
                PathBuf::from("/repos/web"),
                BTreeMap::from([
                    (Wanted::Merged, SINCE),
                    (Wanted::Fact(FactKind::CiFailed), SINCE + 80),
                ]),
            ),
        ])
    );
}

#[test]
fn a_project_that_is_watched_later_starts_then() {
    let mut coach = bot(vec![merge_trigger("t1", json!("bot"))]);
    coach.repos.push(PathBuf::from("/repos/added"));
    coach
        .repos_added
        .insert(PathBuf::from("/repos/added"), SINCE + 40);
    let mut everywhere = bot(vec![merge_trigger("t2", json!("all"))]);
    everywhere.repos.clear();
    let first_run = RunRecord {
        repo: Some(PathBuf::from("/repos/new")),
        started_at: SINCE + 60,
        ..run("r1", SINCE + 70)
    };

    let watched = watched_projects(&[coach, everywhere], &[first_run], NOW);

    assert_eq!(
        watched,
        BTreeMap::from([
            (
                PathBuf::from("/repos/added"),
                BTreeMap::from([(Wanted::Merged, SINCE + 40)]),
            ),
            (
                PathBuf::from(OWN_REPO),
                BTreeMap::from([(Wanted::Merged, SINCE)])
            ),
            (
                PathBuf::from("/repos/new"),
                BTreeMap::from([(Wanted::Merged, SINCE + 60)]),
            ),
        ])
    );
}

#[test]
fn a_bot_without_a_github_trigger_asks_for_nothing() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("app");
    fs::create_dir(&repo).unwrap();
    crate::test_support::init_repo(&repo);
    let bots = BotStore::new(root.path());
    let repos = [repo.to_str().unwrap().to_string()];
    let bot = bots
        .create("coach", "Review", &repos, StartRules::default())
        .unwrap();
    let projects = || watch(root.path()).projects(NOW).unwrap();
    assert!(projects().is_empty());

    let path = bots.dir(&bot.id).join("bot.json");
    let mut saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    saved["triggers"] = json!([ci_trigger("t1", json!("bot"))]);
    fs::write(&path, saved.to_string()).unwrap();

    let watched: Vec<WatchedProject> = projects().into_values().collect();
    let expected = WatchedProject {
        root: bot.repos[0].clone(),
        since: BTreeMap::from([(Wanted::Fact(FactKind::CiFailed), SINCE)]),
    };
    assert_eq!(watched, [expected]);
}

#[test]
fn pr_opened_is_noted_once_even_if_reopened_or_after_restart() {
    let state = tempfile::tempdir().unwrap();
    let project = WatchedProject {
        root: PathBuf::from(OWN_REPO),
        since: BTreeMap::from([(Wanted::Fact(FactKind::PrOpened), SINCE)]),
    };
    let fact = |at: u64| FoundFact {
        kind: FactKind::PrOpened,
        number: Some(12),
        branch: Some("feat/new".to_string()),
        url: "https://github.com/me/app/pull/12".to_string(),
        at,
        mark: String::new(),
        result: None,
    };

    let first = watch(state.path())
        .note_facts(&project, vec![fact(SINCE + 10)], NOW)
        .unwrap();
    let reopened = watch(state.path())
        .note_facts(&project, vec![fact(SINCE + 50)], NOW + 60)
        .unwrap();

    assert_eq!(first.len(), 1);
    assert!(reopened.is_empty());
}

#[test]
fn pr_reviewed_keeps_multiple_reviews_and_tracks_known_marks() {
    let state = tempfile::tempdir().unwrap();
    let project = WatchedProject {
        root: PathBuf::from(OWN_REPO),
        since: BTreeMap::from([(Wanted::Fact(FactKind::PrReviewed), SINCE)]),
    };
    let review = |mark: &str, result: ReviewResult, at: u64| FoundFact {
        kind: FactKind::PrReviewed,
        number: Some(12),
        branch: Some("feat/new".to_string()),
        url: "https://github.com/me/app/pull/12".to_string(),
        at,
        mark: mark.to_string(),
        result: Some(result),
    };

    let saved = watch(state.path())
        .note_facts(
            &project,
            vec![
                review("101", ReviewResult::Approved, SINCE + 10),
                review("102", ReviewResult::ChangesRequested, SINCE + 20),
            ],
            NOW,
        )
        .unwrap();

    assert_eq!(saved.len(), 2);
    let marks = watch(state.path()).known_review_marks().unwrap();
    assert_eq!(
        marks,
        BTreeSet::from(["101".to_string(), "102".to_string()])
    );
}

#[test]
fn issue_assigned_is_reported_again_on_new_event_id() {
    let state = tempfile::tempdir().unwrap();
    let project = WatchedProject {
        root: PathBuf::from(OWN_REPO),
        since: BTreeMap::from([(Wanted::Fact(FactKind::IssueAssigned), SINCE)]),
    };
    let assigned = |event_id: &str, at: u64| FoundFact {
        kind: FactKind::IssueAssigned,
        number: Some(55),
        branch: None,
        url: "https://github.com/me/app/issues/55".to_string(),
        at,
        mark: event_id.to_string(),
        result: None,
    };

    let first = watch(state.path())
        .note_facts(&project, vec![assigned("AE_1", SINCE + 10)], NOW)
        .unwrap();
    let same = watch(state.path())
        .note_facts(&project, vec![assigned("AE_1", SINCE + 10)], NOW + 30)
        .unwrap();
    let reassigned = watch(state.path())
        .note_facts(&project, vec![assigned("AE_2", SINCE + 40)], NOW + 60)
        .unwrap();

    assert_eq!(first.len(), 1);
    assert!(same.is_empty());
    assert_eq!(reassigned.len(), 1);
    assert_eq!(reassigned[0].mark, "AE_2");
}
