mod agents;
mod assets;
mod auth;
pub(crate) mod conversation;
mod daemon;
mod foreman;
mod foreman_quota;
mod foreman_words;
mod http;
mod nesting;
mod pr;
mod qr;
mod reflow;
mod server;
mod settings;
mod start;
mod state;
mod tailscale;

use std::sync::Arc;

use anyhow::{Context, Result};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::config::Config;
use auth::SessionToken;
pub use daemon::{Listen, Started, Stopped, clean_stale, running, serve, start, stop};
pub use qr::render as render_qr;
pub use settings::WebConfig;
pub use state::WebServerState;
use tailscale::SystemTailscale;

impl Listen {
    /// The ports asked for, falling back to the `web:` config section.
    pub fn resolve(
        config: &WebConfig,
        port: Option<u16>,
        tailscale_port: Option<u16>,
        tailscale: bool,
    ) -> Self {
        Self {
            port: port.or(config.port).unwrap_or(0),
            tailscale_port: tailscale
                .then(|| tailscale_port.unwrap_or_else(|| config.tailscale_port())),
        }
    }
}

/// A listening server and what is needed to pair with it.
struct Panel {
    app: Arc<server::App>,
    port: u16,
    local_url: String,
}

impl Panel {
    fn listen(config: Config, port: u16) -> Result<Self> {
        let state_dir = crate::xdg::state_dir()?;
        let token = SessionToken::generate()?;
        let listener = server::bind(port)?;
        let port = server::local_port(&listener)?;
        let event_instance = crate::multiplexer::detect_backend_strict()
            .ok()
            .map(|backend| crate::multiplexer::create_backend(backend).instance_id());
        let app = Arc::new(server::App {
            token,
            settings: config.web.clone(),
            state_dir: state_dir.clone(),
            agents: Box::new(agents::LiveAgents::new(config, state_dir)),
            titles: Box::new(nesting::GhTitles::default()),
            prs: Box::new(pr::GhPrs::default()),
            event_instance,
        });
        server::spawn(listener, app.clone());
        Ok(Self {
            app,
            port,
            local_url: format!("http://127.0.0.1:{port}"),
        })
    }
}

fn signals() -> Result<Signals> {
    Signals::new([SIGINT, SIGTERM, SIGHUP]).context("Failed to install signal handlers")
}

/// Serve in the foreground until Ctrl-C.
pub fn run(config: Config, listen: Listen) -> Result<()> {
    let mut signals = signals()?;
    let tailscale = SystemTailscale {
        timeout: config.web.command_timeout(),
    };
    let panel = Panel::listen(config, listen.port)?;
    let exposure = listen.tailscale_port.and_then(|ts_port| {
        tailscale::expose(&tailscale, panel.port, ts_port)
            .inspect_err(|reason| {
                eprintln!("Tailscale is unavailable, serving on localhost only: {reason}");
            })
            .ok()
    });
    let url = exposure.as_ref().map_or(&panel.local_url, |e| &e.url);
    announce(url, &panel.local_url, panel.app.token.expose())?;
    println!("Press Ctrl-C to stop.");

    signals.forever().next();
    drop(exposure);
    println!("Web panel stopped.");
    Ok(())
}

/// Print the QR code and links that pair a phone.
pub fn announce(url: &str, local_url: &str, token: &str) -> Result<()> {
    let pairing_url = format!("{url}/auth?token={token}");
    println!("{}", qr::render(&pairing_url)?);
    println!("Web panel:    {url}");
    if url != local_url {
        println!("Local:        {local_url}");
    }
    println!("Pairing link: {pairing_url}");
    Ok(())
}
