use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::config::RemoteIsolation;
use crate::remote::git::{Changes, Snapshot};

pub const NODE_PROTOCOL: u32 = 1;

pub const CAPABILITIES: &[&str] = &[
    "hello",
    "operation",
    PROVISION_WORKSPACE,
    START_EXECUTION,
    REMOVE_WORKSPACE,
    LOGIN,
    CREDENTIALS,
    PUT_CREDENTIALS,
    WATCH,
    SEND,
    CAPTURE,
    STATUS_HOOKS,
    EXPORT,
    CHECKOUT,
    REBASE,
    DIFF,
    GC,
    SHELL,
];

pub const PROVISION_WORKSPACE: &str = "provision-workspace";
pub const START_EXECUTION: &str = "start-execution";
pub const REMOVE_WORKSPACE: &str = "remove-workspace";
pub const LOGIN: &str = "login";
pub const CREDENTIALS: &str = "credentials";
pub const PUT_CREDENTIALS: &str = "put-credentials";
pub const WATCH: &str = "watch";
pub const SEND: &str = "send";
pub const CAPTURE: &str = "capture";
pub const STATUS_HOOKS: &str = "status-hooks";
pub const EXPORT: &str = "export";
pub const CHECKOUT: &str = "checkout";
pub const REBASE: &str = "rebase";
pub const DIFF: &str = "diff";
pub const GC: &str = "gc";
pub const SHELL: &str = "shell";

