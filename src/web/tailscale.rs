use std::io::{self, Read, Seek};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;
use wait_timeout::ChildExt;

pub struct CommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

pub trait TailscaleRunner {
    fn run(&self, args: &[&str]) -> io::Result<CommandOutput>;
}

pub struct SystemTailscale {
    pub timeout: Duration,
}

impl TailscaleRunner for SystemTailscale {
    /// Output goes to files and the wait is bounded: `serve` can block on an
    /// interactive enablement prompt.
    fn run(&self, args: &[&str]) -> io::Result<CommandOutput> {
        let mut stdout = tempfile::tempfile()?;
        let mut stderr = tempfile::tempfile()?;
        let mut child = Command::new("tailscale")
            .args(args)
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .spawn()?;
        let Some(status) = child.wait_timeout(self.timeout)? else {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("tailscale {} timed out", args.join(" ")),
            ));
        };
        Ok(CommandOutput {
            success: status.success(),
            stdout: read_back(&mut stdout)?,
            stderr: read_back(&mut stderr)?,
        })
    }
}

fn read_back(file: &mut std::fs::File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub struct Exposure<'a> {
    runner: &'a dyn TailscaleRunner,
    port: u16,
    released: bool,
    pub url: String,
}

impl Exposure<'_> {
    /// Remove the route, telling the caller when that fails.
    pub fn release(mut self) -> Result<(), String> {
        self.released = true;
        serve_off(self.runner, self.port)
    }
}

fn serve_off(runner: &dyn TailscaleRunner, port: u16) -> Result<(), String> {
    let https = format!("--https={port}");
    match runner.run(&["serve", &https, "off"]) {
        Ok(output) if output.success => Ok(()),
        _ => Err(format!(
            "could not remove the Tailscale route; run `tailscale serve {https} off`"
        )),
    }
}

impl Drop for Exposure<'_> {
    fn drop(&mut self) {
        if !self.released
            && let Err(reason) = serve_off(self.runner, self.port)
        {
            eprintln!("Warning: {reason}");
        }
    }
}

pub fn expose<'a>(
    runner: &'a dyn TailscaleRunner,
    local_port: u16,
    ts_port: u16,
) -> Result<Exposure<'a>, String> {
    let dns_name = tailnet_dns_name(runner)?;
    let target = format!("http://127.0.0.1:{local_port}");
    ensure_port_free(runner, &dns_name, ts_port, &target)?;
    let https = format!("--https={ts_port}");
    let output = runner
        .run(&["serve", "--bg", "--yes", &https, &target])
        .map_err(|e| format!("`tailscale serve` failed: {e}"))?;
    if !output.success {
        return Err(format!(
            "`tailscale serve` failed: {}",
            summary(&output.stderr)
        ));
    }
    Ok(Exposure {
        runner,
        port: ts_port,
        released: false,
        url: format!("https://{dns_name}:{ts_port}"),
    })
}

/// Remove the route a dead server left, unless the port now serves something
/// else.
pub fn remove_route(
    runner: &dyn TailscaleRunner,
    ts_port: u16,
    local_port: u16,
) -> Result<(), String> {
    let serve = query(runner, &["serve", "status", "--json"])
        .map_err(|reason| format!("{reason}; run `tailscale serve --https={ts_port} off`"))?;
    let target = format!("http://127.0.0.1:{local_port}");
    let suffix = format!(":{ts_port}");
    let ours = serve["Web"].as_object().is_some_and(|hosts| {
        hosts
            .iter()
            .any(|(host, web)| host.ends_with(&suffix) && web["Handlers"]["/"]["Proxy"] == target)
    });
    if !ours {
        return Ok(());
    }
    serve_off(runner, ts_port)
}

fn query(runner: &dyn TailscaleRunner, args: &[&str]) -> Result<Value, String> {
    let command = args.join(" ");
    let output = runner.run(args).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => "tailscale is not installed".to_string(),
        _ => format!("`tailscale {command}` failed: {e}"),
    })?;
    if !output.success {
        return Err(format!(
            "`tailscale {command}` failed: {}",
            summary(&output.stderr)
        ));
    }
    serde_json::from_str(&output.stdout)
        .map_err(|e| format!("`tailscale {command}` returned invalid JSON: {e}"))
}

fn tailnet_dns_name(runner: &dyn TailscaleRunner) -> Result<String, String> {
    let status = query(runner, &["status", "--json"])?;
    if status["BackendState"] != "Running" {
        return Err("Tailscale is not running; start it with `tailscale up`".to_string());
    }
    if status["CertDomains"].as_array().is_none_or(Vec::is_empty) {
        return Err("HTTPS certificates are disabled for this tailnet; enable them at https://login.tailscale.com/admin/dns (Enable HTTPS)".to_string());
    }
    status["Self"]["DNSName"]
        .as_str()
        .map(|name| name.trim_end_matches('.').to_string())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "Tailscale reports no DNS name for this machine".to_string())
}

