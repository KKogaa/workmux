use crate::git;
use anyhow::{Result, anyhow};

pub fn run(name: &str) -> Result<()> {
    let (path, _branch) = git::find_worktree(name).map_err(|_| {
        anyhow!(
            "Worktree '{}' not found. Use 'workmux list' to see available worktrees.",
            name
        )
    })?;
    println!("{}", path.display());
    Ok(())
}
