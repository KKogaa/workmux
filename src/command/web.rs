use std::io::{IsTerminal, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use clap::{Args, Subcommand};
use serde::Serialize;

use crate::config::Config;
use crate::web::{self, Listen, Started, Stopped, WebServerState};

const AFTER_HELP: &str = "\
Open the panel from tmux with prefix + W (add to ~/.tmux.conf). It starts the
server and shows the QR code, or stops the server if it already runs:

  bind-key W display-popup -E -w 64 -h 34 \"workmux web --toggle\"";

#[derive(Args, Debug)]
#[command(args_conflicts_with_subcommands = true, after_help = AFTER_HELP)]
pub struct WebArgs {
    #[command(subcommand)]
    command: Option<WebCommand>,

    /// Port on 127.0.0.1 [default: `web.port`, else any free port]
    #[arg(long)]
    port: Option<u16>,

    /// Tailscale HTTPS port [default: `web.tailscale_port`, else 8443]
    #[arg(long, conflicts_with = "no_tailscale")]
    ts_port: Option<u16>,

    /// Serve on localhost only, without `tailscale serve`
    #[arg(long)]
    no_tailscale: bool,

    /// Run the server in the background and return
    #[arg(long)]
    detach: bool,

    /// Start in the background if stopped, stop if running
    #[arg(long, conflicts_with = "detach")]
    toggle: bool,
}

#[derive(Subcommand, Debug)]
enum WebCommand {
    /// Stop the background server
    Stop,
    /// Show whether the background server runs, and where
    Status {
        /// Print as JSON
        #[arg(long)]
        json: bool,

        /// Show the QR code and pairing link, which contain the access token
        #[arg(long)]
        qr: bool,
    },
}

/// Arguments of the hidden background server process.
#[derive(Args, Debug)]
pub struct ServeArgs {
    #[arg(long)]
    port: u16,

    #[arg(long)]
    ts_port: Option<u16>,
}

pub fn serve(args: ServeArgs) -> Result<()> {
    let listen = Listen {
        port: args.port,
        tailscale_port: args.ts_port,
    };
    web::serve(Config::load(None)?, listen)
}

pub fn run(args: WebArgs) -> Result<()> {
    let config = Config::load(None)?;
    let listen = Listen::resolve(&config.web, args.port, args.ts_port, !args.no_tailscale);
    match args.command {
        Some(WebCommand::Stop) => stop(&config),
        Some(WebCommand::Status { json, qr }) => status(json, qr),
        None if args.toggle => toggle(listen, &config),
        None if args.detach => announce(web::start(listen, &config)?),
        None => match web::running()? {
            Some(server) => announce(Started {
                server,
                already_running: true,
            }),
            None => {
                if let Err(error) = web::clean_stale(&config) {
                    eprintln!("Warning: {error:#}");
                }
                web::run(config, listen)
            }
        },
    }
}

fn announce(started: Started) -> Result<()> {
    let server = started.server;
    if let Some(notice) = &server.notice {
        eprintln!("{notice}");
    }
    web::announce(server.url(), &server.local_url, &server.token)?;
    let state = if started.already_running {
        "Already running"
    } else {
        "Running"
    };
    println!("{state} in the background. Stop it with `workmux web stop`.");
    Ok(())
}

fn stop(config: &Config) -> Result<()> {
    let message = match web::stop(config)? {
        Stopped::Server => "Web panel stopped.",
        Stopped::Stale => "Web panel was not running; removed its stale state.",
        Stopped::NotRunning => "Web panel is not running.",
    };
    println!("{message}");
    Ok(())
}

fn toggle(listen: Listen, config: &Config) -> Result<()> {
    let outcome = web::running().and_then(|server| match server {
        Some(_) => stop(config),
        None => web::start(listen, config).and_then(announce),
    });
    // `display-popup -E` closes with the command, so an error is shown first.
    if let Err(error) = &outcome {
        eprintln!("{error:#}");
    }
    wait_for_key()?;
    outcome
}

/// Keep a tmux popup open until its content has been read.
fn wait_for_key() -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(());
    }
    print!("Press any key to close.");
    std::io::stdout().flush()?;
    crossterm::terminal::enable_raw_mode()?;
    let pressed = std::iter::repeat_with(crossterm::event::read)
        .find(|event| matches!(event, Ok(crossterm::event::Event::Key(_)) | Err(_)));
    crossterm::terminal::disable_raw_mode()?;
    println!();
    pressed.transpose()?;
    Ok(())
}

#[derive(Serialize)]
struct Status {
    running: bool,
    #[serde(flatten)]
    server: Option<ServerStatus>,
}

#[derive(Serialize)]
struct ServerStatus {
    url: String,
    local_url: String,
    mode: &'static str,
    pid: u32,
    started_at: u64,
    uptime_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pairing_url: Option<String>,
}

impl ServerStatus {
    fn new(server: &WebServerState, now: u64, reveal_token: bool) -> Self {
        Self {
            url: server.url().to_string(),
            local_url: server.local_url.clone(),
            mode: server.mode(),
            pid: server.pid,
            started_at: server.started_at,
            uptime_secs: now.saturating_sub(server.started_at),
            pairing_url: reveal_token.then(|| server.pairing_url()),
        }
    }
}

fn status(json: bool, qr: bool) -> Result<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let server = web::running()?.map(|server| ServerStatus::new(&server, now, qr));
    if json {
        let status = Status {
            running: server.is_some(),
            server,
        };
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }
    let Some(server) = server else {
        println!("Web panel is not running.");
        return Ok(());
    };
    println!("Web panel is running.");
    println!("URL:    {}", server.url);
    if server.url != server.local_url {
        println!("Local:  {}", server.local_url);
    }
    println!("Mode:   {}", server.mode);
    println!("PID:    {}", server.pid);
    println!("Uptime: {}", uptime(server.uptime_secs));
    if let Some(pairing_url) = server.pairing_url {
        println!("\n{}", web::render_qr(&pairing_url)?);
        println!("Pairing link: {pairing_url}");
    }
    Ok(())
}

fn uptime(secs: u64) -> String {
    let (hours, minutes, seconds) = (secs / 3600, secs / 60 % 60, secs % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m {seconds}s"),
        _ => format!("{hours}h {minutes}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> WebServerState {
        WebServerState {
            pid: 7,
            local_port: 4000,
            local_url: "http://127.0.0.1:4000".to_string(),
            public_url: None,
            tailscale_port: None,
            token: "s3cret-token".to_string(),
            started_at: 100,
            ready: true,
            notice: None,
        }
    }

    #[test]
    fn status_reveals_the_token_only_when_asked() {
        let json = |reveal| serde_json::to_string(&ServerStatus::new(&server(), 160, reveal));

        assert!(!json(false).unwrap().contains("s3cret-token"));
        assert!(json(true).unwrap().contains("s3cret-token"));
    }

    #[test]
    fn uptime_reads_in_the_two_largest_units() {
        assert_eq!(uptime(5), "5s");
        assert_eq!(uptime(65), "1m 5s");
        assert_eq!(uptime(3_720), "1h 2m");
    }
}
