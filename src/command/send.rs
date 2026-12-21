use std::collections::HashMap;
use std::io::{IsTerminal, Read};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use time::OffsetDateTime;

use crate::agent_error::{AgentError, AgentErrorKind};
use crate::config;
use crate::events::{
    AgentStatusPayload, EventEnvelope, PaneLifecyclePayload, Subscription, Topic, subscribe,
};
use crate::multiplexer::agent::resolve_profile;
use crate::multiplexer::{AgentPane, AgentStatus, Multiplexer, create_backend, detect_backend};
use crate::remote::agents::SentAgent;
use crate::remote::cache::{self, WorkspaceRecord};
use crate::state::sent::{TurnFence, same_second, sleep_to_next_second};
use crate::state::{PaneKey, StateStore};
use crate::util;
use crate::workflow::{self, AgentTarget};

/// How long an agent that was not working gets to show it acted on a prompt.
const ACTIVITY_WINDOW: Duration = Duration::from_secs(5);
/// How often `--wait` looks at the agent.
const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// What `--wait` holds out for after the send.
pub struct WaitFor {
    /// The statuses that end the wait once the agent acted on the prompt.
    pub until: Vec<AgentStatus>,
    pub timeout: Option<Duration>,
}

/// What to type into the agent.
pub enum Content<'a> {
    /// `text`, else the contents of `file`, else stdin.
    Text {
        text: Option<&'a str>,
        file: Option<&'a str>,
    },
    /// An invocation of skill `name` with `args`, in the agent's syntax.
    Skill { name: &'a str, args: &'a str },
}

pub fn run(name: &str, content: Content<'_>, wait: Option<WaitFor>) -> Result<()> {
    let cfg = config::Config::load(None).unwrap_or_default();
    let mux = create_backend(detect_backend());
    let target = workflow::resolve_agent_target(name, mux.as_ref())?;
    let content = match content {
        Content::Text { text, file } => read_content(text, file)?,
        Content::Skill { name: skill, args } => skill_content(&cfg, &target, skill, args)?,
    };
    let start = Instant::now();
    let deadline = wait
        .as_ref()
        .and_then(|wait| wait.timeout)
        .map(|timeout| start + timeout);
    let sent = match target {
        AgentTarget::Remote { record, pane } => {
            send_remote(&cfg, record, pane, &content, wait.is_some())?
        }
        AgentTarget::Local(agent) => {
            send_local(&cfg, mux.as_ref(), agent, &content, wait.is_some())?
        }
    };
    let (Some(wait), Some(mut sent)) = (wait, sent) else {
        return Ok(());
    };
    let status = await_turn(name, &mut sent, &wait.until, deadline)?;
    let elapsed = util::format_elapsed_duration(start.elapsed());
    eprintln!("{name}: {} ({elapsed})", status.name());
    Ok(())
}

/// Send `content` to the listed `agent` as `workmux send` does, without
/// waiting for its turn.
pub(crate) fn send_text_now(
    cfg: &config::Config,
    mux: &dyn Multiplexer,
    agent: AgentPane,
    content: &str,
) -> Result<()> {
    if agent.remote.is_none() {
        send_local(cfg, mux, agent, content, false)?;
        return Ok(());
    }
    let (record, pane) =
        crate::remote::agents::find_pane(&agent.pane_id, std::slice::from_ref(&agent))
            .ok_or_else(|| gone(&agent.pane_id))?;
    send_remote(cfg, record, Some(pane), content, false)?;
    Ok(())
}

/// A send `--wait` follows: the agent's state before it, and how to look at
/// the agent since.
struct Sent<'a> {
    fence: TurnFence,
    observe: Box<dyn FnMut() -> Result<Seen> + 'a>,
    events: Option<Subscription>,
    pane_key: Option<(String, String)>,
    min_ts: OffsetDateTime,
}

/// The agent a send went to, as last seen.
enum Seen {
    /// It cannot be seen right now.
    Unobserved,
    Gone,
    /// Its status, if the state belongs to the turn the send started.
    Agent(Option<AgentStatus>),
}

