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
    /// Enable codemaxxing for the current project (persisted in .workmux.yaml)
    On,
    /// Disable codemaxxing for the current project (persisted in .workmux.yaml)
    Off,
    /// Show whether codemaxxing is enabled for the current project
    Status,
}

pub fn run(args: CodemaxxingArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    match args.action.unwrap_or(CodemaxxingAction::Status) {
        CodemaxxingAction::On => {
            let path = config::set_project_codemaxxing(&cwd, true)?;
            println!(
                "⚡ Codemaxxing enabled for this project ({})",
                path.display()
            );
            println!(
                "Only agents launched from now on will use codemaxxing; running agents are not restarted."
            );
            Ok(())
        }
        CodemaxxingAction::Off => {
            let path = config::set_project_codemaxxing(&cwd, false)?;
            println!("Codemaxxing disabled for this project ({})", path.display());
            println!(
                "Only agents launched from now on will be affected; running agents are not restarted."
            );
            Ok(())
        }
        CodemaxxingAction::Status => {
            let location = config::find_project_config(&cwd)?;
            let enabled = config::project_codemaxxing_enabled(&cwd);
            match (enabled, location) {
                (true, Some(loc)) => {
                    println!(
                        "⚡ Codemaxxing is ON for this project ({})",
                        loc.config_path.display()
                    );
                }
                (true, None) => {
                    println!("⚡ Codemaxxing is ON for this project");
                }
                (false, Some(loc)) => {
                    println!(
                        "Codemaxxing is OFF for this project ({})",
                        loc.config_path.display()
                    );
                }
                (false, None) => {
                    println!("Codemaxxing is OFF for this project (no .workmux.yaml found)");
                }
            }
            Ok(())
        }
    }
}
