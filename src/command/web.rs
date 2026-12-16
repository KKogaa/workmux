use anyhow::Result;
use clap::Args;

use crate::config::Config;

const DEFAULT_TAILSCALE_PORT: u16 = 8443;

#[derive(Args, Debug)]
pub struct WebArgs {
    /// Port on 127.0.0.1 [default: `web.port`, else any free port]
    #[arg(long)]
    port: Option<u16>,

    /// Tailscale HTTPS port [default: `web.tailscale_port`, else 8443]
    #[arg(long, conflicts_with = "no_tailscale")]
    ts_port: Option<u16>,

    /// Serve on localhost only, without `tailscale serve`
    #[arg(long)]
    no_tailscale: bool,
}

pub fn run(args: WebArgs) -> Result<()> {
    let config = Config::load(None)?;
    let port = args.port.or(config.web.port).unwrap_or(0);
    let tailscale_port = (!args.no_tailscale).then(|| {
        args.ts_port
            .or(config.web.tailscale_port)
            .unwrap_or(DEFAULT_TAILSCALE_PORT)
    });
    crate::web::run(config, port, tailscale_port)
}
