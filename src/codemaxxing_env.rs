use std::collections::BTreeSet;

use anyhow::{Result, bail};

use crate::codemaxxing_guards;
use crate::config::Config;
use crate::multiplexer::{agent, util};

pub const DEFAULT_DENY_PATTERNS: &[&str] = &[
    "*_TOKEN",
    "*_SECRET",
    "*_KEY",
    "*_PASSWORD",
    "*_CREDENTIALS",
    "AWS_*",
    "VERCEL_*",
    "CLOUDFLARE_*",
    "NPM_TOKEN",
    "CARGO_REGISTRY_TOKEN",
];

/// Resolved deny and allow glob patterns for scrubbing codemaxxed pane environments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvScrubPolicy {
    pub deny: Vec<String>,
    pub allow: Vec<String>,
}

impl EnvScrubPolicy {
    /// Whether `var_name` would be unset by this policy.
    pub fn should_scrub(&self, var_name: &str) -> bool {
        let denied = self
            .deny
            .iter()
            .filter(|p| !p.is_empty())
            .any(|pattern| glob_matches(pattern, var_name));
        if !denied {
            return false;
        }
        !self
            .allow
            .iter()
            .filter(|p| !p.is_empty())
            .any(|pattern| glob_matches(pattern, var_name))
    }
}

/// Resolve the effective environment scrub policy from `config`.
pub fn resolve_policy(config: &Config) -> EnvScrubPolicy {
    let env_cfg = config.codemaxxing.as_ref().map(|c| &c.env);
    let deny = env_cfg.and_then(|e| e.deny.clone()).unwrap_or_else(|| {
        DEFAULT_DENY_PATTERNS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    });
    let allow = env_cfg
        .and_then(|e| e.allow.clone())
        .unwrap_or_else(|| default_allow_vars(config));
    EnvScrubPolicy { deny, allow }
}

/// Whether `var_name` would be scrubbed when launching a codemaxxed pane under `config`.
pub fn would_scrub(var_name: &str, config: &Config) -> bool {
    resolve_policy(config).should_scrub(var_name)
}

/// Default allowed environment variables derived from the configured harnesses' auth vars
/// and explicit env overrides.
fn default_allow_vars(config: &Config) -> Vec<String> {
    let mut allowed = BTreeSet::new();

    if let Some(agent_cmd) = config.agent.as_deref() {
        allowed.extend(
            agent::resolve_profile(Some(agent_cmd))
                .auth_env_vars()
                .iter()
                .map(|v| (*v).to_string()),
        );
    }

    allowed.extend(config.agents.iter().flat_map(|(name, entry)| {
        let cmd = entry.command_or_default(name);
        let profile_hint = entry.agent_type.as_deref().unwrap_or(&cmd);
        let auth_vars = agent::resolve_profile(Some(profile_hint))
            .auth_env_vars()
            .iter()
            .map(|v| (*v).to_string());
        auth_vars.chain(entry.env.keys().cloned())
    }));

    allowed.extend(
        config
            .orchestrator
            .resolved_harnesses()
            .into_iter()
            .flat_map(|(name, harness)| {
                let auth_vars = [harness.command.as_str(), name.as_str()]
                    .into_iter()
                    .flat_map(|hint| agent::resolve_profile(Some(hint)).auth_env_vars().iter())
                    .map(|v| (*v).to_string())
                    .collect::<Vec<_>>();
                auth_vars.into_iter().chain(harness.env.into_keys())
            }),
    );

    allowed.into_iter().collect()
}

/// Build a POSIX shell snippet that unsets every environment variable matching `policy.deny`
/// unless matched by `policy.allow`. Returns `None` when no non-empty deny patterns exist.
fn scrub_shell_snippet(policy: &EnvScrubPolicy) -> Option<String> {
    let deny_expr: String = policy
        .deny
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| posix_case_pattern(p))
        .collect::<Vec<_>>()
        .join("|");
    if deny_expr.is_empty() {
        return None;
    }

    let allow_expr: String = policy
        .allow
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| posix_case_pattern(p))
        .collect::<Vec<_>>()
        .join("|");

    let case_body = if allow_expr.is_empty() {
        format!("{deny_expr}) unset \"$_wm_v\" 2>/dev/null ;;")
    } else {
        format!("{allow_expr}) ;; {deny_expr}) unset \"$_wm_v\" 2>/dev/null ;;")
    };

    Some(format!(
        "for _wm_v in $(awk 'BEGIN{{for(k in ENVIRON)if(k~/^[A-Za-z_][A-Za-z0-9_]*$/)print k}}'); do case \"$_wm_v\" in {case_body} esac; done; unset _wm_v"
    ))
}

