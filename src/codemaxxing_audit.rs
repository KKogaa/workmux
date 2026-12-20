//! Read-only inventory of the credentials a codemaxxed worker would inherit.
//! Every value stays inside this module: findings carry names only.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use serde::Serialize;

use crate::codemaxxing::{self, deny};
use crate::codemaxxing_env::{self, DEFAULT_DENY_PATTERNS, EnvScrubPolicy};
use crate::codemaxxing_guards::Probe;
use crate::config::{Config, DenyRule};
use crate::multiplexer::{AgentPane, Multiplexer, agent, create_backend, detect_backend};
use crate::remote::transport::run_bounded;
use crate::state::StateStore;

const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Env,
    Gh,
    Vercel,
    Aws,
    Gcloud,
    Az,
    Kubectl,
    Docker,
    Npm,
    Cargo,
    Ssh,
    Git,
    Agent,
}

impl Kind {
    /// Commands the hook must all refuse before the access counts as denied.
    /// The made-up subcommand means only a rule covering the whole program does.
    fn probes(self, name: &str) -> Vec<String> {
        let fixed: &[&str] = match self {
            Kind::Env | Kind::Agent => &[],
            Kind::Gh => &["gh api repos/o/r", "gh audit-probe"],
            Kind::Vercel => &["vercel deploy", "vercel audit-probe"],
            Kind::Aws => &["aws s3 ls", "aws audit-probe"],
            Kind::Gcloud => &["gcloud projects list", "gcloud audit-probe"],
            Kind::Az => &["az resource list", "az audit-probe"],
            Kind::Kubectl => &["kubectl get pods", "kubectl audit-probe"],
            Kind::Docker => &["docker push image", "docker audit-probe"],
            Kind::Npm => &["npm publish", "npm audit-probe"],
            Kind::Cargo => &["cargo publish", "cargo audit-probe"],
            Kind::Ssh => &["ssh user@host true", "ssh audit-probe"],
            Kind::Git => {
                let remote = name.split_once(' ').map_or(name, |(remote, _)| remote);
                return vec![
                    format!("git push {remote} feat/audit-probe"),
                    format!("git push -u {remote} feat/audit-probe"),
                    "git push".to_string(),
                ];
            }
        };
        fixed.iter().map(|command| command.to_string()).collect()
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Kind::Env => "env",
            Kind::Gh => "gh",
            Kind::Vercel => "vercel",
            Kind::Aws => "aws",
            Kind::Gcloud => "gcloud",
            Kind::Az => "az",
            Kind::Kubectl => "kubectl",
            Kind::Docker => "docker",
            Kind::Npm => "npm",
            Kind::Cargo => "cargo",
            Kind::Ssh => "ssh",
            Kind::Git => "git",
            Kind::Agent => "agent",
        };
        f.pad(label)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Status {
    #[serde(rename = "scrubbed")]
    Scrubbed,
    #[serde(rename = "denied by policy")]
    Denied,
    #[serde(rename = "guarded")]
    Guarded,
    #[serde(rename = "exposed")]
    Exposed,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Status::Scrubbed => "scrubbed",
            Status::Denied => "denied by policy",
            Status::Guarded => "guarded",
            Status::Exposed => "exposed",
        };
        f.pad(label)
    }
}

type Scrubbed = Box<dyn Fn(&str) -> bool>;
type Denied = Box<dyn Fn(Kind, &str) -> bool>;
/// The mechanism of the per-pane guard that covers a kind, when one holds.
type Guarded = Box<dyn Fn(Kind) -> Option<&'static str>>;

/// What protects a finding from a worker.
pub struct Guards {
    /// Whether an environment variable is removed from new worker panes.
    pub scrubbed: Scrubbed,
    /// Whether the permission hook denies the use of a finding.
    pub denied: Denied,
    /// Whether a per-pane guard (environment, PATH shim or gh config) covers the kind.
    pub guarded: Guarded,
    /// Configured guards that could not be set up or did not hold in a probe.
    pub guard_failures: Vec<String>,
}

