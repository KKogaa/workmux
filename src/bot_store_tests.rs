use super::*;
use crate::test_support::{init_repo, run_git};

struct Fixture {
    temp: tempfile::TempDir,
    store: BotStore,
    repo: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = BotStore::new(&temp.path().join("state"));
        let repo = make_repo(temp.path(), "app");
        Self { temp, store, repo }
    }

    fn create(&self, name: &str) -> Bot {
        self.store
            .create(
                name,
                "Keep it green",
                std::slice::from_ref(&self.repo),
                StartRules::default(),
            )
            .unwrap()
    }
}

fn make_repo(parent: &Path, name: &str) -> String {
    let dir = parent.join(name);
    fs::create_dir(&dir).unwrap();
    init_repo(&dir);
    fs::canonicalize(dir).unwrap().to_str().unwrap().to_string()
}

fn names(listing: &Listing) -> Vec<&str> {
    listing.bots.iter().map(|bot| bot.name.as_str()).collect()
}

#[test]
fn a_created_bot_is_listed_with_its_job_in_a_text_file() {
    let fixture = Fixture::new();
    assert!(fixture.store.list().unwrap().bots.is_empty());

    let bot = fixture.create("triage");

    assert_eq!(fixture.store.list().unwrap().bots, vec![bot.clone()]);
    assert_eq!(bot.repos, vec![PathBuf::from(&fixture.repo)]);
    assert_eq!(fs::read_to_string(&bot.job_file).unwrap(), "Keep it green");
    assert_eq!(bot.dir, fixture.store.dir(&bot.id));
}

#[test]
fn a_repository_given_twice_is_saved_once() {
    let fixture = Fixture::new();
    let inner = Path::new(&fixture.repo).join("src");
    fs::create_dir(&inner).unwrap();
    let repos = [fixture.repo.clone(), inner.to_str().unwrap().to_string()];

    let bot = fixture
        .store
        .create("triage", "job", &repos, StartRules::default())
        .unwrap();

    assert_eq!(bot.repos, vec![PathBuf::from(&fixture.repo)]);
}

#[test]
fn a_submodule_is_saved_as_its_own_folder() {
    let fixture = Fixture::new();
    let parent = Path::new(&fixture.repo);
    let library = make_repo(fixture.temp.path(), "lib");
    run_git(
        Path::new(&library),
        &["commit", "--allow-empty", "-m", "start"],
    );
    run_git(
        parent,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            &library,
            "sub",
        ],
    );
    let sub = parent.join("sub").to_str().unwrap().to_string();

    let bot = fixture
        .store
        .create(
            "triage",
            "job",
            std::slice::from_ref(&sub),
            StartRules::default(),
        )
        .unwrap();

    assert_eq!(bot.repos, vec![PathBuf::from(sub)]);
}

#[test]
fn a_rejected_create_saves_nothing_and_names_the_problem() {
    let fixture = Fixture::new();
    fixture.create("triage");
    let plain = fixture.temp.path().join("plain");
    fs::create_dir(&plain).unwrap();
    let good = vec![fixture.repo.clone()];
    let bad = vec![fixture.repo.clone(), plain.to_str().unwrap().to_string()];

    let cases = [
        ("triage", "job", &good, "already in use"),
        ("  ", "job", &good, "name is empty"),
        ("other", " \n", &good, "job is empty"),
        ("other", "job", &bad, "plain is not a git repository"),
        ("other", "job", &Vec::new(), "at least one repository"),
    ];
    cases.iter().for_each(|(name, job, repos, problem)| {
        let error = fixture
            .store
            .create(name, job, repos, StartRules::default())
            .unwrap_err();
        assert!(format!("{error:#}").contains(problem), "{error:#}");
    });

    let listing = fixture.store.list().unwrap();
    assert_eq!(names(&listing), vec!["triage"]);
    assert!(listing.damaged.is_empty());
}

