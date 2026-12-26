use std::cell::RefCell;
use std::path::PathBuf;

use super::*;
use crate::config::FailoverConfig;

struct Fake {
    subject: Option<Subject>,
    answer: RouteAnswer,
    requests: RefCell<Vec<RouteRequest>>,
    started: RefCell<Vec<(String, Option<String>, String)>>,
    paused: RefCell<Vec<String>>,
    pushes: RefCell<Vec<String>>,
}

impl Fake {
    fn new(subject: Subject, answer: RouteAnswer) -> Self {
        Self {
            subject: Some(subject),
            answer,
            requests: RefCell::default(),
            started: RefCell::default(),
            paused: RefCell::default(),
            pushes: RefCell::default(),
        }
    }
}

impl Env for Fake {
    fn subject(&self, _: &str) -> Result<Option<Subject>> {
        Ok(self.subject.clone())
    }
    fn route(&self, request: &RouteRequest) -> Result<RouteAnswer> {
        self.requests.borrow_mut().push(request.clone());
        Ok(self.answer.clone())
    }
    fn context(&self, _: &Subject) -> HandoffContext {
        HandoffContext {
            task: Some("fix the parser".to_string()),
            last_report: Some("parser half done".to_string()),
            transcript_path: Some(PathBuf::from("/t/session.jsonl")),
            transcript_tail: vec!["assistant: parser half done".to_string()],
        }
    }
    fn start(&self, handoff: &Handoff) -> Result<Started> {
        let n = self.started.borrow().len();
        self.started.borrow_mut().push((
            handoff.candidate.harness.clone(),
            handoff.branch.clone(),
            handoff.prompt.clone(),
        ));
        Ok(Started {
            pane_id: format!("%new{n}"),
            handle: format!("new-{n}"),
            branch: handoff.branch.clone(),
        })
    }
    fn pause_foreman(&self, _: &Subject, until: &str, _: &str) -> Result<()> {
        self.paused.borrow_mut().push(until.to_string());
        Ok(())
    }
    fn notify(&self, title: &str, _: &str) {
        self.pushes.borrow_mut().push(title.to_string());
    }
}

fn worker(pane: &str, harness: &str) -> Subject {
    Subject {
        pane_id: pane.to_string(),
        handle: "feat-x".to_string(),
        path: PathBuf::from("/w/feat-x"),
        branch: Some("feat-x".to_string()),
        harness: Some(harness.to_string()),
        model: Some("m".to_string()),
        codemaxxing: true,
        orchestrator: false,
        item: None,
        boot: Some("boot-1".to_string()),
    }
}

fn orchestrator(pane: &str) -> Subject {
    Subject {
        orchestrator: true,
        item: Some("o/r#7".to_string()),
        branch: Some("main".to_string()),
        ..worker(pane, "claude")
    }
}

fn candidate(harness: &str) -> RouteAnswer {
    RouteAnswer {
        candidate: Some(Candidate {
            harness: harness.to_string(),
            model: "gpt".to_string(),
            effort: Some("high".to_string()),
        }),
        resets: Vec::new(),
    }
}

fn exhausted(resets: &[&str]) -> RouteAnswer {
    RouteAnswer {
        candidate: None,
        resets: resets
            .iter()
            .map(|until| Reset {
                harness: "claude".to_string(),
                until: (*until).to_string(),
            })
            .collect(),
    }
}

fn on() -> FailoverConfig {
    FailoverConfig::default()
}

fn ledger() -> (tempfile::TempDir, LedgerStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = LedgerStore::at(dir.path());
    (dir, store)
}

