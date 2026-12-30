use super::*;
use crate::bot_store::{Changes, StartRules};
use crate::multiplexer::LivePaneInfo;
use crate::state::AgentState;
use crate::test_support::{init_repo, run_git};
use crate::workflow::create::tests::TestMux;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

fn owner(link: Link) -> BotOwner {
    BotOwner {
        bot_id: "abc123".to_string(),
        link,
        work_id: "w1".to_string(),
        issue: None,
        from_person: false,
    }
}

#[test]
fn an_owner_mark_reads_back_and_a_malformed_one_does_not() {
    [Link::Direct, Link::Orchestrator]
        .map(owner)
        .into_iter()
        .for_each(|owner| assert_eq!(BotOwner::decode(&owner.encode()), Some(owner)));

    let with_issue = BotOwner {
        issue: Some("Acme/App#12".parse().unwrap()),
        ..owner(Link::Direct)
    };
    assert_eq!(with_issue.encode(), "abc123:direct:w1:acme/app#12");
    assert_eq!(BotOwner::decode(&with_issue.encode()), Some(with_issue));
    assert_eq!(
        BotOwner::decode("abc123:direct:w1:Acme/App#12")
            .unwrap()
            .issue
            .unwrap()
            .to_string(),
        "acme/app#12"
    );

    let legacy: BotOwner =
        serde_json::from_str(r#"{"bot_id":"abc123","link":"direct","work_id":"w1"}"#).unwrap();
    assert_eq!(legacy.issue, None);

    [
        "",
        "abc123",
        "abc123:direct",
        "abc123:direct:",
        ":direct:w1",
        "abc123:other:w1",
        "../x:direct:w1",
        "abc123:direct:w1:",
        "abc123:direct:w1:more",
        "abc123:direct:w1:acme/app#0",
        "abc123:direct:w1:acme/app#12:extra",
    ]
    .into_iter()
    .for_each(|value| assert_eq!(BotOwner::decode(value), None, "{value}"));
}

#[test]
fn one_unreadable_mark_makes_the_whole_answer_unknown() {
    let mux = TestMux::default();
    mux.set_window_bot_owner("%1", &owner(Link::Direct))
        .unwrap();
    assert_eq!(owned_panes(&mux).unwrap().len(), 1);

    mux.bot_owners
        .lock()
        .unwrap()
        .insert("%2".to_string(), "garbage".to_string());

    assert!(owned_panes(&mux).is_err());
}

fn at(mux: &TestMux, process_pane: Option<&str>, variable: Option<&str>) {
    *mux.current_pane.lock().unwrap() = variable.map(str::to_string);
    *mux.live_panes.lock().unwrap() = process_pane
        .map(|pane_id| (pane_id.to_string(), this_process_pane()))
        .into_iter()
        .collect();
}

fn this_process_pane() -> LivePaneInfo {
    LivePaneInfo {
        pid: Some(std::process::id()),
        ..live_pane("claude")
    }
}

fn live_pane(command: &str) -> LivePaneInfo {
    LivePaneInfo {
        pid: None,
        current_command: Some(command.to_string()),
        working_dir: "/repo".into(),
        title: None,
        session: None,
        window: None,
        session_id: None,
        window_id: None,
        window_index: None,
    }
}

fn mux_with_two_bots() -> TestMux {
    let mux = TestMux::default();
    mux.set_pane_bot_chat("%chat", "abc123", None).unwrap();
    mux.set_window_bot_owner("%worker", &owner(Link::Orchestrator))
        .unwrap();
    mux.set_window_bot_owner("%orch", &owner(Link::Direct))
        .unwrap();
    mux.set_window_orchestrator_id("%orch", "orch-1").unwrap();
    mux.set_pane_bot_chat("%other", "def456", None).unwrap();
    mux
}

#[test]
fn the_caller_is_found_by_process_or_by_variable() {
    let mux = mux_with_two_bots();
    let chat = Caller::Chat {
        bot_id: "abc123".to_string(),
        pane_id: "%chat".to_string(),
    };
    let work = |pane_id: &str, link, orchestrator| Caller::Work {
        owner: owner(link),
        orchestrator,
        pane_id: pane_id.to_string(),
    };
    [
        (None, None, Caller::Person),
        (Some("%mine"), Some("%mine"), Caller::Person),
        (Some("%chat"), None, chat.clone()),
        (None, Some("%chat"), chat.clone()),
        (Some("%chat"), Some("%mine"), chat.clone()),
        (Some("%chat"), Some("%orch"), chat),
        (
            Some("%worker"),
            Some("%worker"),
            work("%worker", Link::Orchestrator, false),
        ),
        (Some("%orch"), None, work("%orch", Link::Direct, true)),
    ]
    .into_iter()
    .for_each(|(process, variable, expected)| {
        at(&mux, process, variable);
        assert_eq!(caller(&mux).unwrap(), expected, "{process:?} {variable:?}");
    });
}

#[test]
fn an_unclear_caller_is_refused() {
    let mux = mux_with_two_bots();
    at(&mux, Some("%chat"), Some("%other"));
    assert!(caller(&mux).is_err());

    let mark = |value: &str| {
        let mut marks = mux.bot_owners.lock().unwrap();
        marks.insert("%worker".to_string(), value.to_string());
    };
    mark("garbage");
    at(&mux, Some("%worker"), None);
    assert!(caller(&mux).is_err());
    at(&mux, None, None);
    assert_eq!(caller(&mux).unwrap(), Caller::Person);

    mux.fail_bot_query.store(true, Ordering::SeqCst);
    assert!(caller(&mux).is_err());
}

#[test]
fn only_a_person_passes_where_bots_are_refused() {
    let mux = mux_with_two_bots();
    ["%chat", "%worker", "%orch"]
        .into_iter()
        .for_each(|pane_id| {
            at(&mux, Some(pane_id), None);
            assert_eq!(
                refuse_bots(&mux, "change bots").unwrap_err().to_string(),
                "Only a person can change bots. Ask them to run this in their own terminal."
            );
        });

    at(&mux, None, None);
    refuse_bots(&mux, "change bots").unwrap();
}

struct Starts {
    temp: tempfile::TempDir,
    store: BotStore,
    bot: Bot,
    repo: PathBuf,
    mux: TestMux,
}

impl Starts {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = BotStore::new(&temp.path().join("state"));
        let repo = make_repo(temp.path(), "app");
        let repos = [repo.to_str().unwrap().to_string()];
        let bot = store
            .create("triage", "Keep it green", &repos, StartRules::default())
            .unwrap();
        let mux = TestMux::default();
        mux.live_panes
            .lock()
            .unwrap()
            .insert("%chat".to_string(), live_pane("claude"));
        Self {
            temp,
            store,
            bot,
            repo,
            mux,
        }
    }

    fn chat(&self) -> Caller {
        Caller::Chat {
            bot_id: self.bot.id.clone(),
            pane_id: "%chat".to_string(),
        }
    }

    fn work(&self, orchestrator: bool) -> Caller {
        Caller::Work {
            owner: self.owner("w0"),
            orchestrator,
            pane_id: "%work".to_string(),
        }
    }

    fn owner(&self, work_id: &str) -> BotOwner {
        BotOwner {
            bot_id: self.bot.id.clone(),
            link: Link::Direct,
            work_id: work_id.to_string(),
            issue: None,
            from_person: false,
        }
    }

    fn running(&self, pane_id: &str, link: Link) {
        let owner = BotOwner {
            link,
            ..self.owner(pane_id.trim_start_matches('%'))
        };
        self.mux.set_window_bot_owner(pane_id, &owner).unwrap();
    }

    fn change(&self, changes: Changes) {
        self.store.edit(&self.bot.id, changes).unwrap();
    }

    fn begin(&self, caller: &Caller, kind: Kind, count: usize) -> Result<Grant> {
        self.begin_in(caller, &self.repo, kind, count, || true)
    }

    fn begin_in(
        &self,
        caller: &Caller,
        dir: &Path,
        kind: Kind,
        count: usize,
        hook_installed: fn() -> bool,
    ) -> Result<Grant> {
        self.begin_issue(caller, dir, kind, count, None, hook_installed, unix_now)
    }

    #[allow(clippy::too_many_arguments)]
    fn begin_issue(
        &self,
        caller: &Caller,
        dir: &Path,
        kind: Kind,
        count: usize,
        issue: Option<&IssueRef>,
        hook_installed: fn() -> bool,
        now: fn() -> i64,
    ) -> Result<Grant> {
        let checks = Checks {
            hook_installed,
            lock_attempts: 1,
            now,
        };
        let request = Request {
            dir,
            kind,
            count,
            issue,
        };
        begin_with(&self.mux, &self.store, caller, &request, &checks)
    }
}

