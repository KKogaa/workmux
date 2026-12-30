use std::fmt::Write;

use anyhow::{Result, bail};
use clap::{ArgGroup, Args, Subcommand};
use serde::Serialize;

use crate::agent_identity::classify_agent_kind;
use crate::bot_rules::{self, AddedBy, Change, Covers, Extent, Place, Rule, RuleAnswer};
use crate::bot_store::{Bot, BotStore, new_id, unique_main_worktree_roots};
use crate::codemaxxing;
use crate::command::bot::repo_list;
use crate::command::bot_chat::{self, ChatStatus};
use crate::command::bot_loop::local_time;
use crate::command::bot_trigger::all_bots;
use crate::command::bots::{self, ForemanBot, Pick};
use crate::command::chat::harness_display_name;
use crate::command::orchestrator::resolve_selection;
use crate::config::Config;
use crate::costs::ledger::now_unix_secs;
use crate::multiplexer::Multiplexer;
use crate::multiplexer::agent::resolve_profile_with_type;

#[derive(Subcommand, Debug)]
pub enum RuleAction {
    /// Make a chat bot ask you before commands that start with these words, or never ask about them
    Add(AddArgs),
    /// List rules
    List {
        /// Name or id of one bot [default: all bots]
        bot: Option<String>,
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Change what a rule matches or where it holds
    Edit(EditArgs),
    /// Remove a rule
    Remove {
        /// Name or id
        bot: String,
        rule_id: String,
    },
}

#[derive(Args, Debug)]
#[command(group = ArgGroup::new("words").required(true))]
pub struct AddArgs {
    /// Name or id
    bot: String,
    /// First words of the commands to ask about, such as "gh pr merge"
    #[arg(long, value_name = "WORDS", group = "words")]
    ask_first: Option<String>,
    /// First words of the commands to run without a question, such as "gh issue view"
    #[arg(long, value_name = "WORDS", group = "words")]
    always_allow: Option<String>,
    /// Git repository where the rule holds (repeatable); for --always-allow, one of the bot's [default: everywhere]
    #[arg(long = "project", value_name = "PATH")]
    projects: Vec<String>,
}

#[derive(Args, Debug)]
#[command(group = ArgGroup::new("change").required(true).multiple(true))]
pub struct EditArgs {
    /// Name or id
    bot: String,
    rule_id: String,
    /// New first words of the commands, or the new command of a rule for one exact command
    #[arg(long, value_name = "WORDS", group = "change")]
    command: Option<String>,
    /// Whether the rule holds for every command that starts with its words, or for one exact command
    #[arg(long, value_enum, group = "change")]
    covers: Option<Extent>,
    /// Git repository where the rule holds, instead of the saved ones (repeatable)
    #[arg(
        long = "project",
        value_name = "PATH",
        group = "change",
        conflicts_with = "all"
    )]
    projects: Vec<String>,
    /// Make the rule hold everywhere
    #[arg(long, group = "change")]
    all: bool,
}

impl RuleAction {
    pub fn changes_a_bot(&self) -> bool {
        !matches!(self, Self::List { .. })
    }
}

pub fn run(
    mux: &dyn Multiplexer,
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    action: RuleAction,
) -> Result<()> {
    match action {
        RuleAction::Add(args) => {
            let (id, rule) = add(store, foremen, &args, now_unix_secs())?;
            println!("Added rule {} to '{}': {}", rule.id, args.bot, line(&rule));
            print_not_enforced(mux, &store.load(&id)?);
        }
        RuleAction::List { bot, json } => {
            print!("{}", list(store, foremen, bot.as_deref(), json)?);
        }
        RuleAction::Edit(args) => {
            let (id, rule) = edit(store, foremen, &args)?;
            println!("Changed rule {}: {}", rule.id, line(&rule));
            print_not_enforced(mux, &store.load(&id)?);
        }
        RuleAction::Remove { bot, rule_id } => {
            let id = chat_bot(store, foremen, &bot)?;
            let rule = store.change_rules(&id, |rules| bot_rules::remove(rules, &rule_id))?;
            println!("Removed rule {}: {}", rule.id, line(&rule));
        }
    }
    Ok(())
}

fn chat_bot(store: &BotStore, foremen: Vec<ForemanBot>, key: &str) -> Result<String> {
    match bots::pick(store, foremen, key)? {
        Pick::Chat(id) => Ok(id),
        Pick::Foreman(_) => bail!("Rules are for chat bots; '{key}' is a foreman"),
    }
}

fn add(
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    args: &AddArgs,
    now: u64,
) -> Result<(String, Rule)> {
    let id = chat_bot(store, foremen, &args.bot)?;
    let (answer, words) = match (&args.always_allow, &args.ask_first) {
        (Some(words), _) => (RuleAnswer::AlwaysAllow, words.as_str()),
        (None, words) => (RuleAnswer::AskFirst, words.as_deref().unwrap_or_default()),
    };
    let rule = Rule {
        id: new_id()?,
        answer,
        covers: Covers::starts_with(words)?,
        place: place(&args.projects)?.unwrap_or(Place::Everywhere),
        added_at: now,
        added_by: AddedBy::Person,
    };
    let repos = store.load(&id)?.repos;
    store.change_rules(&id, |rules| bot_rules::add(rules, rule.clone(), &repos))?;
    Ok((id, rule))
}