#[test]
fn a_candidate_takes_over_and_both_are_linked() {
    let (_dir, ledger) = ledger();
    let env = Fake::new(worker("%1", "claude"), candidate("codex"));
    let outcome = run(&env, &ledger, &on(), "%1", "Usage limit reached").unwrap();
    assert!(matches!(outcome, Outcome::FailedOver(_)));
    let request = env.requests.borrow()[0].clone();
    assert_eq!(request.skip, vec!["claude".to_string()]);
    assert_eq!(request.exhausted.harness.as_deref(), Some("claude"));
    assert_eq!(request.reason, "Usage limit reached");
    let (harness, branch, prompt) = env.started.borrow()[0].clone();
    assert_eq!(harness, "codex");
    assert_eq!(branch.as_deref(), Some("feat-x-failover-1"));
    assert!(prompt.contains("continuation"));
    assert!(prompt.contains("fix the parser"));
    assert!(prompt.contains("parser half done"));
    assert!(prompt.contains("feat-x"));
    assert!(prompt.contains("/t/session.jsonl"));
    let ledger = ledger.read().unwrap();
    let link = ledger.handed_off_pane("%1", Some("boot-1")).unwrap();
    assert_eq!(link.to_handle, "new-0");
    assert_eq!(
        ledger
            .handed_off_path(&PathBuf::from("/w/feat-x"), Some("boot-1"))
            .unwrap()
            .to_pane,
        "%new0"
    );
}

#[test]
fn a_second_run_for_a_handed_off_pane_does_nothing() {
    let (_dir, ledger) = ledger();
    let env = Fake::new(worker("%1", "claude"), candidate("codex"));
    run(&env, &ledger, &on(), "%1", "limit").unwrap();
    let again = run(&env, &ledger, &on(), "%1", "limit").unwrap();
    assert!(matches!(again, Outcome::Skipped(_)));
    assert_eq!(env.started.borrow().len(), 1);
}

#[test]
fn the_route_is_told_to_skip_every_harness_the_item_exhausted() {
    let (_dir, ledger) = ledger();
    let first = Fake::new(worker("%1", "claude"), candidate("codex"));
    run(&first, &ledger, &on(), "%1", "limit").unwrap();
    let second = Fake::new(worker("%new0", "codex"), candidate("gemini"));
    run(&second, &ledger, &on(), "%new0", "limit").unwrap();
    assert_eq!(
        second.requests.borrow()[0].skip,
        vec!["claude".to_string(), "codex".to_string()]
    );
    assert_eq!(second.requests.borrow()[0].attempt, 2);
}

#[test]
fn no_candidate_spawns_nothing_and_pauses_an_orchestrator_until_the_earliest_reset() {
    let (_dir, ledger) = ledger();
    let env = Fake::new(
        orchestrator("%2"),
        exhausted(&["2026-12-21T09:00:00Z", "2026-12-21T07:30:00Z"]),
    );
    let outcome = run(&env, &ledger, &on(), "%2", "limit").unwrap();
    assert_eq!(
        outcome,
        Outcome::NoCandidate {
            paused_until: Some("2026-12-21T07:30:00Z".to_string())
        }
    );
    assert!(env.started.borrow().is_empty());
    assert_eq!(env.paused.borrow().as_slice(), ["2026-12-21T07:30:00Z"]);
    assert!(ledger.read().unwrap().links.is_empty());
}

#[test]
fn no_candidate_for_a_worker_leaves_it_in_check() {
    let (_dir, ledger) = ledger();
    let env = Fake::new(worker("%1", "claude"), exhausted(&["2026-12-21T07:30:00Z"]));
    let outcome = run(&env, &ledger, &on(), "%1", "limit").unwrap();
    assert_eq!(outcome, Outcome::NoCandidate { paused_until: None });
    assert!(env.paused.borrow().is_empty());
    assert!(env.started.borrow().is_empty());
}

#[test]
fn after_the_maximum_failovers_a_human_is_pushed_once() {
    let (_dir, ledger) = ledger();
    let config = FailoverConfig {
        max_failovers: Some(1),
        ..FailoverConfig::default()
    };
    let first = Fake::new(worker("%1", "claude"), candidate("codex"));
    run(&first, &ledger, &config, "%1", "limit").unwrap();
    let second = Fake::new(worker("%new0", "codex"), candidate("gemini"));
    let outcome = run(&second, &ledger, &config, "%new0", "limit").unwrap();
    assert_eq!(outcome, Outcome::Escalated { failovers: 1 });
    assert!(second.started.borrow().is_empty());
    assert!(second.requests.borrow().is_empty());
    assert_eq!(second.pushes.borrow().len(), 1);
    let again = run(&second, &ledger, &config, "%new0", "limit").unwrap();
    assert!(matches!(again, Outcome::Skipped(_)));
    assert_eq!(second.pushes.borrow().len(), 1);
    assert!(ledger.read().unwrap().needs_human("%new0", Some("boot-1")));
}