/// Wrap `command` so denied environment variables are unset in the pane launch command.
pub fn wrap_command(command: &str, config: &Config, shell: &str) -> Result<String> {
    wrap_command_keeping(command, config, shell, &[])
}

/// Scrub snippet plus the pane guards, joined as one shell prelude. Fails
/// with the guard's name when a guard can't be set up.
fn launch_prelude(config: &Config, extra_allow: &[&str]) -> Result<Option<String>> {
    let mut policy = resolve_policy(config);
    policy
        .allow
        .extend(extra_allow.iter().map(|v| (*v).to_string()));
    let parts: Vec<String> = [
        scrub_shell_snippet(&policy),
        codemaxxing_guards::prelude(config)?,
    ]
    .into_iter()
    .flatten()
    .collect();
    Ok((!parts.is_empty()).then(|| parts.join("; ")))
}

pub fn wrap_command_keeping(
    command: &str,
    config: &Config,
    shell: &str,
    extra_allow: &[&str],
) -> Result<String> {
    let Some(snippet) = launch_prelude(config, extra_allow)? else {
        return Ok(command.to_string());
    };

    Ok(if util::is_posix_shell(shell) {
        if let Some(rest) = command.strip_prefix(' ') {
            format!(" {snippet}; {rest}")
        } else {
            format!("{snippet}; {command}")
        }
    } else {
        let combined = format!("{snippet}; {}", command.trim_start());
        let wrapped = util::wrap_for_non_posix_shell(&combined);
        if command.starts_with(' ') {
            format!(" {wrapped}")
        } else {
            wrapped
        }
    })
}

pub fn bare_pane_scrub_command_keeping(
    config: &Config,
    shell: &str,
    extra_allow: &[&str],
) -> Result<Option<String>> {
    if !util::is_posix_shell(shell) {
        if codemaxxing_guards::prelude(config)?.is_some() {
            bail!(
                "pane guards can't be set in a {shell} pane; use a POSIX shell as the default shell"
            );
        }
        return Ok(None);
    }
    let Some(snippet) = launch_prelude(config, extra_allow)? else {
        return Ok(None);
    };
    Ok(Some(format!(
        " {snippet}; printf '\\033[H\\033[2J\\033[3J'"
    )))
}

fn glob_matches(pattern: &str, text: &str) -> bool {
    let mut re = String::from("^");
    for ch in pattern.chars() {
        match ch {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            other => {
                let mut buf = [0u8; 4];
                re.push_str(&regex::escape(other.encode_utf8(&mut buf)));
            }
        }
    }
    re.push('$');
    regex::Regex::new(&re).is_ok_and(|r| r.is_match(text))
}