/// Type `content` into a local agent: refused while it is `waiting`, and,
/// with `wait`, while it has no status. A `done` or `waiting` state from
/// the current second is left behind first, so every status the prompt
/// causes carries a later timestamp.
fn send_local<'a>(
    cfg: &config::Config,
    mux: &'a dyn Multiplexer,
    agent: AgentPane,
    content: &str,
    wait: bool,
) -> Result<Option<Sent<'a>>> {
    let store = StateStore::new()?;
    let pane_id = agent.pane_id.clone();
    check_sendable(&agent, wait)?;
    let mut agent = agent;
    for _ in 0..3 {
        if !same_second(agent.status, agent.status_ts, cache::now()) {
            break;
        }
        sleep_to_next_second();
        agent = reload(&store, mux, &pane_id)?.ok_or_else(|| gone(&pane_id))?;
    }
    check_sendable(&agent, wait)?;
    let baseline = !same_second(agent.status, agent.status_ts, cache::now());
    mux.send_prompt_to_agent(&pane_id, content, agent_identity(cfg, &agent))?;
    let fence = TurnFence {
        status: agent.status.filter(|_| baseline),
        status_ts: agent.status_ts.filter(|_| baseline),
        sent_at: cache::now(),
    };
    let key = PaneKey {
        backend: mux.name().to_string(),
        instance: mux.instance_id(),
        pane_id: pane_id.clone(),
    };
    if let Err(err) = store.set_sent_turn(&key, &fence) {
        tracing::warn!(pane_id, "failed to record the sent turn: {err:#}");
    }
    if !wait {
        return Ok(None);
    }
    let observe_fence = fence.clone();
    let events = subscribe(
        &key.instance,
        &[Topic::AgentStatus, Topic::PaneLifecycle],
        &HashMap::new(),
    )
    .ok();
    let min_ts = super::wait::subscription_cutoff();
    Ok(Some(Sent {
        fence,
        observe: Box::new(move || {
            Ok(match reload(&store, mux, &pane_id)? {
                None => Seen::Gone,
                Some(agent) => Seen::Agent(
                    agent
                        .status
                        .filter(|_| observe_fence.admits(agent.status, agent.status_ts)),
                ),
            })
        }),
        events,
        pane_key: Some((key.instance, key.pane_id)),
        min_ts,
    }))
}

/// What tells which agent runs in `agent`'s pane, for its profile.
fn agent_identity<'a>(cfg: &'a config::Config, agent: &'a AgentPane) -> Option<&'a str> {
    agent
        .agent_kind
        .as_deref()
        .or(cfg.agent.as_deref())
        .or(agent.agent_command.as_deref())
}

/// The prompt that invokes skill `name` with `args` in the agent `target`.
fn skill_content(
    cfg: &config::Config,
    target: &AgentTarget,
    name: &str,
    args: &str,
) -> Result<String> {
    let AgentTarget::Local(agent) = target else {
        return Err(AgentError::error(
            AgentErrorKind::SkillUnsupported,
            "--skill cannot tell which agent runs in a remote workspace; \
             send the agent's own skill syntax as text",
        ));
    };
    skill_invocation(agent_identity(cfg, agent), name, args)
}

fn skill_invocation(agent: Option<&str>, name: &str, args: &str) -> Result<String> {
    resolve_profile(agent)
        .skill_invocation(name, args)
        .ok_or_else(|| {
            AgentError::error(
                AgentErrorKind::SkillUnsupported,
                format!(
                    "workmux does not know how {} invokes skills; send the skill \
                     invocation as text",
                    agent.unwrap_or("this agent")
                ),
            )
        })
}

/// The live local agent in `pane_id`.
fn reload(store: &StateStore, mux: &dyn Multiplexer, pane_id: &str) -> Result<Option<AgentPane>> {
    Ok(store
        .load_reconciled_agents(mux)?
        .into_iter()
        .find(|agent| agent.pane_id == pane_id))
}

