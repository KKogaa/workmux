use std::fs;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use nix::fcntl::{Flock, FlockArg};

use crate::command::orchestrator::{build_command, is_command_on_path, resolve_selection};
use crate::config::{Config, OrchestratorHarnessConfig};
use crate::multiplexer::agent::{AgentProfile, PROFILES, resolve_profile_with_type};
use crate::multiplexer::{
    ChatPane, CreateSessionParams, CreateWindowInSessionParams, Multiplexer, create_backend,
    detect_backend,
};
use crate::state::{PaneKey, StateStore};

pub const CHAT_SESSION: &str = "workmux-chat";
const CHAT_WINDOW: &str = "chat";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatOutcome {
    Started,
    Found,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chat {
    pub pane_id: String,
    pub session_id: Option<String>,
    pub outcome: ChatOutcome,
}

pub fn is_chat_window(session: Option<&str>, window: Option<&str>) -> bool {
    session == Some(CHAT_SESSION) && window == Some(CHAT_WINDOW)
}

struct Launch {
    command: String,
    session_id: Option<String>,
}

pub fn run() -> Result<()> {
    let config = Config::load(None)?;
    let mux = create_backend(detect_backend());
    let chat = ensure(mux.as_ref(), &config)?;
    let verb = match chat.outcome {
        ChatOutcome::Started => "Started the chat",
        ChatOutcome::Found => "The chat is already running",
    };
    println!(
        "{verb} in tmux session {CHAT_SESSION} (pane {}, session id {})",
        chat.pane_id,
        chat.session_id.as_deref().unwrap_or("not known yet")
    );
    Ok(())
}

pub fn ensure(mux: &dyn Multiplexer, config: &Config) -> Result<Chat> {
    if mux.name() != "tmux" {
        bail!("workmux chat needs tmux, but this is {}", mux.name());
    }
    if !is_command_on_path("tmux") {
        bail!("workmux chat needs tmux, which is not installed (not found on PATH)");
    }
    let home = home::home_dir().context("Could not determine home directory")?;
    ensure_in(mux, config, &StateStore::new()?, &home)
}

fn ensure_in(
    mux: &dyn Multiplexer,
    config: &Config,
    store: &StateStore,
    home: &Path,
) -> Result<Chat> {
    let _lock = lock_start(store.base_path())?;
    if mux.is_running()?
        && let Some(pane) = mux.chat_pane()?
    {
        return Ok(Chat {
            session_id: current_session_id(mux, store, &pane)?,
            pane_id: pane.pane_id,
            outcome: ChatOutcome::Found,
        });
    }
    start(mux, config, home)
}

fn lock_start(state_dir: &Path) -> Result<Flock<fs::File>> {
    let path = state_dir.join("chat.lock");
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    Flock::lock(file, FlockArg::LockExclusive)
        .map_err(|(_file, errno)| errno)
        .with_context(|| format!("Failed to lock {}", path.display()))
}

fn current_session_id(
    mux: &dyn Multiplexer,
    store: &StateStore,
    pane: &ChatPane,
) -> Result<Option<String>> {
    let key = PaneKey {
        backend: mux.name().to_string(),
        instance: mux.instance_id(),
        pane_id: pane.pane_id.clone(),
    };
    let boot_id = mux.server_boot_id()?;
    Ok(store
        .get_agent(&key)?
        .filter(|state| state.boot_id == boot_id)
        .and_then(|state| state.agent_session_id)
        .or_else(|| pane.session_id.clone()))
}

fn start(mux: &dyn Multiplexer, config: &Config, home: &Path) -> Result<Chat> {
    let launch = prepare_launch(config)?;
    let pane_id = open_window(mux, home)?;
    let sent = mux
        .set_pane_chat(&pane_id, launch.session_id.as_deref())
        .context("Failed to mark the chat pane")
        .and_then(|()| {
            mux.send_keys(&pane_id, &launch.command)
                .context("Failed to launch the chat command")
        });
    if let Err(error) = sent {
        if let Err(kill) = mux.kill_pane(&pane_id) {
            tracing::warn!(pane_id, %kill, "failed to remove the chat window after a failed start");
        }
        return Err(error);
    }
    Ok(Chat {
        pane_id,
        session_id: launch.session_id,
        outcome: ChatOutcome::Started,
    })
}

fn open_window(mux: &dyn Multiplexer, home: &Path) -> Result<String> {
    if mux.session_exists(CHAT_SESSION)? {
        return mux.create_window_in_session(CreateWindowInSessionParams {
            session_name: CHAT_SESSION,
            name: Some(CHAT_WINDOW),
            cwd: home,
        });
    }
    mux.create_session(CreateSessionParams {
        prefix: "",
        name: CHAT_SESSION,
        cwd: home,
        initial_window_name: Some(CHAT_WINDOW),
    })
}

fn prepare_launch(config: &Config) -> Result<Launch> {
    let (selection, harness) = resolve_selection(
        &config.orchestrator,
        Some(config.chat.harness()),
        config.chat.model(),
        None,
    )
    .context("Cannot start the chat; check chat.harness and chat.model in the global config")?;
    if !is_command_on_path(&harness.command) {
        bail!(
            "Chat harness '{}' command '{}' is not installed (not found on PATH)",
            selection.harness,
            harness.command
        );
    }
    let profile = resolve_profile_with_type(Some(&harness.command), Some(&selection.harness));
    let session = profile
        .session_id_flag()
        .map(|flag| Ok::<_, anyhow::Error>((flag, new_session_id()?)))
        .transpose()?;
    let mut extra_args = asking_args(profile, &harness.extra_args);
    if let Some((flag, id)) = &session {
        extra_args.extend([flag.to_string(), id.clone()]);
    }
    let command = build_command(
        &OrchestratorHarnessConfig {
            extra_args,
            ..harness
        },
        &selection.harness,
        &selection.model,
        None,
        false,
        false,
    )?;
    Ok(Launch {
        command: format!("exec env {command}"),
        session_id: session.map(|(_, id)| id),
    })
}

fn asking_args(profile: &'static dyn AgentProfile, args: &[String]) -> Vec<String> {
    let profiles = if profile.name() == "default" {
        PROFILES
    } else {
        &[profile]
    };
    profiles.iter().fold(args.to_vec(), |args, known| {
        without_approval_flags(*known, &args)
    })
}

fn without_approval_flags(profile: &dyn AgentProfile, args: &[String]) -> Vec<String> {
    let skip = profile.skip_permissions_flag();
    let aliases = skip.map_or(&[][..], |flag| profile.flag_aliases(flag));
    let args = skip
        .into_iter()
        .chain(aliases.iter().copied())
        .fold(args.to_vec(), without_flag);
    profile
        .approval_options()
        .iter()
        .fold(args, |args, (name, takes_value)| {
            without_option(args, name, *takes_value)
        })
}

fn without_flag(args: Vec<String>, flag: &str) -> Vec<String> {
    let words: Vec<&str> = flag.split_whitespace().collect();
    match args.windows(words.len()).position(|window| window == words) {
        Some(at) => without_flag([&args[..at], &args[at + words.len()..]].concat(), flag),
        None => without_option(args, &words.join("="), false),
    }
}

fn without_option(args: Vec<String>, name: &str, takes_value: bool) -> Vec<String> {
    let with_value = format!("{name}=");
    let mut value_next = false;
    args.into_iter()
        .filter(|arg| {
            let is_value = std::mem::take(&mut value_next);
            let is_name = !is_value && arg == name;
            value_next = is_name && takes_value;
            !(is_value || is_name || takes_value && arg.starts_with(&with_value))
        })
        .collect()
}

fn new_session_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| anyhow!("Failed to generate a session id: {error}"))?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiplexer::BackendType;
    use crate::workflow::create::tests::TestMux;
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn config_with(command: &str, extra_args: &[&str]) -> Config {
        let mut config = Config::default();
        config.chat.harness = Some("test".to_string());
        config.orchestrator.harnesses.insert(
            "test".to_string(),
            OrchestratorHarnessConfig {
                command: command.to_string(),
                model_flag: "--model".to_string(),
                extra_args: extra_args.iter().map(|arg| arg.to_string()).collect(),
                models: vec!["m1".to_string()],
                ..Default::default()
            },
        );
        config
    }

    fn asking(harness: &str, args: &[&str]) -> Vec<String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        asking_args(resolve_profile_with_type(None, Some(harness)), &args)
    }

    #[test]
    fn second_ensure_finds_the_first_chat() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        let config = config_with("sh", &[]);

        let first = ensure_in(&mux, &config, &store, dir.path()).unwrap();
        let second = ensure_in(&mux, &config, &store, dir.path()).unwrap();

        assert_eq!(first.outcome, ChatOutcome::Started);
        assert_eq!(
            second,
            Chat {
                outcome: ChatOutcome::Found,
                ..first
            }
        );
    }

    #[test]
    fn arguments_that_skip_approval_are_removed_for_every_harness() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            (
                "claude",
                &["--autocompact", "120k", "--dangerously-skip-permissions"],
                &["--autocompact", "120k"],
            ),
            (
                "claude",
                &["--permission-mode", "bypassPermissions", "--verbose"],
                &["--verbose"],
            ),
            ("claude", &["--permission-mode=dontAsk"], &[]),
            (
                "codex",
                &[
                    "--dangerously-bypass-approvals-and-sandbox",
                    "-a",
                    "never",
                    "--search",
                ],
                &["--search"],
            ),
            ("gemini", &["--yolo", "--approval-mode=yolo"], &[]),
            ("copilot", &["--allow-all-tools", "--banner"], &["--banner"]),
            ("vibe", &["--agent", "auto-approve"], &[]),
            ("vibe", &["--agent=auto-approve"], &[]),
            ("vibe", &["--agent", "docs"], &["--agent", "docs"]),
            (
                "claude-work",
                &["--dangerously-skip-permissions", "--yolo", "--verbose"],
                &["--verbose"],
            ),
        ];
        for (harness, args, expected) in cases {
            assert_eq!(asking(harness, args), *expected, "{harness} {args:?}");
        }
    }

    #[test]
    fn ensure_waits_for_a_start_in_progress() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        let config = config_with("sh", &[]);
        let lock = lock_start(store.base_path()).unwrap();
        let (done, result) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| {
                done.send(ensure_in(&mux, &config, &store, dir.path()))
                    .unwrap()
            });
            assert!(result.recv_timeout(Duration::from_millis(100)).is_err());
            mux.set_pane_chat("%9", None).unwrap();
            drop(lock);
            let chat = result.recv().unwrap().unwrap();
            assert_eq!(
                (chat.pane_id.as_str(), chat.outcome),
                ("%9", ChatOutcome::Found)
            );
        });
    }

    #[test]
    fn a_failed_launch_removes_the_window() {
        let dir = tempfile::tempdir().unwrap();
        let store = StateStore::with_path(dir.path().to_path_buf()).unwrap();
        let mux = TestMux::default();
        mux.fail_send_keys.store(true, Ordering::SeqCst);

        let error = ensure_in(&mux, &config_with("sh", &[]), &store, dir.path()).unwrap_err();

        assert_eq!(error.to_string(), "Failed to launch the chat command");
        assert_eq!(*mux.killed_panes.lock().unwrap(), ["pane-1"]);
    }

    #[test]
    fn other_backends_are_refused_by_name() {
        let mux = create_backend(BackendType::Kitty);
        let error = ensure(mux.as_ref(), &Config::default()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "workmux chat needs tmux, but this is kitty"
        );
    }

    #[test]
    fn missing_harness_is_named() {
        let error = prepare_launch(&config_with("no-such-harness-command", &[]))
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("'no-such-harness-command' is not installed"));
    }

    #[test]
    fn session_ids_are_version_4_uuids() {
        let id = new_session_id().unwrap();
        let lengths: Vec<usize> = id.split('-').map(str::len).collect();
        assert_eq!(lengths, [8, 4, 4, 4, 12]);
        assert_eq!(id.as_bytes()[14], b'4');
        assert_ne!(id, new_session_id().unwrap());
    }
}
