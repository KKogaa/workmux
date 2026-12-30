use std::collections::HashMap;
use std::io::Write;
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use percent_encoding::percent_decode_str;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::agents::{AgentSource, KeyOutcome, WebKey};
use super::assets;
use super::auth::{self, SessionToken};
use super::bots;
use super::chat::ChatStarted;
use super::foreman::{self, Control, ForemanView, Outcome, StartForeman, Target};
use super::hooks;
use super::http::{self, Rejected, Reply, Request};
use super::nesting::{self, TitleSource};
use super::pr::PrSource;
use super::settings::WebConfig;
use super::start::{StartError, StartRequest};
use crate::agent_error::{self, AgentErrorKind};
use crate::bot_store::BotStore;
use crate::events::{EventEnvelope, SubscriptionItem, Topic, subscribe};

const SSE_TOPICS: &[Topic] = &[
    Topic::AgentStatus,
    Topic::PaneLifecycle,
    Topic::Foreman,
    Topic::GitPr,
];

pub struct App {
    pub token: SessionToken,
    pub agents: Box<dyn AgentSource>,
    pub settings: WebConfig,
    pub state_dir: PathBuf,
    pub titles: Box<dyn TitleSource>,
    pub prs: Box<dyn PrSource>,
    pub event_instance: Option<String>,
}

pub fn bind(port: u16) -> Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .with_context(|| format!("Failed to listen on 127.0.0.1:{port}"))
}

pub fn local_port(listener: &TcpListener) -> Result<u16> {
    Ok(listener.local_addr()?.port())
}

pub fn spawn(listener: TcpListener, app: Arc<App>) {
    std::thread::spawn(move || {
        let open = Arc::new(());
        let sse_open = Arc::new(AtomicUsize::new(0));
        listener.incoming().for_each(|accepted| match accepted {
            Ok(stream) => dispatch(stream, &app, &open, &sse_open),
            Err(error) => {
                tracing::warn!(%error, "web: failed to accept a connection");
                std::thread::sleep(app.settings.request_timeout());
            }
        });
    });
}

fn dispatch(stream: TcpStream, app: &Arc<App>, open: &Arc<()>, sse_open: &Arc<AtomicUsize>) {
    if Arc::strong_count(open) > app.settings.max_connections() {
        return;
    }
    let (app, slot, sse_open) = (app.clone(), open.clone(), sse_open.clone());
    std::thread::spawn(move || {
        handle(&app, &stream, &sse_open);
        drop(slot);
    });
}

fn handle(app: &App, stream: &TcpStream, sse_open: &Arc<AtomicUsize>) {
    let request = match http::read_request(stream, &app.settings) {
        Ok(request) => request,
        Err(Rejected::Malformed) => {
            send_reply(stream, failure(400, "malformed request"), &app.settings);
            return;
        }
        Err(Rejected::TooLarge) => {
            send_reply(stream, failure(413, "request too large"), &app.settings);
            return;
        }
        Err(Rejected::Gone(error)) => {
            tracing::debug!(%error, "web: no request");
            return;
        }
    };
    let (path, _) = request.url.split_once('?').unwrap_or((&request.url, ""));
    if request.method == "GET" && path == "/api/events" {
        if !is_authorized(app, &request) {
            send_reply(
                stream,
                failure(401, "missing or invalid token"),
                &app.settings,
            );
        } else {
            stream_events(app, stream, sse_open);
        }
        return;
    }
    let reply = route(app, &request);
    send_reply(stream, reply, &app.settings);
}

fn send_reply(stream: &TcpStream, reply: Reply, settings: &WebConfig) {
    let reply = reply
        .with_header("X-Content-Type-Options", "nosniff")
        .with_header("Referrer-Policy", "no-referrer");
    if let Err(error) = http::respond(stream, reply, settings) {
        tracing::debug!(%error, "web: client went away");
    }
}

struct SseSlot<'a> {
    counter: &'a AtomicUsize,
}

impl<'a> SseSlot<'a> {
    fn try_acquire(counter: &'a AtomicUsize, limit: usize) -> Option<Self> {
        counter
            .try_update(Ordering::AcqRel, Ordering::Relaxed, |current| {
                (current < limit).then_some(current + 1)
            })
            .ok()
            .map(|_| Self { counter })
    }
}

impl Drop for SseSlot<'_> {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

fn format_sse_event(event: &EventEnvelope) -> Option<String> {
    let data = serde_json::to_string(event).ok()?;
    Some(format!(
        "id: {}\nevent: {}\ndata: {data}\n\n",
        event.seq,
        event.topic.as_str()
    ))
}

fn format_sse_resync(topic: Topic, earliest_seq: u64) -> String {
    format!(
        "event: resync\ndata: {{\"topic\":\"{}\",\"earliest_seq\":{earliest_seq}}}\n\n",
        topic.as_str()
    )
}

fn stream_events(app: &App, mut stream: &TcpStream, sse_open: &AtomicUsize) {
    let Some(_slot) = SseSlot::try_acquire(sse_open, app.settings.sse_max_clients()) else {
        send_reply(
            stream,
            failure(503, "too many event stream clients"),
            &app.settings,
        );
        return;
    };
    let Some(instance_id) = app.event_instance.as_deref() else {
        send_reply(
            stream,
            failure(503, "event broker unavailable"),
            &app.settings,
        );
        return;
    };
    let Ok(mut sub) = subscribe(instance_id, SSE_TOPICS, &HashMap::new()) else {
        send_reply(
            stream,
            failure(503, "event broker unavailable"),
            &app.settings,
        );
        return;
    };
    let _ = stream.set_write_timeout(Some(app.settings.request_timeout()));
    let head = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: text/event-stream\r\n",
        "Cache-Control: no-cache\r\n",
        "Connection: close\r\n",
        "X-Accel-Buffering: no\r\n",
        "X-Content-Type-Options: nosniff\r\n",
        "Referrer-Policy: no-referrer\r\n",
        "\r\n",
        ": connected\n\n"
    );
    if stream.write_all(head.as_bytes()).is_err() || stream.flush().is_err() {
        return;
    }
    let heartbeat = app.settings.sse_heartbeat();
    loop {
        let frame = match sub.recv_timeout(heartbeat) {
            SubscriptionItem::Event(event) => match format_sse_event(&event) {
                Some(frame) => frame,
                None => continue,
            },
            SubscriptionItem::ResyncRequired {
                topic,
                earliest_seq,
            } => format_sse_resync(topic, earliest_seq),
            SubscriptionItem::Timeout => ": keepalive\n\n".to_string(),
            SubscriptionItem::Disconnected => break,
        };
        if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Write);
}

fn route(app: &App, request: &Request) -> Reply {
    let (path, query) = request.url.split_once('?').unwrap_or((&request.url, ""));
    if path.starts_with("/hooks/") {
        return hooks::receive(
            &app.state_dir,
            app.event_instance.as_deref(),
            app.settings.webhooks_over_tailscale(),
            request,
            crate::costs::ledger::now_unix_secs(),
        );
    }
    if path.starts_with("/api/") && !is_authorized(app, request) {
        return failure(401, "missing or invalid token");
    }
    if request.method == "POST" && path.starts_with("/api/") && !is_same_origin(request) {
        return failure(403, "cross-origin request refused");
    }
    match (request.method.as_str(), path) {
        ("GET", "/healthz") => json(200, &serde_json::json!({"ok": true})),
        ("GET", "/auth") => pair_by_link(app, request, query),
        ("POST", "/auth") => pair_by_form(app, request),
        ("GET", "/api/agents") => agent_list(app, request),
        ("GET", "/api/graph") => graph(app, request),
        ("GET", _) if path.starts_with("/api/agents/") && path.ends_with("/messages") => {
            agent_messages(app, path, query)
        }
        ("GET", _) if path.starts_with("/api/agents/") => agent_output(app, request, path, query),
        ("GET", "/api/bots") => bots_status(app, request),
        ("GET", _) if path.starts_with("/api/bots/") => bot_get(app, path),
        ("GET", "/api/foreman") => foreman_status(app, request),
        ("GET", "/api/start-options") => start_options(app),
        ("GET", "/api/chat") => chat_status(app),
        ("GET", _) => asset(path),
        ("POST", _) if path.starts_with("/api/agents/") => agent_input(app, request, path),
        ("POST", "/api/foreman/start") => start_foreman(app, request),
        ("POST", _) if path.starts_with("/api/foreman/") => foreman_control(app, request, path),
        ("POST", "/api/orchestrators") => start_orchestrator(app, request),
        ("POST", "/api/chat/start") => start_chat(app, request),
        ("POST", _) if path.starts_with("/api/bots/") => bot_post(app, request, path),
        _ => failure(404, "not found"),
    }
}

fn is_authorized(app: &App, request: &Request) -> bool {
    app.token
        .authorizes(request.header("Authorization"), request.header("Cookie"))
}

fn is_same_origin(request: &Request) -> bool {
    auth::verify_csrf_origin(
        request.header("Origin"),
        request.header("Host"),
        request.header("Sec-Fetch-Site"),
    )
}

fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

pub(super) fn json<T: Serialize>(status: u16, value: &T) -> Reply {
    let body = serde_json::to_vec(value).expect("response types serialize");
    Reply::new(status, body)
        .with_header("Content-Type", "application/json")
        .with_header("Cache-Control", "no-store")
}

fn failure(status: u16, message: &str) -> Reply {
    json(status, &serde_json::json!({"error": message}))
}