#[test]
fn editing_keeps_the_id_and_what_the_bot_owns() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let record = bot.dir.join("bot.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&record).unwrap()).unwrap();
    json["later"] = serde_json::json!("kept");
    fs::write(&record, json.to_string()).unwrap();
    fs::write(bot.dir.join("notes"), "mine").unwrap();
    let other = make_repo(fixture.temp.path(), "lib");

    let edited = fixture
        .store
        .edit(
            &bot.id,
            Changes {
                name: Some("release".to_string()),
                job: Some("Ship it".to_string()),
                repos: Some(vec![other.clone()]),
                ..Changes::default()
            },
        )
        .unwrap();

    assert_eq!(edited.id, bot.id);
    assert_eq!(edited.name, "release");
    assert_eq!(edited.job, "Ship it");
    assert_eq!(edited.repos, vec![PathBuf::from(other)]);
    assert_eq!(fs::read_to_string(bot.dir.join("notes")).unwrap(), "mine");
    assert!(fs::read_to_string(record).unwrap().contains("\"later\""));
}

#[test]
fn a_repository_added_later_keeps_the_time_it_was_added() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let first = bot.repos[0].to_string_lossy().into_owned();
    let added = make_repo(fixture.temp.path(), "lib");
    let edit = |repos: &[&String], now: u64| {
        let changes = Changes {
            repos: Some(repos.iter().map(|repo| repo.to_string()).collect()),
            ..Changes::default()
        };
        let edited = fixture.store.edit_at(&bot.id, changes, now).unwrap();
        edited.repos_added.into_iter().collect::<Vec<_>>()
    };
    let lib = PathBuf::from(&added);

    assert!(bot.repos_added.is_empty());
    assert_eq!(edit(&[&first, &added], 50), [(lib.clone(), 50)]);
    assert_eq!(edit(&[&added, &first], 60), [(lib.clone(), 50)]);
    assert!(edit(&[&first], 70).is_empty());
    assert_eq!(edit(&[&first, &added], 80), [(lib, 80)]);
}

#[test]
fn editing_one_field_leaves_the_others() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");

    let edited = fixture
        .store
        .edit(
            &bot.id,
            Changes {
                name: Some("triage".to_string()),
                ..Changes::default()
            },
        )
        .unwrap();

    assert_eq!(edited, bot);
}

#[test]
fn a_rejected_edit_changes_nothing() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    fixture.create("release");

    let error = fixture
        .store
        .edit(
            &bot.id,
            Changes {
                name: Some("release".to_string()),
                job: Some("Ship it".to_string()),
                ..Changes::default()
            },
        )
        .unwrap_err();

    assert!(error.to_string().contains("already in use"));
    assert_eq!(fixture.store.load(&bot.id).unwrap(), bot);
}

#[test]
fn a_damaged_bot_is_named_and_the_others_are_listed() {
    let fixture = Fixture::new();
    let broken = fixture.create("broken");
    fixture.create("triage");
    fs::write(broken.dir.join("bot.json"), "{").unwrap();

    let listing = fixture.store.list().unwrap();

    assert_eq!(names(&listing), vec!["triage"]);
    assert_eq!(listing.damaged.len(), 1);
    assert_eq!(listing.damaged[0].dir, broken.dir);
    assert!(listing.damaged[0].error.contains("bot.json"));
}

#[test]
fn a_bot_resolves_by_id_or_name_and_is_removed() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");

    assert_eq!(fixture.store.resolve("triage").unwrap(), bot.id);
    assert_eq!(fixture.store.resolve(&bot.id).unwrap(), bot.id);
    assert!(fixture.store.resolve("..").is_err());

    fixture.store.remove(&bot.id).unwrap();

    assert!(!bot.dir.exists());
    assert!(Path::new(&fixture.repo).exists());
    assert!(fixture.store.resolve("triage").is_err());
}

#[test]
fn a_bot_saved_before_start_rules_existed_gets_the_defaults() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let old = serde_json::json!({ "v": 1, "name": "triage", "repos": [fixture.repo] });
    fs::write(bot.dir.join("bot.json"), old.to_string()).unwrap();

    let loaded = fixture.store.load(&bot.id).unwrap();

    assert_eq!(loaded.limit, DEFAULT_LIMIT);
    assert!(!loaded.ask_first);
    assert!(!loaded.paused);
}