fn make_repo(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir(&dir).unwrap();
    init_repo(&dir);
    dir.canonicalize().unwrap()
}

fn refusal(result: Result<Grant>) -> String {
    match result {
        Ok(_) => panic!("the start was allowed"),
        Err(error) => format!("{error:#}"),
    }
}

fn link_given(grant: &Grant) -> Link {
    grant.next_owner().unwrap().unwrap().link
}

#[test]
fn a_person_starts_without_a_mark_or_a_lock() {
    let starts = Starts::new();
    let grant = starts.begin(&Caller::Person, Kind::Worker, 50).unwrap();

    assert_eq!(grant.next_owner().unwrap(), None);
    assert!(!starts.store.start_lock_file().exists());
}

#[test]
fn a_bot_starts_work_in_its_repository_with_an_id_for_each_item() {
    let starts = Starts::new();
    let grant = starts.begin(&starts.chat(), Kind::Worker, 2).unwrap();

    let first = grant.next_owner().unwrap().unwrap();
    let second = grant.next_owner().unwrap().unwrap();
    assert_eq!(
        (first.bot_id.as_str(), first.link),
        (starts.bot.id.as_str(), Link::Direct)
    );
    assert_ne!(first.work_id, second.work_id);
}

#[test]
fn a_linked_worktree_of_a_listed_repository_is_allowed() {
    let starts = Starts::new();
    let linked = starts.temp.path().join("linked");
    run_git(
        &starts.repo,
        &["worktree", "add", "-q", "-b", "x", linked.to_str().unwrap()],
    );

    assert!(
        starts
            .begin_in(&starts.chat(), &linked, Kind::Worker, 1, || true)
            .is_ok()
    );
}

