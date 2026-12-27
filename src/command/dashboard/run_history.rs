use std::collections::HashMap;
use std::path::PathBuf;

use crate::costs::RunRecord;
use crate::costs::parse::parse_label_model_effort;
use crate::multiplexer::OrchestratorRef;

use super::graph::first_task;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedRun {
    pub id: String,
    pub name: String,
    pub project: String,
    pub repo: Option<PathBuf>,
    pub branch: String,
    pub task: String,
    pub role: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub last_status: Option<String>,
    pub started_at: u64,
    pub ended_at: u64,
    pub spawned_by: Option<OrchestratorRef>,
    pub parent_name: Option<String>,
    pub parent_run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentRun {
    pub id: String,
    pub handle: String,
}

#[derive(Debug, Clone, Default)]
pub struct RunHistory {
    pub ended: Vec<EndedRun>,
    pub ended_by_handle: HashMap<String, u64>,
    pub open_parents: HashMap<String, ParentRun>,
    pub started_by_handle: HashMap<String, u64>,
}

impl RunHistory {
    pub fn from_records(records: &[RunRecord]) -> Self {
        let by_id: HashMap<&str, &RunRecord> = records
            .iter()
            .map(|record| (record.id.as_str(), record))
            .collect();
        let mut ended_by_handle: HashMap<String, u64> = HashMap::new();
        let mut open_parents: HashMap<String, ParentRun> = HashMap::new();
        let mut orchestrator_starts: HashMap<String, Option<u64>> = HashMap::new();
        records.iter().for_each(|record| {
            if let (Some(handle), Some(ended_at)) = (&record.handle, record.ended_at) {
                let newest = ended_by_handle.entry(handle.clone()).or_default();
                *newest = (*newest).max(ended_at);
            }
            if record.ended_at.is_none() {
                if let Some(parent) = record.parent_run_id.as_deref().and_then(|id| by_id.get(id))
                    && let Some(handle) = parent.handle.clone()
                {
                    let id = parent.id.clone();
                    open_parents.insert(record.id.clone(), ParentRun { id, handle });
                }
                if record.agent.as_deref() == Some("orchestrator")
                    && let Some(handle) = record.handle.as_deref()
                {
                    orchestrator_starts
                        .entry(handle.to_string())
                        .and_modify(|slot| *slot = None)
                        .or_insert(Some(record.started_at));
                }
            }
        });
        let started_by_handle = orchestrator_starts
            .into_iter()
            .filter_map(|(handle, started)| Some((handle, started?)))
            .collect();
        let mut ended: Vec<EndedRun> = records
            .iter()
            .filter(|record| record.agent.as_deref() != Some("orchestrator"))
            .filter_map(|record| {
                let parent_name = record
                    .parent_run_id
                    .as_deref()
                    .and_then(|id| by_id.get(id))
                    .and_then(|parent| parent.handle.clone());
                EndedRun::new(record, record.ended_at?, parent_name)
            })
            .collect();
        ended.sort_by_key(|run| std::cmp::Reverse(run.ended_at));
        Self {
            ended,
            ended_by_handle,
            open_parents,
            started_by_handle,
        }
    }
}

impl EndedRun {
    fn new(record: &RunRecord, ended_at: u64, parent_name: Option<String>) -> Option<Self> {
        let directory = record.worktree_path.file_name();
        let name = record
            .handle
            .clone()
            .or_else(|| directory.map(|name| name.to_string_lossy().into_owned()))?;
        let (model, suffix) = record
            .model
            .as_deref()
            .map(parse_label_model_effort)
            .unwrap_or_default();
        Some(Self {
            id: record.id.clone(),
            name,
            project: record.project.clone(),
            repo: record.repo.clone(),
            branch: record.branch.clone(),
            task: first_task([record.title.as_deref(), Some(record.branch.as_str())]),
            role: record.agent.clone(),
            model,
            effort: record.effort.clone().or(suffix),
            last_status: record.last_status.clone(),
            started_at: record.started_at,
            ended_at,
            spawned_by: record.spawned_by.clone(),
            parent_name,
            parent_run_id: record.parent_run_id.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, agent: &str, ended_at: Option<u64>) -> RunRecord {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "project": "webapp",
            "worktree_path": format!("/worktrees/{id}"),
            "branch": format!("feat/{id}"),
            "handle": id,
            "agent": agent,
            "model": "sonnet/medium",
            "started_at": 1,
            "ended_at": ended_at,
        }))
        .unwrap()
    }

    #[test]
    fn ended_runs_are_newest_first_without_open_or_orchestrator_runs() {
        let mut titled = record("b", "developer", Some(30));
        titled.title = Some("Add  retries\nto the job".to_string());
        let mut child = record("c", "reviewer", Some(20));
        child.parent_run_id = Some("orch".to_string());
        child.handle = None;
        let history = RunHistory::from_records(&[
            record("open", "developer", None),
            record("orch", "orchestrator", Some(40)),
            child,
            titled,
        ]);

        let rows: Vec<_> = history
            .ended
            .iter()
            .map(|run| (run.name.as_str(), run.task.as_str()))
            .collect();
        assert_eq!(rows, [("b", "Add retries to the job"), ("c", "feat/c")]);
        assert_eq!(history.ended[1].parent_name.as_deref(), Some("orch"));
        assert_eq!(history.ended[0].model.as_deref(), Some("sonnet"));
        assert_eq!(history.ended[0].effort.as_deref(), Some("medium"));
        assert_eq!(history.ended_by_handle.get("orch"), Some(&40));
    }
}