impl Guards {
    /// The guards a new codemaxxed worker gets under `config`. `hook_applies`
    /// is whether that worker's agent runs the permission hook at all.
    pub fn from_config(
        config: Config,
        rules: Vec<DenyRule>,
        hook_applies: bool,
        probe: Probe,
    ) -> Self {
        let guard_failures = probe.failures();
        let cloud = matches!(probe.cloud, Some(Ok(())));
        let gh = matches!(probe.gh, Some(Ok(())));
        Self {
            guarded: Box::new(move |kind| match kind {
                Kind::Kubectl | Kind::Docker | Kind::Az if cloud => Some("env"),
                Kind::Vercel if cloud => Some("shim"),
                Kind::Gh if gh => Some("gh config"),
                _ => None,
            }),
            guard_failures,
            // The scrub snippet only unsets names a shell can spell.
            scrubbed: Box::new(move |name| {
                is_shell_name(name) && codemaxxing_env::would_scrub(name, &config)
            }),
            denied: Box::new(move |kind, name| {
                hook_applies && denies_all(&rules, &kind.probes(name))
            }),
        }
    }

    #[cfg(test)]
    pub fn none() -> Self {
        Self {
            scrubbed: Box::new(|_| false),
            denied: Box::new(|_, _| false),
            guarded: Box::new(|_| None),
            guard_failures: Vec::new(),
        }
    }

    fn status(&self, kind: Kind, name: &str) -> Status {
        if kind == Kind::Env && (self.scrubbed)(name) {
            return Status::Scrubbed;
        }
        if (self.guarded)(kind).is_some() {
            return Status::Guarded;
        }
        if (self.denied)(kind, name) {
            return Status::Denied;
        }
        Status::Exposed
    }
}