#[test]
fn failover_is_off_for_workers_that_are_not_codemaxxing_unless_enabled() {
    let (_dir, ledger) = ledger();
    let mut plain = worker("%1", "claude");
    plain.codemaxxing = false;
    let env = Fake::new(plain.clone(), candidate("codex"));
    let outcome = run(&env, &ledger, &on(), "%1", "limit").unwrap();
    assert!(matches!(outcome, Outcome::Skipped(_)));
    assert!(env.requests.borrow().is_empty());

    let forced = FailoverConfig {
        enabled: Some(true),
        ..FailoverConfig::default()
    };
    let env = Fake::new(plain, candidate("codex"));
    assert!(matches!(
        run(&env, &ledger, &forced, "%1", "limit").unwrap(),
        Outcome::FailedOver(_)
    ));
}

#[test]
fn disabling_failover_wins_over_codemaxxing() {
    let (_dir, ledger) = ledger();
    let off = FailoverConfig {
        enabled: Some(false),
        ..FailoverConfig::default()
    };
    let env = Fake::new(worker("%1", "claude"), candidate("codex"));
    assert!(matches!(
        run(&env, &ledger, &off, "%1", "limit").unwrap(),
        Outcome::Skipped(_)
    ));
}

#[test]
fn an_orchestrator_hands_over_without_a_new_branch() {
    let (_dir, ledger) = ledger();
    let env = Fake::new(orchestrator("%2"), candidate("codex"));
    run(&env, &ledger, &on(), "%2", "limit").unwrap();
    let (_, branch, prompt) = env.started.borrow()[0].clone();
    assert_eq!(branch, None);
    assert!(prompt.contains("continuation"));
    assert_eq!(env.requests.borrow()[0].item, "o/r#7");
}

#[test]
fn a_failed_route_command_changes_nothing() {
    struct Broken(Fake);
    impl Env for Broken {
        fn subject(&self, pane: &str) -> Result<Option<Subject>> {
            self.0.subject(pane)
        }
        fn route(&self, _: &RouteRequest) -> Result<RouteAnswer> {
            bail!("boom")
        }
        fn context(&self, subject: &Subject) -> HandoffContext {
            self.0.context(subject)
        }
        fn start(&self, handoff: &Handoff) -> Result<Started> {
            self.0.start(handoff)
        }
        fn pause_foreman(&self, subject: &Subject, until: &str, reason: &str) -> Result<()> {
            self.0.pause_foreman(subject, until, reason)
        }
        fn notify(&self, title: &str, message: &str) {
            self.0.notify(title, message);
        }
    }
    let (_dir, ledger) = ledger();
    let env = Broken(Fake::new(worker("%1", "claude"), candidate("codex")));
    let outcome = run(&env, &ledger, &on(), "%1", "limit").unwrap();
    assert!(matches!(outcome, Outcome::Failed(_)));
    assert!(env.0.started.borrow().is_empty());
    assert!(ledger.read().unwrap().claimed.is_empty());
}

