use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use regex::Regex;
use serde_json::Value;

use crate::config::DenyRule;
use crate::git;

const SHELL_TOOLS: &str = r"^(?:Bash|Monitor|PowerShell)$";
const READ_TOOLS: &str = r"^(?:Bash|Monitor|PowerShell|Read|Grep|Glob|NotebookRead)$";
pub const FALLBACK_BRANCHES: [&str; 2] = ["main", "master"];
const GIT_PUSH: &str = r"\bgit(?:\s+-[Cc]\s+\S+|\s+--?[\w-]+(?:=\S+)?)*\s+push\b";

fn rule(name: &str, tool: &str, pattern: impl Into<String>) -> DenyRule {
    DenyRule {
        name: name.to_string(),
        tool: Some(tool.to_string()),
        pattern: Some(pattern.into()),
    }
}

pub fn default_rules(default_branches: &[String]) -> Vec<DenyRule> {
    let branches = default_branches
        .iter()
        .map(|name| regex::escape(name))
        .collect::<Vec<_>>()
        .join("|");
    let verb = r"(?:deploy|apply|promote|rollout|upgrade|publish)";
    let prod = r"(?:\b|_)prod(?:uction)?(?:\b|_)";
    vec![
        rule(
            "prod-deploy",
            SHELL_TOOLS,
            format!(
                r"(?i)\b{verb}[^;&|\n]*{prod}|{prod}[^;&|\n]*\b{verb}|\bvercel\b[^;&|\n]*\s--prod\b"
            ),
        ),
        rule(
            "gh-secret",
            SHELL_TOOLS,
            r"\bgh(?:\s+(?:-R|--repo)(?:\s+|=)\S+)?\s+secret\b",
        ),
        rule(
            "gh-release-create",
            SHELL_TOOLS,
            r"\bgh(?:\s+(?:-R|--repo)(?:\s+|=)\S+)?\s+release\s+create\b",
        ),
        rule(
            "npm-publish",
            SHELL_TOOLS,
            r"\b(?:npm|pnpm|yarn|bun)\b(?:\s+-\S+(?:\s+[^-\s]\S*)?)*?(?:\s+npm)?\s+publish\b",
        ),
        rule(
            "cargo-publish",
            SHELL_TOOLS,
            r"\bcargo\b(?:\s+[+-]\S+)*\s+publish\b",
        ),
        rule(
            "git-force-push",
            SHELL_TOOLS,
            format!(
                r#"{GIT_PUSH}[^;&|\n]*\s["']?(?:(?:--force(?:-with-lease|-if-includes)?(?:=\S*)?|--mirror|-[a-zA-Z]*f[a-zA-Z]*)(?:$|[\s"';&|)])|\+[\w/])"#
            ),
        ),
        rule(
            "git-push-default-branch",
            SHELL_TOOLS,
            format!(
                r#"{GIT_PUSH}[^;&|\n]*(?:(?:\s|:)["']?(?:refs/heads/)?(?:{branches})(?:$|[\s"';&|)])|\s--all\b)"#
            ),
        ),
        rule(
            "read-env-file",
            READ_TOOLS,
            r#"(?:^|[\s/'"=<>(:@{,`])\.env[\w.*?\[\]-]*(?:$|[\s'";|&)<>},:`])"#,
        ),
        rule(
            "read-ssh-key",
            READ_TOOLS,
            r#"(?:^|[\s/'"=<>~:(])\.ssh(?:/|$|[\s'";|&)*])|\bid_(?:rsa|dsa|ecdsa|ed25519)\b"#,
        ),
        rule(
            "read-cloud-credentials",
            READ_TOOLS,
            r#"\.aws(?:/(?:credentials|config)\b|/?(?:$|[\s;|&)"']))|\.azure/|\.config/gcloud\b|application_default_credentials|\.kube/config\b|\.docker/config\.json|\.netrc\b|\.git-credentials\b|\.npmrc\b|\.pypirc\b|\.cargo/credentials|\bgh/hosts\.yml|service[-_]?account[\w.-]*\.json"#,
        ),
        rule(
            "send-message",
            SHELL_TOOLS,
            r"(?:^|[;&|(\n]|\bsudo\s|\bxargs\s)\s*(?:\S*/)?(?:mail|mailx|mutt|neomutt|sendmail|msmtp|swaks)(?:\s|$)",
        ),
        rule(
            "send-message",
            SHELL_TOOLS,
            r"(?i)hooks\.slack\.com|slack\.com/api/chat\.|discord(?:app)?\.com/api/webhooks|api\.telegram\.org|api\.(?:sendgrid|mailgun|resend|twilio)\.|\bslackcat\b|\bslack\s+(?:chat\s+)?send\b",
        ),
        DenyRule {
            name: "send-message".to_string(),
            tool: Some(
                r"(?i)^mcp__.*(?:(?:gmail|mail|slack|discord|telegram|teams|whatsapp|twilio|chat)[\w-]*__(?:[a-z]+[_-])?(?:send|post|reply|forward|schedule)(?:[_-]|e?mail|message|draft|sms|$)|__(?:send|reply|forward|post)[\w-]*(?:message|mail|email))"
                    .to_string(),
            ),
            pattern: None,
        },
    ]
}

