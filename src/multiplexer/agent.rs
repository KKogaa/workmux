use std::collections::BTreeMap;
use std::path::Path;

use crate::config::{AgentEntry, AgentEnvValue, Config};

pub trait AgentProfile: Send + Sync {
    fn name(&self) -> &'static str;

    fn needs_bang_delay(&self) -> bool {
        false
    }

    fn uses_bracketed_paste_for_input(&self) -> bool {
        false
    }

    /// workaround when launched with injected prompts. This is a workaround for
    /// <https://github.com/anthropics/claude-code/issues/17284>
    fn needs_auto_status(&self) -> bool {
        false
    }

    fn skip_permissions_flag(&self) -> Option<&'static str> {
        None
    }

    fn launch_flags(&self) -> &'static [&'static str] {
        &[]
    }

    fn sandbox_flags(&self) -> &'static [&'static str] {
        &[]
    }

    fn flag_aliases(&self, _flag: &str) -> &'static [&'static str] {
        &[]
    }

    fn approval_options(&self) -> &'static [(&'static str, bool)] {
        &[]
    }

    fn session_id_flag(&self) -> Option<&'static str> {
        None
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("-- \"$(cat {})\"", prompt_path)
    }

    fn default_subcommand(&self) -> Option<&'static str> {
        None
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        None
    }

    fn continue_flag(&self) -> Option<&'static str> {
        None
    }

    fn skill_invocation(&self, _name: &str, _args: &str) -> Option<String> {
        None
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &[]
    }
}

fn skill_prompt(prefix: &str, name: &str, args: &str, closes_picker: bool) -> String {
    let args = args.trim();
    if !args.is_empty() {
        format!("{prefix}{name} {args}")
    } else if closes_picker {
        format!("{prefix}{name} ")
    } else {
        format!("{prefix}{name}")
    }
}

pub struct ClaudeProfile;

impl AgentProfile for ClaudeProfile {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn needs_bang_delay(&self) -> bool {
        true
    }

    fn needs_auto_status(&self) -> bool {
        true
    }

    fn skip_permissions_flag(&self) -> Option<&'static str> {
        Some("--dangerously-skip-permissions")
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        Some("claude --model haiku --no-session-persistence -p")
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--continue")
    }

    fn skill_invocation(&self, name: &str, args: &str) -> Option<String> {
        Some(skill_prompt("/", name, args, false))
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &[
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
        ]
    }

    fn approval_options(&self) -> &'static [(&'static str, bool)] {
        &[("--permission-mode", true)]
    }

    fn session_id_flag(&self) -> Option<&'static str> {
        Some("--session-id")
    }
}

pub struct GeminiProfile;

impl AgentProfile for GeminiProfile {
    fn name(&self) -> &'static str {
        "gemini"
    }

    fn skip_permissions_flag(&self) -> Option<&'static str> {
        Some("--yolo")
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("-i \"$(cat {})\"", prompt_path)
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        Some("gemini -m gemini-2.5-flash-lite -p")
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--resume")
    }

    fn skill_invocation(&self, name: &str, args: &str) -> Option<String> {
        Some(skill_prompt("/", name, args, false))
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &["GEMINI_API_KEY", "GOOGLE_API_KEY"]
    }

    fn approval_options(&self) -> &'static [(&'static str, bool)] {
        &[("--approval-mode", true), ("-y", false)]
    }
}

pub struct CopilotProfile;

impl AgentProfile for CopilotProfile {
    fn name(&self) -> &'static str {
        "copilot"
    }

    fn skip_permissions_flag(&self) -> Option<&'static str> {
        Some("--yolo")
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("--interactive=\"$(cat {})\"", prompt_path)
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--continue")
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &["COPILOT_GITHUB_TOKEN"]
    }

    fn approval_options(&self) -> &'static [(&'static str, bool)] {
        &[("--allow-all", false), ("--allow-all-tools", false)]
    }

    fn session_id_flag(&self) -> Option<&'static str> {
        Some("--session-id")
    }
}

pub struct AntigravityProfile;

impl AgentProfile for AntigravityProfile {
    fn name(&self) -> &'static str {
        "agy"
    }

    fn needs_auto_status(&self) -> bool {
        true
    }

    fn skip_permissions_flag(&self) -> Option<&'static str> {
        Some("--dangerously-skip-permissions")
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("-i \"$(cat {})\"", prompt_path)
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        Some(r#"sh -c 'agy -p "$(cat)"'"#)
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--continue")
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &["GEMINI_API_KEY", "GOOGLE_API_KEY"]
    }
}

pub struct OpenCodeProfile;

impl AgentProfile for OpenCodeProfile {
    fn name(&self) -> &'static str {
        "opencode"
    }

    fn needs_auto_status(&self) -> bool {
        true
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("--prompt \"$(cat {})\"", prompt_path)
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        Some("opencode run")
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--continue")
    }

    fn skill_invocation(&self, name: &str, args: &str) -> Option<String> {
        Some(skill_prompt("/", name, args, true))
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &["OPENCODE_API_KEY"]
    }
}

