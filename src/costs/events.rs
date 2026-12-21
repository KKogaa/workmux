use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tracing::warn;

use crate::multiplexer::AgentStatus;

use super::ledger::{RunLedger, canonical_ledger_path};

const EVENTS_FILE: &str = "run-events.jsonl";
const SCHEMA_VERSION: u32 = 1;
const MAX_ROW_BYTES: usize = 4096;

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum EventType {
    Status,
}

#[derive(Serialize)]
struct StatusEvent<'a> {
    schema_version: u32,
    run_id: &'a str,
    at: String,
    #[serde(rename = "type")]
    kind: EventType,
    from: Option<&'static str>,
    to: &'static str,
}

pub fn record_status_event_at_best_effort(
    state_base: &Path,
    workdir: &Path,
    from: Option<AgentStatus>,
    to: AgentStatus,
) -> Option<String> {
    match append_status_event(state_base, workdir, from, to) {
        Ok(run_id) => run_id,
        Err(error) => {
            warn!(
                error = format!("{error:#}"),
                "failed to record run status event"
            );
            None
        }
    }
}

fn append_status_event(
    state_base: &Path,
    workdir: &Path,
    from: Option<AgentStatus>,
    to: AgentStatus,
) -> Result<Option<String>> {
    let Some(run_id) = open_run_id(state_base, workdir)? else {
        return Ok(None);
    };
    let at = OffsetDateTime::now_utc()
        .replace_nanosecond(0)?
        .format(&Rfc3339)?;
    let event = StatusEvent {
        schema_version: SCHEMA_VERSION,
        run_id: &run_id,
        at,
        kind: EventType::Status,
        from: from.map(AgentStatus::name),
        to: to.name(),
    };
    let mut line = serde_json::to_vec(&event).context("Failed to serialize status event")?;
    line.push(b'\n');
    append_row(&state_base.join(EVENTS_FILE), &line)?;
    Ok(Some(run_id))
}

fn open_run_id(state_base: &Path, workdir: &Path) -> Result<Option<String>> {
    let workdir = canonical_ledger_path(workdir);
    let runs = RunLedger::at(state_base.to_path_buf()).load()?;
    Ok(runs
        .into_iter()
        .filter(|run| run.ended_at.is_none() && workdir.starts_with(&run.worktree_path))
        .max_by_key(|run| (run.worktree_path.components().count(), run.started_at))
        .map(|run| run.id))
}

/// One `write` on an append-mode file keeps concurrent rows from interleaving.
fn append_row(path: &Path, line: &[u8]) -> Result<()> {
    ensure!(
        line.len() <= MAX_ROW_BYTES,
        "status event row is {} bytes, over the {MAX_ROW_BYTES} byte limit",
        line.len()
    );
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    let written = file
        .write(line)
        .with_context(|| format!("Failed to append to {}", path.display()))?;
    ensure!(
        written == line.len(),
        "short write to {}: {written} of {} bytes",
        path.display(),
        line.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::thread;

    use serde_json::Value;

    use super::*;
    use crate::costs::{RunMetaOverrides, RunStartInput};

    fn start_run(state_base: &Path, id: &str, worktree: &str, started_at: u64) {
        RunLedger::at(state_base.to_path_buf())
            .record_start(RunStartInput {
                id: Some(id.into()),
                project: "repo".into(),
                repo: None,
                worktree_path: worktree.into(),
                branch: "feat/a".into(),
                handle: None,
                label: None,
                agent_command: None,
                overrides: RunMetaOverrides::default(),
                started_at,
            })
            .unwrap();
    }

    fn rows(state_base: &Path) -> Vec<Value> {
        fs::read_to_string(state_base.join(EVENTS_FILE))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn record(state_base: &Path, workdir: &str) {
        record_status_event_at_best_effort(
            state_base,
            Path::new(workdir),
            Some(AgentStatus::Working),
            AgentStatus::Done,
        );
    }

    fn record_repeatedly(state_base: &Path, times: usize) {
        (0..times).for_each(|_| record(state_base, "/repo"));
    }

    #[test]
    fn row_has_the_contract_fields_only() {
        let dir = tempfile::tempdir().unwrap();
        start_run(dir.path(), "run-1", "/repo", 100);

        record(dir.path(), "/repo/sub");

        let row = rows(dir.path()).remove(0);
        let at = row["at"].as_str().unwrap();
        assert!(
            OffsetDateTime::parse(at, &Rfc3339)
                .unwrap()
                .offset()
                .is_utc()
        );
        assert!(at.ends_with('Z'));
        assert_eq!(
            row,
            serde_json::json!({
                "schema_version": 1,
                "run_id": "run-1",
                "at": at,
                "type": "status",
                "from": "working",
                "to": "done",
            })
        );
    }

    #[test]
    fn row_goes_to_the_deepest_open_run_of_the_worktree() {
        let dir = tempfile::tempdir().unwrap();
        start_run(dir.path(), "outer", "/repo", 200);
        start_run(dir.path(), "closed", "/repo/wt", 100);
        start_run(dir.path(), "current", "/repo/wt", 150);

        record(dir.path(), "/repo/wt");

        assert_eq!(rows(dir.path())[0]["run_id"], "current");
    }

    #[test]
    fn no_row_without_an_open_run() {
        let dir = tempfile::tempdir().unwrap();
        start_run(dir.path(), "other", "/elsewhere", 100);
        start_run(dir.path(), "ended", "/repo", 100);
        RunLedger::at(dir.path().to_path_buf())
            .record_end(Path::new("/repo"), 200, None)
            .unwrap();

        record(dir.path(), "/repo");

        assert!(!dir.path().join(EVENTS_FILE).exists());
    }

    #[test]
    fn concurrent_rows_stay_whole_and_earlier_lines_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        start_run(dir.path(), "run-1", "/repo", 100);
        let path = dir.path().join(EVENTS_FILE);
        fs::write(&path, "{\"type\":\"earlier\"}\n").unwrap();

        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| record_repeatedly(dir.path(), 25));
            }
        });

        let rows = rows(dir.path());
        assert_eq!(rows.len(), 1 + 8 * 25);
        assert_eq!(rows[0]["type"], "earlier");
        assert!(rows[1..].iter().all(|row| row["type"] == "status"));
    }

    #[test]
    fn oversized_row_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);

        assert!(append_row(&path, &[b'x'; MAX_ROW_BYTES + 1]).is_err());
        assert!(!path.exists());
    }
}