fn posix_case_pattern(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    for ch in pattern.chars() {
        match ch {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '_' | '*' | '?' => out.push(ch),
            '\'' => out.push_str("'\\''"),
            other => {
                out.push('\'');
                out.push(other);
                out.push('\'');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::config::{CodemaxxingConfig, CodemaxxingEnvConfig};

    #[test]
    fn default_policy_scrubs_secret_patterns_and_keeps_harness_auth() {
        let config = Config::default();
        for denied in [
            "GITHUB_TOKEN",
            "STRIPE_SECRET",
            "DATABASE_KEY",
            "DB_PASSWORD",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "VERCEL_TOKEN",
            "VERCEL_ORG_ID",
            "CLOUDFLARE_API_TOKEN",
            "CLOUDFLARE_ACCOUNT_ID",
            "NPM_TOKEN",
            "CARGO_REGISTRY_TOKEN",
        ] {
            assert!(
                would_scrub(denied, &config),
                "expected {denied} to be scrubbed by default"
            );
        }

        for allowed in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "COPILOT_GITHUB_TOKEN",
            "OPENCODE_API_KEY",
        ] {
            assert!(
                !would_scrub(allowed, &config),
                "expected harness auth var {allowed} to be kept by default"
            );
        }

        for normal in ["PATH", "HOME", "TERM", "WORKMUX_RUN_ID", "WORKMUX_HANDLE"] {
            assert!(
                !would_scrub(normal, &config),
                "expected {normal} to remain untouched"
            );
        }
    }

    fn config_with_env(env: CodemaxxingEnvConfig) -> Config {
        Config {
            codemaxxing: Some(CodemaxxingConfig {
                env,
                ..CodemaxxingConfig::default()
            }),
            ..Config::default()
        }
    }

    #[test]
    fn explicit_allow_and_deny_override_defaults() {
        let config = config_with_env(CodemaxxingEnvConfig {
            deny: Some(vec!["CUSTOM_*".to_string(), "*_TOKEN".to_string()]),
            allow: Some(vec!["CUSTOM_SAFE".to_string()]),
        });

        assert!(would_scrub("CUSTOM_SECRET", &config));
        assert!(would_scrub("MY_TOKEN", &config));
        assert!(!would_scrub("CUSTOM_SAFE", &config));
        assert!(!would_scrub("AWS_ACCESS_KEY_ID", &config));
        assert!(!would_scrub("ANTHROPIC_API_KEY", &config));
    }

    #[test]
    fn empty_deny_produces_no_scrub_wrapper() {
        let config = config_with_env(CodemaxxingEnvConfig {
            deny: Some(Vec::new()),
            allow: None,
        });
        assert_eq!(
            wrap_command("claude", &config, "/bin/bash").unwrap(),
            "claude"
        );
        assert!(
            bare_pane_scrub_command_keeping(&config, "/bin/bash", &[])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn shell_snippet_actually_unsets_denied_and_keeps_allowed_in_sh() {
        let config = config_with_env(CodemaxxingEnvConfig {
            deny: Some(vec![
                "*_TOKEN".to_string(),
                "AWS_*".to_string(),
                "HOSTILE);touch_nope".to_string(),
            ]),
            allow: Some(vec!["ANTHROPIC_AUTH_TOKEN".to_string()]),
        });

        let cmd = wrap_command("env", &config, "/bin/sh").unwrap();
        let output = Command::new("/bin/sh")
            .arg("-c")
            .arg(&cmd)
            .env("FAKE_SECRET_TOKEN", "fake-val-1")
            .env("AWS_ACCESS_KEY_ID", "fake-val-2")
            .env("ANTHROPIC_AUTH_TOKEN", "fake-auth-kept")
            .env("KEEP_ME", "ordinary")
            .output()
            .expect("sh should run");
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let keys: BTreeSet<&str> = stdout
            .lines()
            .filter_map(|line| line.split_once('=').map(|(k, _)| k))
            .collect();

        assert!(!keys.contains("FAKE_SECRET_TOKEN"));
        assert!(!keys.contains("AWS_ACCESS_KEY_ID"));
        assert!(keys.contains("ANTHROPIC_AUTH_TOKEN"));
        assert!(keys.contains("KEEP_ME"));
        assert!(!keys.contains("_wm_v"));
    }

    #[test]
    fn non_posix_shell_wraps_in_sh_c() {
        let config = Config::default();
        let wrapped = wrap_command("claude --yolo", &config, "/usr/bin/fish").unwrap();
        assert!(wrapped.starts_with("sh -c '"));
        assert!(wrapped.contains("unset"));
        assert!(wrapped.contains("claude --yolo"));
    }

    #[test]
    fn wrap_command_preserves_leading_history_space() {
        let config = Config::default();
        let wrapped = wrap_command(" claude --yolo", &config, "/bin/bash").unwrap();
        assert!(wrapped.starts_with(" for _wm_v"));
        assert!(wrapped.ends_with("; claude --yolo"));
    }

    #[test]
    fn wrap_command_keeping_preserves_gh_token_only_when_allowed() {
        let config = Config::default();
        let scrubbed_cmd = wrap_command_keeping("env", &config, "/bin/sh", &[]).unwrap();
        let kept_cmd = wrap_command_keeping("env", &config, "/bin/sh", &["GH_TOKEN"]).unwrap();

        let run_env = |cmd: &str| -> BTreeSet<String> {
            let output = Command::new("/bin/sh")
                .arg("-c")
                .arg(cmd)
                .env("GH_TOKEN", "fake-gh-val")
                .env("OTHER_TOKEN", "fake-other-val")
                .output()
                .expect("sh should run");
            assert!(output.status.success());
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| line.split_once('=').map(|(k, _)| k.to_string()))
                .collect()
        };

        let scrubbed_keys = run_env(&scrubbed_cmd);
        assert!(!scrubbed_keys.contains("GH_TOKEN"));
        assert!(!scrubbed_keys.contains("OTHER_TOKEN"));

        let kept_keys = run_env(&kept_cmd);
        assert!(kept_keys.contains("GH_TOKEN"));
        assert!(!kept_keys.contains("OTHER_TOKEN"));
    }
}
