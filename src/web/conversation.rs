use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;

use crate::multiplexer::conversation::{ClaudeForker, ConversationForker};

const MAX_TRANSCRIPT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DETAIL_CHARS: usize = 2000;
const MAX_TARGET_CHARS: usize = 160;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Tool,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Transcript,
    Pane,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub role: Role,
    pub kind: Kind,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct MessagesResponse {
    pub messages: Vec<Message>,
    pub cursor: String,
    pub source: Source,
}

impl MessagesResponse {
    pub fn pane() -> Self {
        Self {
            messages: Vec::new(),
            cursor: "0".to_string(),
            source: Source::Pane,
        }
    }
}

struct Entry {
    role: Role,
    kind: Kind,
    text: String,
    tool: Option<String>,
}

pub fn messages(forker: &ClaudeForker, worktree: &Path, after: &str) -> MessagesResponse {
    let Some(text) = find_transcript(forker, worktree).and_then(|path| read_capped(&path)) else {
        return MessagesResponse::pane();
    };
    page(parse(&text), after)
}

pub fn transcript_path(forker: &ClaudeForker, worktree: &Path) -> Option<PathBuf> {
    find_transcript(forker, worktree)
}

fn find_transcript(forker: &ClaudeForker, worktree: &Path) -> Option<PathBuf> {
    let session = forker.find_latest_conversation(worktree).ok().flatten()?;
    let root = forker.projects_dir().canonicalize().ok()?;
    let path = session.path.canonicalize().ok()?;
    path.starts_with(root).then_some(path)
}

fn read_capped(path: &Path) -> Option<String> {
    let size = fs::metadata(path).ok()?.len();
    if size > MAX_TRANSCRIPT_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn page(entries: Vec<Entry>, after: &str) -> MessagesResponse {
    let total = entries.len();
    let from = after
        .parse::<usize>()
        .ok()
        .filter(|n| *n <= total)
        .unwrap_or(0);
    let messages = entries
        .into_iter()
        .enumerate()
        .skip(from)
        .map(|(index, entry)| Message {
            id: index.to_string(),
            role: entry.role,
            kind: entry.kind,
            text: entry.text,
            tool: entry.tool,
        })
        .collect();
    MessagesResponse {
        messages,
        cursor: total.to_string(),
        source: Source::Transcript,
    }
}

fn parse(text: &str) -> Vec<Entry> {
    let mut tools = HashMap::new();
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .flat_map(|record| entries(&record, &mut tools))
        .collect()
}

fn entries(record: &Value, tools: &mut HashMap<String, String>) -> Vec<Entry> {
    let role = match record.get("type").and_then(Value::as_str) {
        Some("user") => Role::User,
        Some("assistant") => Role::Assistant,
        _ => return Vec::new(),
    };
    let skipped = |key: &str| record.get(key).and_then(Value::as_bool) == Some(true);
    if skipped("isMeta") || skipped("isSidechain") {
        return Vec::new();
    }
    let Some(content) = record.pointer("/message/content") else {
        return Vec::new();
    };
    let blocks = match content {
        Value::String(text) => vec![serde_json::json!({"type": "text", "text": text})],
        Value::Array(blocks) => blocks.clone(),
        _ => Vec::new(),
    };
    blocks
        .iter()
        .filter_map(|block| entry(role, block, tools))
        .collect()
}

fn entry(role: Role, block: &Value, tools: &mut HashMap<String, String>) -> Option<Entry> {
    match block.get("type")?.as_str()? {
        "text" => text_entry(role, block.get("text")?.as_str()?),
        "tool_use" => Some(tool_call(block, tools)),
        "tool_result" => Some(tool_result(block, tools)),
        _ => None,
    }
}

fn text_entry(role: Role, text: &str) -> Option<Entry> {
    (!text.trim().is_empty()).then(|| Entry {
        role,
        kind: Kind::Text,
        text: text.trim().to_string(),
        tool: None,
    })
}

fn tool_call(block: &Value, tools: &mut HashMap<String, String>) -> Entry {
    let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
    if let Some(id) = block.get("id").and_then(Value::as_str) {
        tools.insert(id.to_string(), name.to_string());
    }
    let input = block.get("input").unwrap_or(&Value::Null);
    let mut text = clip(&target(input), MAX_TARGET_CHARS);
    let detail = clip(&detail(input), MAX_DETAIL_CHARS);
    if !detail.is_empty() {
        text = format!("{text}\n{detail}");
    }
    Entry {
        role: Role::Assistant,
        kind: Kind::Tool,
        text,
        tool: Some(name.to_string()),
    }
}

fn tool_result(block: &Value, tools: &HashMap<String, String>) -> Entry {
    let name = block
        .get("tool_use_id")
        .and_then(Value::as_str)
        .and_then(|id| tools.get(id))
        .map_or("tool", String::as_str);
    let text = match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    Entry {
        role: Role::User,
        kind: Kind::Tool,
        text: clip(text.trim(), MAX_DETAIL_CHARS),
        tool: Some(name.to_string()),
    }
}

const TARGET_KEYS: [&str; 6] = [
    "file_path",
    "path",
    "command",
    "pattern",
    "url",
    "description",
];

fn target(input: &Value) -> String {
    let named = TARGET_KEYS
        .iter()
        .find_map(|key| input.get(key).and_then(Value::as_str));
    let first = input
        .as_object()
        .and_then(|map| map.values().find_map(Value::as_str));
    named
        .or(first)
        .and_then(|text| text.lines().next())
        .unwrap_or("")
        .to_string()
}

fn detail(input: &Value) -> String {
    match input {
        Value::Object(map) if map.is_empty() => String::new(),
        Value::Null => String::new(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

#[cfg(test)]
#[path = "conversation_tests.rs"]
mod tests;