fn edit(store: &BotStore, foremen: Vec<ForemanBot>, args: &EditArgs) -> Result<(String, Rule)> {
    let id = chat_bot(store, foremen, &args.bot)?;
    let place = if args.all {
        Some(Place::Everywhere)
    } else {
        place(&args.projects)?
    };
    let change = Change {
        command: args.command.as_deref(),
        extent: args.covers,
        place,
    };
    let repos = store.load(&id)?.repos;
    let rule = store.change_rules(&id, |rules| {
        bot_rules::edit(rules, &args.rule_id, change, &repos)
    })?;
    Ok((id, rule))
}

fn place(projects: &[String]) -> Result<Option<Place>> {
    (!projects.is_empty())
        .then(|| unique_main_worktree_roots(projects).map(Place::Projects))
        .transpose()
}

fn list(
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    key: Option<&str>,
    json: bool,
) -> Result<String> {
    let bots = match key {
        Some(key) => vec![store.load(&chat_bot(store, foremen, key)?)?],
        None => all_bots(store)?,
    };
    if json {
        let rows: Vec<Row> = bots
            .iter()
            .flat_map(|bot| bot.rules.iter().map(|rule| Row::new(bot, rule)))
            .collect();
        return Ok(format!("{}\n", serde_json::to_string_pretty(&rows)?));
    }
    let found: String = bots
        .iter()
        .filter(|bot| !bot.rules.is_empty())
        .map(|bot| format!("{} ({})\n{}", bot.name, bot.id, lines(bot)))
        .collect();
    Ok(if found.is_empty() {
        "No rules.\n".to_string()
    } else {
        found
    })
}

#[derive(Serialize)]
struct Row<'a> {
    bot: &'a str,
    bot_id: &'a str,
    #[serde(flatten)]
    rule: &'a Rule,
}

impl<'a> Row<'a> {
    fn new(bot: &'a Bot, rule: &'a Rule) -> Self {
        Self {
            bot: &bot.name,
            bot_id: &bot.id,
            rule,
        }
    }
}

/// Empty for a bot without rules.
pub fn section(bot: &Bot, not_enforced: Option<&str>) -> String {
    if bot.rules.is_empty() {
        return String::new();
    }
    let mut section = format!("\nRules:\n{}", lines(bot));
    if let Some(reason) = not_enforced {
        let _ = writeln!(section, "{reason}");
    }
    section
}

fn lines(bot: &Bot) -> String {
    bot.rules
        .iter()
        .map(|rule| {
            let how = match rule.added_by {
                AddedBy::Person => "added",
                AddedBy::Button => "added from a question",
            };
            let when = local_time(rule.added_at);
            format!("- {}: {}, {how} {when}\n", rule.id, line(rule))
        })
        .collect()
}

fn line(rule: &Rule) -> String {
    let place = match &rule.place {
        Place::Everywhere => "everywhere".to_string(),
        Place::Projects(projects) => format!("in {}", repo_list(projects)),
        Place::Folder(folder) => format!("in the folder {}", folder.display()),
    };
    match (rule.answer, &rule.covers) {
        (RuleAnswer::AskFirst, covers) => format!("asks before `{covers}`, {place}"),
        (RuleAnswer::AlwaysAllow, Covers::StartsWith(_)) => format!(
            "always allows commands that start with `{}`, {place}",
            rule.covers
        ),
        (RuleAnswer::AlwaysAllow, Covers::Exactly(_)) => {
            format!("always allows exactly `{}`, {place}", rule.covers)
        }
    }
}

fn print_not_enforced(mux: &dyn Multiplexer, bot: &Bot) {
    let chat = bot_chat::statuses(mux, std::slice::from_ref(bot)).remove(&bot.id);
    if let Some(reason) = not_enforced(mux, bot, &chat.unwrap_or(ChatStatus::Unknown)) {
        println!("{reason}");
    }
}

/// Why the rules do nothing in this bot's chat, for a bot with rules.
pub fn not_enforced(mux: &dyn Multiplexer, bot: &Bot, chat: &ChatStatus) -> Option<String> {
    if bot.rules.is_empty() {
        return None;
    }
    let agent = chat_agent(mux, chat, || Config::load(None)).unwrap_or_else(|error| {
        tracing::warn!(%error, bot = bot.id, "could not tell what the chat runs");
        None
    });
    reason(agent.as_deref(), codemaxxing::hook_installed)
}

fn reason(agent: Option<&str>, hook_installed: impl Fn() -> bool) -> Option<String> {
    let why = match agent {
        Some("claude") if hook_installed() => return None,
        Some("claude") => {
            "the workmux hook isn't installed; run workmux setup --hooks, then restart the chat"
                .to_string()
        }
        Some(agent) => format!(
            "its chat runs {}, and only Claude Code follows rules",
            harness_display_name(agent)
        ),
        None => "workmux can't tell that its chat runs Claude Code".to_string(),
    };
    Some(format!("Not enforced for this bot: {why}."))
}

fn chat_agent(
    mux: &dyn Multiplexer,
    chat: &ChatStatus,
    config: impl Fn() -> Result<Config>,
) -> Result<Option<String>> {
    if let ChatStatus::Running { pane_id, .. } = chat {
        let panes = mux.get_all_live_pane_info_strict()?;
        return Ok(panes.get(pane_id).and_then(|pane| {
            classify_agent_kind(pane.current_command.as_deref(), pane.title.as_deref())
        }));
    }
    let config = config()?;
    let (selection, harness) = resolve_selection(
        &config.orchestrator,
        Some(config.chat.harness()),
        config.chat.model(),
        None,
    )?;
    let profile = resolve_profile_with_type(Some(&harness.command), Some(&selection.harness));
    Ok(Some(match profile.name() {
        "default" => selection.harness,
        name => name.to_string(),
    }))
}

#[cfg(test)]
#[path = "bot_rule_tests.rs"]
mod tests;