pub struct CodexProfile;

impl AgentProfile for CodexProfile {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn uses_bracketed_paste_for_input(&self) -> bool {
        true
    }

    fn skip_permissions_flag(&self) -> Option<&'static str> {
        Some("--yolo")
    }

    fn launch_flags(&self) -> &'static [&'static str] {
        &["--no-daemon"]
    }

    fn sandbox_flags(&self) -> &'static [&'static str] {
        &["--dangerously-bypass-hook-trust"]
    }

    fn flag_aliases(&self, flag: &str) -> &'static [&'static str] {
        match flag {
            "--yolo" => &["--dangerously-bypass-approvals-and-sandbox"],
            _ => &[],
        }
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        Some(r#"codex exec --ephemeral --config model_reasoning_effort="low" -m gpt-6-luna"#)
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("resume --last")
    }

    fn skill_invocation(&self, name: &str, args: &str) -> Option<String> {
        Some(skill_prompt("$", name, args, true))
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &["OPENAI_API_KEY", "CODEX_API_KEY"]
    }

    fn approval_options(&self) -> &'static [(&'static str, bool)] {
        &[
            ("--ask-for-approval", true),
            ("-a", true),
            ("--full-auto", false),
        ]
    }
}

pub struct KiroProfile;

impl AgentProfile for KiroProfile {
    fn name(&self) -> &'static str {
        "kiro-cli"
    }

    fn default_subcommand(&self) -> Option<&'static str> {
        Some("chat")
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("\"$(cat {})\"", prompt_path)
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        Some("kiro-cli chat --no-interactive")
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--resume")
    }
}

pub struct VibeProfile;

impl AgentProfile for VibeProfile {
    fn name(&self) -> &'static str {
        "vibe"
    }

    fn skip_permissions_flag(&self) -> Option<&'static str> {
        Some("--agent auto-approve")
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("\"$(cat {})\"", prompt_path)
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--continue")
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &["MISTRAL_API_KEY"]
    }
}

pub struct GrokProfile;

impl AgentProfile for GrokProfile {
    fn name(&self) -> &'static str {
        "grok"
    }

    fn needs_auto_status(&self) -> bool {
        true
    }

    fn skip_permissions_flag(&self) -> Option<&'static str> {
        Some("--yolo")
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("\"$(cat {})\"", prompt_path)
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--continue")
    }

    fn auth_env_vars(&self) -> &'static [&'static str] {
        &["XAI_API_KEY"]
    }
}

pub struct PiProfile;

impl AgentProfile for PiProfile {
    fn name(&self) -> &'static str {
        "pi"
    }

    fn needs_auto_status(&self) -> bool {
        true
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("\"$(cat {})\"", prompt_path)
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        Some("pi --no-session -p")
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--continue")
    }

    fn skill_invocation(&self, name: &str, args: &str) -> Option<String> {
        Some(skill_prompt("/skill:", name, args, false))
    }
}

pub struct OmpProfile;

impl AgentProfile for OmpProfile {
    fn name(&self) -> &'static str {
        "omp"
    }

    fn needs_auto_status(&self) -> bool {
        true
    }

    fn prompt_argument(&self, prompt_path: &str) -> String {
        format!("\"$(cat {})\"", prompt_path)
    }

    fn auto_name_command(&self) -> Option<&'static str> {
        Some("omp --no-session -p")
    }

    fn continue_flag(&self) -> Option<&'static str> {
        Some("--continue")
    }

    fn skill_invocation(&self, name: &str, args: &str) -> Option<String> {
        Some(skill_prompt("/skill:", name, args, false))
    }
}

pub struct DefaultProfile;

impl AgentProfile for DefaultProfile {
    fn name(&self) -> &'static str {
        "default"
    }
}

pub(crate) static PROFILES: &[&dyn AgentProfile] = &[
    &ClaudeProfile,
    &GeminiProfile,
    &CopilotProfile,
    &AntigravityProfile,
    &OpenCodeProfile,
    &CodexProfile,
    &PiProfile,
    &OmpProfile,
    &KiroProfile,
    &VibeProfile,
    &GrokProfile,
];

pub fn is_known_agent(command: &str) -> bool {
    let stem = extract_executable_stem(command);
    PROFILES.iter().any(|p| p.name() == stem)
}

pub fn resolve_profile(agent_command: Option<&str>) -> &'static dyn AgentProfile {
    let Some(cmd) = agent_command else {
        return &DefaultProfile;
    };

    let stem = extract_executable_stem(cmd);

    PROFILES
        .iter()
        .find(|p| p.name() == stem)
        .copied()
        .unwrap_or(&DefaultProfile)
}

