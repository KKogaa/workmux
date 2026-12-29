use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::command::foreman_store;
use crate::costs::RunRecord;
use crate::costs::parse::{
    RunMetaOverrides, normalize_harness, parse_label_model_effort, resolve_run_meta,
};
use crate::multiplexer::AgentPane;
use crate::state::OrchestratorStateMeta;

use super::run_history::RunHistory;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Origin {
    Foreman {
        repo: Option<String>,
    },
    #[default]
    Manual,
}

impl Origin {
    pub fn is_foreman(&self) -> bool {
        matches!(self, Self::Foreman { .. })
    }

    pub fn repo(&self) -> Option<&str> {
        match self {
            Self::Foreman { repo } => repo.as_deref(),
            Self::Manual => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentRowMeta {
    pub origin: Origin,
    pub role: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub is_orchestrator: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ForemanIndex {
    by_loop_id: HashMap<String, String>,
    by_orchestrator_id: HashMap<String, String>,
    by_in_flight_pane: HashMap<String, String>,
    by_in_flight_window: HashMap<String, String>,
}

impl ForemanIndex {
    pub fn load(state_dir: &Path) -> Self {
        let Ok(stores) = foreman_store::Store::all(state_dir) else {
            return Self::default();
        };
        let records: Vec<foreman_store::Record> = stores
            .into_iter()
            .filter_map(|store| store.load().ok().flatten())
            .collect();
        Self::from_records(&records)
    }

    pub fn from_records(records: &[foreman_store::Record]) -> Self {
        let mut index = Self::default();
        for record in records {
            let repo = repo_display_name(&record.repo);
            if !record.loop_id.trim().is_empty() {
                index
                    .by_loop_id
                    .insert(record.loop_id.clone(), repo.clone());
            }
            index.index_in_flight(&record.in_flight, &repo);
        }
        index
    }

    fn index_in_flight(&mut self, flights: &[foreman_store::InFlight], repo: &str) {
        for flight in flights {
            if let Some(orch_id) = flight.orchestrator_id.as_deref()
                && !orch_id.trim().is_empty()
            {
                self.by_orchestrator_id
                    .insert(orch_id.to_string(), repo.to_string());
            }
            if !flight.pane_id.trim().is_empty() {
                self.by_in_flight_pane
                    .insert(flight.pane_id.clone(), repo.to_string());
            }
            if !flight.window.trim().is_empty() {
                self.by_in_flight_window
                    .insert(flight.window.clone(), repo.to_string());
            }
        }
    }

    pub fn resolve_orchestrator(
        &self,
        pane_id: &str,
        window_name: &str,
        foreman_loop: Option<&str>,
        orchestrator_base: &str,
    ) -> Origin {
        if let Some(loop_id) = foreman_loop
            && let Some(repo) = self.by_loop_id.get(loop_id)
        {
            return Origin::Foreman {
                repo: Some(repo.clone()),
            };
        }
        if let Some(repo) = self.by_in_flight_pane.get(pane_id) {
            return Origin::Foreman {
                repo: Some(repo.clone()),
            };
        }
        if let Some(repo) = self.by_in_flight_window.get(window_name) {
            return Origin::Foreman {
                repo: Some(repo.clone()),
            };
        }
        if is_foreman_window(window_name, orchestrator_base) {
            return Origin::Foreman { repo: None };
        }
        Origin::Manual
    }

    pub fn resolve_worker(
        &self,
        agent: &AgentPane,
        parent_origins: &HashMap<String, Origin>,
        orchestrator_base: &str,
    ) -> Origin {
        let Some(parent) = agent.parent.as_ref() else {
            return Origin::Manual;
        };
        if let Some(origin) = parent_origins.get(&parent.id) {
            return origin.clone();
        }
        if let Some(repo) = self.by_orchestrator_id.get(&parent.id) {
            return Origin::Foreman {
                repo: Some(repo.clone()),
            };
        }
        if is_foreman_window(&parent.name, orchestrator_base) {
            return Origin::Foreman { repo: None };
        }
        Origin::Manual
    }
}

pub fn is_foreman_window(window_name: &str, orchestrator_base: &str) -> bool {
    let prefix = format!("{orchestrator_base}-foreman-");
    window_name.starts_with(&prefix)
}

fn repo_display_name(repo: &Path) -> String {
    repo.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| repo.to_string_lossy().into_owned())
}

#[derive(Debug, Clone, Default)]
pub struct RunsIndex {
    by_worktree: HashMap<PathBuf, (u64, RunRoleModel)>,
    by_repo_handle: HashMap<(PathBuf, String), (u64, RunRoleModel)>,
    by_handle: HashMap<String, (u64, RunRoleModel)>,
    open_runs: HashMap<PathBuf, (u64, String)>,
}

pub type RunRoleModel = (Option<String>, Option<String>, Option<String>);

impl RunsIndex {
    pub fn from_records(records: &[RunRecord]) -> Self {
        let mut index = Self::default();
        for record in records {
            if record.ended_at.is_none() {
                let open = index
                    .open_runs
                    .entry(canonical_or_raw(&record.worktree_path))
                    .or_default();
                if record.started_at >= open.0 {
                    *open = (record.started_at, record.id.clone());
                }
            }
            let role = non_empty(record.agent.as_deref());
            let model = normalize_model_value(record.model.as_deref());
            if role.is_none() && model.is_none() {
                continue;
            }
            let effort = non_empty(record.effort.as_deref());
            let entry = (record.started_at, (role, model, effort));
            let wt = canonical_or_raw(&record.worktree_path);
            insert_if_newer(&mut index.by_worktree, wt, entry.clone());
            if let Some(handle) = non_empty(record.handle.as_deref()) {
                if let Some(repo) = record.repo.as_ref() {
                    let repo_key = canonical_or_raw(repo);
                    insert_if_newer(
                        &mut index.by_repo_handle,
                        (repo_key, handle.clone()),
                        entry.clone(),
                    );
                }
                insert_if_newer(&mut index.by_handle, handle, entry);
            }
        }
        index
    }

    pub fn started_at(&self, worktree_path: &Path) -> Option<u64> {
        let key = canonical_or_raw(worktree_path);
        self.open_runs.get(&key).map(|(started, _)| *started)
    }

    pub fn open_run(&self, worktree_path: &Path) -> Option<&str> {
        let key = canonical_or_raw(worktree_path);
        self.open_runs.get(&key).map(|(_, id)| id.as_str())
    }

    pub fn lookup(
        &self,
        worktree_path: &Path,
        repo_path: Option<&Path>,
        handle: &str,
        is_orchestrator: bool,
    ) -> Option<&RunRoleModel> {
        if is_orchestrator {
            if let Some(repo) = repo_path {
                let key = (canonical_or_raw(repo), handle.to_string());
                if let Some((_, meta)) = self.by_repo_handle.get(&key) {
                    return Some(meta);
                }
            }
            return self.by_handle.get(handle).map(|(_, meta)| meta);
        }
        let wt = canonical_or_raw(worktree_path);
        if let Some((_, meta)) = self.by_worktree.get(&wt) {
            return Some(meta);
        }
        self.by_handle.get(handle).map(|(_, meta)| meta)
    }
}

fn insert_if_newer<K: Eq + std::hash::Hash>(
    map: &mut HashMap<K, (u64, RunRoleModel)>,
    key: K,
    candidate: (u64, RunRoleModel),
) {
    let replace = match map.get(&key) {
        Some((existing_ts, _)) => candidate.0 >= *existing_ts,
        None => true,
    };
    if replace {
        map.insert(key, candidate);
    }
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[derive(Debug, Default)]
pub struct CachedRunsIndex {
    stamp: Option<Option<(u64, Option<SystemTime>)>>,
    index: RunsIndex,
    history: RunHistory,
    error: Option<String>,
    #[cfg(test)]
    pinned: bool,
}

impl CachedRunsIndex {
    pub fn refresh(&mut self, store: &crate::costs::RunLedger) -> &RunsIndex {
        #[cfg(test)]
        if self.pinned {
            return &self.index;
        }
        let path = store.runs_path();
        let next_stamp = Some(
            std::fs::metadata(&path)
                .ok()
                .map(|meta| (meta.len(), meta.modified().ok())),
        );
        if next_stamp != self.stamp {
            self.stamp = next_stamp;
            let (records, error) = match store.load() {
                Ok(records) => (records, None),
                Err(error) => (Vec::new(), Some(load_reason(&error))),
            };
            self.index = RunsIndex::from_records(&records);
            self.history = RunHistory::from_records(&records);
            self.error = error;
        }
        &self.index
    }

    pub fn index(&self) -> &RunsIndex {
        &self.index
    }

    pub fn history(&self) -> &RunHistory {
        &self.history
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn invalidate(&mut self) {
        self.stamp = None;
    }

    #[cfg(test)]
    pub fn fake(records: &[RunRecord], error: Option<&str>) -> Self {
        Self {
            stamp: None,
            index: RunsIndex::from_records(records),
            history: RunHistory::from_records(records),
            error: error.map(str::to_string),
            pinned: true,
        }
    }
}

fn load_reason(error: &anyhow::Error) -> String {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>())
        .map(|cause| cause.kind().to_string())
        .unwrap_or_else(|| error.root_cause().to_string())
}

pub fn describe(
    mux: &dyn crate::multiplexer::Multiplexer,
    agent: &AgentPane,
    is_orchestrator: bool,
    orch_meta: Option<&OrchestratorStateMeta>,
    runs_index: Option<&RunsIndex>,
    repo_path: Option<&Path>,
) -> RunRoleModel {
    let explicit_role = mux.pane_role(&agent.pane_id);
    let explicit_model = mux.pane_model(&agent.pane_id);
    let run_meta = runs_index.and_then(|idx| {
        idx.lookup(
            &agent.path,
            if is_orchestrator { repo_path } else { None },
            &agent.window_name,
            is_orchestrator,
        )
    });
    let inputs = RoleModelInputs {
        is_orchestrator,
        explicit_role: explicit_role.as_deref(),
        explicit_model: explicit_model.as_deref(),
        orchestrator_meta: if is_orchestrator { orch_meta } else { None },
        run_meta,
        label: agent.label.as_deref(),
        agent_command: None,
    };
    let effort = resolve_effort(&inputs);
    let (role, model) = resolve_role_model(inputs);
    (role, model, effort)
}

pub struct RoleModelInputs<'a> {
    pub is_orchestrator: bool,
    pub explicit_role: Option<&'a str>,
    pub explicit_model: Option<&'a str>,
    pub orchestrator_meta: Option<&'a OrchestratorStateMeta>,
    pub run_meta: Option<&'a RunRoleModel>,
    pub label: Option<&'a str>,
    pub agent_command: Option<&'a str>,
}

pub fn resolve_role_model(inputs: RoleModelInputs<'_>) -> (Option<String>, Option<String>) {
    let parsed = resolve_run_meta(
        inputs.agent_command,
        inputs.label,
        &RunMetaOverrides::default(),
    );
    let label_model = inputs
        .label
        .and_then(|label| label.split_once('·').map(|(_, right)| right.trim()))
        .and_then(|right| parse_label_model_effort(right).0);

    let role = non_empty(inputs.explicit_role)
        .or_else(|| inputs.is_orchestrator.then(|| "orchestrator".to_string()))
        .or_else(|| inputs.run_meta.and_then(|(r, _, _)| r.clone()))
        .or(parsed.agent);

    let raw_model = non_empty(inputs.explicit_model)
        .or_else(|| {
            inputs
                .is_orchestrator
                .then(|| {
                    inputs
                        .orchestrator_meta
                        .and_then(|meta| non_empty(Some(meta.model.as_str())))
                })
                .flatten()
        })
        .or_else(|| inputs.run_meta.and_then(|(_, m, _)| m.clone()))
        .or(parsed.model)
        .or(label_model);

    let model = raw_model.and_then(|m| {
        if inputs.is_orchestrator {
            strip_harness_prefix(&m)
        } else {
            normalize_model_value(Some(m.as_str()))
        }
    });

    (role, model)
}

pub fn resolve_effort(inputs: &RoleModelInputs<'_>) -> Option<String> {
    let suffix = |raw: Option<&str>| raw.and_then(|raw| parse_label_model_effort(raw).1);
    suffix(inputs.explicit_model)
        .or_else(|| {
            inputs
                .orchestrator_meta
                .and_then(|meta| non_empty(meta.effort.as_deref()))
        })
        .or_else(|| inputs.run_meta.and_then(|(_, _, effort)| effort.clone()))
        .or_else(|| {
            suffix(
                inputs
                    .label
                    .and_then(|label| label.split_once('·').map(|l| l.1)),
            )
        })
}

fn strip_harness_prefix(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((prefix, rest)) = trimmed.split_once('/')
        && normalize_harness(prefix).is_some()
    {
        return normalize_model_value(Some(rest));
    }
    normalize_model_value(Some(trimmed))
}

fn normalize_model_value(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (model, _effort) = parse_label_model_effort(trimmed);
    model
}

fn non_empty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::foreman_store::{Breaker, ConfigSnapshot, InFlight, Record, State};
    use crate::multiplexer::OrchestratorRef;

    fn sample_record(loop_id: &str, repo: &str, in_flight: Vec<InFlight>) -> Record {
        Record {
            v: 1,
            loop_id: loop_id.to_string(),
            repo: PathBuf::from(repo),
            objective: "ship".to_string(),
            config: ConfigSnapshot {
                cycle_interval_secs: 60,
                boundary_poll_secs: 5,
                max_orchestrators: Some(2),
            },
            cycle: 1,
            state: State::Running,
            paused_at: None,
            started_at: "2026-12-22T00:00:00Z".to_string(),
            updated_at: "2026-12-22T00:00:00Z".to_string(),
            last_decision: None,
            window: None,
            policy_state: serde_json::Map::new(),
            attempts: std::collections::BTreeMap::new(),
            parked: Vec::new(),
            in_flight,
            breaker: Breaker::default(),
            paused_until: None,
            logged_window_opening: None,
            policy_errors: 0,
        }
    }

    fn worker(pane_id: &str, parent: Option<OrchestratorRef>) -> AgentPane {
        AgentPane {
            name: None,
            session: "proj".to_string(),
            window_name: "feat-1".to_string(),
            pane_id: pane_id.to_string(),
            window_id: String::new(),
            window_index: None,
            path: PathBuf::from("/tmp/proj"),
            pane_title: None,
            status: None,
            status_ts: None,
            activity_ts: None,
            updated_ts: Some(0),
            window_cmd: None,
            agent_command: None,
            agent_kind: None,
            label: None,
            codemaxxing: false,
            prompt: None,
            waiting_reason: None,
            parent,
            remote: None,
        }
    }

    fn run_record(
        worktree: &str,
        handle: Option<&str>,
        agent: Option<&str>,
        model: Option<&str>,
        started_at: u64,
    ) -> RunRecord {
        RunRecord {
            id: format!("r-{started_at}"),
            parent_run_id: None,
            project: "workmux".to_string(),
            repo: Some(PathBuf::from("/repos/workmux")),
            worktree_path: PathBuf::from(worktree),
            branch: "feat/168".to_string(),
            handle: handle.map(ToOwned::to_owned),
            label: None,
            agent_command: None,
            harness: None,
            model: model.map(ToOwned::to_owned),
            effort: None,
            agent: agent.map(ToOwned::to_owned),
            workmux_version: None,
            started_at,
            ended_at: None,
            last_status: None,
            spawned_by: None,
            bot: None,
            title: None,
            end_source: None,
            usage: None,
        }
    }

    #[test]
    fn foreman_index_links_loop_in_flight_legacy_and_manual() {
        let records = vec![
            sample_record(
                "loop-a",
                "/repos/alpha",
                vec![InFlight {
                    item: "#1".to_string(),
                    window: "orchestrator-foreman-1".to_string(),
                    pane_id: "%10".to_string(),
                    orchestrator_id: Some("orch-10".to_string()),
                    ..InFlight::default()
                }],
            ),
            sample_record(
                "loop-b",
                "/repos/beta",
                vec![InFlight {
                    item: "#2".to_string(),
                    window: "orchestrator-foreman-2".to_string(),
                    pane_id: "%20".to_string(),
                    orchestrator_id: Some("orch-20".to_string()),
                    ..InFlight::default()
                }],
            ),
        ];
        let index = ForemanIndex::from_records(&records);

        assert_eq!(
            index.resolve_orchestrator("%99", "custom", Some("loop-a"), "orchestrator"),
            Origin::Foreman {
                repo: Some("alpha".to_string())
            }
        );
        assert_eq!(
            index.resolve_orchestrator("%20", "other", None, "orchestrator"),
            Origin::Foreman {
                repo: Some("beta".to_string())
            }
        );
        assert_eq!(
            index.resolve_orchestrator("%99", "orchestrator-foreman-2", None, "orchestrator"),
            Origin::Foreman {
                repo: Some("beta".to_string())
            }
        );
        assert_eq!(
            index.resolve_orchestrator("%99", "orchestrator-foreman-99", None, "orchestrator"),
            Origin::Foreman { repo: None }
        );
        assert_eq!(
            index.resolve_orchestrator("%99", "orchestrator", None, "orchestrator"),
            Origin::Manual
        );
    }

    #[test]
    fn the_newest_open_run_of_a_worktree_is_the_running_one() {
        let mut ended = run_record("/wt/a", None, None, None, 30);
        ended.ended_at = Some(40);
        let index = RunsIndex::from_records(&[
            run_record("/wt/a", None, None, None, 20),
            run_record("/wt/a", None, None, None, 10),
            ended,
        ]);

        assert_eq!(index.started_at(Path::new("/wt/a")), Some(20));
        assert_eq!(index.open_run(Path::new("/wt/a")), Some("r-20"));
        assert_eq!(index.started_at(Path::new("/wt/b")), None);
    }

    #[test]
    fn a_ledger_that_cannot_be_read_is_an_error_until_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::costs::RunLedger::at(dir.path().to_path_buf());
        let mut cache = CachedRunsIndex::default();
        cache.refresh(&store);
        assert_eq!(cache.error(), None);

        std::fs::create_dir(store.runs_path()).unwrap();
        cache.refresh(&store);
        assert!(cache.error().is_some());

        std::fs::remove_dir(store.runs_path()).unwrap();
        cache.invalidate();
        cache.refresh(&store);
        assert_eq!(cache.error(), None);
    }

    #[test]
    fn worker_inherits_origin_from_live_and_orphan_parents() {
        let records = vec![sample_record(
            "loop-a",
            "/repos/workmux",
            vec![InFlight {
                item: "#168".to_string(),
                window: "orchestrator-foreman-1".to_string(),
                pane_id: "%10".to_string(),
                orchestrator_id: Some("orch-orphan".to_string()),
                ..InFlight::default()
            }],
        )];
        let index = ForemanIndex::from_records(&records);
        let mut parent_origins = HashMap::new();
        parent_origins.insert(
            "orch-live".to_string(),
            Origin::Foreman {
                repo: Some("alpha".to_string()),
            },
        );

        let live_child = worker(
            "%1",
            Some(OrchestratorRef {
                id: "orch-live".to_string(),
                name: "orchestrator".to_string(),
            }),
        );
        assert_eq!(
            index.resolve_worker(&live_child, &parent_origins, "orchestrator"),
            Origin::Foreman {
                repo: Some("alpha".to_string())
            }
        );

        let orphan_child = worker(
            "%2",
            Some(OrchestratorRef {
                id: "orch-orphan".to_string(),
                name: "orchestrator-foreman-1".to_string(),
            }),
        );
        assert_eq!(
            index.resolve_worker(&orphan_child, &parent_origins, "orchestrator"),
            Origin::Foreman {
                repo: Some("workmux".to_string())
            }
        );

        let legacy_orphan = worker(
            "%3",
            Some(OrchestratorRef {
                id: "orch-gone".to_string(),
                name: "orchestrator-foreman-7".to_string(),
            }),
        );
        assert_eq!(
            index.resolve_worker(&legacy_orphan, &parent_origins, "orchestrator"),
            Origin::Foreman { repo: None }
        );

        let manual = worker("%4", None);
        assert_eq!(
            index.resolve_worker(&manual, &parent_origins, "orchestrator"),
            Origin::Manual
        );
    }

    #[test]
    fn resolve_role_model_covers_all_harnesses_and_precedence() {
        let (role, model) = resolve_role_model(RoleModelInputs {
            is_orchestrator: false,
            explicit_role: Some("reviewer"),
            explicit_model: Some("opus"),
            orchestrator_meta: None,
            run_meta: Some(&(
                Some("developer".to_string()),
                Some("sonnet".to_string()),
                None,
            )),
            label: Some("planner · haiku/low"),
            agent_command: None,
        });
        assert_eq!(role.as_deref(), Some("reviewer"));
        assert_eq!(model.as_deref(), Some("opus"));

        let orch_meta = OrchestratorStateMeta {
            harness: "agy".to_string(),
            model: "gemini-helium-high".to_string(),
            effort: None,
            window_name: "orchestrator-foreman-11".to_string(),
            codemaxxing: false,
            foreman_loop: None,
        };
        let (role, model) = resolve_role_model(RoleModelInputs {
            is_orchestrator: true,
            explicit_role: None,
            explicit_model: None,
            orchestrator_meta: Some(&orch_meta),
            run_meta: None,
            label: Some("orchestrator-foreman-11 · agy/gemini-helium-high"),
            agent_command: None,
        });
        assert_eq!(role.as_deref(), Some("orchestrator"));
        assert_eq!(model.as_deref(), Some("gemini-helium-high"));

        let (role, model) = resolve_role_model(RoleModelInputs {
            is_orchestrator: true,
            explicit_role: None,
            explicit_model: None,
            orchestrator_meta: None,
            run_meta: None,
            label: Some("orchestrator-foreman-11 · agy/gemini-4-neon-high"),
            agent_command: None,
        });
        assert_eq!(role.as_deref(), Some("orchestrator"));
        assert_eq!(model.as_deref(), Some("gemini-4-neon-high"));

        let runs = RunsIndex::from_records(&[
            run_record(
                "/wt/agy",
                None,
                Some("developer"),
                Some("gemini-helium-medium"),
                10,
            ),
            run_record("/wt/cc", None, Some("developer"), Some("sonnet/medium"), 10),
            run_record("/wt/cp", None, Some("reviewer"), Some("auto"), 10),
            run_record(
                "/wt/oc",
                None,
                Some("planner"),
                Some("zai-coding-plan/glm-5.4"),
                10,
            ),
        ]);
        for (path, expected_role, expected_model) in [
            ("/wt/agy", "developer", "gemini-helium-medium"),
            ("/wt/cc", "developer", "sonnet"),
            ("/wt/cp", "reviewer", "auto"),
            ("/wt/oc", "planner", "zai-coding-plan/glm-5.4"),
        ] {
            let run_meta = runs.lookup(Path::new(path), None, "", false);
            let (role, model) = resolve_role_model(RoleModelInputs {
                is_orchestrator: false,
                explicit_role: None,
                explicit_model: None,
                orchestrator_meta: None,
                run_meta,
                label: None,
                agent_command: None,
            });
            assert_eq!(role.as_deref(), Some(expected_role));
            assert_eq!(model.as_deref(), Some(expected_model));
        }

        let (role, model) = resolve_role_model(RoleModelInputs {
            is_orchestrator: false,
            explicit_role: None,
            explicit_model: None,
            orchestrator_meta: None,
            run_meta: None,
            label: None,
            agent_command: None,
        });
        assert_eq!(role, None);
        assert_eq!(model, None);
    }
}
