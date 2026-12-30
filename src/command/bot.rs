use std::fs::File;
use std::io::IsTerminal;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{ArgAction, ArgGroup, Args, Subcommand};
use serde::Serialize;

use crate::bot_rules::Rule;
use crate::bot_start::{refuse_bots, refuse_detached};
use crate::bot_store::{Bot, BotStore, Changes, StartRules, check_job, unique_main_worktree_roots};
use crate::command::bot_chat::{self, ChatStatus};
use crate::command::bot_loop;
use crate::command::bot_memory::{self, MemoryArgs};
use crate::command::bot_rule::{self, RuleAction};
use crate::command::bot_trigger::{self, TriggerAction, TriggerView};
use crate::command::bots::{
    self, AnyBot, BotWork, ChatBot, ForemanBot, Foremen, Pick, Windows, Work, WorkByBot, WorkStatus,
};
use crate::command::chat::{self, BOT_SESSION, ChatOutcome};
use crate::command::foreman;
use crate::config::Config;
use crate::costs::ledger::now_unix_secs;
use crate::dialog;
use crate::issue_ref::IssueRef;
use crate::multiplexer::{AgentStatus, Multiplexer, create_backend, detect_backend};
use crate::state::StateStore;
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
        /// Workers and orchestrators it can have running at once [default: 2]
        #[arg(long, value_name = "N")]
        limit: Option<NonZeroUsize>,
        /// Ask you before each start
        #[arg(long, value_name = "true or false", default_value_t = false, action = ArgAction::Set)]
        ask_first: bool,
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
    /// Change a bot's name, job, repositories or start rules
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
        /// Workers and orchestrators it can have running at once
        #[arg(long, value_name = "N", group = "change")]
        limit: Option<NonZeroUsize>,
        /// Ask you before each start
        #[arg(long, value_name = "true or false", group = "change")]
        ask_first: Option<bool>,
        /// How many times a day its triggers can wake it, together [default: 5]
        #[arg(long, value_name = "N", group = "change")]
        trigger_wakes_per_day: Option<NonZeroU32>,
        /// Memory size warning limit in characters [default: 8000]
        #[arg(long, value_name = "N", group = "change")]
        memory_limit: Option<NonZeroUsize>,
    },
    /// Delete a bot, after asking
    Remove {
        /// Name or id
        bot: String,
        /// Delete without asking
        #[arg(short, long)]
        force: bool,
    },
    /// Start or resume the chat with a chat bot, in the background (tmux only)
    Chat {
        /// Name or id
        bot: String,
        /// Replace the current chat with a new one
        #[arg(long)]
        new: bool,
    },
    /// Start a foreman bot
    Start {
        /// Name or id
        bot: String,
    },
    /// Pause a bot: it starts no new work, and running work goes on
    Pause {
        /// Name or id
        bot: String,
    },
    /// Let a paused bot start work again
    Resume {
        /// Name or id
        bot: String,
    },
    /// Stop a foreman bot
    Stop {
        /// Name or id
        bot: String,
    },
    /// Read, edit, add to or undo a chat bot's memory file
    Memory(MemoryArgs),
    /// Wake a chat bot on its own when something happens
    #[command(subcommand)]
    Trigger(TriggerAction),
    /// Choose the commands a chat bot asks you about first, or never asks about
    #[command(subcommand)]
    Rule(RuleAction),
    #[command(hide = true)]
    Run { id: String },
}

impl BotAction {
    pub fn only_reads(&self) -> bool {
        match self {
            Self::List { .. } | Self::Show { .. } => true,
            Self::Memory(memory) => {
                (memory.print || memory.log) && memory.add.is_none() && !memory.undo
            }
            Self::Trigger(action) => !action.changes_a_bot(),
            Self::Rule(action) => !action.changes_a_bot(),
            Self::Chat { .. } => false,
            Self::Create { .. }
            | Self::Edit { .. }
            | Self::Remove { .. }
            | Self::Start { .. }
            | Self::Pause { .. }
            | Self::Resume { .. }
            | Self::Stop { .. }
            | Self::Run { .. } => false,
        }
    }

