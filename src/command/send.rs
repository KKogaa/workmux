use std::collections::HashMap;
use std::io::{IsTerminal, Read};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use time::OffsetDateTime;

use crate::agent_error::{AgentError, AgentErrorKind};
use crate::bot_news::BOT_MESSAGE_OPENING;
use crate::bot_start::{self, Caller};
use crate::config;
use crate::dialog;
use crate::events::{
    AgentStatusPayload, EventEnvelope, PaneLifecyclePayload, Subscription, Topic, subscribe,
};
use crate::input_guard::{self, Blocked};
use crate::multiplexer::agent::resolve_profile;
use crate::multiplexer::{AgentPane, AgentStatus, Multiplexer, create_backend, detect_backend};
use crate::remote::agents::SentAgent;
use crate::remote::cache::{self, WorkspaceRecord};
use crate::state::sent::{TurnFence, same_second, sleep_to_next_second};
use crate::state::{PaneKey, StateStore};
use crate::util;
use crate::workflow::{self, AgentTarget};

const ACTIVITY_WINDOW: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(250);

const ON_DIALOG: &str = "is waiting on a dialog";
const NO_STATUS: &str = "has not reported a status";

pub struct WaitFor {
    pub until: Vec<AgentStatus>,
    pub timeout: Option<Duration>,
}

pub enum Delivery {
    Now,
    Wait(WaitFor),
    IfIdle,
    IfFree,
}

impl Delivery {
    fn timeout(&self) -> Option<Duration> {
        match self {
            Self::Wait(wait) => wait.timeout,
            Self::Now | Self::IfIdle | Self::IfFree => None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("can't tell whether the prompt arrived")]
pub(crate) struct MaybeTyped;

pub enum Content<'a> {
    Text {
        text: Option<&'a str>,
        file: Option<&'a str>,
    },
    Skill {
        name: &'a str,
        args: &'a str,
    },
}

pub fn run(name: &str, content: Content<'_>, delivery: Delivery) -> Result<()> {
    let cfg = config::Config::load(None).unwrap_or_default();
    let mux = create_backend(detect_backend());
    let target = workflow::resolve_agent_target(name, mux.as_ref())?;
    check_target(name, &target, &delivery)?;
    let content = match content {
        Content::Text { text, file } => read_content(text, file)?,
        Content::Skill { name: skill, args } => skill_content(&cfg, &target, skill, args)?,
    };
    let content = match &target {
        AgentTarget::Local(agent) => with_sender(mux.as_ref(), &agent.pane_id, content)?,
        AgentTarget::Remote { .. } => content,
    };
    let start = Instant::now();
    let deadline = delivery.timeout().map(|timeout| start + timeout);
    let sent = match target {
        AgentTarget::Remote { record, pane } => {
            let wait = matches!(delivery, Delivery::Wait(_));
            send_remote(&cfg, record, pane, &content, wait)?
        }
        AgentTarget::Local(agent) => send_local(&cfg, mux.as_ref(), agent, &content, &delivery)?,
    };
    let (Delivery::Wait(wait), Some(mut sent)) = (delivery, sent) else {
        return Ok(());
    };
    let status = await_turn(name, &mut sent, &wait.until, deadline)?;
    let elapsed = util::format_elapsed_duration(start.elapsed());
    eprintln!("{name}: {} ({elapsed})", status.name());
    Ok(())
}

fn with_sender(mux: &dyn Multiplexer, pane_id: &str, content: String) -> Result<String> {
    let chats = mux.bot_chat_panes()?;
    let is_bot_chat = chats.values().any(|chat| chat.pane_id == pane_id);
    if !is_bot_chat || bot_start::caller(mux)? == Caller::Person {
        return Ok(content);
    }
    Ok(format!("{BOT_MESSAGE_OPENING}:\n{content}"))
}

pub(crate) fn send_text_now(
    cfg: &config::Config,
    mux: &dyn Multiplexer,
    agent: AgentPane,
    content: &str,
) -> Result<()> {
    if agent.remote.is_none() {
        send_local(cfg, mux, agent, content, &Delivery::Now)?;
        return Ok(());
    }
    let (record, pane) =
        crate::remote::agents::find_pane(&agent.pane_id, std::slice::from_ref(&agent))
            .ok_or_else(|| gone(&agent.pane_id))?;
    send_remote(cfg, record, Some(pane), content, false)?;
    Ok(())
}

pub(crate) fn send_text_if_free(
    cfg: &config::Config,
    mux: &dyn Multiplexer,
    agent: AgentPane,
    content: &str,
) -> Result<()> {
    if same_second(agent.status, agent.status_ts, cache::now()) {
        let why = "changed its status a moment ago";
        return Err(refused(&agent, AgentErrorKind::Busy, why));
    }
    send_local(cfg, mux, agent, content, &Delivery::IfFree)?;
    Ok(())
}

struct Sent<'a> {
    fence: TurnFence,
    observe: Box<dyn FnMut() -> Result<Seen> + 'a>,
    events: Option<Subscription>,
    pane_key: Option<(String, String)>,
    min_ts: OffsetDateTime,
}

