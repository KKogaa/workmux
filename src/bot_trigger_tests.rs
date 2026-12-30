use serde_json::json;

use super::*;
use crate::bot_store::{DEFAULT_LIMIT, DEFAULT_TRIGGER_WAKES_PER_DAY};
use crate::merged_prs::tests::{merge, merge_trigger};

pub(crate) const OWN_REPO: &str = "/repos/app";
pub(crate) const SINCE: u64 = 1_000;
const CHAT_DIR: &str = "/home/me";
const DAY: u64 = 24 * 60 * 60;

pub(crate) fn trigger(id: &str, every: u32) -> Trigger {
    serde_json::from_value(json!({
        "id": id,
        "on": {"event": "run-ended", "every": every},
        "projects": "all",
        "min_gap_secs": 0,
        "instruction": "Review these runs",
        "round": 0,
        "since": SINCE,
    }))
    .unwrap()
}

pub(crate) fn bot(triggers: Vec<Trigger>) -> Bot {
    Bot {
        id: "b1".to_string(),
        name: "coach".to_string(),
        job: "Review".to_string(),
        repos: vec![PathBuf::from(OWN_REPO)],
        repos_added: Default::default(),
        limit: DEFAULT_LIMIT,
        ask_first: false,
        paused: false,
        pause_reason: None,
        triggers,
        rules: Vec::new(),
        trigger_wakes_per_day: DEFAULT_TRIGGER_WAKES_PER_DAY,
        memory: None,
        memory_limit: crate::bot_memory::DEFAULT_MEMORY_LIMIT,
        dir: PathBuf::from("/state/bots/b1"),
        job_file: PathBuf::from("/state/bots/b1/job.md"),
    }
}

pub(crate) fn run(id: &str, ended_at: u64) -> RunRecord {
    serde_json::from_value(json!({
        "id": id,
        "project": "app",
        "repo": OWN_REPO,
        "worktree_path": format!("/worktrees/{id}"),
        "branch": id,
        "handle": format!("handle-{id}"),
        "started_at": 1,
        "ended_at": ended_at,
    }))
    .unwrap()
}

fn owned(id: &str, bot_id: &str, from_person: Option<bool>) -> RunRecord {
    let mut owner = json!({"bot_id": bot_id, "link": "direct", "work_id": "w1"});
    if let Some(from_person) = from_person {
        owner["from_person"] = json!(from_person);
    }
    RunRecord {
        bot: Some(serde_json::from_value(owner).unwrap()),
        ..run(id, SINCE)
    }
}

fn look(trigger: &Trigger, bot: &Bot, runs: &[RunRecord], from: &Position, now: u64) -> Found {
    ended_runs(trigger, bot, Path::new(CHAT_DIR), runs, from, now)
}

fn first_look(trigger: &Trigger, runs: &[RunRecord]) -> Vec<String> {
    let bot = bot(Vec::new());
    ids(&look(
        trigger,
        &bot,
        runs,
        &Position::starting(trigger),
        SINCE,
    ))
}

fn ids(found: &Found) -> Vec<String> {
    found.events.iter().map(|event| event.id.clone()).collect()
}

fn stop(key: &str, at: u64, owner: Option<&str>) -> Stop {
    Stop {
        key: key.to_string(),
        at,
        reason: Reason::Exited,
        pane_id: "%3".to_string(),
        name: "fixer".to_string(),
        dir: PathBuf::from("/work/app__worktrees/fixer"),
        project: Some(PathBuf::from("/work/app")),
        owner: owner.and_then(BotOwner::decode),
    }
}

