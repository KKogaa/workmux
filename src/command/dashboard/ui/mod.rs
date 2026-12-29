mod bot_form;
mod bots;
mod chat;
mod costs;
mod dashboard;
mod details;
mod diff;
mod foreman;
mod format;
pub(crate) mod graph;
mod help;
mod popup;
mod quota;
pub mod theme;
mod web_panel;
pub mod worktree;

use ratatui::Frame;
use ratatui::style::{Modifier, Style};

use super::app::{App, ViewMode};

fn dim_buffer(f: &mut Frame) {
    let area = f.area();
    let buf = f.buffer_mut();
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_style(Style::default().add_modifier(Modifier::DIM));
            }
        }
    }
}

pub use self::dashboard::render_dashboard;
pub(super) use self::dashboard::{clean_pane_title, tab_header_items};
pub use self::diff::render_diff_view;
pub(super) use self::foreman::foreman_stack_height;
pub(super) use self::graph::{click as graph_click, footer_hints as graph_footer_hints};
pub use self::help::{
    render_add_worktree, render_base_picker, render_command_palette, render_confirm_approve,
    render_confirm_kill, render_confirm_remove, render_confirm_resurrect_all, render_help,
    render_orchestrator_list, render_orchestrator_picker, render_project_picker,
    render_resurrect_progress, render_row_context, render_sweep, render_sweep_progress,
};

pub fn ui(f: &mut Frame, app: &mut App) {
    app.terminal_area = f.area();

    match &mut app.view_mode {
        ViewMode::Dashboard => render_dashboard(f, app),
        ViewMode::Diff(diff_view) => render_diff_view(f, diff_view, app.diff_layout, &app.palette),
    }

    let asks_new_chat = app.focused_chat_tab().is_some_and(|tab| tab.confirm_new);
    let has_modal = app.sweep_progress.is_some()
        || app.show_help
        || app.pending_kill_pane_id.is_some()
        || app.pending_approve.is_some()
        || app.pending_remove.is_some()
        || app.pending_resurrect_all.is_some()
        || app.resurrect_progress.is_some()
        || app.pending_base_picker.is_some()
        || app.pending_orchestrator_picker.is_some()
        || app.pending_orchestrator_list.is_some()
        || app.pending_project_picker.is_some()
        || app.pending_sweep.is_some()
        || app.pending_add_worktree.is_some()
        || app.pending_command_palette.is_some()
        || app.pending_row_context.is_some()
        || app.web_panel.is_some()
        || app.foreman_panel.is_some()
        || app.bots.confirm_stop.is_some()
        || app.bots.popup.is_some()
        || asks_new_chat;

    if has_modal {
        dim_buffer(f);
    }

    if app.sweep_progress.is_some() {
        render_sweep_progress(f, app);
    } else if app.resurrect_progress.is_some() {
        render_resurrect_progress(f, app);
    } else if app.show_help {
        render_help(f, app);
    } else if app.pending_kill_pane_id.is_some() {
        render_confirm_kill(f, app);
    } else if app.pending_approve.is_some() {
        render_confirm_approve(f, app);
    } else if app.pending_remove.is_some() {
        render_confirm_remove(f, app);
    } else if app.pending_resurrect_all.is_some() {
        render_confirm_resurrect_all(f, app);
    } else if app.pending_row_context.is_some() {
        render_row_context(f, app);
    } else if app.web_panel.is_some() {
        web_panel::render_web_panel(f, app);
    } else if app.foreman_panel.is_some() {
        foreman::render_foreman_panel(f, app);
    } else if app.bots.confirm_stop.is_some() {
        bots::render_confirm_stop(f, app);
    } else if app.bots.popup.is_some() {
        bot_form::render_bot_popup(f, app);
    } else if app.pending_command_palette.is_some() {
        render_command_palette(f, app);
    } else if app.pending_orchestrator_list.is_some() {
        render_orchestrator_list(f, app);
    } else if app.pending_orchestrator_picker.is_some() {
        render_orchestrator_picker(f, app);
    } else if app.pending_base_picker.is_some() {
        render_base_picker(f, app);
    } else if app.pending_project_picker.is_some() {
        render_project_picker(f, app);
    } else if app.pending_sweep.is_some() {
        render_sweep(f, app);
    } else if app.pending_add_worktree.is_some() {
        render_add_worktree(f, app);
    } else if asks_new_chat {
        chat::render_confirm_new_chat(f, app);
    }
}