#[test]
fn route_answers_are_validated() {
    let ok = parse_route_answer(
        br#"{"candidate":{"harness":"codex","model":"gpt"},"resets":[{"harness":"claude","until":"2026-12-21T07:30:00Z"}]}"#,
    )
    .unwrap();
    assert_eq!(ok.candidate.unwrap().effort, None);
    assert!(
        parse_route_answer(br#"{"candidate":null}"#)
            .unwrap()
            .candidate
            .is_none()
    );
    assert!(parse_route_answer(b"nope").is_err());
    assert!(parse_route_answer(br#"{"candidate":{"harness":"","model":"m"}}"#).is_err());
    assert!(parse_route_answer(br#"{"resets":[{"harness":"c","until":"tomorrow"}]}"#).is_err());
}

#[test]
fn the_branch_of_a_later_hop_is_built_from_the_original() {
    assert_eq!(next_branch("feat-x", 1), "feat-x-failover-1");
    assert_eq!(next_branch("feat-x-failover-1", 2), "feat-x-failover-2");
}

#[test]
fn the_transcript_summary_is_bounded() {
    let messages: Vec<(String, String)> = (0..20)
        .map(|n| {
            (
                "assistant".to_string(),
                format!("message {n} {}", "x".repeat(500)),
            )
        })
        .collect();
    let tail = bounded_tail(&messages, 3, 120);
    assert!(tail.len() <= 3);
    assert!(tail.iter().map(|line| line.chars().count()).sum::<usize>() <= 120);
    assert!(tail.last().unwrap().contains("message 19"));
}

#[test]
fn a_pane_id_reused_after_a_server_restart_is_a_new_pane() {
    let (_dir, ledger) = ledger();
    let first = Fake::new(worker("%1", "claude"), candidate("codex"));
    run(&first, &ledger, &on(), "%1", "limit").unwrap();
    let before = ledger.read().unwrap();
    assert!(before.handed_off_pane("%1", Some("boot-1")).is_some());
    assert!(before.handed_off_pane("%1", Some("boot-2")).is_none());
    assert!(
        before
            .handed_off_path(&PathBuf::from("/w/feat-x"), Some("boot-2"))
            .is_none()
    );

    let mut reused = worker("%1", "claude");
    reused.boot = Some("boot-2".to_string());
    let env = Fake::new(reused, candidate("codex"));
    let outcome = run(&env, &ledger, &on(), "%1", "limit").unwrap();

    assert!(matches!(outcome, Outcome::FailedOver(_)));
    assert_eq!(env.requests.borrow()[0].attempt, 1);
    let read = ledger.read().unwrap();
    assert!(read.handed_off_pane("%1", Some("boot-3")).is_none());
    assert!(
        read.handed_off_path(&PathBuf::from("/w/feat-x"), Some("boot-3"))
            .is_none()
    );
}

#[test]
fn a_new_worker_on_a_reused_branch_starts_its_own_count() {
    let (_dir, ledger) = ledger();
    let config = FailoverConfig {
        max_failovers: Some(1),
        ..FailoverConfig::default()
    };
    let first = Fake::new(worker("%1", "claude"), candidate("codex"));
    run(&first, &ledger, &config, "%1", "limit").unwrap();
    let fresh = Fake::new(worker("%7", "claude"), candidate("codex"));
    let outcome = run(&fresh, &ledger, &config, "%7", "limit").unwrap();
    assert!(matches!(outcome, Outcome::FailedOver(_)));
    assert!(fresh.pushes.borrow().is_empty());
}

#[test]
fn an_escalated_worker_is_marked_at_its_path() {
    let (_dir, ledger) = ledger();
    let config = FailoverConfig {
        max_failovers: Some(0),
        ..FailoverConfig::default()
    };
    let env = Fake::new(worker("%1", "claude"), candidate("codex"));
    run(&env, &ledger, &config, "%1", "limit").unwrap();
    let read = ledger.read().unwrap();
    assert!(read.needs_human_at(&PathBuf::from("/w/feat-x"), Some("boot-1")));
    assert!(!read.needs_human_at(&PathBuf::from("/w/feat-x"), Some("boot-2")));
}

#[test]
fn the_skip_list_names_each_harness_once() {
    let (_dir, ledger) = ledger();
    run(
        &Fake::new(worker("%1", "claude"), candidate("codex")),
        &ledger,
        &on(),
        "%1",
        "limit",
    )
    .unwrap();
    let back = Fake::new(worker("%new0", "codex"), candidate("claude"));
    run(
        &back,
        &ledger,
        &FailoverConfig {
            max_failovers: Some(5),
            ..FailoverConfig::default()
        },
        "%new0",
        "limit",
    )
    .unwrap();
    let third = Fake::new(worker("%new0", "claude"), candidate("gemini"));
    let mut subject = third.subject.clone().unwrap();
    subject.pane_id = "%new0".to_string();
    let read = ledger.read().unwrap();
    let position = read.position(&subject, "feat-x", "t");
    let skip = read.exhausted_harnesses(&position.chain);
    assert_eq!(skip, vec!["claude".to_string(), "codex".to_string()]);
}