pub fn resolve_profile_for_display(agent_command: Option<&str>) -> &'static dyn AgentProfile {
    let Some(cmd) = agent_command else {
        return &DefaultProfile;
    };

    let token = find_executable_token(cmd);
    let stem = executable_stem(&token);

    PROFILES
        .iter()
        .find(|p| p.name() == stem)
        .copied()
        .unwrap_or(&DefaultProfile)
}

pub fn resolve_profile_with_type(
    agent_command: Option<&str>,
    type_override: Option<&str>,
) -> &'static dyn AgentProfile {
    let profile = resolve_profile(agent_command);
    if profile.name() != "default" {
        return profile;
    }
    if let Some(type_name) = type_override
        && let Some(&p) = PROFILES.iter().find(|p| p.name() == type_name)
    {
        return p;
    }
    profile
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, AgentEnvValue>,
    pub env_args: Vec<String>,
    pub env_assignments: Vec<String>,
}

impl AgentCommand {
    pub fn parse(command: &str) -> Option<Self> {
        let parts = shlex::split(command)?;
        let mut iter = parts.into_iter();
        let first = iter.next()?;
        let env = BTreeMap::new();
        let mut env_args = Vec::new();
        let mut env_assignments = Vec::new();
        let program;

        if executable_stem(&first) == "env" {
            program = loop {
                let Some(token) = iter.next() else {
                    return Some(Self {
                        program: first,
                        args: env_args,
                        env,
                        env_args: Vec::new(),
                        env_assignments,
                    });
                };

                if env_flag_takes_value(&token) {
                    env_args.push(token);
                    if let Some(value) = iter.next() {
                        env_args.push(value);
                    }
                    continue;
                }
                if token.starts_with('-') {
                    env_args.push(token);
                    continue;
                }
                if env_assignment(&token).is_some() {
                    env_assignments.push(token);
                    continue;
                }
                break token;
            };
        } else {
            let mut token = first;
            loop {
                if env_assignment(&token).is_none() {
                    program = token;
                    break;
                }
                env_assignments.push(token);
                token = iter.next()?;
            }
        }

        Some(Self {
            program,
            args: iter.collect(),
            env,
            env_args,
            env_assignments,
        })
    }

    pub fn from_entry(name: &str, entry: &AgentEntry) -> Self {
        let mut command = entry
            .command
            .as_deref()
            .and_then(Self::parse)
            .unwrap_or_else(|| Self {
                program: entry.agent_type.clone().unwrap_or_else(|| name.to_string()),
                args: Vec::new(),
                env: BTreeMap::new(),
                env_args: Vec::new(),
                env_assignments: Vec::new(),
            });
        command.args.extend(entry.args.clone());
        command.env.extend(entry.env.clone());
        command
    }

    pub fn shell_string(&self) -> String {
        let mut parts = Vec::new();
        if !self.env_args.is_empty() || !self.env_assignments.is_empty() || !self.env.is_empty() {
            parts.push("env".to_string());
            parts.extend(self.env_args.iter().map(|arg| shell_quote(arg)));
            parts.extend(self.env_assignments.iter().cloned());
            for (key, value) in &self.env {
                parts.push(format!("{}={}", key, value.shell_value()));
            }
        }
        parts.push(shell_quote(&self.program));
        parts.extend(self.args.iter().map(|arg| shell_quote(arg)));
        parts.join(" ")
    }

    pub fn prepend_missing_args_fragment(&mut self, fragment: &str, aliases: &[&str]) {
        let Some(mut tokens) = shlex::split(fragment) else {
            return;
        };
        let options = match self.args.iter().position(|arg| arg == "--") {
            Some(end) => &self.args[..end],
            None => &self.args[..],
        };
        let present = (!tokens.is_empty()
            && options
                .windows(tokens.len())
                .any(|window| window == tokens.as_slice()))
            || options.iter().any(|arg| aliases.contains(&arg.as_str()));
        if !present {
            tokens.extend(std::mem::take(&mut self.args));
            self.args = tokens;
        }
    }

    pub fn append_args_fragment(&mut self, fragment: &str) {
        if let Some(args) = shlex::split(fragment) {
            self.args.extend(args);
        }
    }

    pub fn insert_default_subcommand(&mut self, subcmd: &str) {
        let needs_subcmd = match self.args.first() {
            None => true,
            Some(first) if first == subcmd => false,
            Some(first) if first.starts_with('-') => true,
            Some(_) => false,
        };
        if needs_subcmd {
            self.args.insert(0, subcmd.to_string());
        }
    }
}

pub fn shell_quote(s: &str) -> String {
    shlex::try_quote(s)
        .map(|quoted| quoted.into_owned())
        .unwrap_or_else(|_| "''".to_string())
}

#[derive(Clone)]
pub struct SelectedAgent {
    pub command: AgentCommand,
    pub profile: &'static dyn AgentProfile,
}

