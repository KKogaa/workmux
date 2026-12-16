mod agents;
mod assets;
mod auth;
mod http;
mod qr;
mod server;
mod settings;
mod tailscale;

use std::sync::Arc;

use anyhow::{Context, Result};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::config::Config;
use auth::SessionToken;
pub use settings::WebConfig;
use tailscale::SystemTailscale;

pub fn run(config: Config, port: u16, tailscale_port: Option<u16>) -> Result<()> {
    let token = SessionToken::generate()?;
    let listener = server::bind(port)?;
    let port = server::local_port(&listener)?;

    let mut signals =
        Signals::new([SIGINT, SIGTERM, SIGHUP]).context("Failed to install signal handlers")?;
    let tailscale = SystemTailscale {
        timeout: config.web.command_timeout(),
    };
    let app = Arc::new(server::App {
        token,
        settings: config.web.clone(),
        agents: Box::new(agents::LiveAgents::new(config)),
    });
    server::spawn(listener, app.clone());

    let local_url = format!("http://127.0.0.1:{port}");
    let exposure = tailscale_port.and_then(|ts_port| {
        tailscale::expose(&tailscale, port, ts_port)
            .inspect_err(|reason| {
                eprintln!("Tailscale is unavailable, serving on localhost only: {reason}");
            })
            .ok()
    });
    let url = exposure.as_ref().map_or(&local_url, |e| &e.url);
    announce(url, &local_url, &app.token)?;

    signals.forever().next();
    drop(exposure);
    println!("Web panel stopped.");
    Ok(())
}

fn announce(url: &str, local_url: &str, token: &SessionToken) -> Result<()> {
    let pairing_url = format!("{url}/auth?token={}", token.expose());
    println!("{}", qr::render(&pairing_url)?);
    println!("Web panel:    {url}");
    if url != local_url {
        println!("Local:        {local_url}");
    }
    println!("Pairing link: {pairing_url}");
    println!("Press Ctrl-C to stop.");
    Ok(())
}
