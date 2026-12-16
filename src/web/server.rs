use std::io::{Cursor, Read};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow};
use percent_encoding::percent_decode_str;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tiny_http::{Header, Method, Request, Response, Server};

use super::agents::AgentSource;
use super::assets;
use super::auth::SessionToken;

const WORKERS: usize = 4;
const STOP_POLL: Duration = Duration::from_millis(250);
const MAX_AUTH_BODY: usize = 4 * 1024;
const DEFAULT_LINES: u16 = 200;
const MAX_LINES: u16 = 1000;

type Reply = Response<Cursor<Vec<u8>>>;

pub struct App {
    pub token: SessionToken,
    pub agents: Box<dyn AgentSource>,
}

pub fn bind(port: u16) -> Result<Arc<Server>> {
    Server::http((Ipv4Addr::LOCALHOST, port))
        .map(Arc::new)
        .map_err(|e| anyhow!("Failed to listen on 127.0.0.1:{port}: {e}"))
}

pub fn local_port(server: &Server) -> Result<u16> {
    server
        .server_addr()
        .to_ip()
        .map(|addr| addr.port())
        .ok_or_else(|| anyhow!("Web server is not listening on an IP address"))
}

pub fn spawn_detached_workers(server: &Arc<Server>, app: &Arc<App>, stop: &Arc<AtomicBool>) {
    for _ in 0..WORKERS {
        let (server, app, stop) = (server.clone(), app.clone(), stop.clone());
        std::thread::spawn(move || serve(&server, &app, &stop));
    }
}

fn serve(server: &Server, app: &App, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        match server.recv_timeout(STOP_POLL) {
            Ok(Some(request)) => handle(app, request),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "web: failed to accept a request");
                std::thread::sleep(STOP_POLL);
            }
        }
    }
}

fn handle(app: &App, mut request: Request) {
    let reply = route(app, &mut request)
        .with_header(header("X-Content-Type-Options", "nosniff"))
        .with_header(header("Referrer-Policy", "no-referrer"));
    if let Err(error) = request.respond(reply) {
        tracing::debug!(%error, "web: client went away");
    }
}

