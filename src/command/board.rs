use std::io::{Read, stdin};

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::board_store::{BoardStore, RepoId, SCHEMA_VERSION};
use crate::xdg;

#[derive(Args, Debug)]
pub struct BoardArgs {
    #[command(subcommand)]
    pub action: BoardAction,
}

#[derive(Subcommand, Debug)]
pub enum BoardAction {
    #[command(about = "Print the version of the board contract as JSON")]
    Schema,
    #[command(about = "Print the board as JSON")]
    Show(RepoArg),
    #[command(about = "Read {\"v\":1,\"ops\":[...]} on stdin and save the ops in one write")]
    Apply(RepoArg),
    #[command(about = "Restore the board from its log and print it as JSON")]
    Rebuild(RepoArg),
}

#[derive(Args, Debug)]
pub struct RepoArg {
    #[arg(
        long,
        value_name = "OWNER/REPO",
        help = "GitHub repository the board belongs to"
    )]
    pub repo: RepoId,
}

pub fn run(args: BoardArgs) -> Result<()> {
    match args.action {
        BoardAction::Schema => print(&json!({ "v": SCHEMA_VERSION })),
        BoardAction::Show(arg) => print(&store(arg)?.show()?),
        BoardAction::Apply(arg) => {
            let mut input = String::new();
            stdin()
                .read_to_string(&mut input)
                .context("Failed to read the board request")?;
            let request = serde_json::from_str(&input).context("Invalid board request")?;
            print(&store(arg)?.apply(request)?)
        }
        BoardAction::Rebuild(arg) => print(&store(arg)?.rebuild()?),
    }
}

fn store(arg: RepoArg) -> Result<BoardStore> {
    Ok(BoardStore::new(&xdg::state_dir()?, arg.repo))
}

fn print(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}