fn session_cookie(app: &App, request: &Request) -> String {
    let https = request.header("X-Forwarded-Proto") == Some("https");
    app.token.set_cookie_header(https)
}

fn pair_by_link(app: &App, request: &Request, query: &str) -> Reply {
    if !query_param(query, "token").is_some_and(|t| app.token.verify(t)) {
        return failure(401, "missing or invalid token");
    }
    Reply::new(303, Vec::new())
        .with_header("Location", "/")
        .with_header("Cache-Control", "no-store")
        .with_header("Set-Cookie", session_cookie(app, request))
}

#[derive(serde::Deserialize)]
struct PairRequest {
    token: String,
}

fn pair_by_form(app: &App, request: &Request) -> Reply {
    let Ok(pair) = serde_json::from_slice::<PairRequest>(&request.body) else {
        return failure(400, "expected {\"token\": \"...\"}");
    };
    if !app.token.verify(&pair.token) {
        return failure(401, "missing or invalid token");
    }
    json(200, &serde_json::json!({"ok": true}))
        .with_header("Set-Cookie", session_cookie(app, request))
}

fn versioned<T: Serialize, V: Serialize>(request: &Request, value: &T, version: &V) -> Reply {
    let bytes = serde_json::to_vec(version).expect("response types serialize");
    let hash: String = Sha256::digest(&bytes)[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let etag = format!("\"{hash}\"");
    let reply = if request.header("If-None-Match") == Some(etag.as_str()) {
        Reply::new(304, Vec::new()).with_header("Cache-Control", "no-store")
    } else {
        json(200, value)
    };
    reply.with_header("ETag", etag.as_str())
}

fn unavailable(error: anyhow::Error) -> Reply {
    tracing::warn!(error = %format!("{error:#}"), "web: failed to read agents");
    failure(503, &format!("{error:#}"))
}

fn agent_list(app: &App, request: &Request) -> Reply {
    let list = match app.agents.list() {
        Ok(list) => list,
        Err(error) => return unavailable(error),
    };
    versioned(request, &list, &list.without_clock())
}

fn graph(app: &App, request: &Request) -> Reply {
    let reply = match app.agents.graph() {
        Ok(reply) => reply,
        Err(error) => return unavailable(error),
    };
    versioned(request, &reply, &reply.without_clock())
}

fn agent_output(app: &App, request: &Request, path: &str, query: &str) -> Reply {
    let Some(segment) = path
        .strip_prefix("/api/agents/")
        .and_then(|rest| rest.strip_suffix("/output"))
    else {
        return failure(404, "not found");
    };
    let Ok(pane_id) = percent_decode_str(segment).decode_utf8() else {
        return failure(400, "bad pane id encoding");
    };
    let requested = query_param(query, "lines").and_then(|n| n.parse().ok());
    let lines = app.settings.output_lines(requested);
    match app.agents.output(&pane_id, lines) {
        Ok(Some(output)) => versioned(request, &output, &output),
        Ok(None) => failure(404, "no such agent"),
        Err(error) => unavailable(error),
    }
}

fn agent_messages(app: &App, path: &str, query: &str) -> Reply {
    let Some(segment) = path
        .strip_prefix("/api/agents/")
        .and_then(|rest| rest.strip_suffix("/messages"))
    else {
        return failure(404, "not found");
    };
    let Ok(pane_id) = percent_decode_str(segment).decode_utf8() else {
        return failure(400, "bad pane id encoding");
    };
    let after = query_param(query, "after").unwrap_or("");
    match app.agents.messages(&pane_id, after) {
        Ok(Some(response)) => json(200, &response),
        Ok(None) => failure(404, "no such agent"),
        Err(error) => unavailable(error),
    }
}

fn agent_input(app: &App, request: &Request, path: &str) -> Reply {
    let Some((segment, action)) = path
        .strip_prefix("/api/agents/")
        .and_then(|rest| rest.split_once('/'))
    else {
        return failure(404, "not found");
    };
    let Ok(pane_id) = percent_decode_str(segment).decode_utf8() else {
        return failure(400, "bad pane id encoding");
    };
    match action {
        "send" => send_prompt(app, &pane_id, &request.body),
        "key" => send_key(app, &pane_id, &request.body),
        _ => failure(404, "not found"),
    }
}

#[derive(serde::Deserialize)]
struct SendPromptRequest {
    text: String,
}

#[derive(serde::Deserialize)]
struct StartChatRequest {
    #[serde(default)]
    new: bool,
}

#[derive(serde::Deserialize)]
struct SendKeyRequest {
    key: WebKey,
    dialog: Option<String>,
}

fn send_prompt(app: &App, pane_id: &str, body: &[u8]) -> Reply {
    let Ok(prompt) = serde_json::from_slice::<SendPromptRequest>(body) else {
        return failure(400, "expected {\"text\": \"...\"}");
    };
    let text = prompt.text.trim_end_matches('\n');
    if text.trim().is_empty() {
        return failure(400, "nothing to send");
    }
    match app.agents.send_prompt(pane_id, text) {
        Ok(true) => json(200, &serde_json::json!({"ok": true})),
        Ok(false) => failure(404, "no such agent"),
        Err(error) => refused(error),
    }
}

fn send_key(app: &App, pane_id: &str, body: &[u8]) -> Reply {
    let Ok(request) = serde_json::from_slice::<SendKeyRequest>(body) else {
        return failure(400, "unknown key");
    };
    match app
        .agents
        .send_key(pane_id, request.key, request.dialog.as_deref())
    {
        Ok(KeyOutcome::Sent(keys)) => json(
            200,
            &serde_json::json!({"ok": true, "sent": keys.join(" ")}),
        ),
        Ok(KeyOutcome::NoAgent) => failure(404, "no such agent"),
        Ok(KeyOutcome::Detached) => failure(422, "this remote agent has no local pane"),
        Err(error) => refused(error),
    }
}

fn chat_status(app: &App) -> Reply {
    match app.agents.chat_status() {
        Ok(status) => json(200, &status),
        Err(error) => unavailable(error),
    }
}

fn start_chat(app: &App, request: &Request) -> Reply {
    let Ok(start) = serde_json::from_slice::<StartChatRequest>(&request.body) else {
        return failure(400, "expected {\"new\": true or false}");
    };
    chat_started(app.agents.start_chat(start.new))
}

fn chat_started(result: anyhow::Result<ChatStarted>) -> Reply {
    match result {
        Ok(started) => json(200, &started),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "web: failed to start the chat");
            failure(409, &format!("The chat could not start: {error:#}"))
        }
    }
}

fn bot_route<'a>(app: &App, path: &'a str) -> Result<(String, &'a str), Reply> {
    let (segment, action) = path
        .strip_prefix("/api/bots/")
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(|| failure(404, "not found"))?;
    let id = percent_decode_str(segment)
        .decode_utf8()
        .map_err(|_| failure(400, "bad bot id encoding"))?;
    let listing = BotStore::new(&app.state_dir).list().map_err(unavailable)?;
    if listing.bots.iter().any(|bot| bot.id == id) {
        return Ok((id.into_owned(), action));
    }
    let damaged = listing.damaged.iter().find(|entry| {
        entry
            .dir
            .file_name()
            .is_some_and(|name| name == id.as_ref())
    });
    Err(match damaged {
        Some(entry) => failure(409, &entry.error),
        None => failure(404, "no such bot"),
    })
}

fn bot_get(app: &App, path: &str) -> Reply {
    let (id, action) = match bot_route(app, path) {
        Ok(found) => found,
        Err(reply) => return reply,
    };
    if action != "chat" {
        return failure(404, "not found");
    }
    match app.agents.bot_chat_status(&id) {
        Ok(status) => json(200, &status),
        Err(error) => unavailable(error),
    }
}

fn bot_post(app: &App, request: &Request, path: &str) -> Reply {
    let (id, action) = match bot_route(app, path) {
        Ok(found) => found,
        Err(reply) => return reply,
    };
    let paused = match action {
        "chat/start" => return start_bot_chat(app, request, &id),
        "pause" => true,
        "resume" => false,
        _ => return failure(404, "not found"),
    };
    match app.agents.pause_bot(&id, paused) {
        Ok(()) => json(200, &serde_json::json!({"ok": true})),
        Err(error) => failure(409, &format!("{error:#}")),
    }
}

fn start_bot_chat(app: &App, request: &Request, id: &str) -> Reply {
    let Ok(start) = serde_json::from_slice::<StartChatRequest>(&request.body) else {
        return failure(400, "expected {\"new\": true or false}");
    };
    chat_started(app.agents.start_bot_chat(id, start.new))
}

fn refused(error: anyhow::Error) -> Reply {
    match agent_error::kind_of(&error) {
        Some(AgentErrorKind::Gone | AgentErrorKind::NotFound) => {
            failure(404, &format!("{error:#}"))
        }
        Some(_) => failure(409, &format!("{error:#}")),
        None => unavailable(error),
    }
}

fn unreadable(error: anyhow::Error) -> Reply {
    tracing::warn!(error = %format!("{error:#}"), "web: failed to read foreman");
    failure(500, &format!("{error:#}"))
}

fn no_foreman() -> Reply {
    failure(404, "no foreman has been started")
}