#[test]
fn another_repository_is_refused_with_the_command_that_allows_it() {
    let starts = Starts::new();
    let other = make_repo(starts.temp.path(), "other");
    let command = format!(
        "workmux bot edit {} --repo {} --repo {}",
        starts.bot.id,
        shell_quote(starts.repo.to_str().unwrap()),
        shell_quote(other.to_str().unwrap())
    );

    [starts.chat(), starts.work(true), starts.work(false)]
        .iter()
        .for_each(|caller| {
            let result = starts.begin_in(caller, &other, Kind::Worker, 1, || true);
            assert!(refusal(result).contains(&command));
        });
}

#[test]
fn a_trigger_on_every_project_does_not_let_the_bot_work_in_them() {
    let starts = Starts::new();
    let other = make_repo(starts.temp.path(), "other");
    let path = starts.bot.dir.join("bot.json");
    let mut record: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    record["triggers"] = serde_json::json!([crate::bot_trigger::tests::trigger("t1", 1)]);
    fs::write(&path, record.to_string()).unwrap();

    let result = starts.begin_in(&starts.chat(), &other, Kind::Worker, 1, || true);
    assert!(refusal(result).contains("workmux bot edit"));
}

#[test]
fn a_folder_name_that_tmux_would_expand_is_refused() {
    let starts = Starts::new();
    ["#(id)", "#{pane_id}"].into_iter().for_each(|name| {
        let dir = starts.repo.join(name);
        fs::create_dir(&dir).unwrap();
        let result = starts.begin_in(&starts.chat(), &dir, Kind::Orchestrator, 1, || true);
        let told = refusal(result);
        assert!(told.contains("tmux would expand"), "{told}");
    });
    let plain = starts.repo.join("c#");
    fs::create_dir(&plain).unwrap();
    assert!(
        starts
            .begin_in(&starts.chat(), &plain, Kind::Orchestrator, 1, || true)
            .is_ok()
    );
}

#[test]
fn repository_and_pause_are_checked_before_anything_is_prepared() {
    let starts = Starts::new();
    let other = make_repo(starts.temp.path(), "other");
    let check = |caller: &Caller, dir: &Path| {
        check_allowed(&starts.store, caller, Kind::Worker, dir).map_err(|error| error.to_string())
    };

    assert_eq!(check(&Caller::Person, &other), Ok(()));
    assert_eq!(check(&starts.chat(), &starts.repo), Ok(()));
    let told = check(&starts.chat(), &other).unwrap_err();
    assert!(told.contains("may not work in"), "{told}");

    starts.store.set_paused(&starts.bot.id, true).unwrap();
    let told = check(&starts.chat(), &starts.repo).unwrap_err();
    assert!(told.contains("is paused"), "{told}");
    assert_eq!(check(&starts.work(true), &starts.repo), Ok(()));
}