#[test]
fn a_bot_without_triggers_is_saved_to_the_same_text() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let saved = serde_json::json!({
        "v": 1, "name": "triage", "repos": [fixture.repo],
        "ask_first": false, "paused": false
    });
    let read = || -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(bot.dir.join("bot.json")).unwrap()).unwrap()
    };
    assert_eq!(read(), saved);

    fixture.store.set_paused(&bot.id, true).unwrap();
    fixture.store.set_paused(&bot.id, false).unwrap();
    assert_eq!(read(), saved);
    assert_eq!(bot.trigger_wakes_per_day, DEFAULT_TRIGGER_WAKES_PER_DAY);
    let listed = serde_json::to_string(&bot).unwrap();
    assert!(!listed.contains("trigger"), "{listed}");
}

#[test]
fn triggers_survive_an_edit_of_the_bot() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let triggers = serde_json::json!([
        {
            "id": "k3f9", "on": {"event": "run-ended", "every": 20}, "projects": "all",
            "min_gap_secs": 86400, "instruction": "Review these runs", "round": 0, "since": 5
        },
        {
            "id": "k4a1", "on": {"event": "time", "at": "09:00"}, "projects": "bot",
            "min_gap_secs": 0, "instruction": "Plan the day", "round": 0, "since": 5
        }
    ]);
    let record = serde_json::json!({
        "v": 1, "name": "triage", "repos": [fixture.repo],
        "triggers": triggers, "trigger_wakes_per_day": 9
    });
    fs::write(bot.dir.join("bot.json"), record.to_string()).unwrap();

    fixture.store.set_paused(&bot.id, true).unwrap();

    let loaded = fixture.store.load(&bot.id).unwrap();
    assert_eq!(serde_json::to_value(&loaded.triggers).unwrap(), triggers);
    assert_eq!(loaded.trigger_wakes_per_day, 9);
}

#[test]
fn start_rules_are_saved_and_edited_one_at_a_time() {
    let fixture = Fixture::new();
    let three = NonZeroUsize::new(3).unwrap();
    let rules = StartRules {
        limit: Some(three),
        ask_first: true,
    };
    let bot = fixture
        .store
        .create("triage", "job", std::slice::from_ref(&fixture.repo), rules)
        .unwrap();
    assert_eq!((bot.limit, bot.ask_first), (three, true));

    let edited = fixture
        .store
        .edit(
            &bot.id,
            Changes {
                ask_first: Some(false),
                ..Changes::default()
            },
        )
        .unwrap();

    assert_eq!((edited.limit, edited.ask_first), (three, false));
}

#[test]
fn a_pause_keeps_its_reason_until_the_bot_is_paused_or_resumed_by_hand() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let saved = || fixture.store.load(&bot.id).unwrap();

    fixture.store.pause_because(&bot.id, "no change").unwrap();
    assert!(saved().paused);
    assert_eq!(saved().pause_reason.as_deref(), Some("no change"));

    fixture.store.set_paused(&bot.id, true).unwrap();
    assert!(saved().paused);
    assert_eq!(saved().pause_reason, None);

    fixture.store.pause_because(&bot.id, "no change").unwrap();
    fixture.store.set_paused(&bot.id, false).unwrap();
    assert_eq!(saved(), bot);
}

#[test]
fn a_refused_trigger_change_leaves_the_record_as_it_was() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let store = &fixture.store;
    let start = || Start {
        since: 5,
        skip: Vec::new(),
    };
    store
        .add_trigger(&bot.id, crate::bot_trigger::tests::trigger("t1", 1))
        .unwrap();
    let saved = || fs::read(bot.dir.join(RECORD_FILE)).unwrap();
    let running = saved();

    [
        (store.pause_trigger(&bot.id, "t2"), "no trigger"),
        (store.resume_trigger(&bot.id, "t2", start()), "no trigger"),
        (store.remove_trigger(&bot.id, "t2"), "no trigger"),
        (store.resume_trigger(&bot.id, "t1", start()), "not paused"),
    ]
    .into_iter()
    .for_each(|(result, problem)| {
        let error = result.unwrap_err().to_string();
        assert!(error.contains(problem), "{error}");
    });
    assert_eq!(saved(), running);

    store.pause_trigger(&bot.id, "t1").unwrap();
    let paused = saved();
    let error = store.pause_trigger(&bot.id, "t1").unwrap_err().to_string();
    assert!(error.contains("already paused"), "{error}");
    assert_eq!(saved(), paused);
}

