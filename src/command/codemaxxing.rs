use std::path::Path;

use anyhow::{Result, bail};
use clap::{Args, Subcommand};

use crate::command::orchestrator;
use crate::config::{self, Config};
use crate::multiplexer::{create_backend, detect_backend};

#[derive(Args, Debug)]
pub struct CodemaxxingArgs {
    #[command(subcommand)]
    pub action: Option<CodemaxxingAction>,

    /// Target a running orchestrator (optional NAME: window name or --name suffix)
    #[arg(long, global = true, num_args = 0..=1, default_missing_value = "", value_name = "NAME")]
    pub orchestrator: Option<String>,
}

#[derive(Subcommand, Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodemaxxingAction {
    /// Enable codemaxxing for the current project (or an orchestrator with --orchestrator)
    On,
    /// Disable codemaxxing for the current project (or an orchestrator with --orchestrator)
    Off,
    /// Show whether codemaxxing is enabled for the current project (or an orchestrator)
    Status,
}

pub fn run(args: CodemaxxingArgs) -> Result<()> {
    let action = args.action.unwrap_or(CodemaxxingAction::Status);
    if let Some(raw_name) = args.orchestrator {
        let name = (!raw_name.trim().is_empty()).then_some(raw_name.trim());
        return run_orchestrator(action, name);
    }
    let cwd = std::env::current_dir()?;
    match action {
        CodemaxxingAction::On => run_set(&cwd, true),
        CodemaxxingAction::Off => run_set(&cwd, false),
        CodemaxxingAction::Status => run_status(&cwd),
    }
}

fn run_orchestrator(action: CodemaxxingAction, name: Option<&str>) -> Result<()> {
    let config = Config::load(None)?;
    let base = config.orchestrator.window_name();
    let mux = create_backend(detect_backend());
    if !mux.is_running().unwrap_or(false) {
        bail!("No {} server running.", mux.name());
    }
    let session = mux.client_session().or_else(|| mux.current_session());
    let running = orchestrator::find_running_orchestrators(mux.as_ref(), base, session.as_deref())?;
    let own_pane = mux.current_pane_id();
    let target = orchestrator::resolve_running(&running, base, own_pane.as_deref(), name)?;

    match action {
        CodemaxxingAction::On => {
            orchestrator::set_codemaxxing(mux.as_ref(), &target.pane_id, true)?;
            println!(
                "⚡ Codemaxxing enabled for orchestrator '{}'",
                target.window_name
            );
            println!(
                "Agents added from now on will skip permissions; the orchestrator and running agents are not restarted."
            );
        }
        CodemaxxingAction::Off => {
            orchestrator::set_codemaxxing(mux.as_ref(), &target.pane_id, false)?;
            println!(
                "Codemaxxing disabled for orchestrator '{}'",
                target.window_name
            );
            println!(
                "Agents added from now on will not inherit codemaxxing; the orchestrator and running agents are not restarted."
            );
        }
        CodemaxxingAction::Status => {
            let enabled = mux
                .pane_orchestrator_id(&target.pane_id)
                .is_some_and(|id| mux.codemaxxing_orchestrator_ids().contains(&id));
            if enabled {
                println!(
                    "⚡ Codemaxxing is ON for orchestrator '{}'",
                    target.window_name
                );
            } else {
                println!(
                    "Codemaxxing is OFF for orchestrator '{}'",
                    target.window_name
                );
            }
        }
    }
    Ok(())
}

fn run_set(cwd: &Path, enabled: bool) -> Result<()> {
    let path = config::set_project_codemaxxing(cwd, enabled)?;
    if enabled {
        println!(
            "⚡ Codemaxxing enabled for this project ({})",
            path.display()
        );
        println!(
            "Only agents launched from now on will use codemaxxing; running agents are not restarted."
        );
    } else {
        println!("Codemaxxing disabled for this project ({})", path.display());
        println!(
            "Only agents launched from now on will be affected; running agents are not restarted."
        );
    }
    Ok(())
}

fn run_status(cwd: &Path) -> Result<()> {
    let (enabled, config_path) = config::try_project_codemaxxing_enabled(cwd)?;
    let Some(path) = config_path else {
        println!("Codemaxxing is OFF for this project (no .workmux.yaml found)");
        return Ok(());
    };
    if enabled {
        println!("⚡ Codemaxxing is ON for this project ({})", path.display());
    } else {
        println!("Codemaxxing is OFF for this project ({})", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        args: CodemaxxingArgs,
    }

    #[test]
    fn parses_project_and_orchestrator_flags() {
        let proj = Wrapper::try_parse_from(["codemaxxing", "on"]).unwrap().args;
        assert_eq!(proj.action, Some(CodemaxxingAction::On));
        assert_eq!(proj.orchestrator, None);

        let orch = Wrapper::try_parse_from(["codemaxxing", "on", "--orchestrator"])
            .unwrap()
            .args;
        assert_eq!(orch.action, Some(CodemaxxingAction::On));
        assert_eq!(orch.orchestrator.as_deref(), Some(""));

        let named = Wrapper::try_parse_from(["codemaxxing", "off", "--orchestrator", "docs"])
            .unwrap()
            .args;
        assert_eq!(named.action, Some(CodemaxxingAction::Off));
        assert_eq!(named.orchestrator.as_deref(), Some("docs"));

        let status = Wrapper::try_parse_from(["codemaxxing", "status", "--orchestrator"])
            .unwrap()
            .args;
        assert_eq!(status.action, Some(CodemaxxingAction::Status));
        assert_eq!(status.orchestrator.as_deref(), Some(""));
    }
}