pub fn rules_for(cwd: &Path) -> Result<Vec<DenyRule>> {
    let mut branches = FALLBACK_BRANCHES.map(str::to_string).to_vec();
    branches.extend(git::get_default_branch_in(Some(cwd)).ok());
    let mut rules = default_rules(&branches);
    rules.extend(crate::config::codemaxxing_deny_rules(cwd)?);
    Ok(rules)
}

pub fn pushes_current_branch(command: &str) -> bool {
    let options = r"(?:\s+(?:(?:-o|--push-option)\s+\S+|-\S+))*";
    let implicit = format!(
        r#"{GIT_PUSH}{options}(?:\s+[\w.-]+(?:\s+(?:HEAD|@))?)?{options}\s*(?:$|[;&|\n)"']|\d?>)"#
    );
    Regex::new(&implicit).is_ok_and(|re| re.is_match(command))
}

/// The command changes directory or branch, so the hook's own branch says
/// nothing about where a bare push goes.
pub fn moves_before_push(command: &str) -> bool {
    Regex::new(
        r"(?:^|[;&|\n(])\s*(?:cd|pushd|git\s+(?:switch|checkout))\s|\bgit\s+(?:-c\s+\S+\s+)*-C\s",
    )
    .is_ok_and(|re| re.is_match(command))
}

fn subjects<'a>(tool: &str, input: &'a Value) -> Vec<&'a str> {
    let keys: &[&str] = match tool {
        "Glob" => &["pattern", "path"],
        _ => &["command", "file_path", "notebook_path", "path", "glob"],
    };
    keys.iter()
        .filter_map(|key| input.get(key).and_then(Value::as_str))
        .collect()
}

fn matches(rule: &DenyRule, tool: &str, subjects: &[&str]) -> Result<bool> {
    let compile =
        |pattern: &str| Regex::new(pattern).with_context(|| format!("deny rule '{}'", rule.name));
    if let Some(pattern) = &rule.tool
        && !compile(pattern)?.is_match(tool)
    {
        return Ok(false);
    }
    let Some(pattern) = &rule.pattern else {
        return Ok(true);
    };
    let re = compile(pattern)?;
    Ok(subjects.iter().any(|subject| re.is_match(subject)))
}

pub fn matching_rule(rules: &[DenyRule], tool: &str, input: &Value) -> Result<Option<String>> {
    let subjects = subjects(tool, input);
    for rule in rules {
        if matches(rule, tool, &subjects)? {
            return Ok(Some(rule.name.clone()));
        }
    }
    Ok(None)
}