pub mod code {
    pub const BAD_REQUEST: &str = "bad_request";
    pub const BUSY: &str = "busy";
    pub const CONFLICT: &str = "conflict";
    pub const NOT_FOUND: &str = "not_found";
    pub const UNSUPPORTED_RUNTIME: &str = "unsupported_runtime";
    pub const NO_WORKTREE: &str = "no_worktree";
    pub const DIVERGED: &str = "diverged";
    pub const MISSING_SEED: &str = "missing_seed";
    pub const AGENT_WAITING: &str = "agent_waiting";
    pub const AMBIGUOUS_TARGET: &str = "ambiguous_target";
    pub const AGENT_STATUS_UNKNOWN: &str = "agent_status_unknown";
    pub const FAILED: &str = "failed";
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkspaceIdentity {
    pub ws_id: String,
    pub project_id: String,
    pub handle: String,
    pub branch: String,
    pub base_sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvisionRequest {
    #[serde(flatten)]
    pub identity: WorkspaceIdentity,
    pub isolation: RemoteIsolation,
    pub payload: Option<ProvisionPayload>,
    #[serde(default)]
    pub seed_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvisionPayload {
    pub config: serde_json::Value,
    pub agent: Option<String>,
    pub prompt: Option<String>,
    pub prompt_file_only: bool,
    pub copies: Vec<FileEntry>,
    pub seeds: Vec<FileEntry>,
    #[serde(default)]
    pub cached_seeds: Vec<String>,
    pub symlink_patterns: Vec<String>,
    #[serde(default)]
    pub ignored: Vec<String>,
    pub run_file_ops: bool,
    pub run_hooks: bool,
    pub git_user_name: Option<String>,
    pub git_user_email: Option<String>,
    #[serde(default)]
    pub secrets: Secrets,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secrets(pub BTreeMap<String, String>);

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    #[serde(flatten)]
    pub kind: FileEntryKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileEntryKind {
    File {
        mode: u32,
        size: u64,
        #[serde(skip)]
        source: std::path::PathBuf,
    },
    Dir,
    Symlink {
        target: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProvisionResponse {
    pub repo_path: String,
    pub worktree_path: String,
    pub has_base: bool,
    #[serde(default)]
    pub cached_seeds: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartRequest {
    pub ws_id: String,
    pub ex_id: String,
    pub use_prompt: bool,
    pub run_commands: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StartResponse {
    pub ex_id: String,
    pub panes: Vec<usize>,
    pub reused: bool,
    #[serde(default)]
    pub after_reboot: bool,
    #[serde(default)]
    pub continued: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoveRequest {
    pub ws_id: String,
    pub keep_branch: bool,
    pub run_hooks: bool,
    #[serde(default)]
    pub expect: Option<Snapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoveResponse {
    pub already_removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportRequest {
    pub ws_id: String,
    #[serde(default)]
    pub stop: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportResponse {
    pub snapshot: Snapshot,
    pub changes: Changes,
    #[serde(default)]
    pub truncated: bool,
    pub repo_path: String,
}

pub const MAX_EXPORT_PATHS: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckoutRequest {
    pub ws_id: String,
    pub head: String,
    pub expect: Snapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckoutResponse {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RebaseRequest {
    pub ws_id: String,
    pub onto: String,
    #[serde(default)]
    pub committer: Option<Committer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Committer {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RebaseResponse {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffMode {
    Wip,
    Branch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffRequest {
    pub ws_id: String,
    pub mode: DiffMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffResponse {
    pub text: String,
    pub truncated: bool,
}

pub const MAX_DIFF_BYTES: usize = 4 << 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CredentialsRequest {
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CredentialsResponse {
    pub agents: Vec<AgentCredentials>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentCredentials {
    pub agent: String,
    pub found: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PutCredentialsRequest {
    pub agent: String,
    pub files: Vec<CredentialFile>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CredentialFile {
    pub name: String,
    pub data: String,
}

impl std::fmt::Debug for CredentialFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialFile")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PutCredentialsResponse {
    pub written: Vec<String>,
    pub notes: Vec<String>,
}

pub fn session_name(ex_id: &str, index: usize) -> String {
    format!("{ex_id}-{index}")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    pub protocol: u32,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub capabilities: Vec<String>,
}

impl Hello {
    pub fn local() -> Self {
        Self {
            protocol: NODE_PROTOCOL,
            version: env!("CARGO_PKG_VERSION").to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            capabilities: CAPABILITIES.iter().map(|c| c.to_string()).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: NodeError,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for NodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for NodeError {}

impl ErrorEnvelope {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            error: NodeError {
                code: code.to_string(),
                message: message.into(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelloFailure {
    PredatesNodes,
    NotANode { detail: String },
}

pub fn parse_hello(
    exit_code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
) -> std::result::Result<Hello, HelloFailure> {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    if exit_code == Some(0)
        && let Ok(hello) = serde_json::from_str::<Hello>(stdout.trim())
    {
        return Ok(hello);
    }
    if stderr.contains("unrecognized subcommand 'node'") {
        return Err(HelloFailure::PredatesNodes);
    }
    if let Ok(envelope) = serde_json::from_str::<ErrorEnvelope>(stdout.trim()) {
        return Err(HelloFailure::NotANode {
            detail: format!("{}: {}", envelope.error.code, envelope.error.message),
        });
    }
    let detail = first_line(&stderr)
        .or_else(|| first_line(&stdout))
        .map(str::to_string)
        .unwrap_or_else(|| match exit_code {
            Some(code) => format!("exit status {code}, no output"),
            None => "killed by a signal".to_string(),
        });
    Err(HelloFailure::NotANode { detail })
}

pub(super) fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

pub fn mismatch_message(hello: &Hello, bin_path: &str) -> String {
    format!(
        "node binary {bin_path} speaks protocol {} (workmux {}), but this workmux {} \
         speaks protocol {NODE_PROTOCOL}",
        hello.protocol,
        hello.version,
        env!("CARGO_PKG_VERSION"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_round_trips() {
        let hello = Hello::local();
        let json = serde_json::to_string(&hello).unwrap();
        assert!(json.contains("\"protocol\":1"));
        assert_eq!(parse_hello(Some(0), json.as_bytes(), b""), Ok(hello));
    }

    #[test]
    fn hello_ignores_unknown_fields() {
        let json = r#"{"protocol":1,"version":"9.9","os":"linux","arch":"aarch64",
            "capabilities":["hello","later"],"extra":true}"#;
        let hello = parse_hello(Some(0), json.as_bytes(), b"").unwrap();
        assert_eq!(hello.capabilities, ["hello", "later"]);
    }

    #[test]
    fn old_workmux_predates_nodes() {
        let stderr = b"error: unrecognized subcommand 'node'\n\nUsage: workmux <COMMAND>\n";
        assert_eq!(
            parse_hello(Some(2), b"", stderr),
            Err(HelloFailure::PredatesNodes)
        );
    }

    #[test]
    fn non_json_output_is_not_a_node() {
        let result = parse_hello(Some(0), b"hello world\n", b"");
        assert_eq!(
            result,
            Err(HelloFailure::NotANode {
                detail: "hello world".into()
            })
        );
    }

    #[test]
    fn failure_prefers_stderr_first_line() {
        let result = parse_hello(
            Some(2),
            b"",
            b"\nsh: 1: Syntax error: word unexpected\nmore\n",
        );
        assert_eq!(
            result,
            Err(HelloFailure::NotANode {
                detail: "sh: 1: Syntax error: word unexpected".into()
            })
        );
    }

    #[test]
    fn error_envelope_is_reported() {
        let json = serde_json::to_string(&ErrorEnvelope::new("bad_input", "nope")).unwrap();
        assert_eq!(
            parse_hello(Some(1), json.as_bytes(), b""),
            Err(HelloFailure::NotANode {
                detail: "bad_input: nope".into()
            })
        );
    }

    #[test]
    fn silent_failure_mentions_status() {
        assert_eq!(
            parse_hello(Some(3), b"", b""),
            Err(HelloFailure::NotANode {
                detail: "exit status 3, no output".into()
            })
        );
        assert_eq!(
            parse_hello(None, b"", b""),
            Err(HelloFailure::NotANode {
                detail: "killed by a signal".into()
            })
        );
    }

    #[test]
    fn protocol_mismatch_is_explained() {
        let mut hello = Hello::local();
        hello.protocol = 999;
        hello.version = "0.0.1".into();
        let message = mismatch_message(&hello, "~/.workmux-node/bin/workmux-x");
        assert!(
            message.starts_with(
                "node binary ~/.workmux-node/bin/workmux-x speaks protocol 999 (workmux 0.0.1)"
            ),
            "{message}"
        );
        assert!(
            message.ends_with(&format!("speaks protocol {NODE_PROTOCOL}")),
            "{message}"
        );
    }
}
