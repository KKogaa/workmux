use serde_json::json;

use super::*;
use crate::bot_store::StartRules;
use crate::bot_trigger::tests::{OWN_REPO, SINCE, bot, run, trigger};

const NOW: u64 = SINCE + 100;

pub(crate) fn merge(number: u64, merged_at: u64) -> Merge {
    Merge {
        project: PathBuf::from(OWN_REPO),
        number,
        url: format!("https://github.com/me/app/pull/{number}"),
        branch: format!("feat/{number}"),
        merged_at,
        seen_at: merged_at,
    }
}

pub(crate) fn merge_trigger(id: &str, projects: serde_json::Value) -> Trigger {
    let mut saved = json!(trigger(id, 1));
    saved["on"] = json!({"event": "pr-merged", "every": 1});
    saved["projects"] = projects;
    serde_json::from_value(saved).unwrap()
}

fn merged(number: u64, merged_at: u64) -> MergedPr {
    let merge = merge(number, merged_at);
    MergedPr {
        number,
        url: merge.url,
        branch: merge.branch,
        merged_at,
    }
}

fn watch(state: &Path) -> MergeWatch {
    MergeWatch::new(BotStore::new(state), RunLedger::at(state.to_path_buf()))
}

fn app() -> WatchedProject {
    WatchedProject {
        root: PathBuf::from(OWN_REPO),
        since: SINCE,
    }
}

fn noted(state: &Path, merged: Vec<MergedPr>, now: u64) -> Vec<u64> {
    let merges = watch(state).note(&app(), merged, now).unwrap();
    merges.iter().map(|merge| merge.number).collect()
}

#[test]
fn a_merge_is_noted_once_even_after_a_restart() {
    let state = tempfile::tempdir().unwrap();

    let first = noted(state.path(), vec![merged(7, SINCE + 5)], NOW);
    let after_restart = noted(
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

    assert!(noted(state.path(), vec![merged(7, SINCE - 1)], NOW).is_empty());
    assert!(!state.path().join(MERGES_FILE).exists());
}

#[test]
fn a_forgotten_merge_is_not_new_again() {
    let state = tempfile::tempdir().unwrap();
    let later = NOW + KEPT_SECS + 1;
    noted(state.path(), vec![merged(7, NOW)], NOW);

    let again = noted(state.path(), vec![merged(8, later), merged(7, NOW)], later);

    assert_eq!(again, [8]);
    assert_eq!(MergeStore::new(state.path()).load().unwrap().len(), 1);
}

#[test]
fn a_damaged_record_is_left_as_it_is() {
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join(MERGES_FILE);
    fs::write(&path, "[{").unwrap();

    let noted = watch(state.path()).note(&app(), vec![merged(7, NOW)], NOW);

    assert!(noted.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "[{");
}

#[test]
fn only_projects_of_running_merge_triggers_are_watched_from_the_first_one_on() {
    let mut later = merge_trigger("t1", json!("bot"));
    later.since = SINCE + 50;
    let named = merge_trigger("t2", json!({"named": [OWN_REPO, "/repos/web"]}));
    let mut paused = merge_trigger("t3", json!({"named": ["/repos/paused"]}));
    paused.paused = true;
    let mut all = merge_trigger("t4", json!("all"));
    all.since = SINCE + 70;
    let runs_only = trigger("t5", 1);
    let bots = [bot(vec![later, named, paused, all, runs_only])];
    let recent = RunRecord {
        repo: Some(PathBuf::from("/repos/recent")),
        ..run("r1", NOW)
    };

    let watched = watched_projects(&bots, &[recent], NOW);

    let expected = [
        (OWN_REPO, SINCE),
        ("/repos/recent", SINCE + 70),
        ("/repos/web", SINCE),
    ];
    assert_eq!(
        watched,
        BTreeMap::from(expected.map(|(root, since)| (PathBuf::from(root), since)))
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

    let expected = [
        ("/repos/added", SINCE + 40),
        (OWN_REPO, SINCE),
        ("/repos/new", SINCE + 60),
    ];
    assert_eq!(
        watched,
        BTreeMap::from(expected.map(|(root, since)| (PathBuf::from(root), since)))
    );
}

#[test]
fn a_project_is_used_from_the_first_run_after_a_quiet_month() {
    let used = |id: &str, started_at: u64, ended_at: u64| RunRecord {
        started_at,
        ..run(id, ended_at)
    };
    let back = 100 + RECENT_RUN_SECS + 1;
    let runs = [
        used("again", back + 50, back + 60),
        used("old", 50, 100),
        used("back", back, back + 10),
    ];

    assert_eq!(used_since(Path::new(OWN_REPO), &runs), Some(back));
    assert_eq!(used_since(Path::new(OWN_REPO), &runs[..2]), Some(back + 50));
    assert_eq!(used_since(Path::new("/repos/unused"), &runs), None);
}

#[test]
fn a_merge_keeps_its_place_when_the_repository_gets_a_new_name() {
    let state = tempfile::tempdir().unwrap();
    noted(state.path(), vec![merged(7, SINCE + 5)], NOW);
    let renamed = MergedPr {
        url: "https://github.com/me/renamed/pull/7".to_string(),
        ..merged(7, SINCE + 5)
    };

    assert!(noted(state.path(), vec![renamed], NOW + 30).is_empty());
}

#[test]
fn projects_without_a_recent_run_are_left_out() {
    let now = RECENT_RUN_SECS * 2;
    let old = RunRecord {
        repo: Some(PathBuf::from("/repos/old")),
        ..run("old", 5)
    };
    let runs = [run("r1", now), run("r2", now), old];

    assert_eq!(recent_projects(&runs, now), [PathBuf::from(OWN_REPO)]);
}

#[test]
fn a_bot_without_a_merge_trigger_asks_for_nothing() {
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
    saved["triggers"] = json!([merge_trigger("t1", json!("bot"))]);
    fs::write(&path, saved.to_string()).unwrap();

    let watched: Vec<WatchedProject> = projects().into_values().collect();
    let expected = WatchedProject {
        root: bot.repos[0].clone(),
        since: SINCE,
    };
    assert_eq!(watched, [expected]);
}