/// Refuse an agent whose dialog typed input would answer, or, for `wait`,
/// one whose turn could not be observed.
fn check_sendable(agent: &AgentPane, wait: bool) -> Result<()> {
    // A `waiting` with a reason ended its turn on a question, which typed
    // input answers; without one it has a dialog open.
    if agent.status == Some(AgentStatus::Waiting) && agent.waiting_reason.is_none() {
        return Err(AgentError::error(
            AgentErrorKind::Waiting,
            format!(
                "the agent in pane {} is waiting on a dialog; nothing sent",
                agent.pane_id
            ),
        ));
    }
    if wait && agent.status.is_none() {
        return Err(AgentError::error(
            AgentErrorKind::StatusUnknown,
            format!(
                "the agent in pane {} has not reported a status; nothing sent",
                agent.pane_id
            ),
        ));
    }
    Ok(())
}

fn gone(pane_id: &str) -> anyhow::Error {
    AgentError::error(
        AgentErrorKind::Gone,
        format!("the agent in pane {pane_id} exited"),
    )
}

/// Type `content` into a remote agent through its node, which refuses as
/// [`send_local`] does.
fn send_remote(
    cfg: &config::Config,
    record: WorkspaceRecord,
    pane: Option<usize>,
    content: &str,
    wait: bool,
) -> Result<Option<Sent<'static>>> {
    if wait {
        // Observing takes a connection; start it before the turn does.
        crate::remote::observe::spawn(cfg, std::slice::from_ref(&record.remote));
    }
    let turn = crate::remote::agents::send(cfg, &record, pane, content, wait)?;
    if !wait {
        return Ok(None);
    }
    let turn = turn.ok_or_else(|| {
        anyhow!(
            "the node on '{}' cannot report the turn a send starts; `workmux remote setup {}` updates it",
            record.remote,
            record.remote
        )
    })?;
    Ok(Some(Sent {
        fence: turn.fence.clone(),
        observe: Box::new(move || {
            Ok(match crate::remote::agents::sent_agent(&record, &turn) {
                SentAgent::Unobserved => Seen::Unobserved,
                SentAgent::Gone => Seen::Gone,
                SentAgent::Present(agent) => {
                    Seen::Agent(agent.status.filter(|_| turn.admits(&agent)))
                }
            })
        }),
        events: None,
        pane_key: None,
        min_ts: super::wait::subscription_cutoff(),
    }))
}

fn event_matches_pane(
    event: &EventEnvelope,
    instance: &str,
    pane_id: &str,
    min_ts: OffsetDateTime,
) -> bool {
    if !super::wait::is_fresh(event, min_ts) {
        return false;
    }
    match event.topic {
        Topic::AgentStatus => {
            let Ok(payload) = serde_json::from_value::<AgentStatusPayload>(event.payload.clone())
            else {
                return true;
            };
            payload.pane_key.instance == instance && payload.pane_key.pane_id == pane_id
        }
        Topic::PaneLifecycle => {
            let Ok(payload) = serde_json::from_value::<PaneLifecyclePayload>(event.payload.clone())
            else {
                return true;
            };
            payload.pane_id.as_deref().is_none_or(|id| id == pane_id)
        }
        _ => false,
    }
}

/// Wait until the agent `sent` went to acts on the prompt, then until the
/// turn shows one of `until`. An agent that was not working must show a
/// state of the turn within [`ACTIVITY_WINDOW`] of being first seen.
fn await_turn(
    name: &str,
    sent: &mut Sent<'_>,
    until: &[AgentStatus],
    deadline: Option<Instant>,
) -> Result<AgentStatus> {
    let mut active = sent.fence.status == Some(AgentStatus::Working);
    let mut seen_since: Option<Instant> = None;
    loop {
        match (sent.observe)()? {
            Seen::Unobserved => {}
            Seen::Gone => {
                return Err(AgentError::error(
                    AgentErrorKind::Gone,
                    format!("the agent of '{name}' exited before its turn settled"),
                ));
            }
            Seen::Agent(status) => {
                seen_since.get_or_insert_with(Instant::now);
                if let Some(status) = status {
                    active = true;
                    if until.contains(&status) {
                        return Ok(status);
                    }
                }
            }
        }
        if !active && seen_since.is_some_and(|since| since.elapsed() >= ACTIVITY_WINDOW) {
            return Err(AgentError::error(
                AgentErrorKind::Stalled,
                format!(
                    "the agent of '{name}' showed no activity within {}s of the send",
                    ACTIVITY_WINDOW.as_secs()
                ),
            ));
        }
        if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(AgentError::error(
                AgentErrorKind::Timeout,
                format!("timed out waiting for the agent of '{name}'"),
            ));
        }
        let wait_dur = deadline
            .map(|dl| dl.saturating_duration_since(Instant::now()))
            .map(|rem| rem.min(POLL_INTERVAL))
            .unwrap_or(POLL_INTERVAL);
        let min_ts = sent.min_ts;
        let pane_key = sent
            .pane_key
            .as_ref()
            .map(|(i, p)| (i.as_str(), p.as_str()));
        super::wait::wait_for_wakeup(&mut sent.events, wait_dur, |event| match pane_key {
            Some((instance, pane_id)) => event_matches_pane(event, instance, pane_id, min_ts),
            None => false,
        });
    }
}