fn route(app: &App, request: &mut Request) -> Reply {
    let url = request.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    if path.starts_with("/api/") && !is_authorized(app, request) {
        return failure(401, "missing or invalid token");
    }
    match (request.method(), path) {
        (Method::Get, "/healthz") => json(200, &serde_json::json!({"ok": true})),
        (Method::Get, "/auth") => pair_by_link(app, request, query),
        (Method::Post, "/auth") => pair_by_form(app, request),
        (Method::Get, "/api/agents") => agent_list(app, request),
        (Method::Get, _) if path.starts_with("/api/agents/") => {
            agent_output(app, request, path, query)
        }
        (Method::Get, _) => asset(path),
        _ => failure(404, "not found"),
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("header is ASCII")
}

fn request_header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

fn is_authorized(app: &App, request: &Request) -> bool {
    app.token.authorizes(
        request_header(request, "Authorization"),
        request_header(request, "Cookie"),
    )
}

fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

fn json<T: Serialize>(status: u16, value: &T) -> Reply {
    let body = serde_json::to_vec(value).expect("response types serialize");
    Response::from_data(body)
        .with_status_code(status)
        .with_header(header("Content-Type", "application/json"))
        .with_header(header("Cache-Control", "no-store"))
}

fn failure(status: u16, message: &str) -> Reply {
    json(status, &serde_json::json!({"error": message}))
}

fn session_cookie(app: &App, request: &Request) -> Header {
    let https = request_header(request, "X-Forwarded-Proto") == Some("https");
    header("Set-Cookie", &app.token.set_cookie_header(https))
}

fn pair_by_link(app: &App, request: &Request, query: &str) -> Reply {
    if !query_param(query, "token").is_some_and(|t| app.token.verify(t)) {
        return failure(401, "missing or invalid token");
    }
    Response::from_data(Vec::new())
        .with_status_code(303)
        .with_header(header("Location", "/"))
        .with_header(header("Cache-Control", "no-store"))
        .with_header(session_cookie(app, request))
}

#[derive(serde::Deserialize)]
struct PairRequest {
    token: String,
}

fn pair_by_form(app: &App, request: &mut Request) -> Reply {
    let mut body = Vec::new();
    let limit = MAX_AUTH_BODY as u64 + 1;
    if request.body_length().is_some_and(|n| n > MAX_AUTH_BODY) {
        return failure(413, "request body too large");
    }
    if request
        .as_reader()
        .take(limit)
        .read_to_end(&mut body)
        .is_err()
    {
        return failure(400, "unreadable request body");
    }
    if body.len() > MAX_AUTH_BODY {
        return failure(413, "request body too large");
    }
    let Ok(pair) = serde_json::from_slice::<PairRequest>(&body) else {
        return failure(400, "expected {\"token\": \"...\"}");
    };
    if !app.token.verify(&pair.token) {
        return failure(401, "missing or invalid token");
    }
    json(200, &serde_json::json!({"ok": true})).with_header(session_cookie(app, request))
}

fn versioned<T: Serialize, V: Serialize>(request: &Request, value: &T, version: &V) -> Reply {
    let bytes = serde_json::to_vec(version).expect("response types serialize");
    let hash: String = Sha256::digest(&bytes)[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let etag = format!("\"{hash}\"");
    let reply = if request_header(request, "If-None-Match") == Some(etag.as_str()) {
        Response::from_data(Vec::new())
            .with_status_code(304)
            .with_header(header("Cache-Control", "no-store"))
    } else {
        json(200, value)
    };
    reply.with_header(header("ETag", &etag))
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
    let lines = query_param(query, "lines")
        .and_then(|n| n.parse::<u32>().ok())
        .map_or(DEFAULT_LINES, |n| n.clamp(1, u32::from(MAX_LINES)) as u16);
    match app.agents.output(&pane_id, lines) {
        Ok(Some(output)) => versioned(request, &output, &output),
        Ok(None) => failure(404, "no such agent"),
        Err(error) => unavailable(error),
    }
}

fn asset(path: &str) -> Reply {
    let Some(asset) = assets::find(path) else {
        return failure(404, "not found");
    };
    Response::from_data(asset.body.to_vec())
        .with_header(header("Content-Type", asset.content_type))
        .with_header(header("Cache-Control", "no-cache"))
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::net::TcpStream;

    use super::*;
    use crate::web::agents::{AgentListResponse, AgentOutputResponse};

    struct FakeAgents;

    impl AgentSource for FakeAgents {
        fn list(&self) -> Result<AgentListResponse> {
            Ok(AgentListResponse {
                generated_at: 1,
                agents: Vec::new(),
            })
        }

        fn output(&self, pane_id: &str, lines: u16) -> Result<Option<AgentOutputResponse>> {
            Ok((pane_id == "%42").then(|| AgentOutputResponse {
                pane_id: pane_id.to_string(),
                status: "waiting",
                waiting_reason: None,
                output: format!("lines={lines}"),
                dialog: None,
            }))
        }
    }

    struct Running {
        port: u16,
        token: String,
        stop: Arc<AtomicBool>,
    }

    impl Running {
        fn start() -> Self {
            let server = bind(0).unwrap();
            let token = SessionToken::generate().unwrap();
            let running = Self {
                port: local_port(&server).unwrap(),
                token: token.expose().to_string(),
                stop: Arc::default(),
            };
            let app = Arc::new(App {
                token,
                agents: Box::new(FakeAgents),
            });
            spawn_detached_workers(&server, &app, &running.stop);
            running
        }

        fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> String {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap();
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
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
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
        let server = bind(0).unwrap();

        assert!(server.server_addr().to_ip().unwrap().ip().is_loopback());
    }

    #[test]
    fn serves_the_shell_without_a_token() {
        let server = Running::start();
        let cases = [
            ("/", "text/html"),
            ("/app.css", "text/css"),
            ("/app.js", "text/javascript"),
            ("/manifest.webmanifest", "application/manifest+json"),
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
        for path in ["/api/agents", "/api/agents/%2542/output", "/api/other"] {
            let reply = server.send("GET", path, "Authorization: Bearer wrong\r\n", "");

            assert_eq!(status(&reply), "401", "{path}");
        }
        assert_eq!(status(&server.send("POST", "/api/agents", "", "")), "401");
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
        let huge = "x".repeat(MAX_AUTH_BODY + 1);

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
        assert_eq!(
            status(&server.send("GET", "/api/agents", &headers, "")),
            "304"
        );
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
}