enum Seen {
    Unobserved,
    Gone,
    Agent(Option<AgentStatus>),
}

fn send_local<'a>(
    cfg: &config::Config,
    mux: &'a dyn Multiplexer,
    agent: AgentPane,
    content: &str,
    delivery: &Delivery,
) -> Result<Option<Sent<'a>>> {
    let store = StateStore::new()?;
    let pane_id = agent.pane_id.clone();
    let mut agent = match delivery {
        Delivery::IfIdle => reload(&store, mux, &pane_id)?.ok_or_else(|| gone(&pane_id))?,
        Delivery::IfFree => agent,
        Delivery::Now | Delivery::Wait(_) => {
            check_sendable(&agent, delivery)?;
            agent
        }
    };
    for _ in 0..3 {
        if !same_second(agent.status, agent.status_ts, cache::now()) {
            break;
        }
        sleep_to_next_second();
        agent = reload(&store, mux, &pane_id)?.ok_or_else(|| gone(&pane_id))?;
    }
    let baseline = !same_second(agent.status, agent.status_ts, cache::now());
    type_prompt(cfg, mux, &agent, content, delivery)?;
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
    if !matches!(delivery, Delivery::Wait(_)) {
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

fn type_prompt(
    cfg: &config::Config,
    mux: &dyn Multiplexer,
    agent: &AgentPane,
    content: &str,
    delivery: &Delivery,
) -> Result<()> {
    match delivery {
        Delivery::IfIdle => check_idle(mux, agent)?,
        Delivery::IfFree => check_free(mux, agent)?,
        Delivery::Now | Delivery::Wait(_) => check_sendable(agent, delivery)?,
    }
    let typed = mux.send_prompt_to_agent(&agent.pane_id, content, agent_identity(cfg, agent));
    match delivery {
        Delivery::IfFree => typed.context(MaybeTyped),
        Delivery::Now | Delivery::Wait(_) | Delivery::IfIdle => typed,
    }
}

fn agent_identity<'a>(cfg: &'a config::Config, agent: &'a AgentPane) -> Option<&'a str> {
    agent
        .agent_kind
        .as_deref()
        .or(cfg.agent.as_deref())
        .or(agent.agent_command.as_deref())
}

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

fn reload(store: &StateStore, mux: &dyn Multiplexer, pane_id: &str) -> Result<Option<AgentPane>> {
    Ok(store
        .load_reconciled_agents(mux)?
        .into_iter()
        .find(|agent| agent.pane_id == pane_id))
}

fn check_target(name: &str, target: &AgentTarget, delivery: &Delivery) -> Result<()> {
    if matches!(
        (target, delivery),
        (AgentTarget::Remote { .. }, Delivery::IfIdle)
    ) {
        return Err(AgentError::error(
            AgentErrorKind::StatusUnknown,
            format!("--if-idle cannot read the screen of the remote agent '{name}'; nothing sent"),
        ));
    }
    Ok(())
}

fn check_sendable(agent: &AgentPane, delivery: &Delivery) -> Result<()> {
    if input_guard::is_blocked(agent) {
        return Err(refused(agent, AgentErrorKind::Waiting, ON_DIALOG));
    }
    if matches!(delivery, Delivery::Wait(_)) && agent.status.is_none() {
        return Err(refused(agent, AgentErrorKind::StatusUnknown, NO_STATUS));
    }
    Ok(())
}

fn check_idle(mux: &dyn Multiplexer, agent: &AgentPane) -> Result<()> {
    if agent.status.is_none() {
        check_readable(mux, agent)?;
        return Err(refused(agent, AgentErrorKind::StatusUnknown, NO_STATUS));
    }
    check_free(mux, agent)
}

fn check_readable(mux: &dyn Multiplexer, agent: &AgentPane) -> Result<()> {
    if !mux.supports_preview() || !dialog::supports(agent) {
        let why = "cannot be checked for an open dialog";
        return Err(refused(agent, AgentErrorKind::StatusUnknown, why));
    }
    Ok(())
}

pub(super) fn check_free(mux: &dyn Multiplexer, agent: &AgentPane) -> Result<()> {
    check_readable(mux, agent)?;
    match agent.status {
        Some(AgentStatus::Working) => {
            return Err(refused(agent, AgentErrorKind::Busy, "is working"));
        }
        Some(AgentStatus::Check) => {
            return Err(refused(agent, AgentErrorKind::Busy, "is at a usage limit"));
        }
        None | Some(AgentStatus::Waiting | AgentStatus::Done) => {}
    }
    input_guard::check_free(mux, agent)
        .map_err(|blocked| refused(agent, AgentErrorKind::Waiting, blocked_reason(blocked)))
}

fn blocked_reason(blocked: Blocked) -> &'static str {
    match blocked {
        Blocked::Dialog => ON_DIALOG,
        Blocked::UnsentText => "has unsent text in its input box",
        Blocked::UnreadableBox => "has no readable input box",
    }
}