/// The text to send: positional arg > --file > stdin, without its trailing
/// newlines.
fn read_content(text: Option<&str>, file: Option<&str>) -> Result<String> {
    let content = if let Some(t) = text {
        t.to_string()
    } else if let Some(f) = file {
        std::fs::read_to_string(f)?
    } else {
        // Guard: don't block on interactive TTY
        if std::io::stdin().is_terminal() {
            return Err(anyhow!(
                "No content to send. Provide text argument, --file, or pipe stdin"
            ));
        }
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    };

    let content = content.trim_end_matches('\n');
    if content.is_empty() {
        return Err(anyhow!("No content to send"));
    }
    Ok(content.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::wait;

    fn sent(was: Option<AgentStatus>, seen: Vec<Seen>) -> Sent<'static> {
        let mut seen = seen.into_iter();
        Sent {
            fence: TurnFence {
                status: was,
                status_ts: Some(1),
                sent_at: 1,
            },
            observe: Box::new(move || Ok(seen.next().unwrap_or(Seen::Unobserved))),
            events: None,
            pane_key: None,
            min_ts: wait::subscription_cutoff(),
        }
    }

    #[test]
    fn only_a_dialog_refuses_a_waiting_agent() {
        let waiting = |reason: Option<&str>| {
            serde_json::from_value::<AgentPane>(serde_json::json!({
                "session": "s", "window_name": "w", "pane_id": "%1", "path": "/repo",
                "status": AgentStatus::Waiting, "waiting_reason": reason,
            }))
            .unwrap()
        };
        check_sendable(&waiting(Some("May I push?")), true).unwrap();
        assert_eq!(
            crate::agent_error::kind_of(&check_sendable(&waiting(None), false).unwrap_err()),
            Some(AgentErrorKind::Waiting)
        );
    }

    fn kind(result: Result<AgentStatus>) -> AgentErrorKind {
        crate::agent_error::kind_of(&result.unwrap_err()).unwrap()
    }

    const SETTLED: &[AgentStatus] = &[AgentStatus::Done, AgentStatus::Waiting, AgentStatus::Check];

    #[test]
    fn a_skill_is_sent_in_the_agents_syntax() {
        assert_eq!(
            skill_invocation(Some("pi"), "merge", "").unwrap(),
            "/skill:merge"
        );
        assert_eq!(
            skill_invocation(Some("codex"), "rebase", "main").unwrap(),
            "$rebase main"
        );
    }

    #[test]
    fn a_skill_for_an_agent_without_known_syntax_is_refused() {
        let refused =
            |agent| crate::agent_error::kind_of(&skill_invocation(agent, "merge", "").unwrap_err());
        assert_eq!(
            refused(Some("copilot")),
            Some(AgentErrorKind::SkillUnsupported)
        );
        assert_eq!(refused(None), Some(AgentErrorKind::SkillUnsupported));
    }

    #[test]
    fn the_wait_ends_at_the_first_until_status_of_the_turn() {
        let done = Some(AgentStatus::Done);
        let mut turn = sent(
            done,
            vec![
                Seen::Unobserved,
                Seen::Agent(None),
                Seen::Agent(Some(AgentStatus::Working)),
                Seen::Agent(done),
            ],
        );
        assert_eq!(
            await_turn("f", &mut turn, SETTLED, None).unwrap(),
            AgentStatus::Done
        );

        let mut turn = sent(done, vec![Seen::Agent(Some(AgentStatus::Working))]);
        assert_eq!(
            await_turn("f", &mut turn, &[AgentStatus::Working], None).unwrap(),
            AgentStatus::Working
        );
    }

    #[test]
    fn an_agent_that_leaves_is_gone() {
        let mut turn = sent(Some(AgentStatus::Done), vec![Seen::Agent(None), Seen::Gone]);
        assert_eq!(
            kind(await_turn("f", &mut turn, SETTLED, None)),
            AgentErrorKind::Gone
        );
    }

    #[test]
    fn the_deadline_ends_a_wait_for_a_working_agent() {
        let working = Some(AgentStatus::Working);
        let mut turn = sent(working, (0..100).map(|_| Seen::Agent(working)).collect());
        let deadline = Some(Instant::now() + Duration::from_millis(300));
        assert_eq!(
            kind(await_turn("f", &mut turn, SETTLED, deadline)),
            AgentErrorKind::Timeout
        );
    }

    fn unique_instance_id(label: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("workmux-send-test-{label}-{}-{nanos}", std::process::id())
    }

    fn status_event(instance: &str, pane_id: &str, status: &str) -> EventEnvelope {
        let payload = AgentStatusPayload {
            pane_key: PaneKey {
                backend: "tmux".into(),
                instance: instance.into(),
                pane_id: pane_id.into(),
            },
            status: status.into(),
            previous: None,
            token: "tok".into(),
            workdir: "/repo/wt".into(),
            agent_kind: Some("claude".into()),
            label: None,
            waiting_reason: None,
        };
        EventEnvelope::new(
            Topic::AgentStatus,
            "status-changed",
            None,
            serde_json::to_value(payload).unwrap(),
        )
    }

    fn lifecycle_event(pane_id: &str) -> EventEnvelope {
        let payload = PaneLifecyclePayload {
            pane_id: Some(pane_id.into()),
            pane_pid: None,
            window_id: None,
            session: None,
            command: None,
            exit_status: Some(0),
            signal: None,
            reason: Some("exited".into()),
        };
        EventEnvelope::new(
            Topic::PaneLifecycle,
            "pane-exited",
            None,
            serde_json::to_value(payload).unwrap(),
        )
    }

    #[test]
    fn await_turn_wakes_immediately_on_agent_status_event() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU8, Ordering};
        use std::thread;

        let dir = tempfile::tempdir().unwrap();
        let instance = unique_instance_id("status");
        let sock = crate::events::socket_path(&instance);
        let broker = crate::events::EventBroker::bind(
            &sock,
            dir.path(),
            crate::events::DEFAULT_MAX_LOG_BYTES,
        )
        .unwrap();
        let mut since = HashMap::new();
        since.insert(Topic::AgentStatus, 1);
        let events = subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &since,
        )
        .ok();
        let state = Arc::new(AtomicU8::new(0));
        let observe_state = state.clone();
        let mut turn = Sent {
            fence: TurnFence {
                status: Some(AgentStatus::Working),
                status_ts: Some(1),
                sent_at: 1,
            },
            observe: Box::new(move || {
                Ok(if observe_state.load(Ordering::SeqCst) == 0 {
                    Seen::Agent(Some(AgentStatus::Working))
                } else {
                    Seen::Agent(Some(AgentStatus::Done))
                })
            }),
            events,
            pane_key: Some((instance.clone(), "%7".into())),
            min_ts: wait::subscription_cutoff(),
        };

        let event = status_event(&instance, "%7", "done");
        let start = Instant::now();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            state.store(1, Ordering::SeqCst);
            broker.publish(event);
            broker
        });

        let result = await_turn(
            "f",
            &mut turn,
            SETTLED,
            Some(Instant::now() + Duration::from_secs(2)),
        );
        let elapsed = start.elapsed();
        let _broker = sender.join().unwrap();

        assert_eq!(result.unwrap(), AgentStatus::Done);
        assert!(elapsed < Duration::from_millis(150), "took {elapsed:?}");
    }

    #[test]
    fn await_turn_wakes_immediately_on_pane_lifecycle_exit_event() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread;

        let dir = tempfile::tempdir().unwrap();
        let instance = unique_instance_id("exit");
        let sock = crate::events::socket_path(&instance);
        let broker = crate::events::EventBroker::bind(
            &sock,
            dir.path(),
            crate::events::DEFAULT_MAX_LOG_BYTES,
        )
        .unwrap();
        let mut since = HashMap::new();
        since.insert(Topic::AgentStatus, 1);
        let events = subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &since,
        )
        .ok();
        let gone = Arc::new(AtomicBool::new(false));
        let observe_gone = gone.clone();
        let mut turn = Sent {
            fence: TurnFence {
                status: Some(AgentStatus::Working),
                status_ts: Some(1),
                sent_at: 1,
            },
            observe: Box::new(move || {
                Ok(if observe_gone.load(Ordering::SeqCst) {
                    Seen::Gone
                } else {
                    Seen::Agent(Some(AgentStatus::Working))
                })
            }),
            events,
            pane_key: Some((instance.clone(), "%8".into())),
            min_ts: wait::subscription_cutoff(),
        };

        let start = Instant::now();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            gone.store(true, Ordering::SeqCst);
            broker.publish(lifecycle_event("%8"));
            broker
        });

        let result = await_turn(
            "f",
            &mut turn,
            SETTLED,
            Some(Instant::now() + Duration::from_secs(2)),
        );
        let elapsed = start.elapsed();
        let _broker = sender.join().unwrap();

        assert_eq!(kind(result), AgentErrorKind::Gone);
        assert!(elapsed < Duration::from_millis(150), "took {elapsed:?}");
    }

    #[test]
    fn await_turn_rechecks_truth_so_stale_event_cannot_bypass_fence() {
        let dir = tempfile::tempdir().unwrap();
        let instance = unique_instance_id("fence");
        let sock = crate::events::socket_path(&instance);
        let broker = crate::events::EventBroker::bind(
            &sock,
            dir.path(),
            crate::events::DEFAULT_MAX_LOG_BYTES,
        )
        .unwrap();
        let mut since = HashMap::new();
        since.insert(Topic::AgentStatus, 1);
        let events = subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &since,
        )
        .ok();
        let mut turn = Sent {
            fence: TurnFence {
                status: Some(AgentStatus::Working),
                status_ts: Some(10),
                sent_at: 10,
            },
            observe: Box::new(|| Ok(Seen::Agent(None))),
            events,
            pane_key: Some((instance.clone(), "%9".into())),
            min_ts: wait::subscription_cutoff(),
        };

        broker.publish(status_event(&instance, "%9", "done"));
        let result = await_turn(
            "f",
            &mut turn,
            SETTLED,
            Some(Instant::now() + Duration::from_millis(120)),
        );
        assert_eq!(kind(result), AgentErrorKind::Timeout);
    }

    #[test]
    fn await_turn_falls_back_on_resync_required() {
        let dir = tempfile::tempdir().unwrap();
        let instance = unique_instance_id("resync");
        let sock = crate::events::socket_path(&instance);
        let broker = crate::events::EventBroker::bind(&sock, dir.path(), 350).unwrap();
        for seq in 0..10 {
            broker.publish(status_event(&instance, "%10", &format!("s{seq}")));
        }
        let mut since = HashMap::new();
        since.insert(Topic::AgentStatus, 1);
        let events = subscribe(
            &instance,
            &[Topic::AgentStatus, Topic::PaneLifecycle],
            &since,
        )
        .ok();
        let mut calls = 0;
        let mut turn = Sent {
            fence: TurnFence {
                status: Some(AgentStatus::Working),
                status_ts: Some(1),
                sent_at: 1,
            },
            observe: Box::new(move || {
                calls += 1;
                if calls >= 2 {
                    Ok(Seen::Agent(Some(AgentStatus::Done)))
                } else {
                    Ok(Seen::Agent(Some(AgentStatus::Working)))
                }
            }),
            events,
            pane_key: Some((instance.clone(), "%10".into())),
            min_ts: wait::subscription_cutoff(),
        };

        let result = await_turn(
            "f",
            &mut turn,
            SETTLED,
            Some(Instant::now() + Duration::from_secs(2)),
        );
        assert_eq!(result.unwrap(), AgentStatus::Done);
        assert!(turn.events.is_none());
    }
}
