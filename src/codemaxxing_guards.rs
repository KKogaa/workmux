//! Per-pane guards that keep codemaxxed panes of every harness away from work
//! cloud tools and the second gh account. They live in the pane's own
//! environment and PATH, so no harness hook is involved.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::config::Config;
use crate::multiplexer::agent::shell_quote;

pub const CLOUD_GUARD: &str = "work-cloud-cli";
pub const GH_GUARD: &str = "work-gh-account";
const GH_HOST: &str = "github.com";

/// Variables the guards own. A harness that sets one of them defeats the guard.
const CLOUD_VARS: &[&str] = &["KUBECONFIG", "DOCKER_CONFIG", "AZURE_CONFIG_DIR", "PATH"];
const GH_VARS: &[&str] = &["GH_CONFIG_DIR", "PATH", "GH_TOKEN", "GITHUB_TOKEN"];

/// Where the guards keep what they generate for panes.
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn current() -> Result<Self> {
        Ok(Self {
            root: crate::xdg::state_dir()?.join("guards"),
        })
    }
    fn empty_dir(&self) -> PathBuf {
        self.root.join("empty")
    }
    fn shim_dir(&self) -> PathBuf {
        self.root.join("shims/bin")
    }
    fn gh_dir(&self, login: &str) -> PathBuf {
        self.root.join("gh").join(login)
    }
}

type TokenSource<'a> = &'a dyn Fn(&str) -> Result<String, String>;

fn cloud_enabled(config: &Config) -> bool {
    config
        .codemaxxing
        .as_ref()
        .is_some_and(|c| c.guards.work_cloud_cli)
}

fn gh_account(config: &Config) -> Option<&str> {
    config
        .codemaxxing
        .as_ref()
        .and_then(|c| c.guards.work_gh_account.as_deref())
        .map(str::trim)
        .filter(|a| !a.is_empty())
}

/// Shell statement that sets the configured guards, or None when none is on.
/// Errors name the guard that could not be set up.
pub fn prelude(config: &Config) -> Result<Option<String>> {
    if !cloud_enabled(config) && gh_account(config).is_none() {
        return Ok(None);
    }
    prelude_in(config, &Paths::current()?, &fetch_token)
}

fn prelude_in(config: &Config, paths: &Paths, token: TokenSource) -> Result<Option<String>> {
    if !cloud_enabled(config) && gh_account(config).is_none() {
        return Ok(None);
    }
    let mut assignments = Vec::new();
    if cloud_enabled(config) {
        let empty = setup_cloud(paths).map_err(|e| anyhow!("{CLOUD_GUARD} guard: {e:#}"))?;
        let empty = shell_quote(&empty.to_string_lossy());
        assignments.push("KUBECONFIG=/dev/null".to_string());
        assignments.push(format!("DOCKER_CONFIG={empty}"));
        assignments.push(format!("AZURE_CONFIG_DIR={empty}"));
    }
    if let Some(login) = gh_account(config) {
        let dir = setup_gh(paths, login, token).map_err(|e| anyhow!("{GH_GUARD} guard: {e:#}"))?;
        assignments.push(format!(
            "GH_CONFIG_DIR={}",
            shell_quote(&dir.to_string_lossy())
        ));
    }
    if cloud_enabled(config) {
        assignments.push(format!(
            "PATH={}:\"$PATH\"",
            shell_quote(&paths.shim_dir().to_string_lossy())
        ));
    }
    Ok(Some(format!("export {}", assignments.join(" "))))
}

fn private_dir(path: &Path, mode: u32) -> Result<()> {
    fs::create_dir_all(path).with_context(|| format!("cannot create {}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .with_context(|| format!("cannot protect {}", path.display()))
}

fn setup_cloud(paths: &Paths) -> Result<PathBuf> {
    let empty = paths.empty_dir();
    private_dir(&paths.root, 0o700)?;
    // Read-only, so no tool can sign in to it.
    private_dir(&empty, 0o555)?;
    let leftovers = fs::read_dir(&empty)
        .with_context(|| format!("cannot read {}", empty.display()))?
        .count();
    if leftovers > 0 {
        bail!("{} is not empty", empty.display());
    }

    let shims = paths.shim_dir();
    private_dir(&shims, 0o755)?;
    let shim = shims.join("vercel");
    let body = format!(
        "#!/bin/sh\necho \"workmux: vercel is blocked in codemaxxed panes by the {CLOUD_GUARD} guard\" >&2\nexit 126\n"
    );
    fs::write(&shim, body).with_context(|| format!("cannot write {}", shim.display()))?;
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o755))?;
    Ok(empty)
}