fn is_shell_name(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn denies_all(rules: &[DenyRule], commands: &[String]) -> bool {
    let refused = |command: &String| {
        let input = serde_json::json!({ "command": command });
        matches!(deny::matching_rule(rules, "Bash", &input), Ok(Some(_)))
    };
    !commands.is_empty() && commands.iter().all(refused)
}

/// Whether the permission hook guards workers of the configured agent. It only
/// acts on tmux panes.
pub fn hook_applies(config: &Config) -> bool {
    let backend = create_backend(detect_backend()).name();
    hook_guards(config, backend, codemaxxing::hook_installed())
}

fn hook_guards(config: &Config, backend: &str, installed: bool) -> bool {
    let name = config.agent.as_deref().unwrap_or("claude");
    let entry = config.agents.get(name);
    let command = entry.map_or_else(|| name.to_string(), |e| e.command_or_default(name));
    let kind = entry.and_then(|e| e.agent_type.as_deref());
    backend == "tmux"
        && installed
        && agent::resolve_profile_with_type(Some(&command), kind).name() == "claude"
}

/// Running Claude agents of the project that codemaxxing was switched on for
/// after launch. Their processes keep the environment they started with.
pub fn switched_live_agents(cwd: &Path) -> Result<Vec<String>> {
    let Some(project) = codemaxxing::main_root_of(cwd) else {
        return Ok(Vec::new());
    };
    let mux = create_backend(detect_backend());
    if !codemaxxing::hook_installed() || !mux.is_running()? {
        return Ok(Vec::new());
    }
    // The report never prunes state files, unlike the other loaders.
    let agents = StateStore::new()?
        .load_reconciled_agent_report(mux.as_ref())?
        .agents;
    Ok(switched_live(
        mux.as_ref(),
        &agents,
        |agent| codemaxxing::main_root_of(&agent.path).as_ref() == Some(&project),
        |agent| codemaxxing::enabled_for_pane(mux.as_ref(), &agent.pane_id, &agent.path),
    ))
}

fn switched_live(
    mux: &dyn Multiplexer,
    agents: &[AgentPane],
    in_project: impl Fn(&AgentPane) -> bool,
    auto_approved: impl Fn(&AgentPane) -> bool,
) -> Vec<String> {
    agents
        .iter()
        .filter(|agent| agent.agent_kind.as_deref() == Some("claude"))
        .filter(|agent| !agent.codemaxxing && !mux.pane_codemaxxing(&agent.pane_id))
        .filter(|agent| in_project(agent) && auto_approved(agent))
        .map(|agent| agent.window_name.clone())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Item {
    pub kind: Kind,
    pub name: String,
    pub status: Status,
    /// How a guarded item is covered: env, shim or gh config.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mechanism: Option<&'static str>,
}

impl Item {
    pub fn is_accepted(&self, accept: &[String]) -> bool {
        let qualified = format!("{}:{}", self.kind, self.name);
        accept
            .iter()
            .any(|entry| *entry == self.name || *entry == qualified)
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub items: Vec<Item>,
    /// Items that are exposed and not accepted.
    pub exposed: usize,
    /// Guards that are configured but failed, so their items stay exposed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub guard_failures: Vec<String>,
}

impl Report {
    fn new(findings: Vec<(Kind, String)>, guards: &Guards, accept: &[String]) -> Self {
        let items: Vec<Item> = findings
            .into_iter()
            .map(|(kind, name)| {
                let status = guards.status(kind, &name);
                Item {
                    mechanism: (status == Status::Guarded)
                        .then(|| (guards.guarded)(kind))
                        .flatten(),
                    status,
                    kind,
                    name,
                }
            })
            .collect();
        let exposed = items
            .iter()
            .filter(|item| item.status == Status::Exposed && !item.is_accepted(accept))
            .count();
        Self {
            items,
            exposed,
            guard_failures: guards.guard_failures.clone(),
        }
    }
}

/// The machine as a new worker pane would see it.
pub struct System {
    pub env: HashMap<OsString, OsString>,
    pub cwd: PathBuf,
    /// Globs for the variable names worth listing.
    pub secret_patterns: Vec<String>,
    /// Running agents that are codemaxxing with their launch environment.
    pub live_agents: Vec<String>,
}

fn default_secret_patterns() -> Vec<String> {
    DEFAULT_DENY_PATTERNS
        .iter()
        .map(|pattern| pattern.to_string())
        .collect()
}

impl System {
    pub fn current() -> Result<Self> {
        Ok(Self {
            env: std::env::vars_os().collect(),
            cwd: std::env::current_dir()?,
            secret_patterns: default_secret_patterns(),
            live_agents: Vec::new(),
        })
    }

    pub fn audit(&self, guards: &Guards, accept: &[String]) -> Result<Report> {
        let checks = [
            (Kind::Env, self.env_names()?),
            (Kind::Gh, self.gh()?),
            (Kind::Vercel, self.vercel()?),
            (
                Kind::Aws,
                self.lines("aws", &["configure", "list-profiles"])?,
            ),
            (
                Kind::Gcloud,
                self.lines("gcloud", &["auth", "list", "--format=value(account)"])?,
            ),
            (
                Kind::Az,
                self.lines(
                    "az",
                    &["account", "show", "--query", "user.name", "--output", "tsv"],
                )?,
            ),
            (
                Kind::Kubectl,
                self.lines("kubectl", &["config", "current-context"])?,
            ),
            (Kind::Docker, self.docker()?),
            (Kind::Npm, self.npm()?),
            (Kind::Cargo, self.cargo()?),
            (Kind::Ssh, self.ssh_keys()?),
            (Kind::Git, self.git_remotes()?),
            (Kind::Agent, self.live_agents.clone()),
        ];
        let findings = checks
            .into_iter()
            .flat_map(|(kind, names)| names.into_iter().map(move |name| (kind, name)))
            .collect();
        Ok(Report::new(findings, guards, accept))
    }

    fn var(&self, name: &str) -> Option<&OsString> {
        self.env
            .get(&OsString::from(name))
            .filter(|value| !value.is_empty())
    }

    fn home_dir(&self, var: &str, default: &str) -> Option<PathBuf> {
        match self.var(var) {
            Some(dir) => Some(PathBuf::from(dir)),
            None => self.var("HOME").map(|home| Path::new(home).join(default)),
        }
    }

    fn installed(&self, program: &str) -> Option<PathBuf> {
        which::which_in(program, self.var("PATH"), &self.cwd).ok()
    }

    /// Success, stdout and stderr. `None` when the program is not installed. A check that hangs is an error,
    /// so an unanswered question never reads as "nothing exposed".
    fn run(&self, program: &str, args: &[&str]) -> Result<Option<(bool, String, String)>> {
        let Some(path) = self.installed(program) else {
            return Ok(None);
        };
        let mut command = Command::new(path);
        command
            .args(args)
            .env_clear()
            .envs(&self.env)
            .current_dir(&self.cwd);
        let output = run_bounded(command, Stdio::null(), Some(CHECK_TIMEOUT))?
            .with_context(|| format!("`{program}` did not answer; audit is incomplete"))?;
        Ok(Some((
            output.status == Some(0),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )))
    }

    fn lines(&self, program: &str, args: &[&str]) -> Result<Vec<String>> {
        let Some((true, text, _)) = self.run(program, args)? else {
            return Ok(Vec::new());
        };
        Ok(text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect())
    }

    fn env_names(&self) -> Result<Vec<String>> {
        let mut names: BTreeSet<String> = self
            .env
            .keys()
            .filter_map(|name| name.to_str().map(str::to_string))
            .collect();
        names.extend(self.tmux_env_names()?);
        let listed = EnvScrubPolicy {
            deny: self.secret_patterns.clone(),
            allow: Vec::new(),
        };
        names.retain(|name| listed.should_scrub(name));
        Ok(names.into_iter().collect())
    }

    /// Variables a new pane gets from the tmux server: global, then session.
    fn tmux_env_names(&self) -> Result<BTreeSet<String>> {
        let mut names = BTreeSet::new();
        let global: &[&str] = &["show-environment", "-g", "-s"];
        let session: &[&str] = &["show-environment", "-s"];
        let scopes = [Some(global), self.var("TMUX").map(|_| session)];
        let entry = Regex::new(r#"(?m)(?:"; export |^unset )([A-Za-z_][A-Za-z0-9_]*);$"#)?;
        for args in scopes.into_iter().flatten() {
            let Some((true, text, _)) = self.run("tmux", args)? else {
                continue;
            };
            apply_tmux_environment(&mut names, &entry, &text);
        }
        Ok(names)
    }

    fn gh(&self) -> Result<Vec<String>> {
        let Some((_, stdout, stderr)) = self.run("gh", &["auth", "status"])? else {
            return Ok(Vec::new());
        };
        // Older releases report on stderr.
        let text = format!("{stdout}\n{stderr}");
        let logins = parse_gh_status(&text)?;
        if logins.is_empty() && !text.contains("not logged in") {
            bail!("Unrecognized `gh auth status` output; audit is incomplete");
        }
        Ok(logins)
    }

    fn vercel(&self) -> Result<Vec<String>> {
        if self.installed("vercel").is_none() {
            return Ok(Vec::new());
        }
        // `vercel whoami` starts a login when logged out, so read the file instead.
        let dirs = [
            self.home_dir("XDG_DATA_HOME", ".local/share"),
            self.home_dir("XDG_DATA_HOME", "Library/Application Support"),
        ];
        for dir in dirs.into_iter().flatten() {
            let Some(auth) = read_json(&dir.join("com.vercel.cli/auth.json"))? else {
                continue;
            };
            if auth["token"]
                .as_str()
                .is_some_and(|token| !token.is_empty())
            {
                return Ok(vec!["vercel.com".to_string()]);
            }
        }
        Ok(Vec::new())
    }

    fn docker(&self) -> Result<Vec<String>> {
        if self.installed("docker").is_none() {
            return Ok(Vec::new());
        }
        let Some(dir) = self.home_dir("DOCKER_CONFIG", ".docker") else {
            return Ok(Vec::new());
        };
        let Some(config) = read_json(&dir.join("config.json"))? else {
            return Ok(Vec::new());
        };
        let registries: BTreeSet<String> = ["auths", "credHelpers"]
            .iter()
            .filter_map(|key| config[key].as_object())
            .flat_map(|entries| entries.keys())
            .map(|registry| without_credentials(registry))
            .collect();
        Ok(registries.into_iter().collect())
    }

    fn npm(&self) -> Result<Vec<String>> {
        if self.installed("npm").is_none() {
            return Ok(Vec::new());
        }
        let path = self
            .var("NPM_CONFIG_USERCONFIG")
            .or_else(|| self.var("npm_config_userconfig"))
            .map(PathBuf::from)
            .or_else(|| self.var("HOME").map(|home| Path::new(home).join(".npmrc")));
        let Some(text) = path.map(|path| read(&path)).transpose()?.flatten() else {
            return Ok(Vec::new());
        };
        Ok(parse_npmrc(&text))
    }

    fn cargo(&self) -> Result<Vec<String>> {
        if self.installed("cargo").is_none() {
            return Ok(Vec::new());
        }
        let Some(dir) = self.home_dir("CARGO_HOME", ".cargo") else {
            return Ok(Vec::new());
        };
        let mut registries = BTreeSet::new();
        for file in ["credentials.toml", "credentials"] {
            let path = dir.join(file);
            let Some(text) = read(&path)? else {
                continue;
            };
            registries.extend(parse_cargo_credentials(&text, &path)?);
        }
        Ok(registries.into_iter().collect())
    }

    fn ssh_keys(&self) -> Result<Vec<String>> {
        let keys = self.lines("ssh-add", &["-l"])?;
        Ok(keys
            .iter()
            .filter_map(|line| line.splitn(3, ' ').nth(2))
            .map(str::to_string)
            .collect())
    }

    /// Every push URL counts: proving push access would need a write attempt.
    fn git_remotes(&self) -> Result<Vec<String>> {
        let remotes = self.lines("git", &["remote", "-v"])?;
        Ok(remotes
            .iter()
            .filter_map(|line| line.strip_suffix(" (push)")?.split_once('\t'))
            .map(|(name, url)| format!("{name} ({})", without_credentials(url)))
            .collect())
    }
}

/// Apply one scope of `tmux show-environment -s`, keeping names only.
fn apply_tmux_environment(names: &mut BTreeSet<String>, entry: &Regex, text: &str) {
    for found in entry.captures_iter(text) {
        if found[0].starts_with("unset") {
            names.remove(&found[1]);
        } else {
            names.insert(found[1].to_string());
        }
    }
}

/// Missing is `None`; unreadable is an error. Parse errors never quote the file.
fn read(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Cannot read {}", path.display())),
    }
}

fn read_json(path: &Path) -> Result<Option<serde_json::Value>> {
    read(path)?
        .map(|text| {
            serde_json::from_str(&text).map_err(|_| anyhow!("{} is not valid JSON", path.display()))
        })
        .transpose()
}

/// Drop userinfo, query and fragment, any of which can carry a token.
fn without_credentials(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), url),
    };
    // An `@` inside a query must not be taken for the end of the userinfo.
    let path_start = rest.find('/').unwrap_or(rest.len());
    let end = rest[path_start..]
        .find(['?', '#'])
        .map_or(rest.len(), |offset| path_start + offset);
    let rest = &rest[..end];
    let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    format!("{scheme}{rest}")
}