fn ensure_port_free(
    runner: &dyn TailscaleRunner,
    dns_name: &str,
    ts_port: u16,
    target: &str,
) -> Result<(), String> {
    let serve = query(runner, &["serve", "status", "--json"])?;
    let host = format!("{dns_name}:{ts_port}");
    let tcp_in_use = !serve["TCP"][ts_port.to_string()].is_null();
    let ours = serve["Web"][&host]["Handlers"]["/"]["Proxy"] == target;
    if tcp_in_use && !ours {
        return Err(format!(
            "Tailscale port {ts_port} already serves something else; pass --ts-port <other>, or free it with `tailscale serve --https={ts_port} off`"
        ));
    }
    Ok(())
}

fn summary(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(4)
        .collect();
    if lines.is_empty() {
        return "no error output".to_string();
    }
    lines.join(" ")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const RUNNING: &str = r#"{"BackendState":"Running","CertDomains":["box.tail0.ts.net"],"Self":{"DNSName":"box.tail0.ts.net."}}"#;

    struct FakeTailscale {
        status: &'static str,
        serve_status: &'static str,
        serve_succeeds: bool,
        calls: RefCell<Vec<String>>,
    }

    impl FakeTailscale {
        fn new(status: &'static str) -> Self {
            Self {
                status,
                serve_status: "{}",
                serve_succeeds: true,
                calls: RefCell::default(),
            }
        }
    }

    impl TailscaleRunner for FakeTailscale {
        fn run(&self, args: &[&str]) -> io::Result<CommandOutput> {
            let command = args.join(" ");
            self.calls.borrow_mut().push(command.clone());
            let (success, stdout) = match command.as_str() {
                "status --json" => (true, self.status),
                "serve status --json" => (true, self.serve_status),
                _ => (self.serve_succeeds, ""),
            };
            Ok(CommandOutput {
                success,
                stdout: stdout.to_string(),
                stderr: "serve is disabled".to_string(),
            })
        }
    }

    struct MissingTailscale;

    impl TailscaleRunner for MissingTailscale {
        fn run(&self, _args: &[&str]) -> io::Result<CommandOutput> {
            Err(io::ErrorKind::NotFound.into())
        }
    }

    fn fallback_reason(fake: &FakeTailscale) -> String {
        expose(fake, 4000, 8443).err().expect("falls back")
    }

    #[test]
    fn serves_the_port_and_removes_only_it_on_drop() {
        let fake = FakeTailscale::new(RUNNING);

        let exposure = expose(&fake, 4000, 8443).ok().unwrap();
        assert_eq!(exposure.url, "https://box.tail0.ts.net:8443");
        drop(exposure);

        assert_eq!(
            *fake.calls.borrow(),
            [
                "status --json",
                "serve status --json",
                "serve --bg --yes --https=8443 http://127.0.0.1:4000",
                "serve --https=8443 off",
            ]
        );
    }

    #[test]
    fn falls_back_without_serving_when_tailscale_cannot() {
        let cases = [
            (r#"{"BackendState":"Stopped"}"#, "not running"),
            (
                r#"{"BackendState":"Running","CertDomains":null}"#,
                "Enable HTTPS",
            ),
            ("not json", "invalid JSON"),
        ];
        for (status, expected) in cases {
            let fake = FakeTailscale::new(status);

            assert!(fallback_reason(&fake).contains(expected), "{status}");
            assert_eq!(*fake.calls.borrow(), ["status --json"]);
        }
    }

    #[test]
    fn falls_back_when_the_binary_is_missing() {
        let reason = expose(&MissingTailscale, 4000, 8443).err().unwrap();

        assert_eq!(reason, "tailscale is not installed");
    }

    #[test]
    fn leaves_a_port_that_serves_something_else_alone() {
        let mut fake = FakeTailscale::new(RUNNING);
        fake.serve_status = r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"box.tail0.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:9"}}}}}"#;

        assert!(fallback_reason(&fake).contains("--ts-port"));
        assert_eq!(fake.calls.borrow().len(), 2);
    }

    #[test]
    fn removes_a_leftover_route_only_while_it_still_points_at_the_dead_server() {
        let mut fake = FakeTailscale::new(RUNNING);
        fake.serve_status = r#"{"Web":{"box.tail0.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:4000"}}}}}"#;

        remove_route(&fake, 8443, 5000).unwrap();
        remove_route(&fake, 9443, 4000).unwrap();
        assert!(!fake.calls.borrow().iter().any(|c| c.ends_with("off")));

        remove_route(&fake, 8443, 4000).unwrap();
        assert_eq!(
            fake.calls.borrow().last().unwrap(),
            "serve --https=8443 off"
        );
    }

    #[test]
    fn falls_back_when_serve_fails_and_removes_nothing() {
        let mut fake = FakeTailscale::new(RUNNING);
        fake.serve_succeeds = false;

        assert!(fallback_reason(&fake).contains("serve is disabled"));
        assert!(!fake.calls.borrow().iter().any(|c| c.ends_with("off")));
    }
}