pub fn log_path_beside_worktree(cwd: &Path) -> PathBuf {
    let root = git::get_repo_root_for(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut path = root.into_os_string();
    path.push(".codemaxxing.log");
    path.into()
}

pub fn log_denial(path: &Path, message: &str, tool: &str) -> Result<()> {
    let now =
        time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    writeln!(file, "{now} {message} (tool {tool})")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn verdict(tool: &str, input: Value) -> Option<String> {
        let rules = default_rules(&["main".to_string(), "trunk".to_string()]);
        matching_rule(&rules, tool, &input).unwrap()
    }

    #[test]
    fn default_rules_name_each_hard_stop() {
        let denied = [
            ("vercel --prod", "prod-deploy"),
            ("npm run deploy:prod", "prod-deploy"),
            ("./deploy.sh production", "prod-deploy"),
            ("kubectl --context prod apply -f k.yml", "prod-deploy"),
            ("gh secret set TOKEN", "gh-secret"),
            ("gh -R o/r secret list", "gh-secret"),
            ("gh release create v1", "gh-release-create"),
            ("npm publish", "npm-publish"),
            ("pnpm --filter web publish", "npm-publish"),
            ("cargo +nightly publish", "cargo-publish"),
            ("git push --force", "git-force-push"),
            ("git push -uf origin feat/x", "git-force-push"),
            ("git -C /w push origin +feat/x", "git-force-push"),
            ("git push --force-with-lease=a origin x", "git-force-push"),
            ("git push origin main", "git-push-default-branch"),
            (
                "git push origin HEAD:refs/heads/trunk",
                "git-push-default-branch",
            ),
            ("git push --all", "git-push-default-branch"),
            ("cat .env", "read-env-file"),
            ("source ./app/.env.local && env", "read-env-file"),
            ("cat ~/.ssh/deploy_key", "read-ssh-key"),
            ("cp id_ed25519 /tmp", "read-ssh-key"),
            ("cat ~/.aws/credentials", "read-cloud-credentials"),
            ("echo hi | mail -s x a@example.com", "send-message"),
            (
                "curl -d x https://hooks.slack.com/services/T",
                "send-message",
            ),
        ];
        for (command, rule) in denied {
            assert_eq!(
                verdict("Bash", json!({ "command": command })).as_deref(),
                Some(rule),
                "{command}"
            );
        }
    }

    #[test]
    fn default_rules_match_paths_and_mcp_send_tools() {
        for (tool, input, rule) in [
            ("Read", json!({"file_path": "/r/.env"}), "read-env-file"),
            (
                "Grep",
                json!({"pattern": "K", "glob": ".env*"}),
                "read-env-file",
            ),
            ("Glob", json!({"pattern": "**/.env"}), "read-env-file"),
            (
                "Read",
                json!({"file_path": "/h/.kube/config"}),
                "read-cloud-credentials",
            ),
            (
                "mcp__claude_ai_Gmail__send_message",
                json!({}),
                "send-message",
            ),
            ("mcp__slack__post_message", json!({}), "send-message"),
            (
                "mcp__claude_ai_Slack__slack_schedule_message",
                json!({}),
                "send-message",
            ),
            ("mcp__slack__chat_postMessage", json!({}), "send-message"),
        ] {
            assert_eq!(verdict(tool, input).as_deref(), Some(rule), "{tool}");
        }
    }

    #[test]
    fn everyday_calls_match_no_rule() {
        for command in [
            "cargo test",
            "git push -u origin feat/54-x",
            "git push origin feat/main-menu",
            "git commit -m 'fix: products page'",
            "node -e 'process.env.HOME'",
            "npm ci --production",
            "gh pr create --title secret",
            "rg -n mail src",
        ] {
            assert_eq!(
                verdict("Bash", json!({ "command": command })),
                None,
                "{command}"
            );
        }
        assert_eq!(verdict("Write", json!({"file_path": "/r/a.rs"})), None);
        assert_eq!(
            verdict("Grep", json!({"pattern": ".env", "path": "src"})),
            None
        );
        assert_eq!(verdict("SendMessage", json!({"to": "a"})), None);
        for tool in [
            "mcp__slack__slack_get_posts",
            "mcp__claude_ai_Gmail__list_forwarding_addresses",
        ] {
            assert_eq!(verdict(tool, json!({})), None, "{tool}");
        }
    }

    #[test]
    fn implicit_pushes_are_recognised() {
        for command in [
            "git push",
            "git push origin",
            "git push -u origin HEAD 2>&1",
            "git push -o ci.skip origin",
        ] {
            assert!(pushes_current_branch(command), "{command}");
        }
        assert!(!pushes_current_branch("git push origin feat/x"));
        assert!(!pushes_current_branch("git status"));
        for command in [
            "git -C ../main push",
            "cd ../main && git push",
            "git checkout main; git push",
        ] {
            assert!(moves_before_push(command), "{command}");
        }
        assert!(!moves_before_push("cargo test && git push"));
    }

    #[test]
    fn project_rules_load_and_an_invalid_list_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(init.success());
        let config = dir.path().join(".workmux.yaml");
        let rule = "codemaxxing:\n  deny:\n    - name: a\n      pattern: x\n";
        std::fs::write(&config, rule).unwrap();
        assert!(rules_for(dir.path()).unwrap().iter().any(|r| r.name == "a"));
        std::fs::write(&config, "codemaxxing:\n  deny:\n").unwrap();
        assert!(rules_for(dir.path()).is_err());
    }

    #[test]
    fn denials_are_appended_without_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wt.codemaxxing.log");
        log_denial(&path, "workmux deny: gh-secret", "Bash").unwrap();
        log_denial(&path, "workmux deny: npm-publish", "Bash").unwrap();
        let log = std::fs::read_to_string(path).unwrap();
        assert_eq!(log.lines().count(), 2);
        assert!(log.contains("workmux deny: gh-secret (tool Bash)"));
    }
}
