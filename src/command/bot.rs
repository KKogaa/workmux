use std::io::IsTerminal;

use anyhow::{Result, bail};
use clap::{ArgGroup, Args, Subcommand};

use crate::bot_store::{Bot, BotStore, Changes};
use crate::ui::confirm::{ConfirmDefault, confirm};
use crate::xdg;

#[derive(Args, Debug)]
pub struct BotArgs {
    #[command(subcommand)]
    pub action: BotAction,
}

#[derive(Subcommand, Debug)]
pub enum BotAction {
    /// Create a bot
    Create {
        /// Name, not used by another bot
        name: String,
        /// What the bot is for
        #[arg(long)]
        job: String,
        /// Git repository the bot works on (repeatable)
        #[arg(long = "repo", value_name = "PATH", required = true)]
        repos: Vec<String>,
    },
    /// List bots
    List {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Show one bot
    Show {
        /// Name or id
        bot: String,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Change a bot's name, job or repositories
    #[command(group = ArgGroup::new("change").required(true).multiple(true))]
    Edit {
        /// Name or id
        bot: String,
        #[arg(long, group = "change")]
        name: Option<String>,
        #[arg(long, group = "change")]
        job: Option<String>,
        /// Replaces all repositories (repeatable)
        #[arg(long = "repo", value_name = "PATH", group = "change")]
        repos: Vec<String>,
    },
    /// Delete a bot, after asking
    Remove {
        /// Name or id
        bot: String,
        /// Delete without asking
        #[arg(short, long)]
        force: bool,
    },
}

pub fn run(args: BotArgs) -> Result<()> {
    let store = BotStore::new(&xdg::state_dir()?);
    match args.action {
        BotAction::Create { name, job, repos } => {
            let bot = store.create(&name, &job, &repos)?;
            println!("Created bot '{}' ({})", bot.name, bot.id);
            println!("Job file: {}", bot.job_file.display());
        }
        BotAction::List { json } => list(&store, json)?,
        BotAction::Show { bot, json } => {
            let bot = store.load(&store.resolve(&bot)?)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&bot)?);
            } else {
                print!("{}", describe(&bot));
            }
        }
        BotAction::Edit {
            bot,
            name,
            job,
            repos,
        } => {
            let changes = Changes {
                name,
                job,
                repos: Some(repos).filter(|repos| !repos.is_empty()),
            };
            let bot = store.edit(&store.resolve(&bot)?, changes)?;
            println!("Updated bot '{}' ({})", bot.name, bot.id);
        }
        BotAction::Remove { bot, force } => {
            let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            let ask = || confirm("Delete this bot?", ConfirmDefault::No);
            remove(&store, &bot, force, interactive.then_some(ask))?;
        }
    }
    Ok(())
}

fn list(store: &BotStore, json: bool) -> Result<()> {
    let listing = store.list()?;
    listing.damaged.iter().for_each(|damaged| {
        eprintln!(
            "Damaged bot in {}: {}",
            damaged.dir.display(),
            damaged.error
        );
    });
    if json {
        println!("{}", serde_json::to_string_pretty(&listing.bots)?);
    } else if listing.bots.is_empty() {
        println!("No bots.");
    } else {
        print!("{}", table(&listing.bots));
    }
    Ok(())
}

fn table(bots: &[Bot]) -> String {
    let width = bots
        .iter()
        .map(|bot| bot.name.chars().count())
        .chain(["NAME".len()])
        .max()
        .unwrap_or_default();
    let header = format!("{:width$}  {:12}  REPOSITORIES\n", "NAME", "ID");
    let rows: String = bots
        .iter()
        .map(|bot| format!("{:width$}  {:12}  {}\n", bot.name, bot.id, repo_list(bot)))
        .collect();
    header + &rows
}

fn repo_list(bot: &Bot) -> String {
    let repos: Vec<String> = bot
        .repos
        .iter()
        .map(|repo| repo.display().to_string())
        .collect();
    repos.join(", ")
}

fn describe(bot: &Bot) -> String {
    format!(
        "Name: {}\nId: {}\nRepositories: {}\nJob file: {}\n\n{}\n",
        bot.name,
        bot.id,
        repo_list(bot),
        bot.job_file.display(),
        bot.job.trim_end()
    )
}

/// `ask` is `None` when there is no terminal to ask in.
fn remove(
    store: &BotStore,
    key: &str,
    force: bool,
    ask: Option<impl FnOnce() -> Result<bool>>,
) -> Result<()> {
    let id = store.resolve(key)?;
    let dir = store.dir(&id);
    println!(
        "Removing bot '{key}' deletes {} with its job, settings and every other file in it. \
         Its repositories are not touched.",
        dir.display()
    );
    if !force {
        let Some(ask) = ask else {
            bail!("No terminal to ask in; pass --force to delete the bot");
        };
        if !ask()? {
            println!("Nothing deleted.");
            return Ok(());
        }
    }
    store.remove(&id)?;
    println!("Deleted bot '{key}'.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::init_repo;

    fn store_with_bot() -> (tempfile::TempDir, BotStore, Bot) {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let store = BotStore::new(temp.path());
        let repos = [repo.to_str().unwrap().to_string()];
        let bot = store.create("triage", "Keep it green", &repos).unwrap();
        (temp, store, bot)
    }

    fn answer(yes: bool) -> Option<impl FnOnce() -> Result<bool>> {
        Some(move || Ok(yes))
    }

    #[test]
    fn without_a_terminal_removal_needs_force() {
        let (_temp, store, bot) = store_with_bot();
        let no_terminal = None::<fn() -> Result<bool>>;

        let error = remove(&store, "triage", false, no_terminal).unwrap_err();
        assert!(error.to_string().contains("--force"));
        assert!(bot.dir.exists());

        remove(&store, "triage", true, no_terminal).unwrap();
        assert!(!bot.dir.exists());
    }

    #[test]
    fn removal_follows_the_answer() {
        let (_temp, store, bot) = store_with_bot();

        remove(&store, "triage", false, answer(false)).unwrap();
        assert!(bot.dir.exists());

        remove(&store, "triage", false, answer(true)).unwrap();
        assert!(!bot.dir.exists());
    }

    #[test]
    fn a_damaged_bot_can_be_removed_by_id() {
        let (_temp, store, bot) = store_with_bot();
        std::fs::write(bot.dir.join("bot.json"), "{").unwrap();

        remove(&store, &bot.id, true, answer(true)).unwrap();

        assert!(!bot.dir.exists());
    }

    #[test]
    fn show_and_list_name_the_bot_and_its_repositories() {
        let (_temp, _store, bot) = store_with_bot();
        let repo = bot.repos[0].display().to_string();

        assert!(table(std::slice::from_ref(&bot)).contains(&repo));
        let text = describe(&bot);
        assert!(text.contains("Name: triage"));
        assert!(text.contains(&repo));
        assert!(text.contains("Keep it green"));
    }
}