#[test]
fn the_daily_cap_is_changed_alone_and_kept_by_other_edits() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let edit = |changes: Changes| fixture.store.edit(&bot.id, changes).unwrap();

    let capped = edit(Changes {
        trigger_wakes_per_day: NonZeroU32::new(9),
        ..Changes::default()
    });
    assert_eq!(
        capped,
        Bot {
            trigger_wakes_per_day: 9,
            ..bot.clone()
        }
    );

    let renamed = edit(Changes {
        name: Some("release".to_string()),
        ..Changes::default()
    });
    assert_eq!(renamed.trigger_wakes_per_day, 9);
}

#[test]
fn the_memory_limit_is_omitted_when_unset_and_kept_by_other_edits() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let raw = || fs::read_to_string(bot.dir.join(RECORD_FILE)).unwrap();
    assert!(!raw().contains("memory_limit"));
    assert_eq!(bot.memory_limit, DEFAULT_MEMORY_LIMIT);

    let custom = NonZeroUsize::new(12_000).unwrap();
    let edited = fixture
        .store
        .edit(
            &bot.id,
            Changes {
                memory_limit: Some(custom),
                ..Changes::default()
            },
        )
        .unwrap();
    assert_eq!(edited.memory_limit, custom);
    assert!(raw().contains("\"memory_limit\": 12000"));

    let renamed = fixture
        .store
        .edit(
            &bot.id,
            Changes {
                name: Some("release".to_string()),
                ..Changes::default()
            },
        )
        .unwrap();
    assert_eq!(renamed.memory_limit, custom);
}

#[test]
fn rules_survive_other_changes_and_a_newer_field_survives_a_rule() {
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let file = bot.dir.join("bot.json");
    let read = || -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap()
    };
    let mut newer = read();
    newer["from_later"] = serde_json::json!(true);
    fs::write(&file, newer.to_string()).unwrap();

    let rule = crate::bot_rules::tests::rule("gh pr merge", crate::bot_rules::Place::Everywhere);
    fixture
        .store
        .change_rules(&bot.id, |rules| {
            rules.push(rule.clone());
            Ok(())
        })
        .unwrap();
    fixture.store.set_paused(&bot.id, true).unwrap();

    assert_eq!(
        fixture.store.load(&bot.id).unwrap().rules,
        std::slice::from_ref(&rule)
    );
    assert_eq!(read()["from_later"], true);

    let other = fixture.create("other");
    assert_eq!(fixture.store.all_rules().unwrap(), [rule]);
    fs::write(other.dir.join("bot.json"), "{").unwrap();
    assert!(fixture.store.all_rules().is_err());
}

#[test]
fn allow_rules_are_saved_where_an_older_workmux_does_not_read_them_as_ask_first() {
    use crate::bot_rules::{Place, tests};
    let fixture = Fixture::new();
    let bot = fixture.create("triage");
    let asks = tests::rule("gh pr merge", Place::Everywhere);
    let allows = tests::allow_rule("gh issue view", Place::Everywhere);
    fixture
        .store
        .change_rules(&bot.id, |rules| {
            rules.extend([allows.clone(), asks.clone()]);
            Ok(())
        })
        .unwrap();
    let record: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(bot.dir.join("bot.json")).unwrap()).unwrap();
    let ids = |field: &str| record[field][0]["id"].clone();
    assert_eq!(ids("rules"), "gh-pr-merge");
    assert_eq!(ids("allow_rules"), "gh-issue-view");
    assert_eq!(fixture.store.all_rules().unwrap(), [asks, allows]);
}