fn valid_login(login: &str) -> bool {
    !login.is_empty()
        && login
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn setup_gh(paths: &Paths, login: &str, token: TokenSource) -> Result<PathBuf> {
    if !valid_login(login) {
        bail!("{login:?} is not a GitHub login");
    }
    let secret = token(login)
        .map_err(|e| anyhow!("account {login} is not signed in to gh ({e})"))?
        .trim()
        .to_string();
    if secret.is_empty() {
        bail!("account {login} is not signed in to gh");
    }
    private_dir(&paths.root, 0o700)?;
    let dir = paths.gh_dir(login);
    private_dir(&paths.root.join("gh"), 0o700)?;
    private_dir(&dir, 0o700)?;
    let hosts = format!(
        "{GH_HOST}:\n    users:\n        {login}:\n            oauth_token: {secret}\n    user: {login}\n    oauth_token: {secret}\n    git_protocol: https\n"
    );
    let target = dir.join("hosts.yml");
    let temp = dir.join("hosts.yml.tmp");
    fs::write(&temp, hosts).with_context(|| format!("cannot write {}", target.display()))?;
    fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&temp, &target).with_context(|| format!("cannot write {}", target.display()))?;
    Ok(dir)
}

fn fetch_token(login: &str) -> Result<String, String> {
    crate::github_identity::fetch_token_from_gh(login)
}

/// What the audit found when it ran each guard inside a launch.
#[derive(Debug, Default, Clone)]
pub struct Probe {
    pub cloud: Option<Result<(), String>>,
    pub gh: Option<Result<(), String>>,
}

impl Probe {
    pub fn failures(&self) -> Vec<String> {
        [(CLOUD_GUARD, &self.cloud), (GH_GUARD, &self.gh)]
            .into_iter()
            .filter_map(|(name, result)| match result {
                Some(Err(reason)) => Some(format!("{name} guard: {reason}")),
                _ => None,
            })
            .collect()
    }
}

/// Environment each orchestrator harness launches with, as (name, assignments).
fn harness_envs(config: &Config) -> Vec<(String, Vec<(String, String)>)> {
    config
        .orchestrator
        .resolved_harnesses()
        .into_iter()
        .map(|(name, harness)| (name, harness.env.into_iter().collect()))
        .collect()
}

/// Harness-configured variables that would override a guard's.
fn overriding(config: &Config, vars: &[&str]) -> Vec<String> {
    let from_harnesses = harness_envs(config).into_iter().flat_map(|(name, env)| {
        env.into_iter()
            .map(move |(key, _)| (format!("harness {name}"), key))
    });
    let from_agents = config.agents.iter().flat_map(|(name, entry)| {
        entry
            .env
            .keys()
            .map(move |key| (format!("agent {name}"), key.clone()))
    });
    from_harnesses
        .chain(from_agents)
        .filter(|(_, key)| vars.contains(&key.as_str()))
        .map(|(who, key)| format!("{who} sets {key}"))
        .collect()
}

const PROBE: &str = "printf 'KUBECONFIG=%s\\nDOCKER_CONFIG=%s\\nAZURE_CONFIG_DIR=%s\\nGH_CONFIG_DIR=%s\\n' \"${KUBECONFIG-}\" \"${DOCKER_CONFIG-}\" \"${AZURE_CONFIG_DIR-}\" \"${GH_CONFIG_DIR-}\"; vercel audit-probe 2>&1; printf 'VERCEL_EXIT=%s\\n' \"$?\"";

/// Run the real launch prelude plus each harness's own environment around a
/// probe, and report which guards hold. Nothing is assumed.
pub fn probe(config: &Config) -> Probe {
    // The pane's own launch path: env scrub, guard prelude, then the command.
    let launch = |command: &str| {
        crate::codemaxxing_env::wrap_command_keeping(command, config, "/bin/sh", &[])
    };
    probe_in(config, Paths::current(), &fetch_token, &launch)
}

