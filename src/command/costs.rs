use std::borrow::Cow;

use anyhow::{Context, Result, anyhow};
use serde::Serialize;
use tabled::{
    Table, Tabled,
    settings::{Padding, Style, object::Columns},
};

use crate::command::foreman_store::Store;
use crate::config::Config;
use crate::costs::{
    CostView, CostWindow, GroupBy, GroupCostRow, RunCostRow, TokenTotals, UnassignedCost,
    aggregate_costs_of, format_duration_compact, format_tokens_triple, load_ledger_with_backfill,
    load_live_status_map, now_unix_secs, run_cost_command, runs_under,
};
use crate::{git, xdg};

#[derive(Serialize)]
struct JsonTokens {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    total: u64,
}

impl From<TokenTotals> for JsonTokens {
    fn from(tokens: TokenTotals) -> Self {
        Self {
            input: tokens.input,
            output: tokens.output,
            cache_read: tokens.cache_read,
            cache_write: tokens.cache_write,
            total: tokens.total(),
        }
    }
}

#[derive(Serialize)]
struct CostsJsonOutput<'a, T: Serialize> {
    by: &'static str,
    window: &'static str,
    cost_source_configured: bool,
    total_runs: usize,
    total_tokens: JsonTokens,
    total_cost_usd: Option<f64>,
    has_unknown_price: bool,
    unassigned: &'a UnassignedCost,
    rows: &'a [T],
}

struct RunTableRow {
    project: String,
    task: String,
    agent: String,
    harness: String,
    model: String,
    effort: String,
    status: String,
    duration: String,
    tokens: String,
    cost: String,
}

impl Tabled for RunTableRow {
    const LENGTH: usize = 10;

    fn fields(&self) -> Vec<Cow<'_, str>> {
        vec![
            Cow::Borrowed(&self.project),
            Cow::Borrowed(&self.task),
            Cow::Borrowed(&self.agent),
            Cow::Borrowed(&self.harness),
            Cow::Borrowed(&self.model),
            Cow::Borrowed(&self.effort),
            Cow::Borrowed(&self.status),
            Cow::Borrowed(&self.duration),
            Cow::Borrowed(&self.tokens),
            Cow::Borrowed(&self.cost),
        ]
    }

    fn headers() -> Vec<Cow<'static, str>> {
        vec![
            Cow::Borrowed("PROJECT"),
            Cow::Borrowed("TASK"),
            Cow::Borrowed("AGENT"),
            Cow::Borrowed("HARNESS"),
            Cow::Borrowed("MODEL"),
            Cow::Borrowed("EFFORT"),
            Cow::Borrowed("STATUS"),
            Cow::Borrowed("DURATION"),
            Cow::Borrowed("TOKENS"),
            Cow::Borrowed("COST"),
        ]
    }
}

struct GroupTableRow {
    key: String,
    runs: String,
    tokens: String,
    avg_cost: String,
    total_cost: String,
}

impl Tabled for GroupTableRow {
    const LENGTH: usize = 5;

    fn fields(&self) -> Vec<Cow<'_, str>> {
        vec![
            Cow::Borrowed(&self.key),
            Cow::Borrowed(&self.runs),
            Cow::Borrowed(&self.tokens),
            Cow::Borrowed(&self.avg_cost),
            Cow::Borrowed(&self.total_cost),
        ]
    }

    fn headers() -> Vec<Cow<'static, str>> {
        vec![
            Cow::Borrowed("GROUP"),
            Cow::Borrowed("RUNS"),
            Cow::Borrowed("TOKENS"),
            Cow::Borrowed("AVG"),
            Cow::Borrowed("COST"),
        ]
    }
}

fn loop_id(requested: Option<String>, store: impl FnOnce() -> Result<Store>) -> Result<String> {
    if let Some(id) = requested {
        return Ok(id);
    }
    let record = store()?
        .load()?
        .context("foreman has never been started for this repository")?;
    Ok(record.loop_id)
}