#[test]
fn a_stop_is_taken_once_and_not_for_the_bots_own_unasked_work() {
    let trigger = Trigger {
        on: SavedEvent::Known(On::AgentStopped {
            every: NonZeroU32::MIN,
        }),
        projects: Projects::All,
        ..trigger("t1", 1)
    };
    let bot = bot(Vec::new());
    let own = format!("{}:direct:w1", bot.id);
    let stops = [
        stop("a", SINCE, None),
        stop("b", SINCE, Some(&own)),
        stop("c", SINCE, Some("other:direct:w2")),
    ];
    let look =
        |from: &Position| stopped_agents(&trigger, &bot, Path::new("/chat"), &stops, from, SINCE);

    let first = look(&Position::starting(&trigger));

    assert_eq!(ids_of_keys(&first), ["a", "c"]);
    assert_eq!(ids_of_keys(&look(&first.next)), Vec::<String>::new());
    assert!(trigger.reads_agents() && !trigger.reads_runs());
}

fn ids_of_keys(found: &Found) -> Vec<String> {
    found.events.iter().map(|event| event.key.clone()).collect()
}

#[test]
fn a_trigger_saves_to_the_text_it_was_read_from() {
    [
        r#"{"id":"k3f9","on":{"event":"run-ended","every":20},"projects":"all","min_gap_secs":86400,"instruction":"Review these runs","round":0,"since":1767000000}"#,
        r#"{"id":"k3f9","on":{"event":"run-ended","every":1},"projects":{"named":["/repos/app"]},"min_gap_secs":0,"instruction":"Look","paused":true,"round":2,"since":5,"skip":["r1"],"colour":"later"}"#,
        r#"{"id":"k3f9","on":{"event":"time","at":"09:00","weekdays":["mon","sun"],"min_runs":3},"projects":"bot","min_gap_secs":0,"instruction":"Look","round":0,"since":5}"#,
        r#"{"id":"k3f9","on":{"event":"moon-phase","phase":"full"},"projects":"bot","min_gap_secs":0,"instruction":"Look","round":0,"since":5}"#,
    ]
    .into_iter()
    .for_each(|saved| {
        let trigger: Trigger = serde_json::from_str(saved).unwrap();
        assert_eq!(serde_json::to_string(&trigger).unwrap(), saved);
    });
}

#[test]
fn an_event_this_version_does_not_know_never_fires() {
    [
        json!({"event": "moon-phase", "phase": "full"}),
        json!({"event": "run-ended", "every": 0}),
        json!({"event": "run-ended", "every": 2, "status": "failed"}),
    ]
    .into_iter()
    .for_each(|on| {
        let on: SavedEvent = serde_json::from_value(on).unwrap();
        let unknown = Trigger {
            on,
            ..trigger("t1", 1)
        };
        assert_eq!(unknown.threshold(), None, "{unknown:?}");
        assert!(!unknown.reads_runs());
    });
}

#[test]
fn only_runs_that_ended_after_the_trigger_was_set_count() {
    let trigger = Trigger {
        skip: vec!["known".to_string()],
        ..trigger("t1", 1)
    };
    let open = RunRecord {
        ended_at: None,
        ..run("open", 0)
    };
    let runs = [
        run("later", SINCE + 1),
        run("before", SINCE - 1),
        run("known", SINCE),
        run("same-second", SINCE),
        open,
    ];
    assert_eq!(first_look(&trigger, &runs), ["same-second", "later"]);
}

#[test]
fn a_run_is_found_once_even_when_its_row_is_written_late() {
    let trigger = trigger("t1", 1);
    let bot = bot(Vec::new());
    let now = SINCE + 10 * DAY;
    let mut runs = vec![run("a", now - 5)];
    let first = look(&trigger, &bot, &runs, &Position::starting(&trigger), now);
    assert_eq!(ids(&first), ["a"]);

    runs.push(run("late", now - DAY + 100));
    runs.push(run("too-late", now - DAY - POSITION_STEP_SECS));
    let second = look(&trigger, &bot, &runs, &first.next, now + 60);
    assert_eq!(ids(&second), ["late"]);
    let third = look(&trigger, &bot, &runs, &second.next, now + 2 * DAY);
    assert!(third.events.is_empty());
    assert!(third.next.seen.is_empty());
}

