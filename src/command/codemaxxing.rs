use std::path::Path;

use anyhow::Result;
use clap::{Args, Subcommand};

use crate::config;

#[derive(Args, Debug)]
pub struct CodemaxxingArgs {
    #[command(subcommand)]
    pub action: Option<CodemaxxingAction>,
}

#[derive(Subcommand, Debug)]
pub enum CodemaxxingAction {
    /// Enable codemaxxing for the current project (stored locally, outside the repository)
    On,
    /// Disable codemaxxing for the current project (stored locally, outside the repository)
    Off,
    /// Show whether codemaxxing is enabled for the current project
    Status,
}

pub fn run(args: CodemaxxingArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    match args.action.unwrap_or(CodemaxxingAction::Status) {
        CodemaxxingAction::On => run_set(&cwd, true),
        CodemaxxingAction::Off => run_set(&cwd, false),
        CodemaxxingAction::Status => run_status(&cwd),
    }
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
        println!("Codemaxxing is OFF for this project (not set)");
        return Ok(());
    };
    if enabled {
        println!("⚡ Codemaxxing is ON for this project ({})", path.display());
    } else {
        println!("Codemaxxing is OFF for this project ({})", path.display());
    }
    Ok(())
}