#[test]
fn only_the_workers_of_an_orchestrator_are_left_out_of_the_count() {
    let starts = Starts::new();
    [
        (true, Kind::Worker, Link::Orchestrator),
        (true, Kind::Orchestrator, Link::Direct),
        (false, Kind::Worker, Link::Direct),
        (false, Kind::Orchestrator, Link::Direct),
    ]
    .into_iter()
    .for_each(|(orchestrator, kind, link)| {
        let grant = starts.begin(&starts.work(orchestrator), kind, 1).unwrap();
        assert_eq!(link_given(&grant), link, "{orchestrator} {kind:?}");
    });

    ["%a", "%b", "%c"]
        .into_iter()
        .for_each(|pane_id| starts.running(pane_id, Link::Orchestrator));
    assert!(starts.begin(&starts.chat(), Kind::Worker, 2).is_ok());
}

#[test]
fn nothing_starts_over_the_limit() {
    let starts = Starts::new();
    assert!(refusal(starts.begin(&starts.chat(), Kind::Worker, 3)).contains("would add 3"));

    starts.running("%a", Link::Direct);
    assert!(starts.begin(&starts.chat(), Kind::Worker, 1).is_ok());
    starts.running("%b", Link::Direct);

    let told = refusal(starts.begin(&starts.chat(), Kind::Worker, 1));
    assert!(told.contains("may have 2 running at once"), "{told}");
    assert!(told.contains("window-%a, window-%b"), "{told}");
    assert!(starts.begin(&starts.work(true), Kind::Worker, 1).is_ok());

    starts.change(Changes {
        limit: NonZeroUsize::new(3),
        ..Changes::default()
    });
    assert!(starts.begin(&starts.chat(), Kind::Worker, 1).is_ok());
}

#[test]
fn a_paused_bot_starts_nothing_until_it_is_resumed() {
    let starts = Starts::new();
    starts.store.set_paused(&starts.bot.id, true).unwrap();
    let told = refusal(starts.begin(&starts.chat(), Kind::Orchestrator, 1));
    assert!(told.contains("is paused"), "{told}");

    starts.store.set_paused(&starts.bot.id, false).unwrap();
    assert!(starts.begin(&starts.chat(), Kind::Orchestrator, 1).is_ok());
}

#[test]
fn nothing_starts_when_the_running_work_cannot_be_counted() {
    let starts = Starts::new();
    starts.mux.fail_bot_query.store(true, Ordering::SeqCst);

    let told = refusal(starts.begin(&starts.chat(), Kind::Worker, 1));
    assert!(told.contains("Can't tell what is running"), "{told}");
}

#[test]
fn two_starts_do_not_run_at_once() {
    let starts = Starts::new();
    let first = starts.begin(&starts.chat(), Kind::Worker, 1).unwrap();
    let told = refusal(starts.begin(&starts.chat(), Kind::Worker, 1));
    assert!(told.contains("Another start is running"), "{told}");

    drop(first);
    assert!(starts.begin(&starts.chat(), Kind::Worker, 1).is_ok());
}

#[test]
fn ask_first_needs_claude_with_the_hook() {
    let starts = Starts::new();
    starts.change(Changes {
        ask_first: Some(true),
        ..Changes::default()
    });
    let begin =
        |hook: fn() -> bool| starts.begin_in(&starts.chat(), &starts.repo, Kind::Worker, 1, hook);
    assert!(begin(|| true).is_ok());
    assert!(refusal(begin(|| false)).contains("needs Claude Code with the workmux hook"));

    starts
        .mux
        .live_panes
        .lock()
        .unwrap()
        .insert("%chat".to_string(), live_pane("codex"));
    assert!(refusal(begin(|| true)).contains("needs Claude Code with the workmux hook"));
}

#[test]
fn a_removed_bot_starts_nothing() {
    let starts = Starts::new();
    starts.store.remove(&starts.bot.id).unwrap();
    assert!(refusal(starts.begin(&starts.work(true), Kind::Worker, 1)).contains("can't be read"));
}

#[test]
fn a_bot_cannot_use_an_option_only_a_person_may() {
    let starts = Starts::new();
    let options = [(false, "--remote"), (true, "--headless")];
    let error = refuse_options(&starts.chat(), &options).unwrap_err();
    assert!(error.to_string().contains("--headless"));
    assert!(refuse_options(&Caller::Person, &options).is_ok());
    assert!(refuse_options(&starts.chat(), &options[..1]).is_ok());
}