fn repo_store() -> Result<Store> {
    let repo = git::get_main_worktree_root()?;
    Ok(Store::for_repo(&xdg::state_dir()?, &repo))
}

pub fn run(
    by: GroupBy,
    window: CostWindow,
    json: bool,
    foreman: Option<Option<String>>,
) -> Result<()> {
    let loop_id = foreman.map(|id| loop_id(id, repo_store)).transpose()?;
    let config = Config::load(None)?;
    let runs = load_ledger_with_backfill()?;
    let live_statuses = load_live_status_map();

    let (report, cost_source_configured) = match config.costs.command() {
        Some(cmd) => {
            let report =
                run_cost_command(cmd, window, &config.costs).map_err(|err| anyhow!("{err}"))?;
            (Some(report), true)
        }
        None => {
            if !json {
                eprintln!(
                    "Note: costs.command is not configured; showing recorded runs without token/cost data."
                );
            }
            (None, false)
        }
    };

    let under_loop = loop_id.map(|id| runs_under(&runs, &id));
    let view = aggregate_costs_of(
        &runs,
        under_loop.as_ref(),
        report.as_ref(),
        &live_statuses,
        window,
        by,
        now_unix_secs(),
    );
    let output = render_costs_output(&view, by, window, cost_source_configured, json)?;
    println!("{output}");
    Ok(())
}

pub fn render_costs_output(
    view: &CostView,
    by: GroupBy,
    window: CostWindow,
    cost_source_configured: bool,
    json: bool,
) -> Result<String> {
    if json {
        return render_json(view, by, window, cost_source_configured);
    }
    if view.total_runs == 0 && view.unassigned.entries == 0 {
        return Ok(format!(
            "No agent runs recorded in window {}.",
            window.as_str()
        ));
    }
    if by == GroupBy::Run {
        Ok(render_runs_table(view, window))
    } else {
        Ok(render_group_table(view, by, window))
    }
}

fn render_json(
    view: &CostView,
    by: GroupBy,
    window: CostWindow,
    cost_source_configured: bool,
) -> Result<String> {
    let by_label = match by {
        GroupBy::Run => "run",
        other => other.label(),
    };
    if by == GroupBy::Run {
        let payload = CostsJsonOutput {
            by: by_label,
            window: window.as_str(),
            cost_source_configured,
            total_runs: view.total_runs,
            total_tokens: view.total_tokens.into(),
            total_cost_usd: view.total_cost.cost_usd(),
            has_unknown_price: view.total_cost.has_unknown_price(),
            unassigned: &view.unassigned,
            rows: &view.runs,
        };
        return Ok(serde_json::to_string_pretty(&payload)?);
    }
    let payload = CostsJsonOutput {
        by: by_label,
        window: window.as_str(),
        cost_source_configured,
        total_runs: view.total_runs,
        total_tokens: view.total_tokens.into(),
        total_cost_usd: view.total_cost.cost_usd(),
        has_unknown_price: view.total_cost.has_unknown_price(),
        unassigned: &view.unassigned,
        rows: &view.groups,
    };
    Ok(serde_json::to_string_pretty(&payload)?)
}

fn render_runs_table(view: &CostView, window: CostWindow) -> String {
    let rows: Vec<RunTableRow> = view.runs.iter().map(run_to_table_row).collect();
    let mut table = Table::new(rows);
    table
        .with(Style::blank())
        .modify(Columns::new(0..10), Padding::new(0, 2, 0, 0));
    format!("{table}\n\n{}", render_summary_line(view, window))
}

fn render_group_table(view: &CostView, by: GroupBy, window: CostWindow) -> String {
    let rows: Vec<GroupTableRow> = view.groups.iter().map(group_to_table_row).collect();
    let mut table = Table::new(rows);
    table
        .with(Style::blank())
        .modify(Columns::new(0..5), Padding::new(0, 2, 0, 0));
    let header = by.column_header().to_ascii_uppercase();
    let rendered = table.to_string().replacen("GROUP", &header, 1);
    format!("{rendered}\n\n{}", render_summary_line(view, window))
}

