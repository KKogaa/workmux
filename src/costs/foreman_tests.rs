use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::aggregate::{CostSummary, GroupBy, aggregate_costs_of, runs_under};
use super::ledger::{RunLedger, RunRecord, RunStartInput};
use super::parse::RunMetaOverrides;
use super::source::{CostEntry, CostReport, CostWindow};

const LOOP: &str = "0f7b6a52-1111-4222-8333-944455556666";

fn orchestrator(ledger: &RunLedger, repo: &Path, id: &str) -> RunRecord {
    let meta = RunMetaOverrides {
        run_id: Some(id.to_string()),
        parent_run_id: Some(LOOP.to_string()),
        ..Default::default()
    };
    let input = RunStartInput::loop_orchestrator(meta, repo, "orchestrator-foreman-1");
    ledger.record_start(input).unwrap()
}

fn spawn(
    ledger: &RunLedger,
    dir: &Path,
    id: &str,
    spawner: Option<&str>,
    parent: Option<&str>,
) -> RunRecord {
    let input = RunStartInput {
        id: Some(id.to_string()),
        project: "app".into(),
        repo: None,
        worktree_path: dir.join(id),
        branch: id.into(),
        handle: Some(id.into()),
        label: None,
        agent_command: None,
        overrides: RunMetaOverrides {
            parent_run_id: parent.map(str::to_string),
            ..Default::default()
        },
        spawned_by: None,
        bot: None,
        started_at: 100,
    };
    let input = ledger
        .chain_to_loop(input, spawner.map(str::to_string))
        .unwrap();
    ledger.record_start(input).unwrap()
}

#[test]
fn runs_spawned_from_a_loops_orchestrator_chain_under_it_and_others_stay_untagged() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = RunLedger::at(dir.path().join("state"));
    let root = orchestrator(&ledger, dir.path(), "orch");
    assert_eq!(root.parent_run_id.as_deref(), Some(LOOP));
    assert_eq!(root.handle.as_deref(), Some("orchestrator-foreman-1"));

    let worker = spawn(&ledger, dir.path(), "worker", Some("orch"), None);
    let reviewer = spawn(&ledger, dir.path(), "reviewer", Some("worker"), None);
    let handoff = spawn(&ledger, dir.path(), "handoff", Some("orch"), Some("worker"));
    let hand = spawn(&ledger, dir.path(), "hand", None, None);
    let hand_child = spawn(&ledger, dir.path(), "hand-child", Some("hand"), None);
    let outside = spawn(&ledger, dir.path(), "outside", Some("unrecorded"), None);

    assert_eq!(worker.parent_run_id.as_deref(), Some("orch"));
    assert_eq!(reviewer.parent_run_id.as_deref(), Some("worker"));
    assert_eq!(handoff.parent_run_id.as_deref(), Some("worker"));
    assert_eq!(hand.parent_run_id, None);
    assert_eq!(hand_child.parent_run_id, None);
    assert_eq!(outside.parent_run_id, None);

    let mut under: Vec<_> = runs_under(&ledger.load().unwrap(), LOOP)
        .into_iter()
        .collect();
    under.sort();
    assert_eq!(under, ["handoff", "orch", "reviewer", "worker"]);
}

#[test]
fn ends_only_the_named_orchestrator_run() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = RunLedger::at(dir.path().join("state"));
    orchestrator(&ledger, dir.path(), "orch");

    ledger
        .record_handle_end(dir.path(), "orchestrator-foreman-2", 500)
        .unwrap();
    assert_eq!(ledger.load().unwrap()[0].ended_at, None);

    let now = super::now_unix_secs() + 60;
    ledger
        .record_handle_end(dir.path(), "orchestrator-foreman-1", now)
        .unwrap();
    assert_eq!(ledger.load().unwrap()[0].ended_at, Some(now));
}

fn entry(cwd: &Path, cost_usd: f64) -> CostEntry {
    CostEntry {
        cwd: cwd.to_path_buf(),
        harness: None,
        model: None,
        subagent: None,
        sessions: 1,
        first_at: None,
        last_at: None,
        input: 10,
        output: 0,
        cache_read: 0,
        cache_write: 0,
        cost_usd: Some(cost_usd),
    }
}

#[test]
fn totals_only_the_runs_under_the_loop() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = RunLedger::at(dir.path().join("state"));
    let repo: PathBuf = dir.path().join("repo");
    orchestrator(&ledger, &repo, "orch");
    spawn(&ledger, dir.path(), "worker", Some("orch"), None);
    spawn(&ledger, dir.path(), "hand", None, None);
    let runs = ledger.load().unwrap();
    let report = CostReport {
        schema_version: 1,
        entries: vec![
            entry(&repo, 1.0),
            entry(&dir.path().join("worker"), 2.0),
            entry(&dir.path().join("hand"), 4.0),
        ],
    };

    let view = aggregate_costs_of(
        &runs,
        Some(&runs_under(&runs, LOOP)),
        Some(&report),
        &HashMap::new(),
        CostWindow::All,
        GroupBy::Run,
        200,
    );

    assert_eq!(view.total_runs, 2);
    assert_eq!(view.total_cost, CostSummary::Known(3.0));
    assert_eq!(view.total_tokens.input, 20);
    assert_eq!(view.unassigned.entries, 0);
}