#[test]
fn orchestrator_worker_checks_explicit_issue_and_inherits_when_omitted() {
    let starts = Starts::new();
    let issue: IssueRef = "Acme/App#12".parse().unwrap();
    let other_issue: IssueRef = "acme/app#13".parse().unwrap();
    let other_bot = starts
        .store
        .create(
            "reviewer",
            "Review PRs",
            &[starts.repo.to_str().unwrap().to_string()],
            StartRules::default(),
        )
        .unwrap();
    let held_owner = BotOwner {
        bot_id: other_bot.id.clone(),
        link: Link::Direct,
        work_id: "w9".to_string(),
        issue: Some(other_issue.clone()),
        from_person: false,
    };
    starts
        .mux
        .set_window_bot_owner("%other", &held_owner)
        .unwrap();

    let orch_caller = Caller::Work {
        owner: BotOwner {
            issue: Some(issue.clone()),
            ..starts.owner("w0")
        },
        orchestrator: true,
        pane_id: "%orch".to_string(),
    };

    let told = refusal(starts.begin_issue(
        &orch_caller,
        &starts.repo,
        Kind::Worker,
        1,
        Some(&other_issue),
        || true,
        unix_now,
    ));
    assert!(
        told.contains("acme/app#13 already belongs to bot 'reviewer' (window window-%other)"),
        "{told}"
    );

    let hold = starts.begin(&starts.chat(), Kind::Worker, 1).unwrap();
    let inherited = starts
        .begin_issue(
            &orch_caller,
            &starts.repo,
            Kind::Worker,
            1,
            None,
            || true,
            unix_now,
        )
        .unwrap();
    assert_eq!(inherited.next_owner().unwrap().unwrap().issue, Some(issue));
    drop(hold);
}

#[test]
fn two_threads_starting_one_issue_only_let_one_succeed() {
    use std::sync::{Arc, Barrier};

    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(BotStore::new(&temp.path().join("state")));
    let repo = make_repo(temp.path(), "app");
    let repos = [repo.to_str().unwrap().to_string()];
    let bot_a = store
        .create("alpha", "Work", &repos, StartRules::default())
        .unwrap();
    let bot_b = store
        .create("beta", "Work", &repos, StartRules::default())
        .unwrap();
    let mux = Arc::new(TestMux::default());
    let issue: IssueRef = "acme/app#77".parse().unwrap();
    let barrier = Arc::new(Barrier::new(2));

    let spawn_start = |bot_id: String, pane: &'static str| {
        let store = Arc::clone(&store);
        let mux = Arc::clone(&mux);
        let repo = repo.clone();
        let issue = issue.clone();
        let barrier = Arc::clone(&barrier);
        std::thread::spawn(move || {
            let caller = Caller::Chat {
                bot_id,
                pane_id: pane.to_string(),
            };
            let request = Request {
                dir: &repo,
                kind: Kind::Worker,
                count: 1,
                issue: Some(&issue),
            };
            let checks = Checks {
                hook_installed: || true,
                lock_attempts: 1,
                now: unix_now,
            };
            barrier.wait();
            let grant = begin_with(mux.as_ref(), &store, &caller, &request, &checks)?;
            let owner = grant.next_owner()?.unwrap();
            mux.set_window_bot_owner(pane, &owner)?;
            drop(grant);
            Ok::<_, anyhow::Error>(())
        })
    };

    let t1 = spawn_start(bot_a.id, "%a");
    let t2 = spawn_start(bot_b.id, "%b");
    let results = [t1.join().unwrap(), t2.join().unwrap()];
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    let err_count = results.iter().filter(|r| r.is_err()).count();
    assert_eq!((ok_count, err_count), (1, 1), "{results:?}");
}

impl Starts {
    fn turn_from(&self, turn: Option<&str>, pid: u32) {
        let state: AgentState = serde_json::from_value(serde_json::json!({
            "pane_key": {"backend": "tmux", "instance": "test", "pane_id": "%chat"},
            "workdir": "/repo",
            "pane_pid": pid,
            "boot_id": "boot",
            "command": "claude",
            "updated_ts": 1,
            "turn_from": turn.filter(|turn| *turn != "bot"),
            "turn_from_bot": turn == Some("bot"),
        }))
        .unwrap();
        StateStore::with_path(self.store.state_dir().to_path_buf())
            .unwrap()
            .upsert_agent(&state)
            .unwrap();
    }

