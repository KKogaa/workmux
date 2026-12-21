use anyhow::{Result, anyhow};
use console::style;

use crate::agent_setup::{self, Agent};
use crate::skills;
use crate::xdg;

pub fn run(dry_run: bool) -> Result<()> {
    if dry_run {
        println!("  {} Dry run mode", style("●").dim());
    }
    println!();

    let mut errors: Vec<String> = Vec::new();

    println!("  {} Status tracking hooks", style("●").dim());
    for agent in Agent::all() {
        if dry_run {
            println!(
                "    {} {:12} Would remove hooks for {}",
                style("~").dim(),
                agent.name(),
                agent.name()
            );
        } else {
            let result = agent_setup::uninstall_one(agent);
            match result {
                Ok(msg) => println!("    {} {:12} {}", style("~").dim(), agent.name(), msg),
                Err(e) => {
                    println!("    {} {:12} {}", style("~").yellow(), agent.name(), e);
                    errors.push(format!("{} hooks: {e}", agent.name()));
                }
            }
        }
    }
    println!();

    println!("  {} Skills", style("●").dim());
    for agent in Agent::all() {
        if skills::skills_dir(agent).is_some() {
            if dry_run {
                println!(
                    "    {} {:12} Would remove skills for {}",
                    style("~").dim(),
                    agent.name(),
                    agent.name()
                );
            } else {
                let result = skills::remove_skills(agent);
                match result {
                    Ok(msg) => println!("    {} {:12} {}", style("~").dim(), agent.name(), msg),
                    Err(e) => {
                        println!("    {} {:12} {}", style("~").yellow(), agent.name(), e);
                        errors.push(format!("{} skills: {e}", agent.name()));
                    }
                }
            }
        }
    }
    println!();

    println!("  {} Data directories", style("●").dim());
    let dirs = [("Cache", xdg::cache_dir()), ("State", xdg::state_dir())];

    for (label, path_result) in &dirs {
        match path_result {
            Ok(path) if path.exists() => {
                if dry_run {
                    println!(
                        "    {} Would remove {} ({})",
                        style("~").dim(),
                        label.to_lowercase(),
                        path.display()
                    );
                } else {
                    match std::fs::remove_dir_all(path) {
                        Ok(()) => println!(
                            "    {} Removed {} ({})",
                            style("~").dim(),
                            label.to_lowercase(),
                            path.display()
                        ),
                        Err(e) => {
                            println!(
                                "    {} Failed to remove {}: {}",
                                style("~").yellow(),
                                label.to_lowercase(),
                                e
                            );
                            errors.push(format!("{label} directory: {e}"));
                        }
                    }
                }
            }
            Ok(_path) => println!(
                "    {} No {} directory",
                style("~").dim(),
                label.to_lowercase()
            ),
            Err(e) => println!("    {} Could not resolve: {}", style("~").yellow(), e),
        }
    }

    if !errors.is_empty() {
        return Err(anyhow!(
            "uninstall completed with {} error(s): {}",
            errors.len(),
            errors.join("; ")
        ));
    }

    Ok(())
}