    fn changes_a_bot(&self) -> bool {
        match self {
            Self::Trigger(action) => action.changes_a_bot(),
            Self::Rule(action) => action.changes_a_bot(),
            Self::List { .. } | Self::Show { .. } | Self::Chat { .. } | Self::Memory(_) => false,
            Self::Create { .. }
            | Self::Edit { .. }
            | Self::Remove { .. }
            | Self::Start { .. }
            | Self::Pause { .. }
            | Self::Resume { .. }
            | Self::Stop { .. }
            | Self::Run { .. } => true,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Control {
    Start,
    Pause,
    Resume,
    Stop,
}

pub fn run(args: BotArgs) -> Result<()> {
    let state_dir = xdg::state_dir()?;
    let store = BotStore::new(&state_dir);
    let agents = StateStore::open_read_only()?;
    let mux = create_backend(detect_backend());
    check_caller(mux.as_ref(), &args.action)?;
    let found = bots::foremen(&state_dir, &Windows::from_mux(mux.clone()))?;
    match args.action {
        BotAction::Create {
            name,
            job,
            repos,
            limit,
            ask_first,
        } => {
            let start_rules = StartRules { limit, ask_first };
            let bot = create(&store, &found.bots, &name, &job, &repos, start_rules)?;
            println!("Created bot '{}' ({})", bot.name, bot.id);
            println!("Job file: {}", bot.job_file.display());
        }
        BotAction::List { json } => list(mux.as_ref(), &agents, &store, found, json)?,
        BotAction::Show { bot, json } => {
            let selected = load_selected(mux.as_ref(), &agents, &store, found.bots, &bot)?;
            let not_enforced = match &selected {
                AnyBot::Chat(chat) => bot_rule::not_enforced(mux.as_ref(), &chat.bot, &chat.chat),
                AnyBot::Foreman(_) => None,
            };
            if json {
                let selected = Shown {
                    rules_not_enforced: not_enforced,
                    ..Shown::of(&selected)
                };
                println!("{}", serde_json::to_string_pretty(&selected)?);
            } else {
                let waiting_for_trust =
                    !trust_waiters(mux.as_ref(), std::slice::from_ref(&selected)).is_empty();
                print!("{}", describe_any(&selected, waiting_for_trust));
                if let AnyBot::Chat(chat) = &selected {
                    print!("{}", bot_rule::section(&chat.bot, not_enforced.as_deref()));
                }
            }
        }
        BotAction::Edit {
            bot,
            name,
            job,
            repos,
            limit,
            ask_first,
            trigger_wakes_per_day,
            memory_limit,
        } => {
            let changes = Changes {
                name,
                job,
                repos: Some(repos).filter(|repos| !repos.is_empty()),
                limit,
                ask_first,
                trigger_wakes_per_day,
                memory_limit,
            };
            let bot = edit(&store, found.bots, &bot, changes)?;
            println!("Updated bot '{}' ({})", bot.name, bot.id);
            if let Some(notice) = old_details_notice(mux.as_ref(), &bot) {
                println!("{notice}");
            }
        }
        BotAction::Remove { bot, force } => {
            let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
            let ask = || confirm("Delete this bot?", ConfirmDefault::No);
            remove(
                mux.as_ref(),
                &store,
                found.bots,
                &bot,
                force,
                interactive.then_some(ask),
            )?;
        }
        BotAction::Chat { bot, new } => open_chat(mux.as_ref(), &store, found.bots, &bot, new)?,
        BotAction::Start { bot } => {
            println!("{}", control(&store, found.bots, &bot, Control::Start)?)
        }
        BotAction::Pause { bot } => {
            println!("{}", control(&store, found.bots, &bot, Control::Pause)?)
        }
        BotAction::Resume { bot } => {
            let foremen = found.bots.clone();
            println!("{}", control(&store, foremen, &bot, Control::Resume)?);
            if let Pick::Chat(id) = bots::pick(&store, found.bots, &bot)? {
                bot_loop::ensure_or_warn(mux.as_ref(), &store, &id);
            }
        }
        BotAction::Stop { bot } => {
            println!("{}", control(&store, found.bots, &bot, Control::Stop)?)
        }
        BotAction::Memory(args) => bot_memory::run(mux.as_ref(), &store, found.bots, args)?,
        BotAction::Trigger(action) => {
            bot_trigger::run(mux.as_ref(), &store, found.bots, action)?;
        }
        BotAction::Rule(action) => bot_rule::run(mux.as_ref(), &store, found.bots, action)?,
        BotAction::Run { id } => bot_loop::run(&id)?,
    }
    Ok(())
}

fn check_caller(mux: &dyn Multiplexer, action: &BotAction) -> Result<()> {
    if action.changes_a_bot() {
        refuse_bots(mux, "change bots")?;
    }
    if matches!(action, BotAction::Rule(rule) if rule.changes_a_bot()) {
        refuse_detached("change a bot's rules", File::open("/dev/tty"))?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BotField {
    Name,
    Job,
    Repos,
}

pub(crate) fn field_errors(
    store: &BotStore,
    foremen: &[ForemanBot],
    own_id: Option<&str>,
    changes: &Changes,
) -> Vec<(BotField, String)> {
    let name = changes.name.as_deref().map(|name| {
        ensure_name_not_foreman(foremen, name).and_then(|()| store.check_name(name, own_id))
    });
    let job = changes.job.as_deref().map(check_job);
    let repos = changes.repos.as_deref().map(unique_main_worktree_roots);
    [
        (BotField::Name, name.and_then(Result::err)),
        (BotField::Job, job.and_then(Result::err)),
        (BotField::Repos, repos.and_then(Result::err)),
    ]
    .into_iter()
    .filter_map(|(field, error)| Some((field, format!("{:#}", error?))))
    .collect()
}

pub(crate) fn create(
    store: &BotStore,
    foremen: &[ForemanBot],
    name: &str,
    job: &str,
    repos: &[String],
    start_rules: StartRules,
) -> Result<Bot> {
    ensure_name_not_foreman(foremen, name)?;
    store.create(name, job, repos, start_rules)
}

pub(crate) fn edit(
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    key: &str,
    changes: Changes,
) -> Result<Bot> {
    let id = match bots::pick(store, foremen.clone(), key)? {
        Pick::Chat(id) => id,
        Pick::Foreman(_) => bail!("'{key}' is a foreman; manage it with `workmux foreman`"),
    };
    if let Some(name) = changes.name.as_deref() {
        ensure_name_not_foreman(&foremen, name)?;
    }
    store.edit(&id, changes)
}

fn open_chat(
    mux: &dyn Multiplexer,
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    key: &str,
    new: bool,
) -> Result<()> {
    let id = match bots::pick(store, foremen, key)? {
        Pick::Chat(id) => id,
        Pick::Foreman(_) => {
            bail!("'{key}' is a foreman bot: its policy command decides, so it has no chat")
        }
    };
    let bot = store.load(&id)?;
    let config = Config::load(None)?;
    let with = format!(" with '{}'", bot.name);
    let opened = if new {
        let working = bot_chat::is_working(mux, &id)?;
        if working && !chat::confirm_replace(&format!("The chat{with}"), &config)? {
            println!("Kept the running chat.");
            return Ok(());
        }
        bot_chat::start_new(mux, &config, store, &id)?
    } else {
        bot_chat::ensure(mux, &config, store, &id)?
    };
    chat::report(&opened, &with, BOT_SESSION);
    bot_loop::ensure_or_warn(mux, store, &id);
    if opened.outcome == ChatOutcome::Found
        && let Some(notice) = old_details_notice(mux, &bot)
    {
        println!("{notice}");
    }
    Ok(())
}

pub(crate) fn old_details_notice(mux: &dyn Multiplexer, bot: &Bot) -> Option<String> {
    let status = bot_chat::statuses(mux, std::slice::from_ref(bot)).remove(&bot.id)?;
    matches!(&status, ChatStatus::Running { old, .. } if !old.is_empty())
        .then(|| format!("Its chat is {status}; the change applies when the chat next starts."))
}

pub(crate) fn with_chats(
    mux: &dyn Multiplexer,
    agents: &StateStore,
    store: &BotStore,
    bots: Vec<Bot>,
) -> Vec<AnyBot> {
    let mut statuses = bot_chat::statuses(mux, &bots);
    let mut work = WorkByBot::read(mux, agents);
    bots.into_iter()
        .map(|bot| {
            let chat = statuses.remove(&bot.id).unwrap_or(ChatStatus::Unknown);
            let work = work.take(&bot.id);
            let updates = bot_loop::runs(store, &bot.id)
                .inspect_err(|error| tracing::warn!(bot = bot.id, "{error:#}"))
                .ok();
            AnyBot::Chat(ChatBot {
                bot,
                chat,
                work,
                updates,
            })
        })
        .collect()
}

fn ensure_name_not_foreman(foremen: &[ForemanBot], name: &str) -> Result<()> {
    let trimmed = name.trim();
    if foremen.iter().any(|bot| bot.name == trimmed) {
        bail!("The name '{trimmed}' is already in use by a foreman");
    }
    Ok(())
}

fn control(
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    key: &str,
    action: Control,
) -> Result<String> {
    match bots::pick(store, foremen, key)? {
        Pick::Chat(id) => control_chat_bot(store, &id, key, action),
        Pick::Foreman(bot) => control_foreman(&bot, action),
    }
}

pub(crate) fn control_chat_bot(
    store: &BotStore,
    id: &str,
    key: &str,
    action: Control,
) -> Result<String> {
    match action {
        Control::Pause => {
            store.set_paused(id, true)?;
            Ok(format!(
                "Paused '{key}': it can't start new work. Its running work and its chat go on, and \
                 news waits until you resume it."
            ))
        }
        Control::Resume => {
            store.set_paused(id, false)?;
            Ok(format!(
                "Resumed '{key}': it can start work again. It gets any news that waited."
            ))
        }
        Control::Start | Control::Stop => {
            bail!("'{key}' is a chat bot; start and stop work only on foremen")
        }
    }
}

fn control_foreman(bot: &ForemanBot, action: Control) -> Result<String> {
    let foreman_store = bot.store();
    match action {
        Control::Start => foreman::run_start(&foreman_store, bot.repo(), None),
        Control::Pause => foreman::pause(&foreman_store),
        Control::Resume => foreman::resume(&foreman_store),
        Control::Stop => foreman::stop_repo(&foreman_store, bot.repo()),
    }
}

fn load_selected(
    mux: &dyn Multiplexer,
    agents: &StateStore,
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    key: &str,
) -> Result<AnyBot> {
    match bots::pick(store, foremen, key)? {
        Pick::Chat(id) => {
            let bot = store.load(&id)?;
            let mut chats = with_chats(mux, agents, store, vec![bot]);
            Ok(chats.remove(0))
        }
        Pick::Foreman(bot) => Ok(AnyBot::Foreman(bot)),
    }
}

fn list(
    mux: &dyn Multiplexer,
    agents: &StateStore,
    store: &BotStore,
    found: Foremen,
    json: bool,
) -> Result<()> {
    let listing = store.list()?;
    listing.damaged.iter().for_each(|damaged| {
        eprintln!(
            "Damaged bot in {}: {}",
            damaged.dir.display(),
            damaged.error
        );
    });
    found.damaged.iter().for_each(|damaged| {
        eprintln!(
            "Damaged foreman in {}: {}",
            damaged.dir.display(),
            damaged.error
        );
    });
    let mut bots: Vec<AnyBot> = with_chats(mux, agents, store, listing.bots)
        .into_iter()
        .chain(found.bots.into_iter().map(AnyBot::Foreman))
        .collect();
    bots.sort_by(|a, b| a.name().cmp(b.name()).then_with(|| a.id().cmp(b.id())));
    if json {
        let bots: Vec<Shown> = bots.iter().map(Shown::of).collect();
        println!("{}", serde_json::to_string_pretty(&bots)?);
    } else if bots.is_empty() {
        println!("No bots.");
    } else {
        let trust = trust_waiters(mux, &bots);
        print!(
            "{}{}{}",
            table(&bots, &trust),
            self_pauses(&bots),
            trust_notices(&trust)
        );
    }
    Ok(())
}

#[derive(Serialize)]
struct Shown<'a> {
    #[serde(flatten)]
    bot: &'a AnyBot,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    triggers: Vec<TriggerView>,
    #[serde(skip_serializing_if = "<[Rule]>::is_empty")]
    rules: &'a [Rule],
    #[serde(skip_serializing_if = "Option::is_none")]
    rules_not_enforced: Option<String>,
}

impl<'a> Shown<'a> {
    fn of(bot: &'a AnyBot) -> Self {
        let (triggers, rules) = match bot {
            AnyBot::Chat(chat) => (
                bot_trigger::views_or_warn(&chat.bot, chat.updates, now_unix_secs()),
                chat.bot.rules.as_slice(),
            ),
            AnyBot::Foreman(_) => (Vec::new(), [].as_slice()),
        };
        Self {
            bot,
            triggers,
            rules,
            rules_not_enforced: None,
        }
    }
}

fn col_width(header: &str, rows: &[[String; 6]], col: usize) -> usize {
    rows.iter()
        .map(|row| row[col].chars().count())
        .chain([header.chars().count()])
        .max()
        .unwrap_or_default()
}

fn table(bots: &[AnyBot], trust: &[&str]) -> String {
    let headers = ["NAME", "KIND", "STATE", "ID", "REPOSITORIES", "WORKING ON"];
    let rows: Vec<[String; 6]> = bots
        .iter()
        .map(|bot| {
            let waiting =
                matches!(bot, AnyBot::Chat(chat) if trust.contains(&chat.bot.name.as_str()));
            row_fields(bot, waiting)
        })
        .collect();
    let widths: Vec<usize> = headers
        .iter()
        .enumerate()
        .map(|(col, header)| col_width(header, &rows, col))
        .collect();
    let format_row = |fields: &[&str]| {
        format!(
            "{:w0$}  {:w1$}  {:w2$}  {:w3$}  {:w4$}  {}\n",
            fields[0],
            fields[1],
            fields[2],
            fields[3],
            fields[4],
            fields[5],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
        )
    };
    let mut out = format_row(&headers);
    out.extend(rows.iter().map(|row| {
        let refs = [
            row[0].as_str(),
            row[1].as_str(),
            row[2].as_str(),
            row[3].as_str(),
            row[4].as_str(),
            row[5].as_str(),
        ];
        format_row(&refs)
    }));
    out
}

fn self_pauses(bots: &[AnyBot]) -> String {
    bots.iter()
        .filter_map(|bot| match bot {
            AnyBot::Chat(ChatBot { bot, .. }) => Some((&bot.name, bot.pause_reason.as_ref()?)),
            AnyBot::Foreman(_) => None,
        })
        .map(|(name, reason)| {
            format!("'{name}' paused itself: {reason}. Resume it: workmux bot resume {name}\n")
        })
        .collect()
}

fn trust_waiters<'a>(mux: &dyn Multiplexer, bots: &'a [AnyBot]) -> Vec<&'a str> {
    bots.iter()
        .filter_map(|bot| match bot {
            AnyBot::Chat(ChatBot {
                bot,
                chat: ChatStatus::Running { pane_id, .. },
                ..
            }) if dialog::has_trust_prompt(mux, pane_id) => Some(bot.name.as_str()),
            _ => None,
        })
        .collect()
}

fn trust_notices(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| {
            format!(
                "'{name}' waits for you to answer the folder-trust question. Open its chat: workmux bot chat {name}\n"
            )
        })
        .collect()
}

fn row_fields(bot: &AnyBot, waiting_for_trust: bool) -> [String; 6] {
    match bot {
        AnyBot::Chat(ChatBot {
            bot, chat, work, ..
        }) => [
            bot.name.clone(),
            "chat".to_string(),
            if waiting_for_trust {
                "waiting for trust question".to_string()
            } else {
                chat.to_string()
            },
            bot.id.clone(),
            repo_list(&bot.repos),
            bot_work_list(work.as_deref()),
        ],
        AnyBot::Foreman(bot) => [
            bot.name.clone(),
            "foreman".to_string(),
            bot.state.to_string(),
            bot.id.clone(),
            repo_list(&bot.repos),
            work_list(&bot.work),
        ],
    }
}

pub(crate) fn repo_list(repos: &[PathBuf]) -> String {
    let repos: Vec<String> = repos
        .iter()
        .map(|repo| repo.display().to_string())
        .collect();
    repos.join(", ")
}

fn work_list(work: &[Work]) -> String {
    if work.is_empty() {
        return "-".to_string();
    }
    work.iter()
        .map(|entry| match entry.status {
            WorkStatus::Alive => entry.item.clone(),
            WorkStatus::Gone => format!("{} (gone)", entry.item),
            WorkStatus::Unknown => format!("{} (can't tell)", entry.item),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn bot_work_list(work: Option<&[BotWork]>) -> String {
    let Some(work) = work else {
        return "can't tell".to_string();
    };
    if work.is_empty() {
        return "-".to_string();
    }
    work.iter()
        .map(|entry| {
            let state = entry.state.map_or("state unknown", AgentStatus::name);
            let issue = entry
                .issue
                .as_ref()
                .map_or_else(|| "no issue".to_string(), IssueRef::to_string);
            let through = if entry.through_orchestrator {
                ", through its orchestrator"
            } else {
                ""
            };
            format!(
                "{} ({}, {state}, {issue}{through})",
                entry.window,
                entry.kind.as_str()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn describe_any(bot: &AnyBot, waiting_for_trust: bool) -> String {
    match bot {
        AnyBot::Chat(bot) => describe(bot, waiting_for_trust),
        AnyBot::Foreman(bot) => describe_foreman(bot),
    }
}

fn paused(bot: &Bot) -> String {
    match &bot.pause_reason {
        Some(reason) => format!("yes, by itself: {reason}"),
        None => yes_no(bot.paused).to_string(),
    }
}

fn updates_state(updates: Option<bool>, name: &str) -> String {
    match updates {
        Some(true) => "on".to_string(),
        Some(false) => format!("off, run 'workmux bot chat {name}' to start them"),
        None => "can't tell".to_string(),
    }
}

fn describe(
    ChatBot {
        bot,
        chat,
        work,
        updates,
    }: &ChatBot,
    waiting_for_trust: bool,
) -> String {
    let chat_line = if waiting_for_trust {
        format!(
            "waiting for you to answer the folder-trust question; open its chat: workmux bot chat {}",
            bot.name
        )
    } else {
        chat.to_string()
    };
    let memory_line = bot_memory::describe_line(bot)
        .map(|line| format!("{line}\n"))
        .unwrap_or_default();
    format!(
        "Name: {}\nId: {}\nChat: {chat_line}\nRepositories: {}\nLimit: {} running at once\n\
         Ask first: {}\nPaused: {}\nUpdates: {}\nWorking on: {}\nJob file: {}\n{memory_line}\n{}\n{}",
        bot.name,
        bot.id,
        repo_list(&bot.repos),
        bot.limit,
        yes_no(bot.ask_first),
        paused(bot),
        updates_state(*updates, &bot.name),
        bot_work_list(work.as_deref()),
        bot.job_file.display(),
        bot.job.trim_end(),
        bot_trigger::section(bot, *updates)
    )
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn describe_foreman(bot: &ForemanBot) -> String {
    let parked = if bot.parked.is_empty() {
        "-".to_string()
    } else {
        bot.parked.join(", ")
    };
    let mut lines = vec![
        format!("Name: {}", bot.name),
        "Kind: foreman".to_string(),
        format!("Id: {}", bot.id),
        format!("State: {}", bot.state),
        format!("Repositories: {}", repo_list(&bot.repos)),
        format!("Cycle: {}", bot.cycle),
        format!("Working on: {}", work_list(&bot.work)),
        format!("Parked: {parked}"),
    ];
    if let Some(decision) = &bot.last_decision {
        lines.push(format!(
            "Last decision: {} cycle {} {} {}",
            decision.time, decision.cycle, decision.action, decision.reason
        ));
    }
    lines.push(String::new());
    lines.push(bot.job.trim_end().to_string());
    format!("{}\n", lines.join("\n"))
}

fn remove(
    mux: &dyn Multiplexer,
    store: &BotStore,
    foremen: Vec<ForemanBot>,
    key: &str,
    force: bool,
    ask_in_terminal: Option<impl FnOnce() -> Result<bool>>,
) -> Result<()> {
    let id = match bots::pick(store, foremen, key)? {
        Pick::Chat(id) => id,
        Pick::Foreman(_) => {
            bail!("'{key}' is a foreman; manage it with `workmux foreman`")
        }
    };
    let dir = store.dir(&id);
    println!(
        "Removing bot '{key}' stops its chat if one is running, and deletes {} with its job, \
         memory, settings and every other file in it. Its repositories are not touched, and work it \
         started keeps running.",
        dir.display()
    );
    if !force {
        let Some(ask) = ask_in_terminal else {
            bail!("No terminal to ask in; pass --force to delete the bot");
        };
        if !ask()? {
            println!("Nothing deleted.");
            return Ok(());
        }
    }
    bot_chat::stop_and(mux, store, &id, || store.remove(&id))?;
    println!("Deleted bot '{key}'.");
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::bot_start::{BotOwner, Link};
    use crate::command::foreman_state::ForemanState;
    use crate::command::foreman_store::{ConfigSnapshot, Record, SCHEMA_VERSION, State, Store};
    use crate::state::AgentState;
    use crate::test_support::init_repo;
    use crate::workflow::create::tests::TestMux;

    pub(crate) fn store_with_bot() -> (tempfile::TempDir, BotStore, Bot) {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let store = BotStore::new(temp.path());
        let repos = [repo.to_str().unwrap().to_string()];
        let bot = store
            .create("triage", "Keep it green", &repos, StartRules::default())
            .unwrap();
        (temp, store, bot)
    }

    pub(crate) fn write_foreman(
        state_dir: &std::path::Path,
        repo: &std::path::Path,
        loop_id: &str,
        state: State,
    ) -> Store {
        let store = Store::for_repo(state_dir, repo);
        std::fs::create_dir_all(store.dir()).unwrap();
        let record = Record {
            v: SCHEMA_VERSION,
            loop_id: loop_id.to_string(),
            repo: repo.to_path_buf(),
            objective: "Keep the queue moving".to_string(),
            config: ConfigSnapshot {
                cycle_interval_secs: 600,
                boundary_poll_secs: 1,
                max_orchestrators: Some(2),
            },
            cycle: 2,
            state,
            paused_at: None,
            started_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:05:00Z".to_string(),
            last_decision: None,
            window: None,
            policy_state: Default::default(),
            attempts: Default::default(),
            parked: vec!["o/r#4".to_string()],
            in_flight: Vec::new(),
            breaker: Default::default(),
            paused_until: None,
            logged_window_opening: None,
            policy_errors: 0,
        };
        store.save(&record).unwrap();
        store
    }

    fn answer(yes: bool) -> Option<impl FnOnce() -> Result<bool>> {
        Some(move || Ok(yes))
    }

    fn empty_windows() -> Windows<'static> {
        Windows::fake(Some(HashMap::new()), |_| None)
    }

    #[test]
    fn without_a_terminal_removal_needs_force() {
        let (_temp, store, bot) = store_with_bot();
        let no_terminal = None::<fn() -> Result<bool>>;

        let error = remove(
            &TestMux::default(),
            &store,
            Vec::new(),
            "triage",
            false,
            no_terminal,
        )
        .unwrap_err();
        assert!(error.to_string().contains("--force"));
        assert!(bot.dir.exists());

        remove(
            &TestMux::default(),
            &store,
            Vec::new(),
            "triage",
            true,
            no_terminal,
        )
        .unwrap();
        assert!(!bot.dir.exists());
    }

    #[test]
    fn removal_follows_the_answer() {
        let (_temp, store, bot) = store_with_bot();

        remove(
            &TestMux::default(),
            &store,
            Vec::new(),
            "triage",
            false,
            answer(false),
        )
        .unwrap();
        assert!(bot.dir.exists());

        remove(
            &TestMux::default(),
            &store,
            Vec::new(),
            "triage",
            false,
            answer(true),
        )
        .unwrap();
        assert!(!bot.dir.exists());
    }

    #[test]
    fn a_damaged_bot_can_be_removed_by_id() {
        let (_temp, store, bot) = store_with_bot();
        std::fs::write(bot.dir.join("bot.json"), "{").unwrap();

        remove(
            &TestMux::default(),
            &store,
            Vec::new(),
            &bot.id,
            true,
            answer(true),
        )
        .unwrap();

        assert!(!bot.dir.exists());
    }

    #[test]
    fn show_and_list_name_the_bot_and_its_repositories() {
        let (_temp, _store, bot) = store_with_bot();
        let repo = bot.repos[0].display().to_string();
        let chat = ChatBot {
            bot,
            chat: ChatStatus::NotRunning,
            work: Some(Vec::new()),
            updates: Some(true),
        };

        let rendered = table(&[AnyBot::Chat(chat.clone())], &[]);
        assert!(rendered.contains("NAME"));
        assert!(rendered.contains("KIND"));
        assert!(rendered.contains("STATE"));
        assert!(rendered.contains("WORKING ON"));
        assert!(rendered.contains("chat"));
        assert!(rendered.contains(&repo));
        let text = describe(&chat, false);
        assert!(text.contains("Name: triage"));
        assert!(text.contains(&repo));
        assert!(text.contains("Keep it green"));
        assert!(text.contains("Updates: on\n"));
    }

    #[test]
    fn show_and_list_say_why_a_bot_paused_itself_and_that_updates_are_off() {
        let (_temp, store, bot) = store_with_bot();
        store.pause_because(&bot.id, "it went in circles").unwrap();
        let chat = ChatBot {
            bot: store.load(&bot.id).unwrap(),
            chat: ChatStatus::NotRunning,
            work: Some(Vec::new()),
            updates: Some(false),
        };

        let text = describe(&chat, false);
        assert!(text.contains("Paused: yes, by itself: it went in circles\n"));
        assert!(text.contains("Updates: off, run 'workmux bot chat triage' to start them\n"));
        assert_eq!(
            self_pauses(&[AnyBot::Chat(chat)]),
            "'triage' paused itself: it went in circles. Resume it: workmux bot resume triage\n"
        );
    }

    #[test]
    fn show_and_list_say_when_a_bot_waits_for_the_trust_question() {
        let (_temp, _store, bot) = store_with_bot();
        let chat = ChatBot {
            bot,
            chat: ChatStatus::Running {
                pane_id: "%chat".into(),
                old: Vec::new(),
            },
            work: Some(Vec::new()),
            updates: Some(true),
        };
        let trust = "──────\nDo you trust this folder?\n> Yes, I trust this folder\n  No, exit\n\nesc to cancel\n";
        let mux = crate::workflow::create::tests::TestMux::default();
        *mux.screen.lock().unwrap() = Some(trust.to_string());

        let bots = [AnyBot::Chat(chat.clone())];
        let waiting = trust_waiters(&mux, &bots);
        assert_eq!(waiting, ["triage"]);
        let rendered = table(&bots, &waiting);
        assert!(rendered.contains("waiting for trust question"));
        assert!(trust_notices(&waiting).contains("workmux bot chat triage"));
        let text = describe(&chat, true);
        assert!(text.contains("folder-trust question"));
        assert!(text.contains("workmux bot chat triage"));

        *mux.screen.lock().unwrap() = Some("reply\n────────\n❯\u{a0}\n────────\n".to_string());
        assert!(trust_waiters(&mux, &bots).is_empty());
    }

    #[test]
    fn table_and_show_render_both_kinds_and_work_statuses() {
        let (_temp, _store, chat) = store_with_bot();
        let foreman = ForemanBot {
            id: "loop-123".into(),
            name: "alpha".into(),
            job: "Keep moving".into(),
            repos: [PathBuf::from("/repo/alpha")],
            dir: PathBuf::from("/state/foreman/alpha-0123456789ab"),
            state: ForemanState::Running,
            cycle: 5,
            work: vec![
                Work {
                    item: "o/r#1".into(),
                    window: "w1".into(),
                    pane_id: "%1".into(),
                    status: WorkStatus::Alive,
                },
                Work {
                    item: "o/r#2".into(),
                    window: "w2".into(),
                    pane_id: "%2".into(),
                    status: WorkStatus::Gone,
                },
                Work {
                    item: "o/r#3".into(),
                    window: "".into(),
                    pane_id: "%3".into(),
                    status: WorkStatus::Unknown,
                },
            ],
            parked: vec!["o/r#9".into()],
            last_decision: None,
        };
        let rendered = table(
            &[
                AnyBot::Foreman(foreman.clone()),
                AnyBot::Chat(ChatBot {
                    bot: chat,
                    chat: ChatStatus::NotRunning,
                    work: Some(Vec::new()),
                    updates: Some(true),
                }),
            ],
            &[],
        );
        assert!(rendered.contains("foreman"));
        assert!(rendered.contains("running"));
        assert!(rendered.contains("o/r#1, o/r#2 (gone), o/r#3 (can't tell)"));

        let shown = describe_foreman(&foreman);
        assert!(shown.contains("Kind: foreman"));
        assert!(shown.contains("State: running"));
        assert!(shown.contains("Cycle: 5"));
        assert!(shown.contains("Parked: o/r#9"));
        assert!(shown.contains("Keep moving"));
    }

    #[test]
    fn show_lists_the_work_of_the_bot_with_its_state() {
        let (temp, store, bot) = store_with_bot();
        let agents = StateStore::with_path(temp.path().join("agent-state")).unwrap();
        let mux = TestMux::default();
        let mark = |pane_id: &str, bot_id: &str, link, work_id: &str, issue: Option<&str>| {
            let owner = BotOwner {
                bot_id: bot_id.to_string(),
                link,
                work_id: work_id.to_string(),
                issue: issue.map(|raw| raw.parse().unwrap()),
                from_person: false,
            };
            mux.set_window_bot_owner(pane_id, &owner).unwrap();
        };
        mark("%1", &bot.id, Link::Direct, "a1", Some("acme/app#12"));
        mark("%2", &bot.id, Link::Direct, "a1", Some("acme/app#12"));
        mark("%3", &bot.id, Link::Direct, "a2", None);
        mark("%4", &bot.id, Link::Orchestrator, "a3", Some("acme/app#12"));
        mark("%5", "0123456789ab", Link::Direct, "a4", None);
        mux.set_window_orchestrator_id("%3", "orch-1").unwrap();
        let working: AgentState = serde_json::from_value(serde_json::json!({
            "pane_key": {"backend": "tmux", "instance": mux.instance_id(), "pane_id": "%2"},
            "workdir": "/repo", "status": "working", "status_ts": 1, "pane_title": null,
            "pane_pid": 1, "command": "claude", "updated_ts": 1, "boot_id": "boot"
        }))
        .unwrap();
        agents.upsert_agent(&working).unwrap();

        let shown = |mux: &TestMux| {
            let selected = load_selected(mux, &agents, &store, Vec::new(), "triage").unwrap();
            let waiting = !trust_waiters(mux, std::slice::from_ref(&selected)).is_empty();
            describe_any(&selected, waiting)
        };
        assert!(shown(&mux).contains(
            "Working on: window-%2 (worker, working, acme/app#12), window-%3 (orchestrator, state unknown, no issue), \
             window-%4 (worker, state unknown, acme/app#12, through its orchestrator)\n"
        ));

        mux.fail_bot_query.store(true, Ordering::SeqCst);
        assert!(shown(&mux).contains("Working on: can't tell\n"));
    }

    #[test]
    fn bot_and_foreman_controls_agree_on_state_and_errors() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("alpha");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let foreman_store = write_foreman(temp.path(), &repo, "loop-ctl", State::Running);
        let _loop = foreman_store.lock_loop().unwrap();
        let store = BotStore::new(temp.path());

        let found = bots::foremen(temp.path(), &empty_windows()).unwrap();
        let Pick::Foreman(picked) = bots::pick(&store, found.bots.clone(), "alpha").unwrap() else {
            panic!("alpha is a foreman");
        };
        assert_eq!(
            picked.store().dir(),
            Store::for_repo(temp.path(), &repo).dir()
        );
        assert_eq!(picked.repo(), repo.as_path());

        assert_eq!(
            control(&store, found.bots.clone(), "alpha", Control::Pause).unwrap(),
            "foreman paused"
        );
        assert!(
            foreman::status(&foreman_store, &repo)
                .unwrap()
                .contains("foreman: paused")
        );
        assert_eq!(
            control(&store, found.bots.clone(), "alpha", Control::Pause)
                .unwrap_err()
                .to_string(),
            foreman::pause(&foreman_store).unwrap_err().to_string()
        );

        assert_eq!(foreman::resume(&foreman_store).unwrap(), "foreman resumed");
        let after_resume = bots::foremen(temp.path(), &empty_windows()).unwrap();
        assert_eq!(after_resume.bots[0].state, ForemanState::Running);

        assert_eq!(foreman::pause(&foreman_store).unwrap(), "foreman paused");
        assert_eq!(
            control(&store, after_resume.bots.clone(), "alpha", Control::Resume).unwrap(),
            "foreman resumed"
        );
        let after_bot_resume = bots::foremen(temp.path(), &empty_windows()).unwrap();
        assert_eq!(after_bot_resume.bots[0].state, ForemanState::Running);
        assert_eq!(
            control(
                &store,
                after_bot_resume.bots.clone(),
                "alpha",
                Control::Resume
            )
            .unwrap_err()
            .to_string(),
            foreman::resume(&foreman_store).unwrap_err().to_string()
        );

        drop(_loop);
        assert_eq!(
            control(&store, after_resume.bots.clone(), "alpha", Control::Stop).unwrap(),
            "foreman stopped"
        );
        assert!(
            foreman::status(&foreman_store, &repo)
                .unwrap()
                .contains("foreman: stopped")
        );
        let after_stop = bots::foremen(temp.path(), &empty_windows()).unwrap();
        assert_eq!(after_stop.bots[0].state, ForemanState::Stopped);
        assert_eq!(
            control(&store, after_stop.bots, "alpha", Control::Stop)
                .unwrap_err()
                .to_string(),
            foreman::stop_repo(&foreman_store, &repo)
                .unwrap_err()
                .to_string()
        );
    }

    #[test]
    fn removing_a_bot_stops_only_its_own_chat() {
        let (_temp, store, bot) = store_with_bot();
        let mux = TestMux::default();
        mux.set_pane_bot_chat("%1", &bot.id, None).unwrap();
        mux.set_pane_bot_chat("%2", "0123456789ab", None).unwrap();
        mux.set_pane_chat("%3", None).unwrap();

        remove(&mux, &store, Vec::new(), "triage", true, answer(true)).unwrap();

        assert_eq!(*mux.killed_panes.lock().unwrap(), ["%1"]);
        assert!(!bot.dir.exists());
    }

    #[test]
    fn a_foreman_bot_has_no_chat() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("alpha");
        std::fs::create_dir_all(&repo).unwrap();
        write_foreman(temp.path(), &repo, "loop-keep", State::Stopped);
        let store = BotStore::new(temp.path());
        let found = bots::foremen(temp.path(), &empty_windows()).unwrap();
        let mux = TestMux::default();

        let error = open_chat(&mux, &store, found.bots, "alpha", false).unwrap_err();

        assert_eq!(
            error.to_string(),
            "'alpha' is a foreman bot: its policy command decides, so it has no chat"
        );
        assert!(mux.opened_windows.lock().unwrap().is_empty());
    }

    #[test]
    fn start_and_stop_refuse_chat_bots() {
        let (_temp, store, _chat) = store_with_bot();
        [Control::Start, Control::Stop]
            .into_iter()
            .for_each(|action| {
                let error = control(&store, Vec::new(), "triage", action).unwrap_err();
                assert_eq!(
                    error.to_string(),
                    "'triage' is a chat bot; start and stop work only on foremen"
                );
            });
    }

    #[test]
    fn pausing_a_chat_bot_changes_only_the_paused_setting() {
        let (_temp, store, bot) = store_with_bot();

        control(&store, Vec::new(), "triage", Control::Pause).unwrap();
        let paused = store.load(&bot.id).unwrap();
        assert!(
            describe(
                &ChatBot {
                    bot: paused.clone(),
                    chat: ChatStatus::NotRunning,
                    work: Some(Vec::new()),
                    updates: Some(true),
                },
                false,
            )
            .contains("Paused: yes")
        );
        assert_eq!(
            paused,
            Bot {
                paused: true,
                ..bot.clone()
            }
        );

        control(&store, Vec::new(), "triage", Control::Resume).unwrap();
        assert_eq!(store.load(&bot.id).unwrap(), bot);
    }

    #[test]
    fn only_a_bot_with_triggers_shows_them() {
        let (_temp, store, bot) = store_with_bot();
        let shown = || {
            let bot = AnyBot::Chat(ChatBot {
                bot: store.load(&bot.id).unwrap(),
                chat: ChatStatus::NotRunning,
                work: Some(Vec::new()),
                updates: Some(true),
            });
            let json = serde_json::to_string(&Shown::of(&bot)).unwrap();
            (describe_any(&bot, false), json, serde_json::to_string(&bot))
        };

        let (text, json, plain) = shown();
        assert!(text.ends_with("\n\nKeep it green\n"), "{text}");
        assert_eq!(json, plain.unwrap());

        store
            .add_trigger(&bot.id, crate::bot_trigger::tests::trigger("t1", 3))
            .unwrap();
        let (text, json, _) = shown();
        assert!(
            text.contains("Keep it green\n\nTriggers:\nWakes today: 0 of 5\n- t1: run-ended"),
            "{text}"
        );
        let json: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json["triggers"][0]["id"], "t1");
        assert_eq!(json["kind"], "chat");
    }

    #[derive(clap::Parser)]
    struct Cli {
        #[command(subcommand)]
        action: BotAction,
    }

    fn parse(args: &[&str]) -> std::result::Result<BotAction, clap::Error> {
        <Cli as clap::Parser>::try_parse_from(["bot"].iter().chain(args)).map(|cli| cli.action)
    }

    #[test]
    fn a_bot_can_look_at_bots_but_not_change_one() {
        let mux = TestMux::default();
        mux.set_pane_bot_chat("%1", "abc123", None).unwrap();
        *mux.current_pane.lock().unwrap() = Some("%1".to_string());
        let check = |args: &[&str]| check_caller(&mux, &parse(args).unwrap());

        [
            &["create", "x", "--job", "j", "--repo", "."][..],
            &["edit", "triage", "--ask-first", "false"],
            &["edit", "triage", "--limit", "9"],
            &["remove", "triage"],
            &["start", "alpha"],
            &["pause", "triage"],
            &["resume", "triage"],
            &["stop", "alpha"],
            &["edit", "triage", "--trigger-wakes-per-day", "9"],
            &["trigger", "add", "triage", "--on", "run-ended", "--do", "x"],
            &["trigger", "pause", "triage", "t1"],
            &["trigger", "resume", "triage", "t1"],
            &["trigger", "remove", "triage", "t1"],
        ]
        .into_iter()
        .for_each(|args| {
            let error = check(args).unwrap_err().to_string();
            assert!(
                error.starts_with("Only a person can change bots"),
                "{args:?}"
            );
        });
        [
            &["list"][..],
            &["show", "triage"],
            &["chat", "triage"],
            &["trigger", "list"],
        ]
        .into_iter()
        .for_each(|args| check(args).unwrap());
    }

    #[test]
    fn start_rules_are_read_from_the_command_line() {
        let create = ["create", "triage", "--job", "j", "--repo", "."];

        assert!(matches!(
            parse(&create),
            Ok(BotAction::Create {
                limit: None,
                ask_first: false,
                ..
            })
        ));
        assert!(matches!(
            parse(&[&create[..], &["--limit", "3", "--ask-first", "true"]].concat()),
            Ok(BotAction::Create { limit: Some(limit), ask_first: true, .. }) if limit.get() == 3
        ));
        assert!(matches!(
            parse(&["edit", "triage", "--ask-first", "false"]),
            Ok(BotAction::Edit {
                limit: None,
                ask_first: Some(false),
                ..
            })
        ));
        assert!(parse(&["edit", "triage", "--limit", "0"]).is_err());
        assert!(parse(&["edit", "triage", "--trigger-wakes-per-day", "0"]).is_err());
    }

    #[test]
    fn edit_remove_and_create_protect_foremen() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("alpha");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let foreman_store = write_foreman(temp.path(), &repo, "loop-keep", State::Stopped);
        let store = BotStore::new(temp.path());
        let found = bots::foremen(temp.path(), &empty_windows()).unwrap();

        let remove_err = remove(
            &TestMux::default(),
            &store,
            found.bots.clone(),
            "alpha",
            true,
            answer(true),
        )
        .unwrap_err();
        assert!(remove_err.to_string().contains("workmux foreman"));
        assert!(foreman_store.dir().join("record.json").exists());

        let edit_err = edit(
            &store,
            found.bots.clone(),
            "alpha",
            Changes {
                name: Some("renamed".into()),
                ..Changes::default()
            },
        )
        .unwrap_err();
        assert!(edit_err.to_string().contains("workmux foreman"));

        let create_err = create(
            &store,
            &found.bots,
            "alpha",
            "Take over",
            &[repo.to_string_lossy().into_owned()],
            StartRules::default(),
        )
        .unwrap_err();
        assert!(create_err.to_string().contains("already in use"));
        assert!(store.list().unwrap().bots.is_empty());
    }

    #[test]
    fn every_wrong_field_is_named_with_the_text_a_save_would_give() {
        let (temp, store, bot) = store_with_bot();
        let missing = temp.path().join("missing").to_string_lossy().into_owned();
        let changes = Changes {
            name: Some(" triage ".into()),
            job: Some("  ".into()),
            repos: Some(vec![missing.clone()]),
            ..Changes::default()
        };

        let errors = field_errors(&store, &[], None, &changes);

        let repo = bot.repos[0].to_string_lossy().into_owned();
        let save = |name: &str, job: &str, repo: &str| {
            let repos = [repo.to_string()];
            let error = create(&store, &[], name, job, &repos, StartRules::default());
            format!("{:#}", error.unwrap_err())
        };
        let expected = vec![
            (BotField::Name, save(" triage ", "j", &repo)),
            (BotField::Job, save("new", "  ", &repo)),
            (BotField::Repos, save("new", "j", &missing)),
        ];
        assert_eq!(errors, expected);
    }

    #[test]
    fn a_bot_keeps_its_own_name_but_not_the_name_of_a_foreman() {
        let (temp, store, bot) = store_with_bot();
        let repo = temp.path().join("alpha");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        write_foreman(temp.path(), &repo, "loop-keep", State::Stopped);
        let foremen = bots::foremen(temp.path(), &empty_windows()).unwrap().bots;
        let named = |name: &str| Changes {
            name: Some(name.to_string()),
            ..Changes::default()
        };

        let own = field_errors(&store, &foremen, Some(&bot.id), &named("triage"));
        let taken = field_errors(&store, &foremen, Some(&bot.id), &named("alpha"));

        assert!(own.is_empty());
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].0, BotField::Name);
        assert!(taken[0].1.contains("in use by a foreman"));
    }
}