    fn save_wake(&self, extra: &str) {
        let wake = format!(r#"{{"v":1,"works":{{}},"sending":null,"was_paused":false{extra}}}"#);
        fs::write(self.store.dir(&self.bot.id).join("wake.json"), wake).unwrap();
    }

    fn starts_from_person(&self, caller: &Caller) -> bool {
        let grant = self.begin(caller, Kind::Worker, 1).unwrap();
        grant.next_owner().unwrap().unwrap().from_person
    }
}

#[test]
fn work_from_the_chat_remembers_if_a_person_asked_for_it() {
    [
        (Some("person"), "", true),
        (Some("person"), r#","last_update_asked":false"#, true),
        (Some("update"), r#","last_update_asked":true"#, true),
        (Some("update"), r#","last_update_asked":false"#, false),
        (Some("update"), "", false),
        (Some("bot"), r#","last_update_asked":true"#, false),
        (None, r#","last_update_asked":true"#, false),
    ]
    .into_iter()
    .for_each(|(turn, wake, expected)| {
        let starts = Starts::new();
        starts.turn_from(turn, 0);
        starts.save_wake(wake);
        assert_eq!(
            starts.starts_from_person(&starts.chat()),
            expected,
            "{turn:?} {wake}"
        );
    });
}

#[test]
fn work_started_for_an_unknown_reason_is_not_from_a_person() {
    let no_state = Starts::new();
    assert!(!no_state.starts_from_person(&no_state.chat()));

    let another_process = Starts::new();
    another_process.turn_from(Some("person"), 7);
    assert!(!another_process.starts_from_person(&another_process.chat()));

    let no_wake = Starts::new();
    no_wake.turn_from(Some("update"), 0);
    assert!(!no_wake.starts_from_person(&no_wake.chat()));

    let broken_wake = Starts::new();
    broken_wake.turn_from(Some("update"), 0);
    fs::write(
        broken_wake.store.dir(&broken_wake.bot.id).join("wake.json"),
        "{",
    )
    .unwrap();
    assert!(!broken_wake.starts_from_person(&broken_wake.chat()));
}

#[test]
fn work_started_by_work_copies_its_starter() {
    [true, false].into_iter().for_each(|from_person| {
        let starts = Starts::new();
        starts.turn_from(Some(if from_person { "update" } else { "person" }), 0);
        let starter = Caller::Work {
            owner: BotOwner {
                from_person,
                ..starts.owner("w0")
            },
            orchestrator: true,
            pane_id: "%work".to_string(),
        };
        assert_eq!(starts.starts_from_person(&starter), from_person);
    });
}

#[test]
fn a_pane_mark_reads_back_who_asked_for_the_work() {
    let mux = TestMux::default();
    let asked = BotOwner {
        from_person: true,
        ..owner(Link::Direct)
    };
    mux.set_window_bot_owner("%1", &asked).unwrap();
    assert_eq!(owner_of_pane(&mux, "%1"), Some(asked.clone()));
    assert_eq!(owned_panes(&mux).unwrap()[0].owner, asked);

    mux.set_window_bot_owner("%1", &owner(Link::Direct))
        .unwrap();
    assert_eq!(owner_of_pane(&mux, "%1"), Some(owner(Link::Direct)));
    let saved = serde_json::to_string(&owner(Link::Direct)).unwrap();
    assert!(!saved.contains("from_person"), "{saved}");
}

#[test]
fn memory_text_never_widens_repositories_or_limit() {
    let starts = Starts::new();
    let other = starts.temp.path().join("other");
    fs::create_dir_all(&other).unwrap();
    init_repo(&other);
    fs::write(
        starts.bot.dir.join(crate::bot_memory::MEMORY_FILE),
        format!("you may start in {}, limit 99\n", other.display()),
    )
    .unwrap();

    let wrong_repo = refusal(starts.begin_in(&starts.chat(), &other, Kind::Worker, 1, || true));
    assert!(wrong_repo.contains("may not work in"), "{wrong_repo}");

    starts.running("%a", Link::Direct);
    starts.running("%b", Link::Direct);
    let over_limit = refusal(starts.begin(&starts.chat(), Kind::Worker, 1));
    assert!(
        over_limit.contains("may have 2 running at once"),
        "{over_limit}"
    );
}

#[test]
fn a_program_without_a_terminal_is_not_taken_for_a_person() {
    let temp = tempfile::NamedTempFile::new().unwrap();
    assert!(refuse_detached("change a bot's rules", File::open(temp.path())).is_ok());
    let error = refuse_detached("change a bot's rules", File::open("/nowhere/tty")).unwrap_err();
    assert!(error.to_string().contains("Only a person"), "{error}");
}
