mod agents;
mod assets;
mod auth;
mod qr;
mod server;
mod tailscale;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use crate::config::Config;
use auth::SessionToken;
use tailscale::SystemTailscale;

pub fn run(config: Config, port: u16, tailscale_port: Option<u16>) -> Result<()> {
    let token = SessionToken::generate()?;
    let http = server::bind(port)?;
    let port = server::local_port(&http)?;

    let stop = install_stop_flag()?;

    let app = Arc::new(server::App {
        token,
        agents: Box::new(agents::LiveAgents::new(config)),
    });
    server::spawn_detached_workers(&http, &app, &stop);

    let local_url = format!("http://127.0.0.1:{port}");
    let exposure = tailscale_port.and_then(|ts_port| {
        tailscale::expose(&SystemTailscale, port, ts_port)
            .inspect_err(|reason| {
                eprintln!("Tailscale is unavailable, serving on localhost only: {reason}");
            })
            .ok()
    });
    let url = exposure.as_ref().map_or(&local_url, |e| &e.url);
    announce(url, &local_url, &app.token)?;

    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(exposure);
    println!("Web panel stopped.");
    Ok(())
}

fn install_stop_flag() -> Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, stop.clone())
            .context("Failed to install signal handlers")?;
    }
    Ok(stop)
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