fn refused(agent: &AgentPane, kind: AgentErrorKind, why: &str) -> anyhow::Error {
    let pane_id = &agent.pane_id;
    AgentError::error(
        kind,
        format!("the agent in pane {pane_id} {why}; nothing sent"),
    )
}

fn gone(pane_id: &str) -> anyhow::Error {
    AgentError::error(
        AgentErrorKind::Gone,
        format!("the agent in pane {pane_id} exited"),
    )
}

fn send_remote(
    cfg: &config::Config,
    record: WorkspaceRecord,
    pane: Option<usize>,
    content: &str,
    wait: bool,
) -> Result<Option<Sent<'static>>> {
    if wait {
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

fn read_content(text: Option<&str>, file: Option<&str>) -> Result<String> {
    let content = if let Some(t) = text {
        t.to_string()
    } else if let Some(f) = file {
        std::fs::read_to_string(f)?
    } else {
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
    use crate::dialog::tests::CLAUDE_DIALOG;
    use crate::workflow::create::tests::TestMux;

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
        let wait = Delivery::Wait(WaitFor {
            until: Vec::new(),
            timeout: None,
        });
        check_sendable(&waiting(Some("May I push?")), &wait).unwrap();
        let refused = check_sendable(&waiting(None), &Delivery::Now).unwrap_err();
        assert_eq!(
            crate::agent_error::kind_of(&refused),
            Some(AgentErrorKind::Waiting)
        );
    }

    #[test]
    fn a_bots_message_to_a_bot_chat_says_that_a_bot_sent_it() {
        let mux = TestMux::default();
        mux.set_pane_bot_chat("%1", "abc123", None).unwrap();
        mux.set_pane_bot_chat("%2", "def456", None).unwrap();
        let sent_from = |pane: &str, to: &str| {
            *mux.current_pane.lock().unwrap() = Some(pane.to_string());
            with_sender(&mux, to, "/merge it".into()).unwrap()
        };

        assert_eq!(
            sent_from("%2", "%1"),
            "workmux message from another bot:\n/merge it"
        );
        assert_eq!(sent_from("%9", "%1"), "/merge it");
        assert_eq!(sent_from("%2", "%9"), "/merge it");
    }

    const EMPTY_BOX: &str = "reply\n────────\n❯\u{a0}\n────────\n  ? for shortcuts";
    const DIM_BOX: &str =
        "reply\n────────\n❯ \x1b[7mT\x1b[0;2mry \"fix the tests\"\x1b[0m\n────────";
    const UNSENT_BOX: &str = "reply\n────────\n❯ Merge the\n────────";

    fn done_agent() -> AgentPane {
        serde_json::from_value(serde_json::json!({
            "session": "s", "window_name": "w", "pane_id": "%1", "path": "/repo",
            "agent_kind": "claude", "status": "done",
        }))
        .unwrap()
    }

    #[test]
    fn if_idle_refuses_a_multiplexer_that_cannot_show_the_agents_pane() {
        let mux = TestMux {
            no_preview: true,
            ..Default::default()
        };
        *mux.screen.lock().unwrap() = Some(EMPTY_BOX.to_string());
        let cfg = config::Config::default();

        let refused =
            type_prompt(&cfg, &mux, &done_agent(), "news", &Delivery::IfIdle).unwrap_err();

        assert_eq!(
            crate::agent_error::kind_of(&refused),
            Some(AgentErrorKind::StatusUnknown)
        );
        assert!(mux.sent_keys.lock().unwrap().is_empty());
    }

    #[test]
    fn if_idle_refuses_a_remote_agent() {
        let remote = AgentTarget::Remote {
            record: crate::remote::agents::tests::record(),
            pane: None,
        };
        let local = AgentTarget::Local(done_agent());

        let refused = check_target("api", &remote, &Delivery::IfIdle).unwrap_err();

        assert_eq!(
            crate::agent_error::kind_of(&refused),
            Some(AgentErrorKind::StatusUnknown)
        );
        check_target("api", &remote, &Delivery::Now).unwrap();
        check_target("api", &local, &Delivery::IfIdle).unwrap();
    }

    fn send_if_idle(
        harness: &str,
        status: Option<&str>,
        reason: Option<&str>,
        screen: Option<&str>,
    ) -> (Option<(AgentErrorKind, String)>, Vec<String>) {
        send_as(&Delivery::IfIdle, harness, status, reason, screen)
    }

    fn send_as(
        delivery: &Delivery,
        harness: &str,
        status: Option<&str>,
        reason: Option<&str>,
        screen: Option<&str>,
    ) -> (Option<(AgentErrorKind, String)>, Vec<String>) {
        let agent: AgentPane = serde_json::from_value(serde_json::json!({
            "session": "s", "window_name": "w", "pane_id": "%1", "path": "/repo",
            "agent_kind": harness, "status": status, "waiting_reason": reason,
        }))
        .unwrap();
        let mux = TestMux::default();
        *mux.screen.lock().unwrap() = screen.map(str::to_string);
        let cfg = config::Config::default();
        let sent = type_prompt(&cfg, &mux, &agent, "news", delivery);
        let typed = mux.sent_keys.lock().unwrap().clone();
        let refused = sent
            .err()
            .map(|err| (crate::agent_error::kind_of(&err).unwrap(), err.to_string()));
        (refused, typed)
    }

    #[test]
    fn if_free_also_types_into_a_free_agent_with_no_status_yet() {
        for (status, reason) in [
            (None, None),
            (Some("done"), None),
            (Some("waiting"), Some("Which one?")),
        ] {
            let sent = send_as(&Delivery::IfFree, "claude", status, reason, Some(EMPTY_BOX));
            assert_eq!(sent, (None, vec!["news".to_string()]), "{status:?}");
        }
        let (refused, typed) = send_if_idle("claude", None, None, Some(EMPTY_BOX));
        assert_eq!(refused.unwrap().0, AgentErrorKind::StatusUnknown);
        assert!(typed.is_empty());
    }

    #[test]
    fn if_free_types_nothing_into_an_agent_that_is_not_free() {
        use AgentErrorKind::{Busy, StatusUnknown, Waiting};
        for (harness, status, screen, kind) in [
            ("claude", Some("working"), Some(EMPTY_BOX), Busy),
            ("claude", Some("check"), Some(EMPTY_BOX), Busy),
            ("claude", Some("waiting"), Some(EMPTY_BOX), Waiting),
            ("claude", None, Some(UNSENT_BOX), Waiting),
            ("claude", Some("done"), Some(UNSENT_BOX), Waiting),
            ("claude", None, Some("starting"), Waiting),
            ("claude", None, None, Waiting),
            ("codex", None, Some(EMPTY_BOX), StatusUnknown),
        ] {
            let (refused, typed) = send_as(&Delivery::IfFree, harness, status, None, screen);
            assert_eq!(refused.unwrap().0, kind, "{harness} {status:?} {screen:?}");
            assert!(typed.is_empty(), "{harness} {status:?} {screen:?}");
        }
    }

    #[test]
    fn if_idle_types_into_a_free_agent() {
        for (harness, status, reason, screen) in [
            ("claude", "done", None, EMPTY_BOX),
            ("claude", "done", None, DIM_BOX),
            ("agy", "done", None, EMPTY_BOX),
            ("claude", "waiting", Some("May I push?"), EMPTY_BOX),
        ] {
            assert_eq!(
                send_if_idle(harness, Some(status), reason, Some(screen)),
                (None, vec!["news".to_string()]),
                "{harness} {status} {screen}"
            );
        }
    }

    #[test]
    fn if_idle_types_nothing_into_an_agent_that_is_not_free() {
        use AgentErrorKind::{Busy, StatusUnknown, Waiting};
        let refusal = |kind, why: &str| {
            let text = format!("the agent in pane %1 {why}; nothing sent");
            (Some((kind, text)), Vec::new())
        };
        let unsupported = "cannot be checked for an open dialog";
        for (harness, status, kind, why) in [
            ("codex", Some("done"), StatusUnknown, unsupported),
            ("codex", Some("working"), StatusUnknown, unsupported),
            ("claude", None, StatusUnknown, NO_STATUS),
            ("claude", Some("working"), Busy, "is working"),
            ("claude", Some("check"), Busy, "is at a usage limit"),
            ("claude", Some("waiting"), Waiting, ON_DIALOG),
        ] {
            let sent = send_if_idle(harness, status, None, Some(EMPTY_BOX));
            assert_eq!(sent, refusal(kind, why));
        }
        for (screen, why) in [
            (Some(CLAUDE_DIALOG), ON_DIALOG),
            (Some(UNSENT_BOX), "has unsent text in its input box"),
            (Some("no box"), "has no readable input box"),
            (None, "has no readable input box"),
        ] {
            let done = send_if_idle("claude", Some("done"), None, screen);
            assert_eq!(done, refusal(Waiting, why));
            let asked = send_if_idle("claude", Some("waiting"), Some("May I push?"), screen);
            assert_eq!(asked, refusal(Waiting, why));
        }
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