fn bots_status(app: &App, request: &Request) -> Reply {
    let found = match app.agents.bots() {
        Ok(found) => found,
        Err(error) => return unavailable(error),
    };
    let mut foremen = match foreman::readable(&app.state_dir) {
        Ok(foremen) => foremen,
        Err(error) => return unreadable(error),
    };
    nest(app, &mut foremen);
    let orphans = app
        .agents
        .foreman_rows()
        .inspect_err(|error| {
            tracing::warn!(error = %format!("{error:#}"), "web: failed to read foreman rows");
        })
        .map(|rows| {
            rows.into_iter()
                .filter(|row| row.orchestrator_without_foreman)
                .map(|row| row.repo)
                .collect()
        })
        .unwrap_or_default();
    let body = bots::view(
        &found,
        foremen,
        orphans,
        app.settings.input_timeout_ms(),
        time::OffsetDateTime::now_utc(),
    );
    versioned(request, &body, &body)
}

fn foreman_status(app: &App, request: &Request) -> Reply {
    let rows = match app.agents.foreman_rows() {
        Ok(rows) => rows,
        Err(error) => return unreadable(error),
    };
    match foreman::list(&app.state_dir) {
        Ok(listing) if listing.foremen.is_empty() && rows.is_empty() => no_foreman(),
        Ok(mut listing) => {
            nest(app, &mut listing.foremen);
            let body = serde_json::json!({
                "rows": rows,
                "foremen": listing.foremen,
                "warnings": listing.warnings,
                "timeout_ms": app.settings.input_timeout_ms(),
            });
            versioned(request, &body, &body)
        }
        Err(error) => unreadable(error),
    }
}

fn nest(app: &App, foremen: &mut [ForemanView]) {
    let agents = app
        .agents
        .list()
        .map(|list| list.agents)
        .unwrap_or_default();
    let runs = crate::xdg::state_dir()
        .ok()
        .and_then(|dir| Some(dir.parent()?.join("dotagents/run-facts.jsonl")))
        .map(|path| nesting::read_runs(&path))
        .unwrap_or_default();
    for foreman in foremen {
        foreman.items = nesting::items(
            foreman.in_flight(),
            &agents,
            &runs,
            app.titles.as_ref(),
            app.prs.as_ref(),
        );
    }
}

fn foreman_control(app: &App, request: &Request, path: &str) -> Reply {
    let Some(control) = path.strip_prefix("/api/foreman/").and_then(Control::parse) else {
        return failure(404, "not found");
    };
    let target = if request.body.is_empty() {
        Ok(Target::default())
    } else {
        serde_json::from_slice::<Target>(&request.body)
    };
    let Ok(target) = target else {
        return failure(400, "expected {\"loop_id\": \"...\"}");
    };
    match foreman::control(&app.state_dir, control, target) {
        Ok(Outcome::Done(message)) => {
            json(200, &serde_json::json!({"ok": true, "message": message}))
        }
        Ok(Outcome::NoForeman) => no_foreman(),
        Ok(Outcome::Ambiguous) => failure(409, "several foremen; name one with loop_id"),
        Ok(Outcome::Refused(error)) => failure(409, &format!("{error:#}")),
        Err(error) => unreadable(error),
    }
}

fn start_options(app: &App) -> Reply {
    match app.agents.start_options() {
        Ok(options) => json(200, &options),
        Err(error) => unavailable(error),
    }
}

fn start_orchestrator(app: &App, request: &Request) -> Reply {
    let Ok(start) = serde_json::from_slice::<StartRequest>(&request.body) else {
        return failure(
            400,
            "expected {\"place\", \"harness\", \"model\", \"effort\"?, \"codemaxxing\"?, \"new\"?}",
        );
    };
    match app.agents.start_orchestrator(&start) {
        Ok(started) => json(200, &started),
        Err(StartError::Invalid(message)) => failure(400, &message),
        Err(StartError::Failed(error)) => {
            tracing::warn!(error = %format!("{error:#}"), "web: failed to start an orchestrator");
            failure(409, &format!("{error:#}"))
        }
    }
}

fn start_foreman(app: &App, request: &Request) -> Reply {
    let Ok(start) = serde_json::from_slice::<StartForeman>(&request.body) else {
        return failure(400, "expected {\"place\", \"objective\"?}");
    };
    match app.agents.start_foreman(&start) {
        Ok(message) => json(200, &serde_json::json!({"ok": true, "message": message})),
        Err(StartError::Invalid(message)) => failure(400, &message),
        Err(StartError::Failed(error)) => {
            tracing::warn!(error = %format!("{error:#}"), "web: failed to start the foreman");
            failure(409, &format!("{error:#}"))
        }
    }
}

