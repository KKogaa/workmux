use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::App;
use super::trigger_job::TriggerJob;
use super::types::AppEvent;
use crate::bot_start::{Kind as WorkKind, refuse_bots};
use crate::bot_store::{Bot, BotStore, Changes, StartRules};
use crate::command::bot::{self, BotField};
use crate::command::bot_chat::{self, ChatStatus};
use crate::command::bots::{self as bot_list, AnyBot, BotWork, ChatBot, Windows};
use crate::command::dashboard::bots::{BotNode, NodeId};
use crate::command::dashboard::foreman_panel::{
    ForemanJob, ForemanPerform, ForemanTarget, perform,
};
use crate::command::dashboard::text_field::TextField;
use crate::command::foreman_store::Store;
use crate::config::{Config, ReposConfig, project_codemaxxing_cached};
use crate::multiplexer::{CreateWindowParams, Multiplexer};
use crate::repos::{self, KnownRepo};
use crate::shell::shell_quote;
use crate::state::StateStore;

pub const REPO_ROWS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotKind {
    Chat,
    Foreman,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormField {
    Kind,
    Name,
    Job,
    Repos,
    AtOnce,
    Start,
    Goal,
}

pub enum FormMode {
    New,
    Edit {
        original: Box<Bot>,
        chat_running: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRow {
    pub name: String,
    pub path: PathBuf,
    pub codemaxxing: bool,
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoList {
    Loading,
    Ready,
    Failed(String),
}

#[derive(Default)]
pub struct RepoPicker {
    pub rows: Vec<RepoRow>,
    pub marked: Vec<PathBuf>,
    pub cursor: usize,
    pub filter: TextField,
    single: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormJob {
    Create {
        name: String,
        job: String,
        repos: Vec<String>,
        at_once: String,
        ask_first: bool,
    },
    Edit {
        id: String,
        name: Option<String>,
        job: Option<String>,
        repos: Option<Vec<String>>,
        at_once: Option<String>,
        ask_first: Option<bool>,
    },
    StartForeman {
        repo: PathBuf,
        goal: String,
    },
    Remove {
        id: String,
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Select {
    Bot(String),
    ForemanOf(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub message: String,
    pub select: Option<Select>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormError {
    Fields(Vec<(FormField, String)>),
    Other(String),
}

impl From<anyhow::Error> for FormError {
    fn from(error: anyhow::Error) -> Self {
        Self::Other(format!("{error:#}"))
    }
}

pub type RunFormJob = fn(&FormJob, &Arc<dyn Multiplexer>) -> Result<Saved, FormError>;
pub type ListRepos = fn(&ReposConfig, &[PathBuf]) -> Result<Vec<RepoRow>, String>;

pub struct BotForm {
    pub mode: FormMode,
    pub kind: BotKind,
    pub focus: FormField,
    pub name: TextField,
    pub job: TextField,
    pub at_once: TextField,
    pub goal: TextField,
    pub repos: RepoPicker,
    pub foreman_repo: RepoPicker,
    pub repo_list: RepoList,
    taken: Vec<PathBuf>,
    pub ask_first: bool,
    pub errors: Vec<(FormField, String)>,
    pub failure: Option<String>,
    pub saving: bool,
    pub job_width: usize,
}

pub enum BotPopup {
    Form(Box<BotForm>),
    ForemanSettings {
        name: String,
    },
    ConfirmRemove {
        id: String,
        name: String,
        kept: String,
    },
    ConfirmRemoveTrigger {
        bot_id: String,
        trigger_id: String,
        event: String,
        projects: String,
        count: String,
    },
}

#[derive(Debug, PartialEq, Eq)]
enum FormAsk {
    Nothing,
    Close,
    Save,
}

#[derive(Debug, PartialEq, Eq)]
enum Submit {
    Refused,
    Unchanged,
    Run(FormJob),
}

impl RepoPicker {
    pub fn is_marked(&self, row: &RepoRow) -> bool {
        self.marked.contains(&row.path)
    }

    pub fn visible(&self) -> Vec<&RepoRow> {
        let needle = self.filter.text().trim().to_lowercase();
        let rows = self.rows.iter();
        rows.filter(|row| {
            row.name.to_lowercase().contains(&needle)
                || row.path.to_string_lossy().to_lowercase().contains(&needle)
        })
        .collect()
    }

    fn move_cursor(&mut self, down: bool) {
        let last = self.visible().len().saturating_sub(1);
        self.cursor = if down {
            (self.cursor + 1).min(last)
        } else {
            self.cursor.saturating_sub(1)
        };
    }

    fn toggle(&mut self) -> bool {
        let Some(path) = self.visible().get(self.cursor).map(|row| row.path.clone()) else {
            return false;
        };
        let was_marked = self.marked.contains(&path);
        self.marked.retain(|marked| *marked != path && !self.single);
        if !was_marked {
            self.marked.push(path);
        }
        true
    }

    fn chosen(&self) -> Vec<PathBuf> {
        if self.rows.is_empty() {
            return self.marked.clone();
        }
        let rows = self.rows.iter().filter(|row| self.is_marked(row));
        rows.map(|row| row.path.clone()).collect()
    }
}

fn as_text(paths: &[PathBuf]) -> Vec<String> {
    let paths = paths.iter();
    paths
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

impl BotForm {
    pub fn new(taken: Vec<PathBuf>) -> Self {
        Self {
            mode: FormMode::New,
            kind: BotKind::Chat,
            focus: FormField::Name,
            name: TextField::default(),
            job: TextField::default(),
            at_once: TextField::new(crate::bot_store::DEFAULT_LIMIT.to_string()),
            goal: TextField::default(),
            repos: RepoPicker::default(),
            foreman_repo: RepoPicker {
                single: true,
                ..RepoPicker::default()
            },
            repo_list: RepoList::Loading,
            taken,
            ask_first: false,
            errors: Vec::new(),
            failure: None,
            saving: false,
            job_width: 1,
        }
    }

    pub fn edit(original: Bot, chat_running: bool) -> Self {
        Self {
            name: TextField::new(&original.name),
            job: TextField::new(&original.job),
            at_once: TextField::new(original.limit.to_string()),
            repos: RepoPicker {
                marked: original.repos.clone(),
                ..RepoPicker::default()
            },
            ask_first: original.ask_first,
            mode: FormMode::Edit {
                original: Box::new(original),
                chat_running,
            },
            ..Self::new(Vec::new())
        }
    }

    fn own_repos(&self) -> &[PathBuf] {
        match &self.mode {
            FormMode::New => &[],
            FormMode::Edit { original, .. } => &original.repos,
        }
    }

    fn show_repos(&mut self, listed: Result<Vec<RepoRow>, String>) {
        let rows = match listed {
            Ok(rows) => rows,
            Err(reason) => {
                self.repo_list = RepoList::Failed(reason);
                return;
            }
        };
        let free = rows.iter().filter(|row| !self.taken.contains(&row.path));
        self.foreman_repo.rows = free.cloned().collect();
        self.repos.rows = rows;
        self.repo_list = RepoList::Ready;
    }

    pub fn fields(&self) -> &'static [FormField] {
        use FormField::*;
        match (&self.mode, self.kind) {
            (FormMode::Edit { .. }, _) => &[Name, Job, Repos, AtOnce, Start],
            (FormMode::New, BotKind::Chat) => &[Kind, Name, Job, Repos, AtOnce, Start],
            (FormMode::New, BotKind::Foreman) => &[Kind, Repos, Goal],
        }
    }

    pub fn picker(&self) -> &RepoPicker {
        match self.kind {
            BotKind::Chat => &self.repos,
            BotKind::Foreman => &self.foreman_repo,
        }
    }

    fn picker_mut(&mut self) -> &mut RepoPicker {
        match self.kind {
            BotKind::Chat => &mut self.repos,
            BotKind::Foreman => &mut self.foreman_repo,
        }
    }

    pub fn error(&self, field: FormField) -> Option<&str> {
        let mut errors = self.errors.iter();
        let (_, text) = errors.find(|(wrong, _)| *wrong == field)?;
        Some(text)
    }

    fn move_focus(&mut self, back: bool) {
        let fields = self.fields();
        let at = fields.iter().position(|field| *field == self.focus);
        let step = if back { fields.len() - 1 } else { 1 };
        self.focus = fields[(at.unwrap_or(0) + step) % fields.len()];
    }

    fn text_field(&mut self) -> Option<&mut TextField> {
        match self.focus {
            FormField::Name => Some(&mut self.name),
            FormField::Job => Some(&mut self.job),
            FormField::AtOnce => Some(&mut self.at_once),
            FormField::Goal => Some(&mut self.goal),
            FormField::Repos => Some(&mut self.picker_mut().filter),
            FormField::Kind | FormField::Start => None,
        }
    }

    fn changed(&mut self) {
        let focus = self.focus;
        self.errors.retain(|(field, _)| *field != focus);
        self.failure = None;
    }

    fn typed(&mut self) {
        if self.focus == FormField::Repos {
            self.picker_mut().cursor = 0;
        } else {
            self.changed();
        }
    }

    fn key(&mut self, key: KeyEvent) -> FormAsk {
        if self.saving {
            return FormAsk::Nothing;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            let is_save = key.code == KeyCode::Char('s');
            return if is_save {
                FormAsk::Save
            } else {
                FormAsk::Nothing
            };
        }
        match key.code {
            KeyCode::Esc => return FormAsk::Close,
            KeyCode::Tab => self.move_focus(false),
            KeyCode::BackTab => self.move_focus(true),
            KeyCode::Enter if self.focus != FormField::Job => self.move_focus(false),
            KeyCode::Enter => self.type_text("\n"),
            KeyCode::Up => self.move_inside(false),
            KeyCode::Down => self.move_inside(true),
            KeyCode::Char(' ') => self.space(),
            code => self.type_key(code),
        }
        FormAsk::Nothing
    }

    fn type_key(&mut self, code: KeyCode) {
        let refused = self.focus == FormField::AtOnce
            && matches!(code, KeyCode::Char(ch) if !ch.is_ascii_digit());
        if refused {
            return;
        }
        if self.text_field().is_some_and(|field| field.edit(code)) {
            self.typed();
        }
    }

    fn type_text(&mut self, text: &str) {
        if let Some(field) = self.text_field() {
            field.insert(text);
            self.typed();
        }
    }

    fn space(&mut self) {
        match self.focus {
            FormField::Repos => {
                if self.picker_mut().toggle() {
                    self.changed();
                }
            }
            FormField::Kind => self.choose_kind(self.kind == BotKind::Chat),
            FormField::Start => self.ask_first = !self.ask_first,
            _ => self.type_key(KeyCode::Char(' ')),
        }
    }

    fn move_inside(&mut self, down: bool) {
        match self.focus {
            FormField::Kind => self.choose_kind(down),
            FormField::Start => self.ask_first = down,
            FormField::Repos => self.picker_mut().move_cursor(down),
            FormField::Job => self.job.move_row(self.job_width, down),
            FormField::Name | FormField::AtOnce | FormField::Goal => {}
        }
    }

    fn choose_kind(&mut self, foreman: bool) {
        let kind = if foreman {
            BotKind::Foreman
        } else {
            BotKind::Chat
        };
        if kind != self.kind {
            self.kind = kind;
            self.errors.clear();
            self.failure = None;
        }
    }

    fn paste(&mut self, text: &str) {
        if self.saving {
            return;
        }
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = text.replace('\t', "    ");
        let clean = match self.focus {
            FormField::Job => text,
            FormField::AtOnce => text.chars().filter(char::is_ascii_digit).collect(),
            _ => text.trim_end_matches('\n').replace('\n', " "),
        };
        self.type_text(&clean);
    }

    fn submit(&mut self) -> Submit {
        self.errors.clear();
        self.failure = None;
        if self.kind == BotKind::Foreman {
            return self.start_foreman();
        }
        let at_once = self.at_once.text().trim().to_string();
        let FormMode::Edit { original, .. } = &self.mode else {
            return Submit::Run(FormJob::Create {
                name: self.name.text().to_string(),
                job: self.job.text().to_string(),
                repos: as_text(&self.repos.chosen()),
                at_once,
                ask_first: self.ask_first,
            });
        };
        let (name, job) = (self.name.text(), self.job.text());
        let repos = self.repos.chosen();
        let name = (name.trim() != original.name).then(|| name.to_string());
        let job = (job != original.job).then(|| job.to_string());
        let repos = (repos != original.repos).then(|| as_text(&repos));
        let at_once = (at_once != original.limit.to_string()).then_some(at_once);
        let ask_first = (self.ask_first != original.ask_first).then_some(self.ask_first);
        let is_unchanged = name.is_none()
            && job.is_none()
            && repos.is_none()
            && at_once.is_none()
            && ask_first.is_none();
        if is_unchanged {
            return Submit::Unchanged;
        }
        Submit::Run(FormJob::Edit {
            id: original.id.clone(),
            name,
            job,
            repos,
            at_once,
            ask_first,
        })
    }

    fn start_foreman(&mut self) -> Submit {
        let goal = self.goal.text().trim().to_string();
        let repo = self.foreman_repo.chosen().pop();
        let mut errors = Vec::new();
        if repo.is_none() {
            errors.push((FormField::Repos, "Choose a repository".to_string()));
        }
        if goal.is_empty() {
            errors.push((FormField::Goal, "The goal is empty".to_string()));
        }
        match repo {
            Some(repo) if errors.is_empty() => Submit::Run(FormJob::StartForeman { repo, goal }),
            _ => {
                self.fail(FormError::Fields(errors));
                Submit::Refused
            }
        }
    }

    fn fail(&mut self, error: FormError) {
        self.saving = false;
        match error {
            FormError::Fields(errors) => {
                if let Some((field, _)) = errors.first() {
                    self.focus = *field;
                }
                self.errors = errors;
            }
            FormError::Other(reason) => self.failure = Some(reason),
        }
    }
}

pub fn list_repos(config: &ReposConfig, always: &[PathBuf]) -> Result<Vec<RepoRow>, String> {
    let known = crate::xdg::state_dir()
        .and_then(|state_dir| repos::list_known(&state_dir, config, false))
        .map_err(|error| format!("{error:#}"))?;
    let global = Config::load_global()
        .inspect_err(|error| tracing::warn!(%error, "could not read the global config"))
        .unwrap_or_default();
    let overrides = StateStore::open_read_only()
        .and_then(|store| store.codemaxxing_overrides())
        .inspect_err(|error| tracing::warn!(%error, "could not read the codemaxxing switches"))
        .unwrap_or_default();
    let codemaxxing = |path: &Path| {
        global.as_ref().is_some_and(Config::is_codemaxxing)
            || project_codemaxxing_cached(global.as_ref(), &overrides, path, None)
    };
    Ok(repo_rows(known, always, codemaxxing))
}

fn repo_rows(
    known: Vec<KnownRepo>,
    always: &[PathBuf],
    codemaxxing: impl Fn(&Path) -> bool,
) -> Vec<RepoRow> {
    let first = always.iter().map(|path| {
        let known = known.iter().find(|repo| repo.path == *path);
        let name = known.map_or_else(|| super::repo_display_name(path), |repo| repo.name.clone());
        (name, path.clone())
    });
    let rest = known.iter().filter(|repo| !always.contains(&repo.path));
    let rest = rest.map(|repo| (repo.name.clone(), repo.path.clone()));
    first
        .chain(rest)
        .map(|(name, path)| RepoRow {
            name,
            codemaxxing: codemaxxing(&path),
            missing: !path.exists(),
            path,
        })
        .collect()
}

pub fn run_form_job(job: &FormJob, mux: &Arc<dyn Multiplexer>) -> Result<Saved, FormError> {
    let state_dir = crate::xdg::state_dir()?;
    run_in(&state_dir, job, mux, perform)
}

fn run_in(
    state_dir: &Path,
    job: &FormJob,
    mux: &Arc<dyn Multiplexer>,
    start: ForemanPerform,
) -> Result<Saved, FormError> {
    refuse_bots(mux.as_ref(), "change bots")?;
    let store = BotStore::new(state_dir);
    let foremen =
        || anyhow::Ok(bot_list::foremen(state_dir, &Windows::from_mux(mux.clone()))?.bots);
    match job {
        FormJob::Create {
            name,
            job,
            repos,
            at_once,
            ask_first,
        } => {
            let foremen = foremen()?;
            let changes = Changes {
                name: Some(name.clone()),
                job: Some(job.clone()),
                repos: Some(repos.clone()),
                limit: at_once.parse().ok(),
                ask_first: Some(*ask_first),
                trigger_wakes_per_day: None,
                memory_limit: None,
            };
            check(&store, &foremen, None, &changes, Some(at_once))?;
            let rules = StartRules {
                limit: changes.limit,
                ask_first: *ask_first,
            };
            let bot = bot::create(&store, &foremen, name, job, repos, rules)?;
            Ok(Saved {
                message: format!("Created bot '{}'", bot.name),
                select: Some(Select::Bot(bot.id)),
            })
        }
        FormJob::Edit {
            id,
            name,
            job,
            repos,
            at_once,
            ask_first,
        } => {
            let foremen = foremen()?;
            let changes = Changes {
                name: name.clone(),
                job: job.clone(),
                repos: repos.clone(),
                limit: at_once.as_deref().and_then(|text| text.parse().ok()),
                ask_first: *ask_first,
                trigger_wakes_per_day: None,
                memory_limit: None,
            };
            check(&store, &foremen, Some(id), &changes, at_once.as_deref())?;
            let bot = bot::edit(&store, foremen, id, changes)?;
            let updated = format!("Updated bot '{}'", bot.name);
            let notice = bot::old_details_notice(mux.as_ref(), &bot);
            Ok(Saved {
                message: notice.map_or(updated.clone(), |notice| format!("{updated}. {notice}")),
                select: None,
            })
        }
        FormJob::StartForeman { repo, goal } => {
            let store = Store::for_repo(state_dir, repo);
            if store.load()?.is_some() {
                let reason = "This repository already has a foreman bot".to_string();
                return Err(FormError::Fields(vec![(FormField::Repos, reason)]));
            }
            let target = ForemanTarget {
                name: super::repo_display_name(repo),
                repo: repo.clone(),
                store,
            };
            let objective = Some(goal.clone());
            Ok(Saved {
                message: start(&ForemanJob::Start { objective }, &target)?,
                select: Some(Select::ForemanOf(repo.clone())),
            })
        }
        FormJob::Remove { id, name } => {
            bot_chat::stop_and(mux.as_ref(), &store, id, || store.remove(id))?;
            Ok(Saved {
                message: format!("Removed bot '{name}'"),
                select: None,
            })
        }
    }
}

fn check(
    store: &BotStore,
    foremen: &[bot_list::ForemanBot],
    own_id: Option<&str>,
    changes: &Changes,
    at_once: Option<&str>,
) -> Result<(), FormError> {
    let wrong = bot::field_errors(store, foremen, own_id, changes).into_iter();
    let wrong = wrong.map(|(field, reason)| {
        let field = match field {
            BotField::Name => FormField::Name,
            BotField::Job => FormField::Job,
            BotField::Repos => FormField::Repos,
        };
        (field, reason)
    });
    let is_wrong = at_once.is_some_and(|text| text.parse::<NonZeroUsize>().is_err());
    let at_once = is_wrong.then(|| {
        let reason = "Enter a whole number, 1 or more".to_string();
        (FormField::AtOnce, reason)
    });
    let errors: Vec<_> = wrong.chain(at_once).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(FormError::Fields(errors))
    }
}

fn kept_text(work: Option<&[BotWork]>) -> String {
    let history = "the conversation stays in the agent's own history";
    let Some(work) = work else {
        return format!("Kept: any agents it started go on without a bot, and {history}.");
    };
    let count = |kind| {
        let running = work.iter().filter(|work| work.runs);
        running.filter(|work| work.kind == kind).count()
    };
    let (orchestrators, workers) = (count(WorkKind::Orchestrator), count(WorkKind::Worker));
    let Some(agents) = super::bots::agents_phrase(orchestrators, workers) else {
        return format!("Kept: {history}.");
    };
    let go = if orchestrators + workers == 1 {
        "goes"
    } else {
        "go"
    };
    format!("Kept: its {agents} {go} on without a bot, and {history}.")
}

impl App {
    pub(super) fn say(&mut self, message: impl Into<String>) {
        self.status_message = Some((message.into(), Instant::now()));
    }

    fn open_form(&mut self, form: BotForm) {
        let own = form.own_repos().to_vec();
        self.bots.popup = Some(BotPopup::Form(Box::new(form)));
        let list = self.bots.list_repos;
        let config = self.config.repos.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let listed = list(&config, &own);
            let _ = tx.send(AppEvent::BotFormRepos(own, listed));
        });
    }

    pub fn apply_form_repos(&mut self, own: &[PathBuf], listed: Result<Vec<RepoRow>, String>) {
        let Some(BotPopup::Form(form)) = &mut self.bots.popup else {
            return;
        };
        if form.own_repos() == own {
            form.show_repos(listed);
        }
    }

    pub(super) fn open_new_bot(&mut self) {
        if self.bots.opened.is_some() {
            return;
        }
        let loaded = self.bots.loaded.iter().flat_map(|loaded| &loaded.bots);
        let taken = loaded
            .filter_map(|loaded| match &loaded.bot {
                AnyBot::Foreman(foreman) => Some(foreman.repos[0].clone()),
                AnyBot::Chat(_) => None,
            })
            .collect();
        self.open_form(BotForm::new(taken));
    }

    fn bot_to_change(&mut self) -> Option<BotNode> {
        if self.bots.selected_damaged().is_some() {
            self.say("This bot's saved state cannot be read");
            return None;
        }
        let bot = self.bots.selected_bot().cloned()?;
        if let Some(busy) = self.bots.busy.get(&bot.id) {
            self.say(format!("{} is {busy}", bot.name));
            return None;
        }
        Some(bot)
    }

    fn loaded_chat_bot(&self, id: &str) -> Option<&ChatBot> {
        let mut loaded = self.bots.loaded.iter().flat_map(|loaded| &loaded.bots);
        loaded.find_map(|loaded| match &loaded.bot {
            AnyBot::Chat(chat) if chat.bot.id == id => Some(chat),
            _ => None,
        })
    }

    pub(super) fn edit_selected_bot(&mut self) {
        let Some(node) = self.bot_to_change() else {
            return;
        };
        if node.foreman.is_some() {
            self.bots.popup = Some(BotPopup::ForemanSettings { name: node.name });
            return;
        }
        let Some(chat) = self.loaded_chat_bot(&node.id) else {
            return;
        };
        let chat_running = matches!(chat.chat, ChatStatus::Running { .. });
        self.open_form(BotForm::edit(chat.bot.clone(), chat_running));
    }

    pub(super) fn ask_remove_bot(&mut self) {
        let Some(node) = self.bot_to_change() else {
            return;
        };
        if node.foreman.is_some() {
            self.say("A foreman bot can't be removed here. X stops it.");
            return;
        }
        let Some(chat) = self.loaded_chat_bot(&node.id) else {
            return;
        };
        self.bots.popup = Some(BotPopup::ConfirmRemove {
            kept: kept_text(chat.work.as_deref()),
            id: node.id,
            name: node.name,
        });
    }

    pub fn bot_popup_key(&mut self, key: KeyEvent) {
        match &mut self.bots.popup {
            None => {}
            Some(BotPopup::Form(form)) => {
                let ask = form.key(key);
                self.answer_form(ask);
            }
            Some(BotPopup::ForemanSettings { .. }) => self.settings_key(key.code),
            Some(BotPopup::ConfirmRemove { id, name, .. }) => {
                let (id, name) = (id.clone(), name.clone());
                self.remove_key(key.code, id, name);
            }
            Some(BotPopup::ConfirmRemoveTrigger {
                bot_id,
                trigger_id,
                event,
                ..
            }) => {
                let trigger = (bot_id.clone(), trigger_id.clone(), event.clone());
                self.remove_trigger_key(key.code, trigger);
            }
        }
    }

    fn remove_trigger_key(&mut self, code: KeyCode, (bot_id, id, event): (String, String, String)) {
        match code {
            KeyCode::Char('y') => {
                self.bots.popup = None;
                self.spawn_trigger_job(bot_id, id, event, TriggerJob::Remove);
            }
            KeyCode::Char('n') | KeyCode::Esc => self.bots.popup = None,
            _ => {}
        }
    }

    fn answer_form(&mut self, ask: FormAsk) {
        match ask {
            FormAsk::Nothing => {}
            FormAsk::Close => self.bots.popup = None,
            FormAsk::Save => self.save_bot_form(),
        }
    }

    fn settings_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('o') => self.open_config_window(),
            KeyCode::Esc => self.bots.popup = None,
            _ => {}
        }
    }

    fn remove_key(&mut self, code: KeyCode, id: String, name: String) {
        match code {
            KeyCode::Char('y') => {
                self.bots.popup = None;
                self.remove_bot(id, name);
            }
            KeyCode::Char('n') | KeyCode::Esc => self.bots.popup = None,
            _ => {}
        }
    }

    pub fn bot_popup_paste(&mut self, text: &str) {
        if let Some(BotPopup::Form(form)) = &mut self.bots.popup {
            form.paste(text);
        }
    }

    fn save_bot_form(&mut self) {
        let Some(BotPopup::Form(form)) = &mut self.bots.popup else {
            return;
        };
        match form.submit() {
            Submit::Refused => {}
            Submit::Unchanged => self.bots.popup = None,
            Submit::Run(job) => {
                form.saving = true;
                self.spawn_form_job(job, AppEvent::BotForm);
            }
        }
    }

    fn spawn_form_job(
        &self,
        job: FormJob,
        event: impl FnOnce(Result<Saved, FormError>) -> AppEvent + Send + 'static,
    ) {
        let run = self.bots.run_form_job;
        let mux = self.mux.clone();
        let tx = self.event_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(event(run(&job, &mux)));
        });
    }

    pub fn apply_bot_form(&mut self, result: Result<Saved, FormError>) {
        match result {
            Ok(saved) => {
                self.bots.popup = None;
                self.say(saved.message);
                self.bots.select_when_listed = saved.select;
                self.request_bots();
            }
            Err(error) => {
                if let Some(BotPopup::Form(form)) = &mut self.bots.popup {
                    form.fail(error);
                }
            }
        }
    }

    pub(super) fn select_saved_bot(&mut self) -> bool {
        let Some(select) = &self.bots.select_when_listed else {
            return false;
        };
        let mut loaded = self.bots.loaded.iter().flat_map(|loaded| &loaded.bots);
        let listed = loaded.find(|loaded| match (&loaded.bot, select) {
            (bot, Select::Bot(id)) => bot.id() == id,
            (AnyBot::Foreman(foreman), Select::ForemanOf(repo)) => foreman.repos[0] == *repo,
            (AnyBot::Chat(_), Select::ForemanOf(_)) => false,
        });
        let Some(id) = listed.map(|loaded| loaded.bot.id().to_string()) else {
            return false;
        };
        self.bots.select_when_listed = None;
        if self.bots.opened.is_some() {
            return false;
        }
        self.bots.selected = Some(NodeId::Bot(id));
        true
    }

    fn remove_bot(&mut self, id: String, name: String) {
        self.bots.failed.remove(&id);
        self.bots.failed_verb.insert(id.clone(), "remove");
        let retry = ("D", "tries again");
        self.bots.failed_retry.insert(id.clone(), retry);
        self.bots.busy.insert(id.clone(), "being removed...");
        self.bots.rebuild();
        let job = FormJob::Remove {
            id: id.clone(),
            name,
        };
        self.spawn_form_job(job, move |result| AppEvent::BotRemoved(id, result));
    }

    pub fn apply_bot_removed(&mut self, id: String, result: Result<Saved, FormError>) {
        if result.is_ok() {
            self.forget_bot(&id);
        }
        let result = match result {
            Ok(saved) => Ok(saved.message),
            Err(FormError::Other(reason)) => Err(reason),
            Err(FormError::Fields(errors)) => {
                let reasons: Vec<_> = errors.into_iter().map(|(_, reason)| reason).collect();
                Err(reasons.join(", "))
            }
        };
        self.apply_bot_job_result(id, result);
    }

    fn forget_bot(&mut self, id: &str) {
        if self.bots.opened.as_deref() == Some(id) {
            self.leave_bot_chat(id);
            self.bots.opened = None;
            self.bots.scroll = 0;
        }
        self.bot_chats.remove(id);
        if let Some(loaded) = &mut self.bots.loaded {
            loaded.bots.retain(|loaded| loaded.bot.id() != id);
        }
    }

    fn open_config_window(&mut self) {
        self.bots.popup = None;
        if let Err(error) = config_window(self.mux.as_ref()) {
            self.say(format!("Could not open config.yaml: {error:#}"));
        }
    }
}

fn config_window(mux: &dyn Multiplexer) -> anyhow::Result<()> {
    let workmux = std::env::current_exe().context("Could not find the workmux program")?;
    let home = home::home_dir().context("Could not find the home folder")?;
    let pane = mux.create_window(CreateWindowParams {
        prefix: "",
        name: "config",
        cwd: &home,
        after_window: None,
    })?;
    let workmux = shell_quote(&workmux.to_string_lossy());
    mux.send_keys(&pane, &format!("exec {workmux} config edit"))?;
    mux.switch_to_pane(&pane, None)
}

#[cfg(test)]
#[path = "bot_form_tests.rs"]
mod tests;