fn probe_in(
    config: &Config,
    paths: Result<Paths>,
    token: TokenSource,
    launch: &dyn Fn(&str) -> Result<String>,
) -> Probe {
    let mut result = Probe::default();
    let want_cloud = cloud_enabled(config);
    let want_gh = gh_account(config);
    if !want_cloud && want_gh.is_none() {
        return result;
    }
    let fail_all = |result: &mut Probe, reason: String| {
        if want_cloud {
            result.cloud = Some(Err(reason.clone()));
        }
        if want_gh.is_some() {
            result.gh = Some(Err(reason));
        }
    };
    let paths = match paths {
        Ok(paths) => paths,
        Err(e) => {
            fail_all(&mut result, format!("no state directory ({e:#})"));
            return result;
        }
    };
    match prelude_in(config, &paths, token) {
        Ok(Some(_)) => {}
        Ok(None) => return result,
        Err(e) => {
            let text = format!("{e:#}");
            let reason = text
                .split_once(" guard: ")
                .map_or(text.clone(), |(_, r)| r.to_string());
            fail_all(&mut result, "not checked: another guard failed".into());
            if text.starts_with(CLOUD_GUARD) {
                result.cloud = Some(Err(reason));
            } else {
                result.gh = Some(Err(reason));
            }
            return result;
        }
    }

    let mut launches = vec![("the default launch".to_string(), Vec::new())];
    launches.extend(harness_envs(config));
    let joined = |o: Vec<String>| (!o.is_empty()).then(|| o.join(", "));
    let mut cloud_err = if want_cloud {
        joined(overriding(config, CLOUD_VARS))
    } else {
        None
    };
    let mut gh_err = if want_gh.is_some() {
        joined(overriding(config, GH_VARS))
    } else {
        None
    };

    for (label, env) in &launches {
        let assignments: String = env
            .iter()
            .map(|(k, v)| format!("{k}={} ", shell_quote(v)))
            .collect();
        let script = match launch(&format!("{assignments}sh -c {}", shell_quote(PROBE))) {
            Ok(script) => script,
            Err(e) => {
                let reason = format!("launch for {label} failed ({e:#})");
                cloud_err.get_or_insert(reason.clone());
                gh_err.get_or_insert(reason);
                continue;
            }
        };
        let text = match Command::new("sh")
            .arg("-c")
            .arg(&script)
            .stdin(Stdio::null())
            .output()
        {
            Ok(out) => String::from_utf8_lossy(&out.stdout).into_owned(),
            Err(e) => {
                let reason = format!("probe in {label} could not run ({e})");
                cloud_err.get_or_insert(reason.clone());
                gh_err.get_or_insert(reason);
                continue;
            }
        };
        let get = |key: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(&format!("{key}=")))
                .unwrap_or("")
                .to_string()
        };
        if want_cloud {
            let empty = paths.empty_dir().to_string_lossy().into_owned();
            let blocked = text.contains(CLOUD_GUARD)
                && get("VERCEL_EXIT").parse::<i32>().is_ok_and(|c| c != 0);
            if !(get("KUBECONFIG") == "/dev/null"
                && get("DOCKER_CONFIG") == empty
                && get("AZURE_CONFIG_DIR") == empty
                && blocked)
            {
                cloud_err.get_or_insert(format!("not in effect in {label}"));
            }
        }
        if let Some(login) = want_gh {
            let expected = paths.gh_dir(login).to_string_lossy().into_owned();
            if get("GH_CONFIG_DIR") != expected || !gh_dir_holds_only(&paths.gh_dir(login), login) {
                gh_err.get_or_insert(format!("not in effect in {label}"));
            }
        }
    }
    if want_cloud {
        result.cloud = Some(cloud_err.map_or(Ok(()), Err));
    }
    if want_gh.is_some() {
        result.gh = Some(gh_err.map_or(Ok(()), Err));
    }
    result
}