#[test]
fn an_idle_trigger_keeps_its_position_for_an_hour() {
    let trigger = trigger("t1", 1);
    let bot = bot(Vec::new());
    let hour = 1_000 * POSITION_STEP_SECS;
    let after = |now| {
        let start = Position::starting(&trigger);
        look(&trigger, &bot, &[], &start, now).next
    };
    assert_eq!(after(hour), after(hour + POSITION_STEP_SECS - 1));
    assert_ne!(after(hour), after(hour + POSITION_STEP_SECS));
}

#[test]
fn a_trigger_watches_the_projects_it_names() {
    let runs = [
        run("own", SINCE),
        RunRecord {
            repo: Some("/repos/other".into()),
            ..run("other", SINCE)
        },
        RunRecord {
            repo: None,
            ..run("no-repo", SINCE)
        },
    ];
    let watching = |projects| {
        let trigger = Trigger {
            projects,
            ..trigger("t1", 1)
        };
        first_look(&trigger, &runs)
    };
    assert_eq!(watching(Projects::All), ["own", "other", "no-repo"]);
    assert_eq!(
        watching(Projects::Named(vec!["/repos/other".into()])),
        ["other"]
    );
    assert_eq!(watching(Projects::Bot), ["own"]);
}

#[test]
fn a_trigger_on_the_bots_projects_follows_an_edit_of_them() {
    let trigger = Trigger {
        projects: Projects::Bot,
        ..trigger("t1", 1)
    };
    let edited = Bot {
        repos: vec!["/repos/new".into()],
        ..bot(Vec::new())
    };
    let start = Position::starting(&trigger);
    let found = look(&trigger, &edited, &[run("old", SINCE)], &start, SINCE);
    assert!(found.events.is_empty());
}

#[test]
fn work_the_bot_started_by_itself_and_its_own_chat_do_not_count() {
    let runs = [
        owned("unasked", "b1", Some(false)),
        owned("unknown", "b1", None),
        owned("asked", "b1", Some(true)),
        owned("another-bot", "b2", Some(false)),
        RunRecord {
            worktree_path: CHAT_DIR.into(),
            ..run("chat", SINCE)
        },
    ];
    assert_eq!(
        first_look(&trigger("t1", 1), &runs),
        ["asked", "another-bot"]
    );
}

#[test]
fn a_run_without_a_handle_is_named_after_its_folder() {
    let unnamed = RunRecord {
        handle: None,
        ..run("a", SINCE)
    };
    let trigger = trigger("t1", 1);
    let start = Position::starting(&trigger);
    let found = look(&trigger, &bot(Vec::new()), &[unnamed], &start, SINCE);
    assert_eq!(found.events[0].name, "a");
}

fn merged_numbers(
    trigger: &Trigger,
    runs: &[RunRecord],
    merges: &[Merge],
    from: &Position,
) -> (Vec<String>, Position) {
    let found = merged_prs(trigger, &bot(Vec::new()), runs, merges, from, SINCE + 100);
    (ids(&found), found.next)
}

#[test]
fn a_merge_is_taken_once_and_only_when_it_came_after_the_trigger() {
    let trigger = merge_trigger("t1", json!("bot"));
    let seen_late = Merge {
        seen_at: SINCE + 90,
        ..merge(1, SINCE)
    };
    let elsewhere = Merge {
        project: PathBuf::from("/repos/web"),
        ..merge(3, SINCE + 5)
    };
    let merges = [seen_late, merge(2, SINCE + 5), elsewhere];

    let (first, next) = merged_numbers(&trigger, &[], &merges, &Position::starting(&trigger));
    let (second, _) = merged_numbers(&trigger, &[], &merges, &next);

    assert_eq!(first, ["2"]);
    assert!(second.is_empty());
    assert!(trigger.reads_merges() && !trigger.reads_runs() && !trigger.reads_agents());
}

