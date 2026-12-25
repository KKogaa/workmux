use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::command::dashboard::orchestrator_picker::effort_choices;
use crate::command::orchestrator::{
    OrchestratorLaunchOutcome, OrchestratorSelection, find_running_orchestrators, next_window_name,
    resolve_selection, running_orchestrators, start_orchestrator_in_session,
};
use crate::config::Config;
use crate::multiplexer::{AgentPane, Multiplexer};

const ID_HEX_LEN: usize = 16;

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct RunningView {
    pub pane_id: String,
    pub window_name: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub id: String,
    pub session: String,
    pub dir: PathBuf,
    pub label: String,
    pub codemaxxing: bool,
    pub orchestrators: Vec<RunningView>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct HarnessView {
    pub name: String,
    pub models: Vec<String>,
    pub efforts: Vec<String>,
    pub default_model: String,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct StartOptions {
    pub places: Vec<Place>,
    pub harnesses: Vec<HarnessView>,
    pub default_harness: String,
    pub default_effort: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct StartRequest {
    pub place: String,
    pub harness: String,
    pub model: String,
    pub effort: Option<String>,
    #[serde(default)]
    pub codemaxxing: Option<bool>,
    #[serde(default)]
    pub new: bool,
}

#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Started {
    pub pane_id: String,
    pub window_name: String,
    pub started: bool,
}

pub enum StartError {
    Invalid(String),
    Failed(anyhow::Error),
}

fn invalid<T>(message: impl Into<String>) -> Result<T, StartError> {
    Err(StartError::Invalid(message.into()))
}

fn place_id(session: &str, dir: &Path) -> String {
    let digest = Sha256::digest(format!("{session}\0{}", dir.display()));
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    hex[..ID_HEX_LEN].to_string()
}

fn main_root(path: &Path) -> PathBuf {
    crate::git::get_main_worktree_root_in(Some(path)).unwrap_or_else(|_| path.to_path_buf())
}

fn label(session: &str, dir: &Path) -> String {
    let name = dir.file_name().map_or_else(
        || dir.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    format!("{session} · {name}")
}

pub fn collect_places(
    mux: &dyn Multiplexer,
    config: &Config,
    agents: &[AgentPane],
    foremen: &[(PathBuf, Option<String>)],
) -> Result<Vec<Place>> {
    let live = mux.get_all_live_pane_info()?;
    let sessions: HashSet<&str> = live
        .values()
        .filter_map(|info| info.session.as_deref())
        .collect();
    let base = config.orchestrator.window_name();
    let mut recency: BTreeMap<(String, PathBuf), u64> = BTreeMap::new();
    let mut roots: HashMap<&Path, PathBuf> = HashMap::new();

    for agent in agents
        .iter()
        .filter(|agent| agent.remote.is_none() && sessions.contains(agent.session.as_str()))
    {
        let root = roots
            .entry(agent.path.as_path())
            .or_insert_with(|| main_root(&agent.path))
            .clone();
        let seen = recency.entry((agent.session.clone(), root)).or_default();
        *seen = (*seen).max(agent.activity_ts().unwrap_or(0));
    }
    let running = sessions.iter().flat_map(|session| {
        running_orchestrators(&live, base, Some(session))
            .into_iter()
            .map(move |orchestrator| (session.to_string(), orchestrator.dir))
    });
    for key in running {
        recency.entry(key).or_default();
    }
    for (repo, session) in foremen {
        if let Some(session) = session.as_ref().filter(|s| sessions.contains(s.as_str())) {
            recency.entry((session.clone(), repo.clone())).or_default();
        }
    }

    let mut places: Vec<(u64, Place)> = recency
        .into_iter()
        .filter(|((_, dir), _)| dir.is_dir())
        .map(|((session, dir), seen)| {
            let orchestrators = running_orchestrators(&live, base, Some(&session))
                .into_iter()
                .filter(|running| running.dir == dir)
                .map(|running| RunningView {
                    pane_id: running.pane_id,
                    window_name: running.window_name,
                })
                .collect();
            let place = Place {
                id: place_id(&session, &dir),
                label: label(&session, &dir),
                codemaxxing: crate::codemaxxing::orchestrator_default(mux, &dir),
                session,
                dir,
                orchestrators,
            };
            (seen, place)
        })
        .collect();
    places.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(&b.1.label)));
    Ok(places.into_iter().map(|(_, place)| place).collect())
}

fn harness_views(config: &Config) -> Vec<HarnessView> {
    let orchestrator = &config.orchestrator;
    let efforts = effort_choices(orchestrator.default_effort());
    orchestrator
        .resolved_harnesses()
        .into_iter()
        .filter(|(_, harness)| !harness.models.is_empty())
        .map(|(name, harness)| {
            let configured = (name == orchestrator.default_harness())
                .then(|| orchestrator.explicit_default_model())
                .flatten()
                .filter(|model| harness.models.iter().any(|m| m == model));
            HarnessView {
                default_model: configured.map_or_else(|| harness.models[0].clone(), str::to_string),
                efforts: if harness.effort_flag.is_some() {
                    efforts.clone()
                } else {
                    Vec::new()
                },
                models: harness.models,
                name,
            }
        })
        .collect()
}

pub fn options(config: &Config, places: Vec<Place>) -> StartOptions {
    let harnesses = harness_views(config);
    let configured = config.orchestrator.default_harness();
    let default_harness = harnesses
        .iter()
        .find(|harness| harness.name == configured)
        .or_else(|| harnesses.first())
        .map_or_else(String::new, |harness| harness.name.clone());
    StartOptions {
        places,
        harnesses,
        default_harness,
        default_effort: config.orchestrator.default_effort().to_string(),
    }
}

fn validate(config: &Config, request: &StartRequest) -> Result<OrchestratorSelection, StartError> {
    let harnesses = harness_views(config);
    let Some(harness) = harnesses.iter().find(|h| h.name == request.harness) else {
        return invalid(format!("unknown harness '{}'", request.harness));
    };
    if !harness.models.contains(&request.model) {
        return invalid(format!(
            "model '{}' is not configured for {}",
            request.model, harness.name
        ));
    }
    if let Some(effort) = &request.effort
        && !harness.efforts.contains(effort)
    {
        return invalid(format!(
            "effort '{effort}' is not offered for {}",
            harness.name
        ));
    }
    resolve_selection(
        &config.orchestrator,
        Some(&request.harness),
        Some(&request.model),
        request.effort.as_deref(),
    )
    .map(|(selection, _)| selection)
    .map_err(StartError::Failed)
}

pub fn start(
    mux: &dyn Multiplexer,
    config: &Config,
    places: &[Place],
    request: &StartRequest,
) -> Result<Started, StartError> {
    let mut selection = validate(config, request)?;
    let Some(place) = places.iter().find(|place| place.id == request.place) else {
        return invalid("unknown place");
    };
    if !request.new
        && let Some(running) = place.orchestrators.last()
    {
        if request.codemaxxing == Some(true) {
            return invalid("codemaxxing applies only to a new orchestrator");
        }
        return Ok(Started {
            pane_id: running.pane_id.clone(),
            window_name: running.window_name.clone(),
            started: false,
        });
    }

    selection.codemaxxing = request.codemaxxing.unwrap_or(place.codemaxxing);
    let base = config.orchestrator.window_name();
    let running =
        find_running_orchestrators(mux, base, Some(&place.session)).map_err(StartError::Failed)?;
    let launched = start_orchestrator_in_session(
        mux,
        config,
        &selection,
        &next_window_name(&running, base),
        &place.dir,
        &place.session,
    )
    .map_err(StartError::Failed)?;
    let OrchestratorLaunchOutcome::Started {
        pane_id,
        window_name,
        ..
    } = launched;
    Ok(Started {
        pane_id,
        window_name,
        started: true,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::*;
    use crate::config::OrchestratorHarnessConfig;
    use crate::test_support::{is_isolated_child, run_isolated_test};

    fn config() -> Config {
        let mut config = Config::default();
        config.orchestrator.harnesses.insert(
            "fake".to_string(),
            OrchestratorHarnessConfig {
                command: "fakeagent".to_string(),
                model_flag: "--model".to_string(),
                effort_flag: Some("--effort".to_string()),
                models: vec!["m1".to_string(), "m2".to_string()],
                ..Default::default()
            },
        );
        config.orchestrator.harnesses.insert(
            "plain".to_string(),
            OrchestratorHarnessConfig {
                command: "true".to_string(),
                model_flag: "--model".to_string(),
                models: vec!["p1".to_string()],
                ..Default::default()
            },
        );
        config
    }

    fn request(harness: &str, model: &str, effort: Option<&str>) -> StartRequest {
        StartRequest {
            place: "p".to_string(),
            harness: harness.to_string(),
            model: model.to_string(),
            effort: effort.map(str::to_string),
            codemaxxing: None,
            new: false,
        }
    }

    fn refused(request: &StartRequest) -> bool {
        matches!(validate(&config(), request), Err(StartError::Invalid(_)))
    }

    #[test]
    fn only_configured_choices_are_accepted() {
        let ok = validate(&config(), &request("fake", "m2", Some("low")));
        assert!(matches!(&ok, Ok(s) if s.model == "m2" && s.effort.as_deref() == Some("low")));
        assert!(refused(&request("nope", "m1", None)));
        assert!(refused(&request("fake", "free-text", None)));
        assert!(refused(&request("fake", "p1", None)));
        assert!(refused(&request("fake", "m1", Some("extreme"))));
        assert!(refused(&request("plain", "p1", Some("high"))));
    }

    #[test]
    fn a_harness_without_an_effort_flag_offers_no_efforts() {
        let options = options(&config(), Vec::new());
        let by_name = |name: &str| options.harnesses.iter().find(|h| h.name == name).unwrap();

        assert!(by_name("plain").efforts.is_empty());
        assert_eq!(by_name("fake").efforts, ["low", "medium", "high"]);
        assert_eq!(by_name("fake").default_model, "m1");
        assert_eq!(options.default_harness, "claude");
    }

    #[test]
    fn the_configured_defaults_are_the_ones_offered() {
        let mut config = config();
        config.orchestrator.default.harness = Some("fake".to_string());
        config.orchestrator.default.model = Some("m2".to_string());
        config.orchestrator.default.effort = Some("max".to_string());

        let options = options(&config, Vec::new());
        let fake = options.harnesses.iter().find(|h| h.name == "fake").unwrap();

        assert_eq!(options.default_harness, "fake");
        assert_eq!(fake.default_model, "m2");
        assert_eq!(options.default_effort, "max");
        assert!(fake.efforts.contains(&"max".to_string()));
    }

    #[test]
    fn a_place_has_a_stable_id_per_session_and_directory() {
        let dir = Path::new("/code/app");

        assert_eq!(place_id("main", dir), place_id("main", dir));
        assert_ne!(place_id("main", dir), place_id("other", dir));
        assert_ne!(
            place_id("main", dir),
            place_id("main", Path::new("/code/api"))
        );
        assert_eq!(place_id("main", dir).len(), ID_HEX_LEN);
    }

    const TEST: &str =
        "web::start::tests::starts_in_the_named_session_and_leaves_nothing_on_failure";

    fn tmux(socket: &Path, args: &[&str]) -> String {
        let output = Command::new("tmux")
            .env_remove("TMUX")
            .arg("-S")
            .arg(socket)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn agent(session: &str, path: &Path, ts: u64) -> AgentPane {
        serde_json::from_value(serde_json::json!({
            "session": session,
            "window_name": "wm-feature",
            "pane_id": "%900",
            "path": path,
            "status": "working",
            "status_ts": ts,
        }))
        .unwrap()
    }

    #[test]
    fn starts_in_the_named_session_and_leaves_nothing_on_failure() {
        let home = if is_isolated_child(TEST) {
            println!("{}", crate::test_support::ISOLATED_TEST_CANARY);
            std::env::current_dir().unwrap()
        } else {
            if Command::new("tmux").arg("-V").output().is_err() {
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path();
            let bin = home.join("bin");
            fs::create_dir(&bin).unwrap();
            fs::write(home.join(".zshrc"), "").unwrap();
            let fake = bin.join("fakeagent");
            fs::write(&fake, "#!/bin/sh\nexec sleep 20\n").unwrap();
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
            let original = std::env::var_os("PATH").unwrap_or_default();
            let path =
                std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&original)))
                    .unwrap();
            run_isolated_test(
                TEST,
                home,
                &[
                    ("PATH", Path::new(&path)),
                    ("HOME", home),
                    ("XDG_CONFIG_HOME", &home.join("config")),
                    ("XDG_STATE_HOME", &home.join("state")),
                    ("TMUX", Path::new("")),
                    ("TMUX_PANE", Path::new("")),
                ],
            );
            return;
        };
        let socket = home.join("tmux.sock");
        let repo = home.join("app");
        fs::create_dir(&repo).unwrap();
        tmux(
            &socket,
            &[
                "new-session",
                "-d",
                "-s",
                "main",
                "-c",
                home.to_str().unwrap(),
                "sleep 20",
            ],
        );
        let mux = crate::multiplexer::TmuxBackend::for_socket(socket.to_str().unwrap());
        let config = config();
        let places = |agents: &[AgentPane]| collect_places(&mux, &config, agents, &[]).unwrap();
        let windows = || tmux(&socket, &["list-windows", "-a", "-F", "#{window_name}"]);

        let known = places(&[agent("main", &repo, 10), agent("gone", &repo, 10)]);
        assert_eq!(known.len(), 1);
        assert_eq!((known[0].session.as_str(), &known[0].dir), ("main", &repo));
        assert!(known[0].orchestrators.is_empty());

        let other = home.join("api");
        fs::create_dir(&other).unwrap();
        let ordered = places(&[agent("main", &repo, 10), agent("main", &other, 20)]);
        assert_eq!(
            ordered.iter().map(|p| p.dir.clone()).collect::<Vec<_>>(),
            [other, repo.clone()]
        );

        let mut ask = request("fake", "m1", Some("low"));
        ask.place = known[0].id.clone();
        ask.codemaxxing = Some(true);
        let first = start(&mux, &config, &known, &ask).ok().unwrap();
        assert!(first.started);
        assert_eq!(first.window_name, "orchestrator");
        assert!(windows().lines().any(|name| name == "orchestrator"));
        let marked = tmux(
            &socket,
            &[
                "show-options",
                "-w",
                "-t",
                &first.pane_id,
                "@workmux_orchestrator",
            ],
        );
        assert!(marked.contains("@workmux_orchestrator"), "{marked}");
        let label = tmux(
            &socket,
            &["show-options", "-w", "-t", &first.pane_id, "@workmux_label"],
        );
        assert!(label.contains("m1"), "{label}");

        let running = || places(&[agent("main", &repo, 10)]);
        let now = (0..50)
            .map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                running()
            })
            .find(|found| !found[0].orchestrators.is_empty())
            .expect("the orchestrator's command is running");
        assert_eq!(now[0].orchestrators.len(), 1);
        ask.place = now[0].id.clone();
        ask.codemaxxing = None;
        let opened = start(&mux, &config, &now, &ask).ok().unwrap();
        assert!(!opened.started);
        assert_eq!(opened.pane_id, first.pane_id);
        ask.codemaxxing = Some(true);
        assert!(matches!(
            start(&mux, &config, &now, &ask),
            Err(StartError::Invalid(_))
        ));

        ask.codemaxxing = None;
        ask.new = true;
        let second = start(&mux, &config, &now, &ask).ok().unwrap();
        assert_eq!(
            (second.started, second.window_name.as_str()),
            (true, "orchestrator-2")
        );

        let is_on = |pane: &str| {
            let option = "@workmux_orchestrator_codemaxxing";
            tmux(&socket, &["show-options", "-w", "-t", pane, option]).contains(option)
        };
        assert!(is_on(&first.pane_id));
        assert!(!now[0].codemaxxing);
        assert!(!is_on(&second.pane_id));

        let global = home.join("config/workmux");
        fs::create_dir_all(&global).unwrap();
        fs::write(global.join("config.yaml"), "codemaxxing: true\n").unwrap();
        let project_on = running();
        assert!(project_on[0].codemaxxing);
        let mut start_with = |codemaxxing| {
            ask.codemaxxing = codemaxxing;
            is_on(
                &start(&mux, &config, &project_on, &ask)
                    .ok()
                    .unwrap()
                    .pane_id,
            )
        };
        assert!(start_with(None));
        assert!(!start_with(Some(false)));

        let before = windows();
        let stale = Place {
            id: "gone".to_string(),
            session: "vanished".to_string(),
            dir: repo.clone(),
            label: String::new(),
            codemaxxing: false,
            orchestrators: Vec::new(),
        };
        ask.place = stale.id.clone();
        assert!(matches!(
            start(&mux, &config, &[stale], &ask),
            Err(StartError::Failed(_))
        ));
        ask.place = "not-offered".to_string();
        assert!(matches!(
            start(&mux, &config, &now, &ask),
            Err(StartError::Invalid(_))
        ));
        assert_eq!(windows(), before);
    }
}