fn gh_dir_holds_only(dir: &Path, login: &str) -> bool {
    let Ok(text) = fs::read_to_string(dir.join("hosts.yml")) else {
        return false;
    };
    let Ok(value) = serde_yaml::from_str::<serde_yaml::Value>(&text) else {
        return false;
    };
    let users = value
        .get(GH_HOST)
        .and_then(|h| h.get("users"))
        .and_then(serde_yaml::Value::as_mapping);
    users.is_some_and(|u| u.len() == 1 && u.contains_key(login))
        && value.as_mapping().is_some_and(|m| m.len() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CodemaxxingConfig, GuardsConfig};

    fn config(cloud: bool, gh: Option<&str>) -> Config {
        Config {
            codemaxxing: Some(CodemaxxingConfig {
                guards: GuardsConfig {
                    work_cloud_cli: cloud,
                    work_gh_account: gh.map(str::to_string),
                },
                ..CodemaxxingConfig::default()
            }),
            ..Config::default()
        }
    }

    fn paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("guards");
        (dir, Paths { root })
    }

    fn fake_token(login: &str) -> Result<String, String> {
        if login == "work" {
            Ok("fake-token-value\n".into())
        } else {
            Err("no such account".into())
        }
    }

    fn run(prelude: &str, script: &str) -> (String, i32) {
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!("{prelude}; {script}"))
            .output()
            .unwrap();
        (
            String::from_utf8_lossy(&out.stdout).into_owned()
                + &String::from_utf8_lossy(&out.stderr),
            out.status.code().unwrap_or(-1),
        )
    }

    #[test]
    fn no_guards_means_no_prelude() {
        let (_d, p) = paths();
        assert!(
            prelude_in(&config(false, None), &p, &fake_token)
                .unwrap()
                .is_none()
        );
        assert!(!p.root.exists());
    }

    #[test]
    fn cloud_guard_points_tools_at_nothing_and_shims_vercel() {
        let (_d, p) = paths();
        let pre = prelude_in(&config(true, None), &p, &fake_token)
            .unwrap()
            .unwrap();
        let (out, _) = run(
            &pre,
            "echo $KUBECONFIG; echo $DOCKER_CONFIG; echo $AZURE_CONFIG_DIR",
        );
        let empty = p.empty_dir();
        assert_eq!(
            out.lines().collect::<Vec<_>>(),
            [
                "/dev/null",
                empty.to_str().unwrap(),
                empty.to_str().unwrap()
            ]
        );
        assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
        let (out, code) = run(&pre, "vercel deploy");
        assert_ne!(code, 0);
        assert!(out.contains(CLOUD_GUARD), "{out}");
    }

    #[test]
    fn gh_guard_generates_a_config_with_only_the_allowed_account() {
        let (_d, p) = paths();
        let pre = prelude_in(&config(false, Some("work")), &p, &fake_token)
            .unwrap()
            .unwrap();
        let (out, _) = run(&pre, "echo $GH_CONFIG_DIR");
        assert_eq!(out.trim(), p.gh_dir("work").to_str().unwrap());
        assert!(gh_dir_holds_only(&p.gh_dir("work"), "work"));
        assert!(!gh_dir_holds_only(&p.gh_dir("work"), "personal"));
        let mode = fs::metadata(p.gh_dir("work").join("hosts.yml"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn signed_out_account_fails_naming_the_guard() {
        let (_d, p) = paths();
        let err = prelude_in(&config(false, Some("other")), &p, &fake_token).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.starts_with(GH_GUARD), "{text}");
        assert!(!text.contains("fake-token-value"));
    }

    #[test]
    fn unwritable_state_dir_fails_naming_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        fs::write(&blocker, "x").unwrap();
        let p = Paths {
            root: blocker.join("guards"),
        };
        let err = prelude_in(&config(true, None), &p, &fake_token).unwrap_err();
        assert!(format!("{err:#}").starts_with(CLOUD_GUARD));
    }

    #[test]
    fn probe_reports_guards_holding_and_failing() {
        let (_d, p) = paths();
        let ok = probe_in(
            &config(true, Some("work")),
            Ok(Paths {
                root: p.root.clone(),
            }),
            &fake_token,
            &|cmd| {
                Ok(format!(
                    "{}; {cmd}",
                    prelude_in(&config(true, Some("work")), &p, &fake_token)?.unwrap_or_default()
                ))
            },
        );
        assert_eq!(ok.cloud, Some(Ok(())));
        assert_eq!(ok.gh, Some(Ok(())));
        assert!(ok.failures().is_empty());

        let bad = probe_in(
            &config(true, Some("other")),
            Ok(Paths {
                root: p.root.clone(),
            }),
            &fake_token,
            &|cmd| {
                Ok(format!(
                    "{}; {cmd}",
                    prelude_in(&config(true, Some("other")), &p, &fake_token)?.unwrap_or_default()
                ))
            },
        );
        assert!(bad.failures().iter().any(|f| f.starts_with(GH_GUARD)));
    }

    #[test]
    fn probe_runs_inside_the_harness_environment_and_catches_resets() {
        let (_d, p) = paths();
        let mut cfg = config(true, None);
        cfg.orchestrator.harnesses.insert(
            "resetter".into(),
            serde_yaml::from_str("command: foo\nenv:\n  KUBECONFIG: /real/kube\n").unwrap(),
        );
        let result = probe_in(
            &cfg,
            Ok(Paths {
                root: p.root.clone(),
            }),
            &fake_token,
            &|cmd| {
                Ok(format!(
                    "{}; {cmd}",
                    prelude_in(&cfg, &p, &fake_token)?.unwrap_or_default()
                ))
            },
        );
        let reason = result.cloud.unwrap().unwrap_err();
        assert!(reason.contains("resetter"), "{reason}");
    }
}
