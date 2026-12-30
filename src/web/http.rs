use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::Instant;

use super::settings::WebConfig;

pub struct Request {
    pub method: String,
    pub url: String,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    #[cfg(test)]
    pub fn new(method: &str, url: &str, headers: Vec<(String, String)>) -> Self {
        Self {
            method: method.to_string(),
            url: url.to_string(),
            headers,
            body: Vec::new(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn has_header_prefix(&self, prefix: &str) -> bool {
        let lower = prefix.to_ascii_lowercase();
        self.headers
            .iter()
            .any(|(key, _)| key.to_ascii_lowercase().starts_with(&lower))
    }
}

pub struct Reply {
    pub status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

impl Reply {
    pub fn new(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body,
        }
    }

    pub fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    #[cfg(test)]
    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

pub enum Rejected {
    Gone(io::Error),
    Malformed,
    TooLarge,
}

impl From<io::Error> for Rejected {
    fn from(error: io::Error) -> Self {
        Self::Gone(error)
    }
}

struct Deadline<'a> {
    stream: &'a TcpStream,
    until: Instant,
}

impl Read for Deadline<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buffer)
    }
}

pub fn read_request(stream: &TcpStream, settings: &WebConfig) -> Result<Request, Rejected> {
    let until = Instant::now() + settings.request_timeout();
    let mut reader = BufReader::new(Deadline { stream, until });
    let head = read_head(&mut reader, settings.max_header_bytes())?;

    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut parsed = httparse::Request::new(&mut headers);
    if !matches!(parsed.parse(&head), Ok(httparse::Status::Complete(_))) {
        return Err(Rejected::Malformed);
    }
    let (Some(method), Some(url)) = (parsed.method, parsed.path) else {
        return Err(Rejected::Malformed);
    };
    let mut request = Request {
        method: method.to_string(),
        url: url.to_string(),
        headers: parsed
            .headers
            .iter()
            .map(|h| {
                let value = String::from_utf8_lossy(h.value).into_owned();
                (h.name.to_string(), value)
            })
            .collect(),
        body: Vec::new(),
    };

    if request.header("Transfer-Encoding").is_some() {
        return Err(Rejected::Malformed);
    }
    let length = match request.header("Content-Length") {
        Some(value) => value.parse::<u64>().map_err(|_| Rejected::Malformed)?,
        None => 0,
    };
    if length > u64::from(body_limit(&request.url, settings)) {
        return Err(Rejected::TooLarge);
    }
    request.body = vec![0; length as usize];
    reader.read_exact(&mut request.body)?;
    Ok(request)
}

fn body_limit(url: &str, settings: &WebConfig) -> u32 {
    let path = url.split_once('?').map_or(url, |(path, _)| path);
    if path.starts_with("/hooks/") {
        return crate::bot_webhook::MAX_BODY_BYTES;
    }
    let takes_text = path.ends_with("/send") || path.ends_with("/key");
    if path.starts_with("/api/agents/") && takes_text {
        settings.max_prompt_bytes()
    } else {
        settings.max_body_bytes()
    }
}

fn read_head(reader: &mut impl BufRead, max_bytes: u32) -> Result<Vec<u8>, Rejected> {
    let mut limited = reader.take(u64::from(max_bytes));
    let mut head = Vec::new();
    (0..max_bytes)
        .find_map(|_| match limited.read_until(b'\n', &mut head) {
            Err(error) => Some(Err(Rejected::Gone(error))),
            Ok(0) if limited.limit() == 0 => Some(Err(Rejected::TooLarge)),
            Ok(0) => Some(Err(Rejected::Gone(io::ErrorKind::UnexpectedEof.into()))),
            Ok(_) => head.ends_with(b"\r\n\r\n").then_some(Ok(())),
        })
        .unwrap_or(Err(Rejected::TooLarge))?;
    Ok(head)
}

pub fn respond(mut stream: &TcpStream, reply: Reply, settings: &WebConfig) -> io::Result<()> {
    stream.set_write_timeout(Some(settings.request_timeout()))?;
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nConnection: close\r\n",
        reply.status,
        reason(reply.status)
    );
    if reply.status != 304 {
        head.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
    }
    head.extend(
        reply
            .headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n")),
    );
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&reply.body)?;
    stream.shutdown(Shutdown::Write)?;

    let until = Instant::now() + settings.request_timeout();
    let unread = Deadline { stream, until };
    let limit = u64::from(settings.max_header_bytes()) + u64::from(settings.max_prompt_bytes());
    io::copy(&mut unread.take(limit), &mut io::sink())?;
    Ok(())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        500 => "Internal Server Error",
        303 => "See Other",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Content Too Large",
        422 => "Unprocessable Content",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "",
    }
}