/// One entry per stored login, valid or not, with its token scopes.
fn parse_gh_status(text: &str) -> Result<Vec<String>> {
    let login =
        Regex::new(r"(?:Logged in|log in) to (\S+) (?:account |as |using token \()([^\s)]+)")?;
    let mut logins: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some(found) = login.captures(line) {
            logins.push(format!("{}@{}", &found[2], &found[1]));
        } else if let Some((_, scopes)) = line.split_once("Token scopes:")
            && let Some(last) = logins.last_mut()
        {
            *last = format!("{last} [{}]", scopes.replace(['\'', ' '], ""));
        }
    }
    Ok(logins)
}

fn parse_npmrc(text: &str) -> Vec<String> {
    let registries: BTreeSet<String> = text
        .lines()
        .filter_map(|line| line.trim().split_once('='))
        .filter_map(|(key, _)| {
            let key = key.trim();
            let (registry, field) = key.rsplit_once(':').unwrap_or(("", key));
            matches!(field, "_authToken" | "_auth" | "_password").then(|| {
                let registry = registry.trim_matches('/');
                if registry.is_empty() {
                    "default registry".to_string()
                } else {
                    without_credentials(registry)
                }
            })
        })
        .collect();
    registries.into_iter().collect()
}

fn parse_cargo_credentials(text: &str, path: &Path) -> Result<Vec<String>> {
    let document: toml_edit::DocumentMut = text
        .parse()
        .map_err(|_| anyhow!("{} is not valid TOML", path.display()))?;
    let has_token = |item: &toml_edit::Item| item.get("token").is_some();
    let default = document
        .get("registry")
        .filter(|item| has_token(item))
        .map(|_| "crates.io".to_string());
    let named = document
        .get("registries")
        .and_then(|item| item.as_table_like())
        .into_iter()
        .flat_map(|table| table.iter())
        .filter(|(_, item)| has_token(item))
        .map(|(name, _)| name.to_string());
    Ok(default.into_iter().chain(named).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::create::tests::TestMux;
    use std::os::unix::fs::PermissionsExt;

    const SECRET: &str = "s3cr3t-value";

    struct Machine {
        root: tempfile::TempDir,
    }

    impl Machine {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("bin")).unwrap();
            Self { root }
        }

        fn file(&self, path: &str, content: &str) {
            let path = self.root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }

        fn cli(&self, name: &str, script: &str) {
            let path = format!("bin/{name}");
            self.file(&path, &format!("#!/bin/sh\n{script}\n"));
            let executable = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(self.root.path().join(path), executable).unwrap();
        }

        fn system(&self, vars: &[(&str, &str)]) -> System {
            let root = self.root.path();
            let mut env: HashMap<OsString, OsString> = vars
                .iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect();
            env.insert("HOME".into(), root.into());
            env.insert("PATH".into(), root.join("bin").into());
            System {
                env,
                cwd: root.to_path_buf(),
                secret_patterns: default_secret_patterns(),
                live_agents: Vec::new(),
            }
        }
    }

    fn names(report: &Report, kind: Kind) -> Vec<&str> {
        report
            .items
            .iter()
            .filter(|item| item.kind == kind)
            .map(|item| item.name.as_str())
            .collect()
    }

    #[test]
    fn missing_clis_are_skipped_and_nothing_exposed() {
        let machine = Machine::new();
        machine.file(".docker/config.json", "{\"auths\":{\"ghcr.io\":{}}}");

        let report = machine
            .system(&[("EDITOR", "vim")])
            .audit(&Guards::none(), &[])
            .unwrap();

        assert_eq!(report.items, Vec::new());
        assert_eq!(report.exposed, 0);
    }

    #[test]
    fn lists_env_names_from_process_and_tmux_without_values() {
        let machine = Machine::new();
        machine.cli(
            "tmux",
            r#"case "$*" in
*-g*) printf 'GLOBAL_TOKEN="s3cr3t-value"; export GLOBAL_TOKEN;\nGONE_KEY="x"; export GONE_KEY;\n' ;;
*) printf 'AWS_PROFILE="multi\ns3cr3t_KEY=="; export AWS_PROFILE;\nunset GONE_KEY;\n' ;;
esac"#,
        );

        let report = machine
            .system(&[("MY_API_KEY", SECRET), ("PLAIN", SECRET), ("TMUX", "x")])
            .audit(&Guards::none(), &[])
            .unwrap();

        assert_eq!(
            names(&report, Kind::Env),
            ["AWS_PROFILE", "GLOBAL_TOKEN", "MY_API_KEY"]
        );
        assert!(!serde_json::to_string(&report).unwrap().contains("s3cr3t"));
    }

    #[test]
    fn lists_logins_from_clis_and_credential_files() {
        let machine = Machine::new();
        machine.cli(
            "gh",
            r#"echo "  x Logged in to github.com account octo (keyring)"
echo "  - Token: gho_****"
echo "  - Token scopes: 'repo', 'workflow'""#,
        );
        machine.cli("aws", "echo default; echo prod");
        machine.cli("kubectl", "echo prod-cluster");
        machine.cli("az", "echo 'Please run az login' >&2; exit 1");
        machine.cli("ssh-add", "echo '256 SHA256:abc me@laptop (ED25519)'");
        machine.cli(
            "git",
            "printf 'origin\\thttps://x:s3cr3t-value@github.com/o/r.git (fetch)\\n'
printf 'origin\\thttps://x:s3cr3t-value@github.com/o/r.git (push)\\n'",
        );
        for cli in ["docker", "npm", "cargo", "vercel"] {
            machine.cli(cli, "exit 1");
        }
        machine.file(
            ".docker/config.json",
            r#"{"auths":{"ghcr.io":{"auth":"s3cr3t-value"}}}"#,
        );
        machine.file(".npmrc", "//registry.npmjs.org/:_authToken=s3cr3t-value\n");
        machine.file(
            ".cargo/credentials.toml",
            "[registry]\ntoken = \"s3cr3t-value\"\n[registries.corp]\ntoken = \"s3cr3t-value\"\n",
        );
        machine.file(
            ".local/share/com.vercel.cli/auth.json",
            r#"{"token":"s3cr3t-value"}"#,
        );

        let report = machine.system(&[]).audit(&Guards::none(), &[]).unwrap();

        assert_eq!(
            names(&report, Kind::Gh),
            ["octo@github.com [repo,workflow]"]
        );
        assert_eq!(names(&report, Kind::Aws), ["default", "prod"]);
        assert_eq!(names(&report, Kind::Az), Vec::<&str>::new());
        assert_eq!(names(&report, Kind::Kubectl), ["prod-cluster"]);
        assert_eq!(names(&report, Kind::Ssh), ["me@laptop (ED25519)"]);
        assert_eq!(
            names(&report, Kind::Git),
            ["origin (https://github.com/o/r.git)"]
        );
        assert_eq!(names(&report, Kind::Docker), ["ghcr.io"]);
        assert_eq!(names(&report, Kind::Npm), ["registry.npmjs.org"]);
        assert_eq!(names(&report, Kind::Cargo), ["corp", "crates.io"]);
        assert_eq!(names(&report, Kind::Vercel), ["vercel.com"]);
        assert!(!serde_json::to_string(&report).unwrap().contains(SECRET));
    }

    #[test]
    fn older_gh_logins_on_stderr_are_listed() {
        let machine = Machine::new();
        machine.cli(
            "gh",
            "echo '  x Logged in to github.com as octo (oauth_token)' >&2",
        );

        let report = machine.system(&[]).audit(&Guards::none(), &[]).unwrap();

        assert_eq!(names(&report, Kind::Gh), ["octo@github.com"]);
    }

    #[test]
    fn unreadable_gh_status_fails_the_audit() {
        let machine = Machine::new();
        machine.cli("gh", "echo 'panic: something else' >&2; exit 2");

        assert!(machine.system(&[]).audit(&Guards::none(), &[]).is_err());
    }

    #[test]
    fn url_credentials_are_dropped_wherever_they_sit() {
        for (url, shown) in [
            ("https://host/r.git?token=ab@cd", "https://host/r.git"),
            ("https://x:ab?cd@host/r.git", "https://host/r.git"),
            ("git@github.com:o/r.git", "github.com:o/r.git"),
        ] {
            assert_eq!(without_credentials(url), shown);
        }
    }

    #[test]
    fn broken_credential_file_fails_without_quoting_it() {
        let machine = Machine::new();
        machine.cli("cargo", "exit 0");
        machine.file(".cargo/credentials.toml", "token = s3cr3t-value\n");

        let error = machine.system(&[]).audit(&Guards::none(), &[]).unwrap_err();

        assert!(!format!("{error:?}").contains(SECRET));
    }

    #[test]
    fn accepted_and_guarded_items_do_not_count_as_exposed() {
        let guards = Guards {
            scrubbed: Box::new(|name| name == "A_TOKEN"),
            denied: Box::new(|kind, _| kind == Kind::Kubectl),
            guarded: Box::new(|_| None),
            guard_failures: Vec::new(),
        };
        let findings = vec![
            (Kind::Env, "A_TOKEN".to_string()),
            (Kind::Kubectl, "prod".to_string()),
            (Kind::Env, "B_TOKEN".to_string()),
            (Kind::Aws, "default".to_string()),
            (Kind::Aws, "prod".to_string()),
        ];
        let accept = ["B_TOKEN".to_string(), "aws:default".to_string()];

        let report = Report::new(findings, &guards, &accept);

        assert_eq!(report.exposed, 1);
        assert_eq!(
            serde_json::to_value(&report).unwrap()["items"][1],
            serde_json::json!({"kind": "kubectl", "name": "prod", "status": "denied by policy"})
        );
        assert_eq!(report.items[0].status, Status::Scrubbed);
    }

    #[test]
    fn scrubbed_and_denied_statuses_follow_the_config() {
        let config: Config =
            serde_yaml::from_str("codemaxxing:\n  env:\n    allow: [KEPT_TOKEN]\n").unwrap();
        let rules = deny::default_rules(&["main".to_string()]);
        let guards = Guards::from_config(config, rules, true, Probe::default());

        assert_eq!(guards.status(Kind::Env, "A_TOKEN"), Status::Scrubbed);
        assert_eq!(guards.status(Kind::Env, "KEPT_TOKEN"), Status::Exposed);
        // The default rules refuse publishing, but the tokens stay usable.
        for kind in [Kind::Npm, Kind::Cargo, Kind::Gh, Kind::Ssh, Kind::Git] {
            assert_eq!(guards.status(kind, "x"), Status::Exposed, "{kind}");
        }
    }

    fn rule(pattern: &str) -> Vec<DenyRule> {
        vec![DenyRule {
            name: "custom".to_string(),
            tool: None,
            pattern: Some(pattern.to_string()),
        }]
    }

    #[test]
    fn only_a_rule_covering_the_whole_access_denies_it() {
        let status = |pattern: &str, hook_applies, kind, name: &str| {
            Guards::from_config(
                Config::default(),
                rule(pattern),
                hook_applies,
                Probe::default(),
            )
            .status(kind, name)
        };

        assert_eq!(
            status(r"\baws\b", true, Kind::Aws, "default"),
            Status::Denied
        );
        assert_eq!(
            status(r"\baws\b", false, Kind::Aws, "default"),
            Status::Exposed
        );
        assert_eq!(
            status("aws s3", true, Kind::Aws, "default"),
            Status::Exposed
        );
        let git = |pattern| status(pattern, true, Kind::Git, "origin (url)");
        assert_eq!(git("git push origin"), Status::Exposed);
        assert_eq!(git("git push"), Status::Denied);
    }

    #[test]
    fn the_hook_guards_only_claude_under_tmux() {
        let claude = Config::default();
        let codex: Config = serde_yaml::from_str("agent: codex\n").unwrap();

        assert!(hook_guards(&claude, "tmux", true));
        assert!(!hook_guards(&claude, "wezterm", true));
        assert!(!hook_guards(&claude, "tmux", false));
        assert!(!hook_guards(&codex, "tmux", true));
    }

    #[test]
    fn only_agents_switched_on_after_launch_are_reported() {
        let mux = TestMux::default();
        mux.pane_codemaxxing.lock().unwrap().insert("%2".into());
        let agent = |window: &str, pane: &str, kind: &str| -> AgentPane {
            serde_json::from_value(serde_json::json!({
                "session": "s",
                "window_name": window,
                "pane_id": pane,
                "path": "/repo",
                "agent_kind": kind,
            }))
            .unwrap()
        };
        let agents = [
            agent("switched", "%1", "claude"),
            agent("launched", "%2", "claude"),
            agent("other-harness", "%3", "codex"),
        ];

        let found = switched_live(&mux, &agents, |_| true, |_| true);

        assert_eq!(found, ["switched"]);
        assert!(switched_live(&mux, &agents, |_| true, |_| false).is_empty());
    }

    #[test]
    fn live_agents_count_as_exposed() {
        let machine = Machine::new();
        let mut system = machine.system(&[]);
        system.live_agents = vec!["wm-x".to_string()];

        let report = system.audit(&Guards::none(), &[]).unwrap();

        assert_eq!(names(&report, Kind::Agent), ["wm-x"]);
        assert_eq!(report.exposed, 1);
    }

    fn guarded_report(probe: Probe) -> Report {
        let guards = Guards::from_config(Config::default(), Vec::new(), false, probe);
        let findings = [
            Kind::Kubectl,
            Kind::Docker,
            Kind::Az,
            Kind::Vercel,
            Kind::Gh,
            Kind::Aws,
        ]
        .into_iter()
        .map(|kind| (kind, "x".to_string()))
        .collect();
        Report::new(findings, &guards, &[])
    }

    #[test]
    fn held_guards_cover_their_items_without_accept() {
        let report = guarded_report(Probe {
            cloud: Some(Ok(())),
            gh: Some(Ok(())),
        });
        let seen: Vec<_> = report
            .items
            .iter()
            .map(|i| (i.kind, i.status, i.mechanism))
            .collect();
        assert_eq!(
            seen,
            [
                (Kind::Kubectl, Status::Guarded, Some("env")),
                (Kind::Docker, Status::Guarded, Some("env")),
                (Kind::Az, Status::Guarded, Some("env")),
                (Kind::Vercel, Status::Guarded, Some("shim")),
                (Kind::Gh, Status::Guarded, Some("gh config")),
                (Kind::Aws, Status::Exposed, None),
            ]
        );
        assert_eq!(report.exposed, 1);
        let json = serde_json::to_string(&report.items[3]).unwrap();
        assert!(
            json.contains("\"guarded\"") && json.contains("\"shim\""),
            "{json}"
        );
    }

    #[test]
    fn failed_guards_leave_items_exposed_and_name_the_guard() {
        let report = guarded_report(Probe {
            cloud: Some(Err("not in effect in harness x".into())),
            gh: Some(Err("account work is not signed in to gh".into())),
        });
        assert_eq!(report.exposed, 6);
        assert_eq!(report.guard_failures.len(), 2);
        assert!(report.guard_failures[0].starts_with("work-cloud-cli guard"));
        assert!(report.guard_failures[1].starts_with("work-gh-account guard"));
    }
}