fn asset(path: &str) -> Reply {
    let Some(asset) = assets::find(path) else {
        return failure(404, "not found");
    };
    Reply::new(200, asset.body.to_vec())
        .with_header("Content-Type", asset.content_type)
        .with_header("Cache-Control", "no-cache")
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    use super::*;
    use crate::command::foreman_store::{
        Action, ConfigSnapshot, InFlight, PolicyPause, Record, State, Store, Window,
    };
    use crate::web::agents::{AgentListResponse, AgentOutputResponse, InputTiming};
    use crate::web::chat::{ChatStarted, ChatStatus};
    use crate::web::conversation::MessagesResponse;
    use crate::web::start::{Place, StartOptions, Started};

    struct NoTitles;

    impl TitleSource for NoTitles {
        fn title(&self, _repo: &str, _issue: u64) -> Option<String> {
            None
        }
    }

    struct NoPrs;

    impl PrSource for NoPrs {
        fn pr(
            &self,
            _repo: &str,
            _issue: u64,
            _branches: &[String],
        ) -> Option<crate::web::pr::PrView> {
            None
        }
    }

    #[derive(Default)]
    struct FakeAgents {
        inputs: Arc<Mutex<Vec<String>>>,
        rows: Vec<crate::command::foreman_overview::Row>,
    }

    impl FakeAgents {
        fn record(&self, input: String) {
            self.inputs.lock().unwrap().push(input);
        }
    }

    impl AgentSource for FakeAgents {
        fn foreman_rows(&self) -> Result<Vec<crate::command::foreman_overview::Row>> {
            Ok(self.rows.clone())
        }

        fn list(&self) -> Result<AgentListResponse> {
            Ok(AgentListResponse {
                generated_at: 1,
                agents: Vec::new(),
            })
        }

        fn graph(&self) -> Result<crate::web::graph::GraphResponse> {
            let clock = self.inputs.lock().unwrap().len() as u64;
            Ok(crate::web::graph::GraphResponse {
                generated_at: clock,
                history_error: None,
                teams: Vec::new(),
            })
        }

        fn output(&self, pane_id: &str, lines: u16) -> Result<Option<AgentOutputResponse>> {
            Ok((pane_id == "%42").then(|| AgentOutputResponse {
                pane_id: pane_id.to_string(),
                status: "waiting",
                waiting_reason: None,
                output: format!("lines={lines}"),
                dialog: None,
                input: InputTiming::from(&WebConfig::default()),
            }))
        }

        fn messages(&self, pane_id: &str, after: &str) -> Result<Option<MessagesResponse>> {
            self.record(format!("messages {pane_id} after={after}"));
            Ok((pane_id == "%42").then(MessagesResponse::pane))
        }

        fn send_prompt(&self, pane_id: &str, text: &str) -> Result<bool> {
            if pane_id == "%7" {
                let kind = AgentErrorKind::Waiting;
                return Err(agent_error::AgentError::error(kind, "waiting on a dialog"));
            }
            self.record(format!("{pane_id} {text}"));
            Ok(pane_id == "%42")
        }

        fn send_key(&self, pane_id: &str, key: WebKey, seen: Option<&str>) -> Result<KeyOutcome> {
            if seen == Some("stale") {
                let kind = agent_error::AgentErrorKind::Waiting;
                return Err(agent_error::AgentError::error(kind, "the dialog changed"));
            }
            self.record(format!("{pane_id} {key:?}"));
            Ok(match pane_id {
                "%42" => KeyOutcome::Sent(vec!["C-c".to_string()]),
                "%9" => KeyOutcome::Detached,
                _ => KeyOutcome::NoAgent,
            })
        }

        fn chat_status(&self) -> Result<ChatStatus> {
            self.record("chat status".to_string());
            Ok(ChatStatus {
                supported: true,
                harness: "Claude".to_string(),
                chat: None,
            })
        }

        fn start_chat(&self, new: bool) -> Result<ChatStarted> {
            self.record(format!("chat start new={new}"));
            if new {
                anyhow::bail!("claude: command not found");
            }
            Ok(ChatStarted {
                pane_id: "%3".to_string(),
                notice: None,
            })
        }

        fn bot_chat_status(&self, id: &str) -> Result<ChatStatus> {
            self.record(format!("bot chat status {id}"));
            Ok(ChatStatus {
                supported: true,
                harness: "Claude".to_string(),
                chat: None,
            })
        }

        fn start_bot_chat(&self, id: &str, new: bool) -> Result<ChatStarted> {
            self.record(format!("bot chat start {id} new={new}"));
            if new {
                anyhow::bail!("claude: command not found");
            }
            Ok(ChatStarted {
                pane_id: "%4".to_string(),
                notice: Some("This bot won't hear about its work".to_string()),
            })
        }

        fn pause_bot(&self, id: &str, paused: bool) -> Result<()> {
            let input = format!("bot {id} paused={paused}");
            let is_repeated = self.inputs.lock().unwrap().contains(&input);
            self.record(input);
            anyhow::ensure!(!is_repeated, "the bot's record could not be written");
            Ok(())
        }

        fn start_options(&self) -> Result<StartOptions> {
            Ok(StartOptions {
                places: vec![Place {
                    id: "p1".to_string(),
                    session: "main".to_string(),
                    dir: PathBuf::from("/code/app"),
                    label: "main · app".to_string(),
                    codemaxxing: false,
                    orchestrators: Vec::new(),
                }],
                harnesses: Vec::new(),
                default_harness: "claude".to_string(),
                default_effort: "high".to_string(),
            })
        }

        fn start_orchestrator(&self, request: &StartRequest) -> Result<Started, StartError> {
            self.record(format!("start {} {}", request.place, request.harness));
            match request.place.as_str() {
                "p1" => Ok(Started {
                    pane_id: "%5".to_string(),
                    window_name: "orchestrator".to_string(),
                    started: true,
                }),
                "gone" => Err(StartError::Failed(anyhow::anyhow!("session main is gone"))),
                _ => Err(StartError::Invalid("unknown place".to_string())),
            }
        }

        fn start_foreman(&self, request: &StartForeman) -> Result<String, StartError> {
            self.record(format!(
                "foreman {} {}",
                request.place,
                request.objective.as_deref().unwrap_or("-")
            ));
            match request.place.as_str() {
                "p1" => Ok("foreman started in window 'foreman'".to_string()),
                "busy" => Err(StartError::Failed(anyhow::anyhow!(
                    "foreman is already running for this repository"
                ))),
                "bare" if request.objective.is_none() => {
                    Err(StartError::Invalid("an objective is required".to_string()))
                }
                _ => Err(StartError::Invalid("unknown place".to_string())),
            }
        }
    }

    struct Running {
        port: u16,
        token: String,
        inputs: Arc<Mutex<Vec<String>>>,
        state_dir: TempDir,
    }

    impl Running {
        fn start() -> Self {
            Self::with(WebConfig::default())
        }

        fn with(settings: WebConfig) -> Self {
            Self::build(settings, Vec::new())
        }

        fn build(settings: WebConfig, rows: Vec<crate::command::foreman_overview::Row>) -> Self {
            Self::build_with_events(settings, rows, None)
        }

        fn with_events(settings: WebConfig, event_instance: Option<String>) -> Self {
            Self::build_with_events(settings, Vec::new(), event_instance)
        }

        fn build_with_events(
            settings: WebConfig,
            rows: Vec<crate::command::foreman_overview::Row>,
            event_instance: Option<String>,
        ) -> Self {
            let listener = bind(0).unwrap();
            let token = SessionToken::generate().unwrap();
            let agents = FakeAgents {
                rows,
                ..FakeAgents::default()
            };
            let state_dir = TempDir::new().unwrap();
            let state_path = state_dir.path().to_path_buf();
            let running = Self {
                port: local_port(&listener).unwrap(),
                token: token.expose().to_string(),
                inputs: agents.inputs.clone(),
                state_dir,
            };
            let app = App {
                token,
                agents: Box::new(agents),
                settings,
                state_dir: state_path,
                titles: Box::new(NoTitles),
                prs: Box::new(NoPrs),
                event_instance,
            };
            spawn(listener, Arc::new(app));
            running
        }

        fn connect(&self) -> TcpStream {
            TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap()
        }

        fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> String {
            let mut stream = self.connect();
            write!(
                stream,
                "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut reply = Vec::new();
            stream.read_to_end(&mut reply).unwrap();
            String::from_utf8_lossy(&reply).into_owned()
        }

        fn get(&self, path: &str) -> String {
            let bearer = format!("Authorization: Bearer {}\r\n", self.token);
            self.send("GET", path, &bearer, "")
        }

        fn post(&self, path: &str, body: &str) -> String {
            let bearer = format!("Authorization: Bearer {}\r\n", self.token);
            self.send("POST", path, &bearer, body)
        }
    }

    fn status(reply: &str) -> &str {
        reply.split(' ').nth(1).unwrap_or_default()
    }

    fn header_value<'a>(reply: &'a str, name: &str) -> &'a str {
        reply
            .lines()
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.split_once(": "))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map_or("", |(_, value)| value)
    }

    #[test]
    fn listens_on_loopback_only() {
        let listener = bind(0).unwrap();

        assert!(listener.local_addr().unwrap().ip().is_loopback());
    }

    #[test]
    fn a_huge_content_length_is_refused_and_the_server_survives() {
        let server = Running::start();
        let mut stream = server.connect();
        write!(
            stream,
            "GET /healthz HTTP/1.1\r\nContent-Length: 1000000000000000\r\n\r\n"
        )
        .unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();

        assert_eq!(status(&reply), "413");
        assert_eq!(status(&server.send("GET", "/healthz", "", "")), "200");
    }

    #[test]
    fn unfinished_requests_neither_block_others_nor_stay_open() {
        let server = Running::with(WebConfig {
            request_timeout_secs: Some(1),
            ..WebConfig::default()
        });
        let mut stalled: Vec<TcpStream> = (0..8)
            .map(|_| {
                let mut stream = server.connect();
                write!(stream, "POST /auth HTTP/1.1\r\nContent-Length: 100\r\n\r\n").unwrap();
                stream
            })
            .collect();
        let started = Instant::now();

        assert_eq!(status(&server.send("GET", "/healthz", "", "")), "200");
        assert!(started.elapsed() < Duration::from_secs(1));
        let mut rest = Vec::new();
        stalled[0].read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty());
    }

    #[test]
    fn oversized_headers_and_chunked_bodies_are_refused() {
        let server = Running::start();
        let huge = format!("X-Big: {}\r\n", "x".repeat(20_000));

        assert_eq!(status(&server.send("GET", "/healthz", &huge, "")), "413");
        let chunked = server.send("POST", "/auth", "Transfer-Encoding: chunked\r\n", "");
        assert_eq!(status(&chunked), "400");
    }

    #[test]
    fn serves_the_shell_without_a_token() {
        let server = Running::start();
        let cases = [
            ("/", "text/html"),
            ("/app.css", "text/css"),
            ("/app.js", "text/javascript"),
            ("/format.js", "text/javascript"),
            ("/agents-view.js", "text/javascript"),
            ("/graph.css", "text/css"),
            ("/graph-model.js", "text/javascript"),
            ("/graph-layout.js", "text/javascript"),
            ("/graph-camera.js", "text/javascript"),
            ("/graph-draw.js", "text/javascript"),
            ("/graph-view.js", "text/javascript"),
            ("/bots-view.js", "text/javascript"),
            ("/bot-page.js", "text/javascript"),
            ("/quota-view.js", "text/javascript"),
            ("/agent-detail.js", "text/javascript"),
            ("/chat-view.js", "text/javascript"),
            ("/manifest.webmanifest", "application/manifest+json"),
            ("/markdown.js", "text/javascript"),
            ("/sw.js", "text/javascript"),
            ("/icon-192.png", "image/png"),
            ("/icon-512.png", "image/png"),
            ("/healthz", "application/json"),
        ];
        for (path, content_type) in cases {
            let reply = server.send("GET", path, "", "");

            assert_eq!(status(&reply), "200", "{path}");
            assert!(
                header_value(&reply, "Content-Type").starts_with(content_type),
                "{path}"
            );
            assert_eq!(header_value(&reply, "X-Content-Type-Options"), "nosniff");
        }
        assert_eq!(status(&server.send("GET", "/nope", "", "")), "404");
    }

    #[test]
    fn every_api_route_requires_the_token() {
        let server = Running::start();
        for path in [
            "/api/agents",
            "/api/agents/%2542/output",
            "/api/bots",
            "/api/events",
            "/api/chat",
            "/api/bots/abc/chat",
            "/api/other",
        ] {
            let reply = server.send("GET", path, "Authorization: Bearer wrong\r\n", "");

            assert_eq!(status(&reply), "401", "{path}");
        }
        assert_eq!(status(&server.send("POST", "/api/agents", "", "")), "401");
    }

    #[test]
    fn bots_route_returns_200_304_and_empty_200() {
        let server = Running::start();
        let empty = server.get("/api/bots");
        assert_eq!(status(&empty), "200");
        let parsed = body(&empty);
        assert_eq!(parsed["bots"], serde_json::json!([]));
        assert_eq!(parsed["unreadable"], serde_json::json!([]));
        assert_eq!(parsed["orphans"], serde_json::json!([]));
        assert_eq!(parsed["need_you"], 0);

        let etag = header_value(&empty, "ETag");
        let cached = server.send(
            "GET",
            "/api/bots",
            &format!(
                "Authorization: Bearer {}\r\nIf-None-Match: {etag}\r\n",
                server.token
            ),
            "",
        );
        assert_eq!(status(&cached), "304");
    }

    #[test]
    fn bots_route_refuses_unpaired_without_calling_source() {
        use crate::command::bots::{AnyBot, ForemanBot};
        use crate::command::dashboard::bots::{ForemanDetail, Loaded, LoadedBot, build_at};
        use crate::command::foreman_state::ForemanState;

        struct GuardedBots {
            called: Arc<Mutex<bool>>,
        }

        impl AgentSource for GuardedBots {
            fn list(&self) -> Result<AgentListResponse> {
                Ok(AgentListResponse {
                    generated_at: 0,
                    agents: Vec::new(),
                })
            }

            fn output(&self, _pane_id: &str, _lines: u16) -> Result<Option<AgentOutputResponse>> {
                Ok(None)
            }

            fn send_prompt(&self, _pane_id: &str, _text: &str) -> Result<bool> {
                Ok(false)
            }

            fn send_key(
                &self,
                _pane_id: &str,
                _key: WebKey,
                _seen: Option<&str>,
            ) -> Result<KeyOutcome> {
                Ok(KeyOutcome::NoAgent)
            }

            fn start_options(&self) -> Result<StartOptions> {
                anyhow::bail!("unused")
            }

            fn start_orchestrator(&self, _request: &StartRequest) -> Result<Started, StartError> {
                Err(StartError::Invalid("unused".to_string()))
            }

            fn start_foreman(&self, _request: &StartForeman) -> Result<String, StartError> {
                Err(StartError::Invalid("unused".to_string()))
            }

            fn bots(&self) -> Result<bots::Found> {
                *self.called.lock().unwrap() = true;
                let loaded = Loaded {
                    bots: vec![LoadedBot {
                        bot: AnyBot::Foreman(ForemanBot {
                            id: "secret-loop".to_string(),
                            name: "secret-bot".to_string(),
                            job: "secret".to_string(),
                            repos: [PathBuf::from("/repos/secret")],
                            dir: PathBuf::from("/state/secret"),
                            state: ForemanState::Running,
                            cycle: 1,
                            work: Vec::new(),
                            parked: Vec::new(),
                            last_decision: None,
                        }),
                        foreman: Some(ForemanDetail::default()),
                    }],
                    damaged: Vec::new(),
                    chat_agents: Vec::new(),
                    facts: Default::default(),
                };
                let nodes = build_at(
                    &loaded,
                    &[],
                    &HashMap::new(),
                    &HashMap::new(),
                    &HashMap::new(),
                    1,
                );
                Ok(bots::Found {
                    loaded,
                    nodes,
                    questions: HashMap::new(),
                    codemaxxing_repos: Default::default(),
                })
            }
        }

        let called = Arc::new(Mutex::new(false));
        let token = SessionToken::generate().unwrap();
        let state_dir = tempfile::tempdir().unwrap();
        let app = App {
            token,
            settings: WebConfig::default(),
            state_dir: state_dir.path().to_path_buf(),
            agents: Box::new(GuardedBots {
                called: Arc::clone(&called),
            }),
            titles: Box::new(NoTitles),
            prs: Box::new(NoPrs),
            event_instance: None,
        };
        for auth_header in [None, Some("Bearer wrong")] {
            let mut headers = Vec::new();
            if let Some(value) = auth_header {
                headers.push(("authorization".to_string(), value.to_string()));
            }
            let reply = route(&app, &Request::new("GET", "/api/bots", headers));
            assert_eq!(reply.status, 401);
            let text = String::from_utf8_lossy(reply.body());
            assert!(!text.contains("secret-bot"));
            assert!(!*called.lock().unwrap());
        }

        let authed_headers = vec![(
            "authorization".to_string(),
            format!("Bearer {}", app.token.expose()),
        )];
        let ok_reply = route(&app, &Request::new("GET", "/api/bots", authed_headers));
        assert_eq!(ok_reply.status, 200);
        let ok_text = String::from_utf8_lossy(ok_reply.body());
        assert!(ok_text.contains("secret-bot"));
        assert!(*called.lock().unwrap());
    }

    #[test]
    fn the_chat_routes_refuse_a_missing_or_wrong_token() {
        let server = Running::start();
        for headers in ["", "Authorization: Bearer wrong\r\n"] {
            let status_reply = server.send("GET", "/api/chat", headers, "");
            let start_reply = server.send("POST", "/api/chat/start", headers, "{}");

            assert_eq!(status(&status_reply), "401", "{headers:?}");
            assert_eq!(status(&start_reply), "401", "{headers:?}");
        }
        assert!(server.inputs.lock().unwrap().is_empty());
    }

    fn saved_bot(server: &Running, name: &str) -> String {
        let repo = server.state_dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        crate::test_support::init_repo(&repo);
        BotStore::new(server.state_dir.path())
            .create(
                name,
                "Watch the repository",
                &[repo.to_str().unwrap().to_string()],
                crate::bot_store::StartRules::default(),
            )
            .unwrap()
            .id
    }

    #[test]
    fn reading_a_bot_chat_status_does_not_start_it() {
        let server = Running::start();
        let id = saved_bot(&server, "helper");

        let reply = server.get(&format!("/api/bots/{id}/chat"));

        assert_eq!(status(&reply), "200");
        assert!(reply.contains(r#""chat":null"#));
        assert_eq!(
            *server.inputs.lock().unwrap(),
            [format!("bot chat status {id}")]
        );
    }

    #[test]
    fn starting_a_bot_chat_answers_with_its_pane_and_notice_or_the_reason() {
        let server = Running::start();
        let id = saved_bot(&server, "helper");
        let path = format!("/api/bots/{id}/chat/start");

        let started = server.post(&path, r#"{"new":false}"#);
        let failed = server.post(&path, r#"{"new":true}"#);

        assert!(started.contains(r#""pane_id":"%4""#));
        assert!(started.contains("won't hear about its work"));
        assert_eq!(status(&failed), "409");
        assert!(failed.contains("The chat could not start: claude: command not found"));
        assert_eq!(status(&server.post(&path, "junk")), "400");
    }

    #[test]
    fn pause_and_resume_reach_the_source_with_the_bot_id() {
        let server = Running::start();
        let id = saved_bot(&server, "helper");

        let paused = server.post(&format!("/api/bots/{id}/pause"), "");
        let resumed = server.post(&format!("/api/bots/{id}/resume"), "");

        assert_eq!([status(&paused), status(&resumed)], ["200", "200"]);
        assert_eq!(
            *server.inputs.lock().unwrap(),
            [
                format!("bot {id} paused=true"),
                format!("bot {id} paused=false")
            ]
        );
    }

    #[test]
    fn a_failed_pause_answers_with_its_reason() {
        let server = Running::start();
        let id = saved_bot(&server, "helper");
        let path = format!("/api/bots/{id}/pause");
        server.post(&path, "");

        let reply = server.post(&path, "");

        assert_eq!(status(&reply), "409");
        assert!(reply.contains("the bot's record could not be written"));
    }

    #[test]
    fn a_damaged_bot_answers_with_its_reason() {
        let server = Running::start();
        let id = saved_bot(&server, "helper");
        let record = BotStore::new(server.state_dir.path())
            .dir(&id)
            .join("bot.json");
        std::fs::write(record, "{").unwrap();

        let reply = server.get(&format!("/api/bots/{id}/chat"));

        assert_eq!(status(&reply), "409");
        assert!(reply.contains("bot.json"));
        assert!(server.inputs.lock().unwrap().is_empty());
    }

    #[test]
    fn an_unknown_bot_is_not_found_and_reaches_nothing() {
        let server = Running::start();
        saved_bot(&server, "helper");

        for id in ["..%2F..", "0123456789ab", "id-%2Fsrc%2Fa"] {
            let read = server.get(&format!("/api/bots/{id}/chat"));
            let paused = server.post(&format!("/api/bots/{id}/pause"), "");

            assert_eq!([status(&read), status(&paused)], ["404", "404"], "{id}");
        }
        assert!(server.inputs.lock().unwrap().is_empty());
    }

    #[test]
    fn reading_the_chat_status_does_not_start_it() {
        let server = Running::start();

        let reply = server.get("/api/chat");

        assert_eq!(status(&reply), "200");
        assert!(reply.contains(r#""chat":null"#));
        assert_eq!(*server.inputs.lock().unwrap(), ["chat status"]);
    }

    #[test]
    fn starting_the_chat_answers_with_its_pane_or_the_reason() {
        let server = Running::start();

        let started = server.post("/api/chat/start", r#"{"new":false}"#);
        let failed = server.post("/api/chat/start", r#"{"new":true}"#);

        assert_eq!(status(&started), "200");
        assert!(started.contains(r#""pane_id":"%3""#));
        assert_eq!(status(&failed), "409");
        assert!(failed.contains("The chat could not start: claude: command not found"));
        assert_eq!(status(&server.post("/api/chat/start", "junk")), "400");
    }

    #[test]
    fn pairing_link_sets_a_cookie_and_redirects() {
        let server = Running::start();
        let path = format!("/auth?token={}", server.token);

        let plain = server.send("GET", &path, "", "");
        let proxied = server.send("GET", &path, "X-Forwarded-Proto: https\r\n", "");

        assert_eq!(status(&plain), "303");
        assert_eq!(header_value(&plain, "Location"), "/");
        assert_eq!(header_value(&plain, "Cache-Control"), "no-store");
        let cookie = header_value(&plain, "Set-Cookie");
        assert!(cookie.contains("HttpOnly; SameSite=Strict; Path=/"));
        assert!(!cookie.contains("Secure"));
        assert!(header_value(&proxied, "Set-Cookie").contains("Secure"));

        let session = format!("Cookie: {}\r\n", cookie.split(';').next().unwrap());
        assert_eq!(
            status(&server.send("GET", "/api/agents", &session, "")),
            "200"
        );
        assert_eq!(
            status(&server.send("GET", "/auth?token=wrong", "", "")),
            "401"
        );
    }

    #[test]
    fn pairing_form_checks_the_token_and_the_body_size() {
        let server = Running::start();
        let right = format!(r#"{{"token":"{}"}}"#, server.token);
        let huge = "x".repeat(WebConfig::default().max_body_bytes() as usize + 1);

        let reply = server.send("POST", "/auth", "", &right);

        assert_eq!(status(&reply), "200");
        assert!(!header_value(&reply, "Set-Cookie").is_empty());
        assert_eq!(
            status(&server.send("POST", "/auth", "", r#"{"token":"no"}"#)),
            "401"
        );
        assert_eq!(status(&server.send("POST", "/auth", "", "junk")), "400");
        assert_eq!(status(&server.send("POST", "/auth", "", &huge)), "413");
    }

    #[test]
    fn unchanged_agent_list_answers_304() {
        let server = Running::start();
        let first = server.get("/api/agents");
        let etag = header_value(&first, "ETag");
        let headers = format!(
            "Authorization: Bearer {}\r\nIf-None-Match: {etag}\r\n",
            server.token
        );

        assert_eq!(status(&first), "200");
        let again = server.send("GET", "/api/agents", &headers, "");
        assert_eq!(status(&again), "304");
        assert_eq!(header_value(&again, "Content-Length"), "");
    }

    #[test]
    fn prompts_reach_the_decoded_pane_or_say_why_not() {
        let server = Running::start();
        let huge = format!(
            r#"{{"text":"{}"}}"#,
            "x".repeat(WebConfig::default().max_prompt_bytes() as usize)
        );
        let long = format!(r#"{{"text":"{}"}}"#, "x".repeat(10_000));
        let cases = [
            ("%2542", r#"{"text":"hi\n"}"#, "200"),
            ("%2542", long.as_str(), "200"),
            ("%2543", r#"{"text":"hi"}"#, "404"),
            ("%257", r#"{"text":"hi"}"#, "409"),
            ("%2542", r#"{"text":" \n "}"#, "400"),
            ("%2542", "junk", "400"),
            ("%FF", r#"{"text":"hi"}"#, "400"),
            ("%2542", huge.as_str(), "413"),
        ];
        for (pane, body, expected) in cases {
            let reply = server.post(&format!("/api/agents/{pane}/send"), body);

            assert_eq!(status(&reply), expected, "{pane}");
        }
        assert_eq!(server.inputs.lock().unwrap()[0], "%42 hi");
    }

    #[test]
    fn a_long_dialog_can_still_be_answered() {
        let server = Running::start();
        let body = format!(r#"{{"key":"yes","dialog":"{}"}}"#, "x".repeat(10_000));

        assert_eq!(status(&server.post("/api/agents/%2542/key", &body)), "200");
    }

    #[test]
    fn a_key_for_a_changed_dialog_is_refused_and_not_pressed() {
        let server = Running::start();
        let reply = server.post("/api/agents/%2542/key", r#"{"key":"2","dialog":"stale"}"#);

        assert_eq!(status(&reply), "409");
        assert!(server.inputs.lock().unwrap().is_empty());
    }

    #[test]
    fn keys_are_limited_to_the_allowlist_and_local_panes() {
        let server = Running::start();
        let cases = [
            ("%2542", r#"{"key":"ctrl-c"}"#, "200"),
            ("%2543", r#"{"key":"yes"}"#, "404"),
            ("%259", r#"{"key":"yes"}"#, "422"),
            ("%2542", r#"{"key":"C-d"}"#, "400"),
        ];
        for (pane, body, expected) in cases {
            let reply = server.post(&format!("/api/agents/{pane}/key"), body);

            assert_eq!(status(&reply), expected, "{body}");
        }
        assert!(
            server
                .post("/api/agents/%2542/key", r#"{"key":"ctrl-c"}"#)
                .contains(r#""sent":"C-c""#)
        );
    }

    #[test]
    fn cross_origin_posts_are_refused_before_reaching_an_agent() {
        let server = Running::start();
        let bearer = format!("Authorization: Bearer {}\r\n", server.token);
        let foreign = "Origin: http://evil.example";
        let cross_site = "Sec-Fetch-Site: cross-site";
        let cases = [
            (foreign, "/api/agents/%2542/send"),
            (foreign, "/api/agents/%2542/key"),
            (foreign, "/api/bots/abc/chat/start"),
            (foreign, "/api/bots/abc/pause"),
            (foreign, "/api/bots/abc/resume"),
            (cross_site, "/api/bots/abc/pause"),
            (cross_site, "/api/agents/%2542/send"),
            (cross_site, "/api/agents/%2542/key"),
        ];
        for (header, path) in cases {
            let headers = format!("{bearer}{header}\r\n");
            let reply = server.send("POST", path, &headers, r#"{"text":"hi"}"#);

            assert_eq!(status(&reply), "403", "{header} {path}");
        }
        assert!(server.inputs.lock().unwrap().is_empty());
        let own = format!("{bearer}Origin: http://localhost\r\n");
        let reply = server.send("POST", "/api/agents/%2542/send", &own, r#"{"text":"hi"}"#);
        assert_eq!(status(&reply), "200");
    }

    #[test]
    fn messages_are_token_protected_and_pass_the_cursor() {
        let server = Running::start();

        let denied = server.send("GET", "/api/agents/%2542/messages", "", "");
        let reply = server.get("/api/agents/%2542/messages?after=12");

        assert_eq!(status(&denied), "401");
        assert_eq!(status(&reply), "200");
        assert!(reply.contains(r#""source":"pane""#));
        assert_eq!(
            server.inputs.lock().unwrap().as_slice(),
            ["messages %42 after=12"]
        );
        assert_eq!(status(&server.get("/api/agents/%257/messages")), "404");
        assert_eq!(status(&server.get("/api/agents/%FF/messages")), "400");
    }

    #[test]
    fn output_decodes_pane_ids_and_clamps_lines() {
        let server = Running::start();
        let cases = [
            ("/api/agents/%2542/output", "lines=200"),
            ("/api/agents/%2542/output?lines=0", "lines=1\""),
            ("/api/agents/%2542/output?lines=999999", "lines=1000"),
        ];
        for (path, expected) in cases {
            let reply = server.get(path);

            assert_eq!(status(&reply), "200", "{path}");
            assert!(reply.contains(expected), "{path}");
        }
        assert_eq!(status(&server.get("/api/agents/%257/output")), "404");
        assert_eq!(status(&server.get("/api/agents/%FF/output")), "400");
    }

    fn foreman(server: &Running, repo: &str) -> Store {
        let repo = PathBuf::from(repo);
        let store = Store::for_repo(server.state_dir.path(), &repo);
        store.ensure_writable().unwrap();
        let mut record = Record {
            v: 1,
            loop_id: format!("id-{}", repo.display()),
            repo,
            objective: "ship it".to_string(),
            config: ConfigSnapshot {
                cycle_interval_secs: 600,
                boundary_poll_secs: 1,
                max_orchestrators: None,
            },
            cycle: 3,
            state: State::Running,
            paused_at: None,
            started_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
            last_decision: None,
            window: Some(Window {
                name: "foreman".to_string(),
                session: None,
                pane_id: "%1".to_string(),
            }),
            policy_state: Default::default(),
            attempts: Default::default(),
            breaker: Default::default(),
            parked: vec!["o/r#7".to_string()],
            in_flight: vec![InFlight {
                item: "o/r#8".to_string(),
                window: "w".to_string(),
                pane_id: "%2".to_string(),
                started_at: "2026-01-01T00:00:00Z".to_string(),
                ..InFlight::default()
            }],
            paused_until: None,
            logged_window_opening: None,
            policy_errors: 0,
        };
        store
            .record_decision(&mut record, Action::Start, "new loop")
            .unwrap();
        store
    }

    fn body(reply: &str) -> serde_json::Value {
        serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
    }

    fn state_of(store: &Store) -> State {
        store.load().unwrap().unwrap().state
    }

    #[test]
    fn foreman_status_has_the_record_and_the_last_twenty_decisions() {
        let server = Running::start();
        let store = foreman(&server, "/src/a");
        let mut record = store.load().unwrap().unwrap();
        for n in 0..25 {
            let reason = format!("tick {n}");
            store
                .record_decision(&mut record, Action::Tick, &reason)
                .unwrap();
        }

        let reply = server.get("/api/foreman");

        assert_eq!(status(&reply), "200");
        let shown = &body(&reply)["foremen"][0];
        assert_eq!(shown["state"], "running");
        assert_eq!(shown["cycle"], 3);
        assert_eq!(shown["window"]["name"], "foreman");
        assert_eq!(shown["in_flight"][0]["item"], "o/r#8");
        assert_eq!(body(&reply)["timeout_ms"], 30_000);
        assert_eq!(shown["parked"], serde_json::json!(["o/r#7"]));
        let decisions = shown["decisions"].as_array().unwrap();
        assert_eq!(decisions.len(), 20);
        assert_eq!(decisions[19]["reason"], "tick 24");
        assert_eq!(decisions[19]["label"], "checked in");
        assert!(shown["summary"]["waiting_on"].is_string());
    }

    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }

    fn sibling(store: &Store, suffix: &str) -> PathBuf {
        let name = store.dir().file_name().unwrap().to_string_lossy();
        store.dir().with_file_name(format!("{name}{suffix}"))
    }

    #[test]
    fn a_backup_copy_of_a_foreman_is_not_listed() {
        let server = Running::start();
        let store = foreman(&server, "/src/workmux");
        let backup = sibling(&store, ".bak-2026-12-19");
        copy_dir(store.dir(), &backup);
        let mut stopped = Store::at(backup.clone()).load().unwrap().unwrap();
        stopped.state = State::Stopped;
        Store::at(backup.clone()).save(&stopped).unwrap();

        let reply = server.get("/api/foreman");

        let shown = body(&reply);
        assert_eq!(shown["foremen"].as_array().unwrap().len(), 1);
        assert_eq!(shown["foremen"][0]["state"], "running");
        assert_eq!(shown["warnings"], serde_json::json!([]));
        assert!(backup.join("record.json").exists());
    }

    #[test]
    fn directories_that_are_not_foremen_are_skipped() {
        let server = Running::start();
        let store = foreman(&server, "/src/a");
        let root = store.dir().parent().unwrap().to_path_buf();
        std::fs::create_dir_all(root.join("empty-4ca055736785")).unwrap();
        copy_dir(store.dir(), &root.join("not-a-slug"));
        let locked = root.join("locked-4ca055736785");
        std::fs::create_dir_all(&locked).unwrap();
        let record = locked.join("record.json");
        std::fs::write(&record, "{}").unwrap();
        std::fs::set_permissions(&record, std::os::unix::fs::PermissionsExt::from_mode(0o000))
            .unwrap();

        let reply = server.get("/api/foreman");

        assert_eq!(status(&reply), "200");
        assert_eq!(body(&reply)["foremen"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn two_foremen_for_one_repo_show_the_newest_and_warn_about_the_other() {
        let server = Running::start();
        let store = foreman(&server, "/src/a");
        let other = server.state_dir.path().join("foreman/a-aaaaaaaaaaaa");
        copy_dir(store.dir(), &other);
        let mut older = Store::at(other).load().unwrap().unwrap();
        older.updated_at = "2025-01-01T00:00:00Z".to_string();
        older.loop_id = "older".to_string();
        Store::at(server.state_dir.path().join("foreman/a-aaaaaaaaaaaa"))
            .save(&older)
            .unwrap();

        let shown = body(&server.get("/api/foreman"));

        let foremen = shown["foremen"].as_array().unwrap();
        assert_eq!(foremen.len(), 1);
        assert_eq!(foremen[0]["loop_id"], "id-/src/a");
        let warnings = shown["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].as_str().unwrap().contains("a-aaaaaaaaaaaa"));
    }

    #[test]
    fn foreman_status_lists_repos_that_never_had_a_foreman() {
        use crate::command::foreman_overview::{Row, RowState};
        let row = Row {
            repo: "/src/bare".into(),
            state: RowState::NeverStarted,
            window_live: false,
            cycle: None,
            last_decision: None,
            orchestrator_without_foreman: true,
        };
        let server = Running::build(WebConfig::default(), vec![row]);

        let reply = server.get("/api/foreman");

        assert_eq!(status(&reply), "200");
        let shown = body(&reply);
        assert_eq!(shown["rows"][0]["state"], "never_started");
        assert_eq!(shown["rows"][0]["orchestrator_without_foreman"], true);
        assert_eq!(shown["foremen"], serde_json::json!([]));
    }

    #[test]
    fn without_a_foreman_the_routes_say_so() {
        let server = Running::start();

        for reply in [
            server.get("/api/foreman"),
            server.post("/api/foreman/pause", ""),
        ] {
            assert_eq!(status(&reply), "404");
            assert!(reply.contains("no foreman has been started"));
        }
    }

    #[test]
    fn an_unreadable_record_fails_only_the_foreman_routes() {
        let server = Running::start();
        let store = foreman(&server, "/src/a");
        std::fs::write(store.dir().join("record.json"), "{").unwrap();

        for reply in [
            server.get("/api/foreman"),
            server.post("/api/foreman/stop", ""),
        ] {
            assert_eq!(status(&reply), "500");
            assert!(reply.contains("Invalid foreman record"));
        }
        assert_eq!(status(&server.get("/api/agents")), "200");
    }

    #[test]
    fn foreman_routes_require_the_token_and_the_same_origin() {
        let server = Running::start();
        let store = foreman(&server, "/src/a");
        let foreign = format!(
            "Authorization: Bearer {}\r\nOrigin: http://evil.example\r\n",
            server.token
        );

        assert_eq!(status(&server.send("GET", "/api/foreman", "", "")), "401");
        for action in ["pause", "resume", "stop"] {
            let path = format!("/api/foreman/{action}");

            assert_eq!(status(&server.send("POST", &path, "", "")), "401");
            assert_eq!(status(&server.send("POST", &path, &foreign, "")), "403");
        }
        assert_eq!(state_of(&store), State::Running);
    }

    #[test]
    fn foreman_controls_change_the_record_like_the_cli() {
        let server = Running::start();
        let store = foreman(&server, "/src/a");
        let cases = [
            ("pause", "200", State::Paused),
            ("pause", "409", State::Paused),
            ("resume", "200", State::Running),
            ("stop", "200", State::Stopped),
            ("resume", "409", State::Stopped),
        ];
        for (action, expected, state) in cases {
            let reply = server.post(&format!("/api/foreman/{action}"), "");

            assert_eq!(status(&reply), expected, "{action}");
            assert_eq!(state_of(&store), state, "{action}");
        }
        assert_eq!(
            store.decisions().unwrap().last().unwrap().action,
            Action::Stopped
        );
    }

    #[test]
    fn with_several_foremen_a_control_needs_to_name_one() {
        let server = Running::start();
        let a = foreman(&server, "/src/a");
        let b = foreman(&server, "/src/b");

        let unnamed = server.post("/api/foreman/pause", "");
        let named = server.post("/api/foreman/pause", r#"{"loop_id":"id-/src/b"}"#);

        assert_eq!(status(&unnamed), "409");
        assert_eq!(status(&named), "200");
        assert_eq!(state_of(&a), State::Running);
        assert_eq!(state_of(&b), State::Paused);
    }

    #[test]
    fn an_unreadable_record_does_not_block_a_named_foreman() {
        let server = Running::start();
        let bad = foreman(&server, "/src/a");
        let good = foreman(&server, "/src/b");
        std::fs::write(bad.dir().join("record.json"), "{").unwrap();

        let reply = server.post("/api/foreman/stop", r#"{"loop_id":"id-/src/b"}"#);
        let lost = server.post("/api/foreman/stop", r#"{"loop_id":"id-/src/a"}"#);

        assert_eq!(status(&reply), "200");
        assert_eq!(state_of(&good), State::Stopped);
        assert_eq!(status(&lost), "500");
    }

    #[test]
    fn a_sleeping_foreman_says_so_and_can_be_resumed() {
        let server = Running::start();
        let store = foreman(&server, "/src/a");
        let mut record = store.load().unwrap().unwrap();
        record.paused_until = Some(PolicyPause {
            until: "2999-01-01T00:00:00Z".to_string(),
            reason: "quota".to_string(),
        });
        store.save(&record).unwrap();

        let shown = body(&server.get("/api/foreman"));
        let reply = server.post("/api/foreman/resume", "");

        assert_eq!(shown["foremen"][0]["sleeping"], true);
        assert_eq!(status(&reply), "200");
        assert!(store.load().unwrap().unwrap().paused_until.is_none());
    }

    const START: &str =
        r#"{"place":"p1","harness":"claude","model":"m","codemaxxing":false,"new":true}"#;

    #[test]
    fn start_options_list_the_places() {
        let server = Running::start();
        let reply = server.get("/api/start-options");

        assert_eq!(status(&reply), "200");
        assert_eq!(body(&reply)["places"][0]["id"], "p1");
        assert_eq!(
            status(&server.send("GET", "/api/start-options", "", "")),
            "401"
        );
    }

    #[test]
    fn starting_answers_for_what_the_start_did() {
        let server = Running::start();
        let post = |body: &str| server.post("/api/orchestrators", body);

        let started = post(START);
        assert_eq!(status(&started), "200");
        assert_eq!(body(&started)["pane_id"], "%5");
        let without_switch = START.replace(r#""codemaxxing":false,"#, "");
        assert_eq!(status(&post(&without_switch)), "200");
        assert_eq!(status(&post(&START.replace("p1", "elsewhere"))), "400");
        assert_eq!(status(&post(&START.replace("p1", "gone"))), "409");
        assert!(post(&START.replace("p1", "gone")).contains("session main is gone"));
        for malformed in ["", "{}", "not json", r#"{"place":1}"#] {
            assert_eq!(status(&post(malformed)), "400", "{malformed}");
        }
    }

    #[test]
    fn start_requires_the_token_and_the_same_origin() {
        let server = Running::start();
        let inputs = server.inputs.clone();

        assert_eq!(
            status(&server.send("POST", "/api/orchestrators", "", START)),
            "401"
        );
        let bearer = format!("Authorization: Bearer {}\r\n", server.token);
        for foreign in [
            "Origin: http://evil.example\r\n",
            "Sec-Fetch-Site: cross-site\r\n",
        ] {
            let reply = server.send(
                "POST",
                "/api/orchestrators",
                &format!("{bearer}{foreign}"),
                START,
            );
            assert_eq!(status(&reply), "403", "{foreign}");
        }
        assert!(inputs.lock().unwrap().is_empty());
    }

    #[test]
    fn starting_the_foreman_answers_for_what_the_start_did() {
        let server = Running::start();
        let post = |body: &str| server.post("/api/foreman/start", body);

        let started = post(r#"{"place":"p1","objective":"ship it"}"#);
        assert_eq!(status(&started), "200");
        assert!(started.contains("foreman started"));
        assert_eq!(status(&post(r#"{"place":"busy"}"#)), "409");
        assert!(post(r#"{"place":"busy"}"#).contains("already running"));
        assert_eq!(status(&post(r#"{"place":"bare"}"#)), "400");
        assert_eq!(status(&post(r#"{"place":"elsewhere"}"#)), "400");
        for malformed in ["", "{}", "not json", r#"{"place":1}"#] {
            assert_eq!(status(&post(malformed)), "400", "{malformed}");
        }
    }

    #[test]
    fn starting_the_foreman_requires_the_token_and_the_same_origin() {
        let server = Running::start();
        let inputs = server.inputs.clone();
        let start = r#"{"place":"p1","objective":"x"}"#;

        assert_eq!(
            status(&server.send("POST", "/api/foreman/start", "", start)),
            "401"
        );
        let bearer = format!("Authorization: Bearer {}\r\n", server.token);
        for foreign in [
            "Origin: http://evil.example\r\n",
            "Sec-Fetch-Site: cross-site\r\n",
        ] {
            let headers = format!("{bearer}{foreign}");
            let reply = server.send("POST", "/api/foreman/start", &headers, start);
            assert_eq!(status(&reply), "403", "{foreign}");
        }
        assert!(inputs.lock().unwrap().is_empty());
    }

    fn open_sse(server: &Running) -> TcpStream {
        let mut stream = server.connect();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(
            stream,
            "GET /api/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\n\r\n",
            server.token
        )
        .unwrap();
        stream
    }

    fn read_until_contains(stream: &mut TcpStream, needle: &str) -> String {
        read_until_all(stream, &[needle])
    }

    fn read_until_all(stream: &mut TcpStream, needles: &[&str]) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        let deadline = Instant::now() + Duration::from_secs(3);
        for _ in 0..64 {
            if Instant::now() >= deadline {
                break;
            }
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if needles.iter().all(|needle| text.contains(needle)) {
                        return text.into_owned();
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break;
                }
                Err(error) => panic!("unexpected read error: {error}"),
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn events_returns_503_when_no_broker_is_available() {
        let server = Running::with_events(WebConfig::default(), None);
        assert_eq!(status(&server.get("/api/events")), "503");

        let missing = Running::with_events(
            WebConfig::default(),
            Some("workmux-sse-missing-broker-test".to_string()),
        );
        assert_eq!(status(&missing.get("/api/events")), "503");
    }

    #[test]
    fn events_streams_subscribed_topics_and_heartbeats() {
        let log_dir = TempDir::new().unwrap();
        let instance_id = format!(
            "workmux-sse-stream-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        );
        let sock_path = crate::events::socket_path(&instance_id);
        let _ = std::fs::remove_file(&sock_path);
        let broker = crate::events::EventBroker::bind(
            &sock_path,
            log_dir.path(),
            crate::events::DEFAULT_MAX_LOG_BYTES,
        )
        .unwrap();
        let server = Running::with_events(
            WebConfig {
                sse_heartbeat_secs: Some(1),
                ..WebConfig::default()
            },
            Some(instance_id),
        );

        let mut stream = open_sse(&server);
        let head = read_until_contains(&mut stream, ": connected\n\n");
        assert_eq!(status(&head), "200", "{head}");
        assert!(
            header_value(&head, "Content-Type").starts_with("text/event-stream"),
            "{head}"
        );

        broker.publish(crate::events::EventEnvelope::new(
            crate::events::Topic::CostsRuns,
            "run",
            None,
            serde_json::json!({"ignored": true}),
        ));
        broker.publish(crate::events::EventEnvelope::new(
            crate::events::Topic::Foreman,
            "decision",
            None,
            serde_json::json!({"state": "running"}),
        ));
        broker.publish(crate::events::EventEnvelope::new(
            crate::events::Topic::AgentStatus,
            "status-changed",
            None,
            serde_json::json!({"status": "working"}),
        ));

        let received = read_until_all(
            &mut stream,
            &[
                "event: foreman\n",
                "event: agent-status\n",
                ": keepalive\n\n",
            ],
        );
        assert!(received.contains("event: foreman\n"), "{received}");
        assert!(received.contains("event: agent-status\n"), "{received}");
        assert!(received.contains("data: {"), "{received}");
        assert!(!received.contains("event: costs-runs\n"), "{received}");
        assert!(received.contains(": keepalive\n\n"), "{received}");

        drop(stream);
        drop(broker);
    }

    #[test]
    fn events_enforces_bounded_concurrent_client_limit() {
        let log_dir = TempDir::new().unwrap();
        let instance_id = format!(
            "workmux-sse-limit-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        );
        let sock_path = crate::events::socket_path(&instance_id);
        let _ = std::fs::remove_file(&sock_path);
        let _broker = crate::events::EventBroker::bind(
            &sock_path,
            log_dir.path(),
            crate::events::DEFAULT_MAX_LOG_BYTES,
        )
        .unwrap();
        let server = Running::with_events(
            WebConfig {
                sse_max_clients: Some(2),
                sse_heartbeat_secs: Some(1),
                ..WebConfig::default()
            },
            Some(instance_id),
        );

        let mut first = open_sse(&server);
        assert_eq!(
            status(&read_until_contains(&mut first, ": connected\n\n")),
            "200"
        );
        let mut second = open_sse(&server);
        assert_eq!(
            status(&read_until_contains(&mut second, ": connected\n\n")),
            "200"
        );
        assert_eq!(status(&server.get("/api/events")), "503");

        drop(first);
        let deadline = Instant::now() + Duration::from_secs(5);
        let reopened = (0..64).find_map(|_| {
            if Instant::now() >= deadline {
                return None;
            }
            let mut candidate = open_sse(&server);
            let head = read_until_contains(&mut candidate, "\r\n\r\n");
            if status(&head) == "200" {
                return Some(candidate);
            }
            std::thread::sleep(Duration::from_millis(100));
            None
        });
        assert!(reopened.is_some(), "slot was not released after disconnect");

        drop(reopened);
        drop(second);
    }

    #[test]
    fn graph_requires_auth_returns_etag_and_304_when_only_clock_moves() {
        let server = Running::start();
        assert_eq!(status(&server.send("GET", "/api/graph", "", "")), "401");

        let first = server.get("/api/graph");
        assert_eq!(status(&first), "200");
        let etag = header_value(&first, "ETag");
        assert!(!etag.is_empty());
        let parsed = body(&first);
        assert_eq!(parsed["teams"], serde_json::json!([]));
        assert!(parsed["history_error"].is_null());

        server.inputs.lock().unwrap().push("tick".to_string());
        let headers = format!(
            "Authorization: Bearer {}\r\nIf-None-Match: {etag}\r\n",
            server.token
        );
        let cached = server.send("GET", "/api/graph", &headers, "");
        assert_eq!(status(&cached), "304");
        assert!(cached.split_once("\r\n\r\n").unwrap().1.is_empty());
    }

    #[test]
    fn graph_returns_503_when_source_fails() {
        struct FailingGraph;
        impl AgentSource for FailingGraph {
            fn list(&self) -> Result<AgentListResponse> {
                anyhow::bail!("tmux unavailable")
            }
            fn output(&self, _: &str, _: u16) -> Result<Option<AgentOutputResponse>> {
                anyhow::bail!("tmux unavailable")
            }
            fn send_prompt(&self, _: &str, _: &str) -> Result<bool> {
                anyhow::bail!("tmux unavailable")
            }
            fn send_key(&self, _: &str, _: WebKey, _: Option<&str>) -> Result<KeyOutcome> {
                anyhow::bail!("tmux unavailable")
            }
            fn start_options(&self) -> Result<StartOptions> {
                anyhow::bail!("tmux unavailable")
            }
            fn start_orchestrator(&self, _: &StartRequest) -> Result<Started, StartError> {
                Err(StartError::Failed(anyhow::anyhow!("tmux unavailable")))
            }
            fn start_foreman(&self, _: &StartForeman) -> Result<String, StartError> {
                Err(StartError::Failed(anyhow::anyhow!("tmux unavailable")))
            }
        }
        let listener = bind(0).unwrap();
        let port = local_port(&listener).unwrap();
        let token = SessionToken::generate().unwrap();
        let bearer = format!("Authorization: Bearer {}\r\n", token.expose());
        let app = Arc::new(App {
            token,
            settings: WebConfig::default(),
            state_dir: TempDir::new().unwrap().path().to_path_buf(),
            agents: Box::new(FailingGraph),
            titles: Box::new(NoTitles),
            prs: Box::new(NoPrs),
            event_instance: None,
        });
        spawn(listener, app);
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(
            stream,
            "GET /api/graph HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{bearer}\r\n"
        )
        .unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();
        let reply = String::from_utf8_lossy(&reply);
        assert_eq!(status(&reply), "503");
        assert!(body(&reply)["error"].as_str().is_some());
    }

    #[test]
    fn webhook_body_over_64kib_is_refused_with_413_before_lookup() {
        let server = Running::start();
        let mut stream = server.connect();
        let len = crate::bot_webhook::MAX_BODY_BYTES + 1;
        write!(
            stream,
            "POST /hooks/unknown HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Length: {len}\r\n\r\n",
            server.port
        )
        .unwrap();
        let mut reply = Vec::new();
        stream.read_to_end(&mut reply).unwrap();
        assert_eq!(status(&String::from_utf8_lossy(&reply)), "413");
    }
}
