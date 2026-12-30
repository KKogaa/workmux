use serde_json::json;

use super::*;
use crate::bot_trigger::tests::{OWN_REPO, run, trigger};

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

pub(crate) fn merge_trigger(id: &str, projects: serde_json::Value) -> crate::bot_trigger::Trigger {
    let mut saved = json!(trigger(id, 1));
    saved["on"] = json!({"event": "pr-merged", "every": 1});
    saved["projects"] = projects;
    serde_json::from_value(saved).unwrap()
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
fn projects_without_a_recent_run_are_left_out() {
    let now = RECENT_RUN_SECS * 2;
    let old = RunRecord {
        repo: Some(PathBuf::from("/repos/old")),
        ..run("old", 5)
    };
    let runs = [run("r1", now), run("r2", now), old];

    assert_eq!(recent_projects(&runs, now), [PathBuf::from(OWN_REPO)]);
}