#[test]
fn a_merge_seen_in_two_clones_of_a_repository_counts_once() {
    let trigger = merge_trigger("t1", json!("all"));
    let clone = Merge {
        project: PathBuf::from("/clones/app"),
        ..merge(2, SINCE + 5)
    };
    let merges = [merge(2, SINCE + 5), clone];

    let (found, _) = merged_numbers(&trigger, &[], &merges, &Position::starting(&trigger));

    assert_eq!(found, ["2"]);
}

#[test]
fn a_clone_that_is_written_down_later_is_new_only_to_a_bot_that_watches_just_that_one() {
    let clone = Merge {
        project: PathBuf::from("/clones/app"),
        ..merge(2, SINCE + 5)
    };
    let both = [merge(2, SINCE + 5), clone.clone()];
    let second_look = |projects: serde_json::Value| {
        let trigger = merge_trigger("t1", projects);
        let start = Position::starting(&trigger);
        let (_, next) = merged_numbers(&trigger, &[], &both[..1], &start);
        merged_numbers(&trigger, &[], &both, &next).0
    };

    assert_eq!(second_look(json!({"named": ["/clones/app"]})), ["2"]);
    assert!(second_look(json!("all")).is_empty());
}

#[test]
fn a_merge_from_before_the_project_was_added_to_the_bot_does_not_count() {
    let trigger = merge_trigger("t1", json!("bot"));
    let mut coach = bot(Vec::new());
    coach
        .repos_added
        .insert(PathBuf::from(OWN_REPO), SINCE + 10);
    let merges = [merge(1, SINCE + 5), merge(2, SINCE + 15)];

    let start = Position::starting(&trigger);
    let found = merged_prs(&trigger, &coach, &[], &merges, &start, SINCE + 100);

    assert_eq!(ids(&found), ["2"]);
}

#[test]
fn a_merge_of_the_bots_own_unasked_work_does_not_count() {
    let trigger = merge_trigger("t1", json!("all"));
    let work = |number: u64, bot_id: &str, from_person: bool| RunRecord {
        branch: format!("feat/{number}"),
        ..owned("r", bot_id, Some(from_person))
    };
    let runs = [
        work(1, "b1", false),
        work(2, "b1", true),
        work(3, "other", false),
    ];
    let merges = [1, 2, 3, 4].map(|number| merge(number, SINCE + number));

    let (found, _) = merged_numbers(&trigger, &runs, &merges, &Position::starting(&trigger));

    assert_eq!(found, ["2", "3", "4"]);
}

#[test]
fn ci_failed_filters_unasked_pr_work_but_not_default_branch() {
    use crate::github_facts::tests::ci_trigger;
    use crate::github_facts::{FactKind, GithubFact};

    let trigger = ci_trigger("t1", json!("all"));
    let runs = [
        RunRecord {
            branch: "feat/unasked".to_string(),
            ..owned("r1", "b1", Some(false))
        },
        RunRecord {
            branch: "feat/asked".to_string(),
            ..owned("r2", "b1", Some(true))
        },
        RunRecord {
            branch: "main".to_string(),
            ..owned("r3", "b1", Some(false))
        },
    ];
    let fact = |number: Option<u64>, branch: &str, oid: &str, at: u64| GithubFact {
        project: PathBuf::from(OWN_REPO),
        kind: FactKind::CiFailed,
        number,
        branch: Some(branch.to_string()),
        url: format!("https://github.com/me/app/commit/{oid}"),
        at,
        seen_at: at,
        mark: oid.to_string(),
        result: None,
    };
    let facts = [
        fact(Some(1), "feat/unasked", "o1", SINCE + 1),
        fact(Some(2), "feat/asked", "o2", SINCE + 2),
        fact(None, "main", "o3", SINCE + 3),
    ];

    let found = github_facts(
        &trigger,
        &bot(Vec::new()),
        &runs,
        &facts,
        &Position::starting(&trigger),
        SINCE + 100,
    );
    assert_eq!(ids(&found), ["2", ""]);
}
