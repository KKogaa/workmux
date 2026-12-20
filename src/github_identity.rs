use std::path::Path;
use std::process::{Command, Stdio};

use crate::config::Config;
use crate::git::{get_remote_url_in, parse_owner_from_git_url};

pub const GH_TOKEN_ENV: &str = "GH_TOKEN";

pub fn lookup_account<'a>(config: &'a Config, owner: &str) -> Option<&'a str> {
    config
        .github_accounts
        .iter()
        .find(|(configured_owner, _)| configured_owner.eq_ignore_ascii_case(owner))
        .map(|(_, login)| login.as_str())
        .filter(|login| !login.trim().is_empty())
}

/// Runs `gh` directly instead of `Cmd` so the token is never logged.
pub fn resolve_gh_token(config: &Config, workdir: &Path) -> Option<String> {
    if config.github_accounts.is_empty() {
        return None;
    }
    let origin_url = get_remote_url_in("origin", Some(workdir)).ok();
    resolve_gh_token_with(config, origin_url.as_deref(), fetch_token_from_gh)
}

fn resolve_gh_token_with<F>(
    config: &Config,
    origin_url: Option<&str>,
    fetch_token: F,
) -> Option<String>
where
    F: FnOnce(&str) -> Result<String, String>,
{
    if config.github_accounts.is_empty() {
        return None;
    }
    let url = origin_url?;
    let owner = parse_owner_from_git_url(url)?;
    let login = lookup_account(config, owner)?;

    match fetch_token(login) {
        Ok(token) if !token.trim().is_empty() => Some(token.trim().to_string()),
        Ok(_) => {
            tracing::warn!(
                login,
                "gh auth token returned empty output; starting pane without GH_TOKEN"
            );
            None
        }
        Err(reason) => {
            tracing::warn!(
                login,
                reason = %reason,
                "failed to resolve GitHub token via gh; starting pane without GH_TOKEN"
            );
            None
        }
    }
}

pub(crate) fn fetch_token_from_gh(login: &str) -> Result<String, String> {
    let output = Command::new("gh")
        .args(["auth", "token", "-u", login])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|err| format!("spawn error: {}", err.kind()))?;

    if !output.status.success() {
        return Err(match output.status.code() {
            Some(code) => format!("exit status {code}"),
            None => "terminated by signal".to_string(),
        });
    }

    String::from_utf8(output.stdout).map_err(|_| "non-utf8 stdout".to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tracing_subscriber::fmt::MakeWriter;

    use super::*;

    fn config_with_account(owner: &str, login: &str) -> Config {
        let mut config = Config::default();
        config
            .github_accounts
            .insert(owner.to_string(), login.to_string());
        config
    }

    #[derive(Clone, Default)]
    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl LogBuffer {
        fn contents(&self) -> String {
            let guard = self.0.lock().expect("log buffer lock");
            String::from_utf8_lossy(&guard).to_string()
        }
    }

    struct LogWriter(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .expect("log buffer lock")
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for LogBuffer {
        type Writer = LogWriter;

        fn make_writer(&'a self) -> Self::Writer {
            LogWriter(self.0.clone())
        }
    }

    #[test]
    fn matches_https_and_ssh_origins_case_insensitively() {
        let config = config_with_account("ExampleOwner", "example-login");

        for url in [
            "https://github.com/ExampleOwner/repo.git",
            "https://github.com/exampleowner/repo",
            "git@github.com:EXAMPLEOWNER/repo.git",
            "ssh://git@github.com/exampleowner/repo.git",
        ] {
            let mut seen_login = None;
            let token = resolve_gh_token_with(&config, Some(url), |login| {
                seen_login = Some(login.to_string());
                Ok("fake-token-value\n".to_string())
            });
            assert_eq!(seen_login.as_deref(), Some("example-login"), "url: {url}");
            assert_eq!(token.as_deref(), Some("fake-token-value"), "url: {url}");
        }
    }

    #[test]
    fn no_match_returns_none_without_calling_gh() {
        let config = config_with_account("ExampleOwner", "example-login");
        let mut called = false;

        let token = resolve_gh_token_with(
            &config,
            Some("https://github.com/DifferentOwner/repo.git"),
            |_| {
                called = true;
                Ok("should-not-happen".to_string())
            },
        );
        assert!(token.is_none());
        assert!(!called);

        let token_no_origin = resolve_gh_token_with(&config, None, |_| {
            called = true;
            Ok("should-not-happen".to_string())
        });
        assert!(token_no_origin.is_none());
        assert!(!called);

        let empty_config = Config::default();
        let token_empty_cfg = resolve_gh_token_with(
            &empty_config,
            Some("https://github.com/ExampleOwner/repo.git"),
            |_| {
                called = true;
                Ok("should-not-happen".to_string())
            },
        );
        assert!(token_empty_cfg.is_none());
        assert!(!called);
    }

    #[test]
    fn gh_failure_returns_none_and_warns_without_token() {
        let config = config_with_account("ExampleOwner", "example-login");
        let buffer = LogBuffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .with_writer(buffer.clone())
            .finish();

        let secret = "super-secret-value-never-logged";
        tracing::subscriber::with_default(subscriber, || {
            let ok_token = resolve_gh_token_with(
                &config,
                Some("https://github.com/ExampleOwner/repo.git"),
                |_| Ok(format!("{secret}\n")),
            );
            assert_eq!(ok_token.as_deref(), Some(secret));

            let err_token = resolve_gh_token_with(
                &config,
                Some("https://github.com/ExampleOwner/repo.git"),
                |_| Err("exit status 1".to_string()),
            );
            assert!(err_token.is_none());

            let empty_token = resolve_gh_token_with(
                &config,
                Some("https://github.com/ExampleOwner/repo.git"),
                |_| Ok("  \n".to_string()),
            );
            assert!(empty_token.is_none());
        });

        let logs = buffer.contents();
        assert!(
            logs.contains("failed to resolve GitHub token via gh"),
            "{logs}"
        );
        assert!(logs.contains("exit status 1"), "{logs}");
        assert!(logs.contains("empty output"), "{logs}");
        assert!(!logs.contains(secret), "token leaked into logs: {logs}");
    }
}