impl SelectedAgent {
    pub fn kind(&self) -> &'static str {
        self.profile.name()
    }

    pub fn add_launch_flags(&mut self) {
        self.prepend_missing(self.profile.launch_flags().iter().copied());
    }

    pub fn add_sandbox_flags(&mut self) {
        let profile = self.profile;
        self.prepend_missing(
            profile
                .skip_permissions_flag()
                .into_iter()
                .chain(profile.sandbox_flags().iter().copied()),
        );
    }

    pub fn add_skip_permissions_flag(&mut self) -> bool {
        let Some(flag) = self.profile.skip_permissions_flag() else {
            return false;
        };
        self.prepend_missing(std::iter::once(flag));
        true
    }

    fn prepend_missing<'a>(&mut self, flags: impl DoubleEndedIterator<Item = &'a str>) {
        for flag in flags.rev() {
            self.command
                .prepend_missing_args_fragment(flag, self.profile.flag_aliases(flag));
        }
    }

    pub fn shell_command(&self) -> String {
        self.command.shell_string()
    }

    pub fn from_raw(command: &str) -> Option<Self> {
        let command = AgentCommand::parse(command)?;
        let profile = resolve_profile(Some(&command.shell_string()));
        Some(Self { command, profile })
    }
}

pub fn resolve_selected_agent(config: &Config, selector: Option<&str>) -> Option<SelectedAgent> {
    let selector = selector
        .or(config.selected_agent.as_deref())
        .or(config.agent.as_deref())?;

    if let Some(entry) = config.agents.get(selector) {
        let command = AgentCommand::from_entry(selector, entry);
        let profile =
            resolve_profile_with_type(Some(&command.shell_string()), entry.agent_type.as_deref());
        return Some(SelectedAgent { command, profile });
    }

    SelectedAgent::from_raw(selector)
}

fn extract_executable_stem(command: &str) -> String {
    let token = find_executable_token(command);

    let resolved =
        crate::config::resolve_executable_path(&token).unwrap_or_else(|| token.to_string());

    executable_stem(&resolved).to_string()
}

pub(crate) fn find_executable_token(command: &str) -> String {
    AgentCommand::parse(command)
        .map(|command| command.program)
        .unwrap_or_default()
}

fn executable_stem(program: &str) -> &str {
    Path::new(program)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(program)
}

fn env_flag_takes_value(token: &str) -> bool {
    matches!(token, "-u" | "-S" | "-P" | "--unset")
}