fn run_to_table_row(run: &RunCostRow) -> RunTableRow {
    RunTableRow {
        project: run.project.clone(),
        task: run.branch.clone(),
        agent: run.agent.clone().unwrap_or_else(|| "-".to_string()),
        harness: run.harness.clone().unwrap_or_else(|| "-".to_string()),
        model: run.model.clone().unwrap_or_else(|| "-".to_string()),
        effort: run.effort.clone().unwrap_or_else(|| "-".to_string()),
        status: run.status.clone(),
        duration: format_duration_compact(run.duration_secs),
        tokens: format_tokens_triple(&run.tokens),
        cost: run.cost.format_display(),
    }
}

fn group_to_table_row(group: &GroupCostRow) -> GroupTableRow {
    GroupTableRow {
        key: group.key.clone(),
        runs: group.runs.to_string(),
        tokens: format_tokens_triple(&group.tokens),
        avg_cost: group.avg_cost.format_display(),
        total_cost: group.total_cost.format_display(),
    }
}

fn render_summary_line(view: &CostView, window: CostWindow) -> String {
    let noun = if view.total_runs == 1 { "run" } else { "runs" };
    let unassigned = if view.unassigned.entries > 0 {
        format!(
            "; {} unassigned entries: {} tokens, {}",
            view.unassigned.entries,
            format_tokens_triple(&view.unassigned.tokens),
            view.unassigned
                .cost_usd
                .map(crate::costs::format_usd)
                .unwrap_or_else(|| "n/a".to_string()),
        )
    } else {
        String::new()
    };
    format!(
        "Total ({}): {} {noun}, {} tokens (in/out/cache), {}{}",
        window.as_str(),
        view.total_runs,
        format_tokens_triple(&view.total_tokens),
        view.total_cost.format_display(),
        unassigned,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use super::*;
    use crate::costs::source::CostEntry;
    use crate::costs::{CostReport, RunRecord, aggregate_costs};

    fn fixture_runs_and_report() -> (Vec<RunRecord>, CostReport) {
        let runs = vec![
            RunRecord {
                id: "r1".into(),
                parent_run_id: None,
                project: "workmux".into(),
                repo: None,
                worktree_path: PathBuf::from("/repos/workmux__worktrees/feat-a"),
                branch: "feat/a".into(),
                handle: Some("feat-a".into()),
                label: Some("developer · sonnet/medium".into()),
                agent_command: Some("claude --model sonnet --effort medium".into()),
                harness: Some("claude-code".into()),
                model: Some("sonnet".into()),
                effort: Some("medium".into()),
                agent: Some("developer".into()),
                workmux_version: None,
                started_at: 1_700_000_000,
                ended_at: Some(1_700_000_600),
                last_status: Some("done".into()),
                spawned_by: None,
                bot: None,
                title: None,
                end_source: None,
                usage: None,
            },
            RunRecord {
                id: "r2".into(),
                parent_run_id: None,
                project: "workmux".into(),
                repo: None,
                worktree_path: PathBuf::from("/repos/workmux__worktrees/feat-b"),
                branch: "feat/b".into(),
                handle: Some("feat-b".into()),
                label: Some("reviewer · glm-5.4".into()),
                agent_command: Some("opencode -m glm-5.4".into()),
                harness: Some("opencode".into()),
                model: Some("glm-5.4".into()),
                effort: None,
                agent: Some("reviewer".into()),
                workmux_version: None,
                started_at: 1_700_000_100,
                ended_at: Some(1_700_000_400),
                last_status: Some("done".into()),
                spawned_by: None,
                bot: None,
                title: None,
                end_source: None,
                usage: None,
            },
            RunRecord {
                id: "r3".into(),
                parent_run_id: None,
                project: "workmux".into(),
                repo: None,
                worktree_path: PathBuf::from("/repos/workmux__worktrees/feat-c"),
                branch: "feat/c".into(),
                handle: Some("feat-c".into()),
                label: None,
                agent_command: None,
                harness: None,
                model: None,
                effort: None,
                agent: Some("developer".into()),
                workmux_version: None,
                started_at: 1_700_000_200,
                ended_at: Some(1_700_000_300),
                last_status: Some("done".into()),
                spawned_by: None,
                bot: None,
                title: None,
                end_source: None,
                usage: None,
            },
        ];
        let report = CostReport {
            schema_version: 1,
            entries: vec![
                CostEntry {
                    cwd: PathBuf::from("/repos/workmux__worktrees/feat-a"),
                    harness: Some("claude-code".into()),
                    model: Some("claude-sonnet-5-5".into()),
                    subagent: None,
                    sessions: 2,
                    first_at: None,
                    last_at: None,
                    input: 10_000,
                    output: 2_500,
                    cache_read: 50_000,
                    cache_write: 5_000,
                    cost_usd: Some(1.80),
                },
                CostEntry {
                    cwd: PathBuf::from("/repos/workmux__worktrees/feat-b"),
                    harness: Some("opencode".into()),
                    model: Some("glm-5.4".into()),
                    subagent: None,
                    sessions: 1,
                    first_at: None,
                    last_at: None,
                    input: 3_000,
                    output: 1_000,
                    cache_read: 0,
                    cache_write: 0,
                    cost_usd: None,
                },
            ],
        };
        (runs, report)
    }

    #[test]
    fn foreman_flag_takes_the_given_loop_or_the_recorded_one() {
        let dir = tempfile::tempdir().unwrap();
        let store = || Ok(Store::for_repo(dir.path(), dir.path()));

        let given = loop_id(Some("loop-1".into()), store).unwrap();
        let missing = loop_id(None, store).unwrap_err();

        assert_eq!(given, "loop-1");
        assert!(missing.to_string().contains("never been started"));
    }

    #[test]
    fn renders_by_agent_json_and_table_with_unknown_and_zero_runs() {
        let (runs, report) = fixture_runs_and_report();
        let view = aggregate_costs(
            &runs,
            Some(&report),
            &HashMap::new(),
            CostWindow::Month,
            GroupBy::Agent,
            1_700_001_000,
        );

        let json_str =
            render_costs_output(&view, GroupBy::Agent, CostWindow::Month, true, true).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(value["by"], "agent");
        assert_eq!(value["window"], "30d");
        assert_eq!(value["total_runs"], 3);
        assert_eq!(value["unassigned"]["entries"], 0);
        assert_eq!(value["rows"][0]["key"], "developer");
        assert_eq!(value["rows"][0]["runs"], 2);
        assert_eq!(value["rows"][0]["cost_usd"], 1.8);
        assert_eq!(value["rows"][0]["avg_cost_usd"], 0.9);
        assert_eq!(value["rows"][1]["key"], "reviewer");
        assert!(value["rows"][1]["cost_usd"].is_null());
        assert_eq!(value["rows"][1]["has_unknown_price"], true);

        let table =
            render_costs_output(&view, GroupBy::Agent, CostWindow::Month, true, false).unwrap();
        assert!(table.contains("AGENT"), "{table}");
        assert!(table.contains("developer"), "{table}");
        assert!(table.contains("$1.80"), "{table}");
        assert!(table.contains("n/a"), "{table}");
    }

    #[test]
    fn renders_run_table_showing_zero_tokens_for_unused_run() {
        let (runs, report) = fixture_runs_and_report();
        let view = aggregate_costs(
            &runs,
            Some(&report),
            &HashMap::new(),
            CostWindow::Month,
            GroupBy::Run,
            1_700_001_000,
        );
        let table =
            render_costs_output(&view, GroupBy::Run, CostWindow::Month, true, false).unwrap();
        assert!(table.contains("feat/a"), "{table}");
        assert!(table.contains("feat/b"), "{table}");
        assert!(table.contains("feat/c"), "{table}");
        assert!(table.contains("n/a"), "{table}");
        assert!(table.contains("$0.00"), "{table}");
    }
}
