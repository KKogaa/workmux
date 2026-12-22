use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::multiplexer::conversation::{ClaudeForker, ConversationForker};
use crate::web::conversation::scan_model;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRef {
    pub session_id: String,
    pub cwd: PathBuf,
}

#[derive(Debug, Clone, Default)]
struct Seen {
    path: PathBuf,
    offset: u64,
    model: Option<String>,
}

type Cache = Arc<Mutex<HashMap<String, Seen>>>;

pub struct SessionModels {
    forker: Arc<ClaudeForker>,
    panes: HashMap<String, SessionRef>,
    cache: Cache,
    scanning: Arc<AtomicBool>,
}

impl Default for SessionModels {
    fn default() -> Self {
        Self::new(ClaudeForker::new())
    }
}

impl SessionModels {
    pub fn new(forker: ClaudeForker) -> Self {
        Self {
            forker: Arc::new(forker),
            panes: HashMap::new(),
            cache: Cache::default(),
            scanning: Arc::default(),
        }
    }

    pub fn track(&mut self, panes: HashMap<String, SessionRef>) {
        self.panes = panes;
    }

    pub fn scan(&self) {
        if self.panes.is_empty() || self.scanning.swap(true, Ordering::SeqCst) {
            return;
        }
        let forker = self.forker.clone();
        let sessions: Vec<SessionRef> = self.panes.values().cloned().collect();
        let cache = self.cache.clone();
        let scanning = self.scanning.clone();
        std::thread::spawn(move || {
            scan_sessions(&forker, &sessions, &cache);
            scanning.store(false, Ordering::SeqCst);
        });
    }

    #[cfg(test)]
    pub fn scan_blocking(&self) {
        let sessions: Vec<SessionRef> = self.panes.values().cloned().collect();
        scan_sessions(&self.forker, &sessions, &self.cache);
    }

    pub fn model(&self, pane_id: &str) -> Option<String> {
        let session = self.panes.get(pane_id)?;
        let cache = self.cache.lock().ok()?;
        cache
            .get(&session.session_id)?
            .model
            .as_deref()
            .map(display_model_name)
    }
}

fn scan_sessions(forker: &ClaudeForker, sessions: &[SessionRef], cache: &Cache) {
    for session in sessions {
        scan_session(forker, session, cache);
    }
}

fn scan_session(forker: &ClaudeForker, session: &SessionRef, cache: &Cache) {
    let known = cache
        .lock()
        .ok()
        .and_then(|cache| cache.get(&session.session_id).cloned());
    let Some(mut seen) = known.or_else(|| {
        transcript_of(forker, session).map(|path| Seen {
            path,
            ..Seen::default()
        })
    }) else {
        return;
    };
    let Some(scan) = scan_model(&seen.path, seen.offset) else {
        return;
    };
    seen.offset = scan.offset;
    seen.model = scan.model.or(seen.model);
    if let Ok(mut cache) = cache.lock() {
        cache.insert(session.session_id.clone(), seen);
    }
}

fn transcript_of(forker: &ClaudeForker, session: &SessionRef) -> Option<PathBuf> {
    let id = session.session_id.as_str();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let own = forker.find_conversation(&session.cwd, id).ok().flatten();
    match own.filter(|found| found.id == id) {
        Some(found) => Some(found.path),
        None => only_transcript_named(&forker.projects_dir(), id),
    }
}

fn only_transcript_named(projects_dir: &Path, id: &str) -> Option<PathBuf> {
    let file_name = format!("{id}.jsonl");
    let mut matches = std::fs::read_dir(projects_dir)
        .ok()?
        .flatten()
        .map(|project| project.path().join(&file_name))
        .filter(|path| path.is_file());
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

pub fn display_model_name(id: &str) -> String {
    let base = id.split(['[', '@']).next().unwrap_or(id);
    let Some((_, rest)) = base.split_once("claude-") else {
        return id.to_string();
    };
    let is_number = |part: &&str| part.chars().all(|c| c.is_ascii_digit());
    let family = rest.split('-').find(|part| !is_number(part));
    let version: Vec<&str> = rest
        .split('-')
        .filter(|part| part.len() <= 2 && is_number(part))
        .collect();
    match family {
        Some(family) if !version.is_empty() => format!("{family} {}", version.join(".")),
        Some(family) => family.to_string(),
        None => id.to_string(),
    }
}

#[cfg(test)]
#[path = "session_model_tests.rs"]
mod tests;