fn env_assignment(token: &str) -> Option<(&str, &str)> {
    let (key, value) = token.split_once('=')?;
    if key.is_empty()
        || token.starts_with('-')
        || token.starts_with('/')
        || !key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some((key, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_invocation_uses_each_agents_syntax() {
        let invoke =
            |agent: &str, args: &str| resolve_profile(Some(agent)).skill_invocation("merge", args);
        assert_eq!(invoke("claude", "").as_deref(), Some("/merge"));
        assert_eq!(invoke("gemini", "").as_deref(), Some("/merge"));
        assert_eq!(invoke("pi", "").as_deref(), Some("/skill:merge"));
        assert_eq!(invoke("omp", "").as_deref(), Some("/skill:merge"));
        assert_eq!(invoke("codex", "").as_deref(), Some("$merge "));
        assert_eq!(invoke("opencode", "").as_deref(), Some("/merge "));
        assert_eq!(
            invoke("claude", " --keep \n").as_deref(),
            Some("/merge --keep")
        );
        assert_eq!(invoke("codex", "--keep").as_deref(), Some("$merge --keep"));
    }

    #[test]
    fn skill_invocation_is_unknown_for_other_agents() {
        for agent in ["copilot", "agy", "kiro-cli", "vibe", "grok", "my-wrapper"] {
            assert_eq!(
                resolve_profile(Some(agent)).skill_invocation("merge", ""),
                None,
                "{agent}"
            );
        }
        assert_eq!(resolve_profile(None).skill_invocation("merge", ""), None);
    }

    #[test]
    fn test_claude_profile() {
        let profile = ClaudeProfile;
        assert_eq!(profile.name(), "claude");
        assert!(profile.needs_bang_delay());
        assert!(profile.needs_auto_status());
        assert_eq!(
            profile.prompt_argument("PROMPT.md"),
            "-- \"$(cat PROMPT.md)\""
        );
        assert_eq!(
            profile.skip_permissions_flag(),
            Some("--dangerously-skip-permissions")
        );
        assert_eq!(
            profile.auto_name_command(),
            Some("claude --model haiku --no-session-persistence -p")
        );
        assert_eq!(profile.continue_flag(), Some("--continue"));
    }

    #[test]
    fn test_gemini_profile() {
        let profile = GeminiProfile;
        assert_eq!(profile.name(), "gemini");
        assert!(!profile.needs_bang_delay());
        assert!(!profile.needs_auto_status());
        assert_eq!(
            profile.prompt_argument("PROMPT.md"),
            "-i \"$(cat PROMPT.md)\""
        );
        assert_eq!(profile.skip_permissions_flag(), Some("--yolo"));
        assert_eq!(
            profile.auto_name_command(),
            Some("gemini -m gemini-2.5-flash-lite -p")
        );
        assert_eq!(profile.continue_flag(), Some("--resume"));
    }

    #[test]
    fn test_copilot_profile() {
        let profile = CopilotProfile;
        assert_eq!(profile.name(), "copilot");
        assert!(!profile.needs_bang_delay());
        assert!(!profile.needs_auto_status());
        assert_eq!(
            profile.prompt_argument("PROMPT.md"),
            "--interactive=\"$(cat PROMPT.md)\""
        );
        assert_eq!(profile.skip_permissions_flag(), Some("--yolo"));
        assert_eq!(profile.auto_name_command(), None);
        assert_eq!(profile.continue_flag(), Some("--continue"));
    }

    #[test]
    fn test_antigravity_profile() {
        let profile = AntigravityProfile;
        assert_eq!(profile.name(), "agy");
        assert!(!profile.needs_bang_delay());
        assert!(profile.needs_auto_status());
        assert_eq!(
            profile.prompt_argument("PROMPT.md"),
            "-i \"$(cat PROMPT.md)\""
        );
        assert_eq!(
            profile.skip_permissions_flag(),
            Some("--dangerously-skip-permissions")
        );
        assert_eq!(
            profile.auto_name_command(),
            Some(r#"sh -c 'agy -p "$(cat)"'"#)
        );
        assert_eq!(profile.continue_flag(), Some("--continue"));
    }

    #[test]
    fn test_opencode_profile() {
        let profile = OpenCodeProfile;
        assert_eq!(profile.name(), "opencode");
        assert!(!profile.needs_bang_delay());
        assert!(profile.needs_auto_status());
        assert_eq!(
            profile.prompt_argument("PROMPT.md"),
            "--prompt \"$(cat PROMPT.md)\""
        );
        assert_eq!(profile.auto_name_command(), Some("opencode run"));
        assert_eq!(profile.continue_flag(), Some("--continue"));
    }

    fn launched(profile: &'static dyn AgentProfile, command: &str, sandbox: bool) -> String {
        let mut agent = SelectedAgent {
            command: AgentCommand::parse(command).unwrap(),
            profile,
        };
        agent.add_launch_flags();
        if sandbox {
            agent.add_sandbox_flags();
        }
        agent.shell_command()
    }

    fn sandboxed(profile: &'static dyn AgentProfile, command: &str) -> String {
        launched(profile, command, true)
    }

    #[test]
    fn launch_flags_apply_without_a_sandbox() {
        assert_eq!(launched(&CodexProfile, "codex", false), "codex --no-daemon");
        assert_eq!(
            launched(&CodexProfile, "codex -m o3 --no-daemon", false),
            "codex -m o3 --no-daemon"
        );
        assert_eq!(launched(&ClaudeProfile, "claude", false), "claude");
    }

    #[test]
    fn add_skip_permissions_flag_injects_without_sandbox_flags_and_dedupes() {
        let mut claude = SelectedAgent {
            command: AgentCommand::parse("claude").unwrap(),
            profile: &ClaudeProfile,
        };
        assert!(claude.add_skip_permissions_flag());
        assert_eq!(
            claude.shell_command(),
            "claude --dangerously-skip-permissions"
        );

        let mut already_set = SelectedAgent {
            command: AgentCommand::parse("claude --dangerously-skip-permissions -p hi").unwrap(),
            profile: &ClaudeProfile,
        };
        assert!(already_set.add_skip_permissions_flag());
        assert_eq!(
            already_set.shell_command(),
            "claude --dangerously-skip-permissions -p hi"
        );

        let mut aliased = SelectedAgent {
            command: AgentCommand::parse("codex --dangerously-bypass-approvals-and-sandbox")
                .unwrap(),
            profile: &CodexProfile,
        };
        assert!(aliased.add_skip_permissions_flag());
        assert_eq!(
            aliased.shell_command(),
            "codex --dangerously-bypass-approvals-and-sandbox"
        );

        let mut codex = SelectedAgent {
            command: AgentCommand::parse("codex").unwrap(),
            profile: &CodexProfile,
        };
        assert!(codex.add_skip_permissions_flag());
        assert_eq!(codex.shell_command(), "codex --yolo");
    }

    #[test]
    fn add_skip_permissions_flag_returns_false_for_unsupported_agent() {
        let mut opencode = SelectedAgent {
            command: AgentCommand::parse("opencode --model foo").unwrap(),
            profile: &OpenCodeProfile,
        };
        assert!(!opencode.add_skip_permissions_flag());
        assert_eq!(opencode.shell_command(), "opencode --model foo");
    }

    #[test]
    fn sandbox_flags_are_added_once() {
        let flags = "--dangerously-bypass-hook-trust --no-daemon";
        assert_eq!(
            sandboxed(&CodexProfile, "codex"),
            format!("codex --yolo {flags}")
        );
        assert_eq!(
            sandboxed(&CodexProfile, "codex --no-daemon -m o3"),
            "codex --yolo --dangerously-bypass-hook-trust --no-daemon -m o3"
        );
        assert_eq!(
            sandboxed(&CodexProfile, "codex --yolo"),
            format!("codex {flags} --yolo")
        );
        assert_eq!(
            sandboxed(
                &CodexProfile,
                "codex --dangerously-bypass-approvals-and-sandbox"
            ),
            format!("codex {flags} --dangerously-bypass-approvals-and-sandbox")
        );
        assert_eq!(
            sandboxed(&ClaudeProfile, "claude --dangerously-skip-permissions"),
            "claude --dangerously-skip-permissions"
        );
    }

    #[test]
    fn sandbox_flags_ignore_arguments_after_the_terminator() {
        assert_eq!(
            sandboxed(&CodexProfile, "codex -- --no-daemon"),
            "codex --yolo --dangerously-bypass-hook-trust --no-daemon -- --no-daemon"
        );
    }

    #[test]
    fn multi_token_sandbox_flags_match_as_a_whole() {
        assert_eq!(
            sandboxed(&VibeProfile, "vibe --agent myagent"),
            "vibe --agent auto-approve --agent myagent"
        );
        assert_eq!(
            sandboxed(&VibeProfile, "vibe --model x --agent auto-approve"),
            "vibe --model x --agent auto-approve"
        );
    }

    #[test]
    fn test_codex_profile() {
        let profile = CodexProfile;
        assert_eq!(profile.name(), "codex");
        assert!(!profile.needs_bang_delay());
        assert!(profile.uses_bracketed_paste_for_input());
        assert!(!profile.needs_auto_status());
        assert_eq!(
            profile.prompt_argument("PROMPT.md"),
            "-- \"$(cat PROMPT.md)\""
        );
        assert_eq!(profile.skip_permissions_flag(), Some("--yolo"));
        assert_eq!(
            profile.auto_name_command(),
            Some(r#"codex exec --ephemeral --config model_reasoning_effort="low" -m gpt-6-luna"#)
        );
        assert_eq!(profile.continue_flag(), Some("resume --last"));
    }

    #[test]
    fn test_kiro_profile() {
        let profile = KiroProfile;
        assert_eq!(profile.name(), "kiro-cli");
        assert!(!profile.needs_bang_delay());
        assert!(!profile.needs_auto_status());
        assert_eq!(profile.default_subcommand(), Some("chat"));
        assert_eq!(profile.prompt_argument("PROMPT.md"), "\"$(cat PROMPT.md)\"");
        assert_eq!(profile.skip_permissions_flag(), None);
        assert_eq!(
            profile.auto_name_command(),
            Some("kiro-cli chat --no-interactive")
        );
        assert_eq!(profile.continue_flag(), Some("--resume"));
    }

    #[test]
    fn test_vibe_profile() {
        let profile = VibeProfile;
        assert_eq!(profile.name(), "vibe");
        assert!(!profile.needs_bang_delay());
        assert!(!profile.needs_auto_status());
        assert_eq!(profile.prompt_argument("PROMPT.md"), "\"$(cat PROMPT.md)\"");
        assert_eq!(
            profile.skip_permissions_flag(),
            Some("--agent auto-approve")
        );
        assert_eq!(profile.auto_name_command(), None);
        assert_eq!(profile.continue_flag(), Some("--continue"));
    }

    #[test]
    fn test_grok_profile() {
        let profile = GrokProfile;
        assert_eq!(profile.name(), "grok");
        assert!(!profile.needs_bang_delay());
        assert!(profile.needs_auto_status());
        assert_eq!(profile.prompt_argument("PROMPT.md"), "\"$(cat PROMPT.md)\"");
        assert_eq!(profile.skip_permissions_flag(), Some("--yolo"));
        assert_eq!(profile.auto_name_command(), None);
        assert_eq!(profile.continue_flag(), Some("--continue"));
    }

    #[test]
    fn test_pi_profile() {
        let profile = PiProfile;
        assert_eq!(profile.name(), "pi");
        assert!(!profile.needs_bang_delay());
        assert!(profile.needs_auto_status());
        assert_eq!(profile.prompt_argument("PROMPT.md"), "\"$(cat PROMPT.md)\"");
        assert_eq!(profile.skip_permissions_flag(), None);
        assert_eq!(profile.auto_name_command(), Some("pi --no-session -p"));
        assert_eq!(profile.continue_flag(), Some("--continue"));
    }

    #[test]
    fn test_omp_profile() {
        let profile = OmpProfile;
        assert_eq!(profile.name(), "omp");
        assert!(!profile.needs_bang_delay());
        assert!(profile.needs_auto_status());
        assert_eq!(profile.prompt_argument("PROMPT.md"), "\"$(cat PROMPT.md)\"");
        assert_eq!(profile.skip_permissions_flag(), None);
        assert_eq!(profile.auto_name_command(), Some("omp --no-session -p"));
        assert_eq!(profile.continue_flag(), Some("--continue"));
    }

    #[test]
    fn test_default_profile() {
        let profile = DefaultProfile;
        assert_eq!(profile.name(), "default");
        assert!(!profile.needs_bang_delay());
        assert!(!profile.needs_auto_status());
        assert_eq!(
            profile.prompt_argument("PROMPT.md"),
            "-- \"$(cat PROMPT.md)\""
        );
        assert_eq!(profile.auto_name_command(), None);
        assert_eq!(profile.continue_flag(), None);
    }

    #[test]
    fn test_resolve_profile_none() {
        let profile = resolve_profile(None);
        assert_eq!(profile.name(), "default");
    }

    #[test]
    fn test_resolve_profile_claude() {
        let profile = resolve_profile(Some("claude"));
        assert_eq!(profile.name(), "claude");
    }

    #[test]
    fn test_resolve_profile_claude_with_args() {
        let profile = resolve_profile(Some("claude --verbose"));
        assert_eq!(profile.name(), "claude");
    }

    #[test]
    fn test_resolve_profile_gemini() {
        let profile = resolve_profile(Some("gemini"));
        assert_eq!(profile.name(), "gemini");
    }

    #[test]
    fn test_resolve_profile_copilot() {
        let profile = resolve_profile(Some("copilot --yolo"));
        assert_eq!(profile.name(), "copilot");
    }

    #[test]
    fn test_resolve_profile_agy() {
        let profile = resolve_profile(Some("agy"));
        assert_eq!(profile.name(), "agy");
    }

    #[test]
    fn test_resolve_profile_opencode() {
        let profile = resolve_profile(Some("opencode"));
        assert_eq!(profile.name(), "opencode");
    }

    #[test]
    fn test_resolve_profile_pi() {
        let profile = resolve_profile(Some("pi"));
        assert_eq!(profile.name(), "pi");
    }

    #[test]
    fn test_resolve_profile_omp() {
        let profile = resolve_profile(Some("omp"));
        assert_eq!(profile.name(), "omp");
    }

    #[test]
    fn test_resolve_profile_codex() {
        let profile = resolve_profile(Some("codex"));
        assert_eq!(profile.name(), "codex");
    }

    #[test]
    fn test_resolve_profile_kiro() {
        let profile = resolve_profile(Some("kiro-cli"));
        assert_eq!(profile.name(), "kiro-cli");
    }

    #[test]
    fn test_resolve_profile_kiro_with_subcommand() {
        let profile = resolve_profile(Some("kiro-cli chat"));
        assert_eq!(profile.name(), "kiro-cli");
    }

    #[test]
    fn test_resolve_profile_vibe() {
        let profile = resolve_profile(Some("vibe"));
        assert_eq!(profile.name(), "vibe");
    }

    #[test]
    fn test_resolve_profile_unknown() {
        let profile = resolve_profile(Some("unknown-agent"));
        assert_eq!(profile.name(), "default");
    }

    #[test]
    fn test_is_known_agent_bare_names() {
        assert!(is_known_agent("claude"));
        assert!(is_known_agent("gemini"));
        assert!(is_known_agent("agy"));
        assert!(is_known_agent("codex"));
        assert!(is_known_agent("opencode"));
        assert!(is_known_agent("pi"));
        assert!(is_known_agent("omp"));
        assert!(is_known_agent("kiro-cli"));
        assert!(is_known_agent("vibe"));
    }

    #[test]
    fn test_is_known_agent_with_args() {
        assert!(is_known_agent("claude --dangerously-skip-permissions"));
        assert!(is_known_agent("codex --yolo"));
        assert!(is_known_agent("gemini -i foo"));
        assert!(is_known_agent("agy --continue"));
    }

    #[test]
    fn test_is_known_agent_unknown() {
        assert!(!is_known_agent("vim"));
        assert!(!is_known_agent("npm run dev"));
        assert!(!is_known_agent("clear"));
        assert!(!is_known_agent("unknown-agent"));
    }

    #[test]
    fn test_find_executable_token_simple() {
        assert_eq!(find_executable_token("claude"), "claude");
        assert_eq!(find_executable_token("claude --verbose"), "claude");
        assert_eq!(find_executable_token("/usr/bin/gemini"), "/usr/bin/gemini");
    }

    #[test]
    fn test_find_executable_token_env_wrapper() {
        assert_eq!(find_executable_token("env claude"), "claude");
        assert_eq!(
            find_executable_token("env -u CLAUDE_CODE_USE_BEDROCK claude"),
            "claude"
        );
        assert_eq!(
            find_executable_token("env -u FOO -u BAR claude --flag"),
            "claude"
        );
        assert_eq!(find_executable_token("env FOO=bar claude"), "claude");
        assert_eq!(find_executable_token("env -u FOO BAR=baz claude"), "claude");
    }

    #[test]
    fn test_find_executable_token_env_assignments() {
        assert_eq!(find_executable_token("FOO=bar claude"), "claude");
        assert_eq!(
            find_executable_token("FOO=bar BAR=baz codex --yolo"),
            "codex"
        );
    }

    #[test]
    fn test_find_executable_token_empty() {
        assert_eq!(find_executable_token(""), "");
    }

    #[test]
    fn test_find_executable_token_env_only() {
        assert_eq!(find_executable_token("env -u FOO"), "env");
    }

    #[test]
    fn test_resolve_profile_env_wrapped_claude() {
        let profile = resolve_profile(Some("env -u FOO claude"));
        assert_eq!(profile.name(), "claude");
    }

    #[test]
    fn test_resolve_profile_env_wrapped_with_assignments() {
        let profile = resolve_profile(Some(
            "env -u CLAUDE_CODE_USE_BEDROCK -u AWS_REGION AWS_PROFILE=prod claude",
        ));
        assert_eq!(profile.name(), "claude");
    }

    #[test]
    fn test_resolve_profile_leading_assignments() {
        let profile = resolve_profile(Some("FOO=bar claude --verbose"));
        assert_eq!(profile.name(), "claude");
    }

    #[test]
    fn test_is_known_agent_env_wrapped() {
        assert!(is_known_agent("env -u FOO claude"));
        assert!(is_known_agent("env FOO=bar codex --yolo"));
        assert!(is_known_agent("FOO=bar gemini -i foo"));
        assert!(is_known_agent("env FOO=bar agy -i foo"));
        assert!(is_known_agent("env FOO=bar omp --continue"));
    }

    #[test]
    fn test_is_known_agent_env_wrapped_unknown() {
        assert!(!is_known_agent("env -u FOO vim"));
        assert!(!is_known_agent("env FOO=bar npm run dev"));
    }

    #[test]
    fn test_type_override_for_wrapper_script() {
        let profile = resolve_profile_with_type(Some("/path/to/smart-picker"), Some("claude"));
        assert_eq!(profile.name(), "claude");
    }

    #[test]
    fn test_type_override_ignored_when_stem_matches() {
        let profile = resolve_profile_with_type(Some("codex --yolo"), Some("gemini"));
        assert_eq!(profile.name(), "codex");
    }

    #[test]
    fn test_type_override_none() {
        let profile = resolve_profile_with_type(Some("/path/to/wrapper"), None);
        assert_eq!(profile.name(), "default");
    }

    #[test]
    fn test_type_override_invalid() {
        let profile = resolve_profile_with_type(Some("/path/to/wrapper"), Some("nonexistent"));
        assert_eq!(profile.name(), "default");
    }

    #[test]
    fn test_agent_command_renders_from_env() {
        let command = AgentCommand {
            program: "claude".to_string(),
            args: vec!["--dangerously-skip-permissions".to_string()],
            env: BTreeMap::from([
                (
                    "ANTHROPIC_AUTH_TOKEN".to_string(),
                    AgentEnvValue::FromEnv {
                        from_env: "DEEPSEEK_API_KEY".to_string(),
                    },
                ),
                (
                    "ANTHROPIC_BASE_URL".to_string(),
                    AgentEnvValue::Literal("https://api.deepseek.com/anthropic".to_string()),
                ),
            ]),
            env_args: Vec::new(),
            env_assignments: Vec::new(),
        };

        assert_eq!(
            command.shell_string(),
            "env ANTHROPIC_AUTH_TOKEN=\"$DEEPSEEK_API_KEY\" ANTHROPIC_BASE_URL=https://api.deepseek.com/anthropic claude --dangerously-skip-permissions"
        );
    }

    #[test]
    fn test_agent_command_preserves_shell_env_assignment_expansion() {
        let command = AgentCommand::parse("env CLAUDE_CONFIG_DIR=~/.claude-personal claude")
            .expect("command parses");
        assert_eq!(
            command.shell_string(),
            "env CLAUDE_CONFIG_DIR=~/.claude-personal claude"
        );

        let command = AgentCommand::parse("ANTHROPIC_AUTH_TOKEN=$ANTHROPIC_AUTH_TOKEN claude")
            .expect("command parses");
        assert_eq!(
            command.shell_string(),
            "env ANTHROPIC_AUTH_TOKEN=$ANTHROPIC_AUTH_TOKEN claude"
        );
    }
}
