use anyhow::Result;

use super::App;
use crate::bot_memory::Note;
use crate::bot_start::refuse_bots;
use crate::bot_store::BotStore;
use crate::command::config::open_in_editor;
use crate::costs::ledger::now_unix_secs;
use crate::multiplexer::Multiplexer;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryJob {
    Edit,
    Undo,
}

impl MemoryJob {
    pub fn failure(self) -> &'static str {
        match self {
            Self::Edit => "Couldn't edit it",
            Self::Undo => "Couldn't undo it",
        }
    }

    pub fn after(self) -> &'static str {
        match self {
            Self::Edit => "This is what the memory holds now. e tries again.",
            Self::Undo => "Nothing changed. u tries again.",
        }
    }
}

/// What changes a bot's memory, as functions so that tests need no store and no editor.
#[derive(Clone, Copy)]
pub struct MemoryControl {
    /// Returns the notes the bot saved during the edit, which were put back.
    pub edit: fn(&dyn Multiplexer, &str) -> Result<Vec<Note>>,
    pub undo: fn(&dyn Multiplexer, &str, &str) -> Result<()>,
}

impl Default for MemoryControl {
    fn default() -> Self {
        Self { edit, undo }
    }
}

fn person_store(mux: &dyn Multiplexer) -> Result<BotStore> {
    refuse_bots(mux, "change a bot's memory")?;
    Ok(BotStore::new(&crate::xdg::state_dir()?))
}

fn edit(mux: &dyn Multiplexer, bot_id: &str) -> Result<Vec<Note>> {
    person_store(mux)?.edit_memory(bot_id, open_in_editor)
}

fn undo(mux: &dyn Multiplexer, bot_id: &str, note_id: &str) -> Result<()> {
    person_store(mux)?.undo_shown_note(bot_id, note_id, now_unix_secs())?;
    Ok(())
}

impl App {
    /// Asks the dashboard loop for the editor, which needs the terminal to itself.
    pub(super) fn ask_edit_memory(&mut self) {
        if self.bots.in_memory() {
            self.bots.memory_failed = None;
            self.pending_memory_edit = self.bots.opened.clone();
        }
    }

    pub fn run_memory_edit(&mut self, bot_id: &str) {
        let result = (self.bots.memory_control.edit)(self.mux.as_ref(), bot_id);
        let result = result.map(|restored| match restored.len() {
            0 => None,
            1 => Some("Kept the note the bot saved while you were editing".to_string()),
            count => Some(format!(
                "Kept the {count} notes the bot saved while you were editing"
            )),
        });
        self.finish_memory_job(MemoryJob::Edit, result);
    }

    pub(super) fn undo_selected_note(&mut self) {
        let Some((bot_id, note_id)) = self.undoable_note() else {
            return;
        };
        self.bots.memory_failed = None;
        let result = (self.bots.memory_control.undo)(self.mux.as_ref(), &bot_id, &note_id);
        let said = "The note is undone and its chat won't read it again";
        self.finish_memory_job(MemoryJob::Undo, result.map(|()| Some(said.to_string())));
    }

    fn undoable_note(&self) -> Option<(String, String)> {
        if !self.bots.in_memory() {
            return None;
        }
        let selected = self.bots.page()?.selected.clone()?;
        let undoable = self.bots.page_memory()?.undoable.as_ref()?;
        let bot_id = self.bots.opened.clone()?;
        (*undoable == selected).then_some((bot_id, selected))
    }

    fn finish_memory_job(&mut self, job: MemoryJob, result: Result<Option<String>>) {
        match result {
            Ok(Some(message)) => self.say(message),
            Ok(None) => {}
            Err(error) => self.bots.memory_failed = Some((job, format!("{error:#}"))),
        }
        self.reload_memory();
        self.request_bots();
    }

    /// Reads the opened bot's memory again at once, so the screen never shows the old text while
    /// the bots load.
    fn reload_memory(&mut self) {
        let Some(bot_id) = self.bots.opened.clone() else {
            return;
        };
        let Some(memory) = (self.bots.read_memory)(&bot_id) else {
            return;
        };
        let place = self.bots.page_place();
        self.bots.set_memory(&bot_id, memory);
        self.bots.keep_page(place);
    }
}
