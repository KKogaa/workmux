mod actions;
pub mod agent;
mod ansi;
mod app;
mod bot_memory_view;
mod bot_triggers;
pub(crate) mod bots;
pub(crate) mod diff;
mod diff_ops;
mod diff_render;
mod events;
mod foreman_panel;
pub(crate) mod graph;
pub(crate) mod grouping;
mod input_reader;
pub(crate) mod keymap;
mod layout;
mod mouse;
pub(crate) mod orchestrator_list;
pub(crate) mod orchestrator_picker;
pub(crate) mod row_meta;
pub(crate) mod run_history;
mod session_model;
mod settings;
mod sort;
pub mod spinner;
mod text_field;
pub mod ui;
mod web_panel;
#[cfg(test)]
pub(crate) use self::events::{
    INITIAL_RECONNECT_BACKOFF, MAX_RECONNECT_BACKOFF, RefreshBatch, SAFETY_NET_REFRESH_INTERVAL,
    SUBSCRIBED_TOPICS, SubscriberState, next_backoff, spawn_subscriber,
};
pub use app::DashboardTab;

use anyhow::Result;
use crossterm::{
    cursor::Show,
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::backend::CrosstermBackend;
use std::io;
use std::sync::mpsc;
use std::time::Duration;

use crate::git;
use crate::github;
use crate::multiplexer::{create_backend, detect_backend};

use self::actions::apply_action;
pub(crate) use self::app::AppEvent;
use self::app::{App, ViewMode};
use self::diff_ops::DiffOps;
use self::input_reader::InputReader;
use self::keymap::{Context, action_for_key};
use self::mouse::handle_mouse_event;
use self::spinner::SPINNER_FRAME_COUNT;
use self::ui::ui;

fn get_context(app: &App) -> Context {
    app.keymap_context()
}

fn enter_terminal(mut writer: impl io::Write) -> io::Result<()> {
    execute!(
        writer,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )
}

fn leave_terminal(mut writer: impl io::Write) -> io::Result<()> {
    execute!(
        writer,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    )
}

struct TerminalSession {
    active: bool,
}

impl TerminalSession {
    fn start() -> Result<Self> {
        enable_raw_mode()?;
        let stdout = io::stdout();
        if let Err(error) = enter_terminal(stdout) {
            let _ = disable_raw_mode();
            let _ = leave_terminal(io::stdout());
            return Err(error.into());
        }
        Ok(Self { active: true })
    }

    fn restore(&mut self) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        let raw_result = disable_raw_mode();
        let screen_result = leave_terminal(io::stdout());
        self.active = raw_result.is_err() || screen_result.is_err();
        raw_result?;
        screen_result?;
        Ok(())
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

const PREVIEW_REFRESH_INTERVAL_NORMAL: Duration = Duration::from_millis(500);
const PREVIEW_REFRESH_INTERVAL_INPUT: Duration = Duration::from_millis(100);

fn next_timeout(
    tick_rate: Duration,
    since_tick: Duration,
    preview_interval: Option<Duration>,
    since_preview: Duration,
) -> Duration {
    let time_until_tick = tick_rate.saturating_sub(since_tick);
    match preview_interval {
        Some(interval) => time_until_tick.min(interval.saturating_sub(since_preview)),
        None => time_until_tick,
    }
}

pub fn run(
    cli_preview_size: Option<u8>,
    open_diff: bool,
    session_filter: bool,
    tab: Option<DashboardTab>,
) -> Result<()> {
    let mux = create_backend(detect_backend());

    if !mux.is_running().unwrap_or(false) {
        println!("No {} server running.", mux.name());
        return Ok(());
    }

    if let Ok(config) = crate::config::Config::load(None) {
        crate::command::daemon::ensure_if_configured(&config);
    }

    let mut terminal_session = TerminalSession::start()?;
    let stdout = io::stdout();
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend)?;

    let (event_tx, event_rx) = mpsc::channel::<AppEvent>();

    let mut app = App::new(mux, session_filter, event_tx.clone())?;

    if let Some(size) = cli_preview_size {
        app.preview_size = size;
    }

    if let Some(initial_tab) = tab {
        app.select_tab(initial_tab);
    }

    if open_diff
        && let Some(ref current_path) = app.current_worktree
        && let Some(idx) = app.agents.iter().position(|a| &a.path == current_path)
    {
        app.table_state.select(Some(idx));
        app.load_diff(false);
    }

    while crossterm::event::poll(Duration::ZERO).unwrap_or(false) {
        if crossterm::event::read().is_err() {
            break;
        }
    }

    let _event_sub = events::spawn_subscriber(app.mux.instance_id(), event_tx.clone());

    let input = InputReader::spawn(event_tx);

    let tick_rate = Duration::from_millis(250);
    let mut last_tick = std::time::Instant::now();
    let refresh_interval = Duration::from_secs(2);
    let mut last_refresh = std::time::Instant::now();
    let mut last_safety_net_refresh = std::time::Instant::now();
    let mut last_preview_refresh = std::time::Instant::now();

    loop {
        terminal.draw(|f| ui(f, &mut app))?;
        app.card_was_drawn(std::time::Instant::now());
        app.sync_chat();

        let current_preview_interval = app.mux.supports_preview().then_some(if app.input_mode {
            PREVIEW_REFRESH_INTERVAL_INPUT
        } else {
            PREVIEW_REFRESH_INTERVAL_NORMAL
        });
        let timeout = next_timeout(
            tick_rate,
            last_tick.elapsed(),
            current_preview_interval,
            last_preview_refresh.elapsed(),
        );

        match event_rx.recv_timeout(timeout) {
            Ok(event) => {
                handle_event(&mut app, event, &mut last_preview_refresh);

                while let Ok(event) = event_rx.try_recv() {
                    handle_event(&mut app, event, &mut last_preview_refresh);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if last_tick.elapsed() >= tick_rate {
            last_tick = std::time::Instant::now();
            app.spinner_frame = (app.spinner_frame + 1) % SPINNER_FRAME_COUNT;
        }

        app.flush_broker_refreshes();
        app.clear_expired_status_message();

        if last_refresh.elapsed() >= refresh_interval {
            last_refresh = std::time::Instant::now();
            app.sidebar_active = crate::command::sidebar::sidebar_active(app.mux.as_ref());
            if !app.broker_connected
                || !app.sidebar_active
                || !crate::remote::cache::all().is_empty()
            {
                app.refresh();
            }
        }
        if app.broker_connected
            && last_safety_net_refresh.elapsed() >= events::SAFETY_NET_REFRESH_INTERVAL
        {
            app.refresh_safety_net();
            last_safety_net_refresh = std::time::Instant::now();
        }

        if let Some(interval) = current_preview_interval
            && last_preview_refresh.elapsed() >= interval
        {
            app.refresh_preview();
            last_preview_refresh = std::time::Instant::now();
        }

        if app.should_quit {
            break;
        }

        if let Some(bot_id) = app.pending_memory_edit.take() {
            input.paused(|| edit_memory(&mut app, &mut terminal_session, &bot_id))?;
            terminal.clear()?;
        }
    }

    git::save_status_cache(&app.git_statuses);

    github::save_pr_cache(app.pr_statuses());
    github::save_check_cache(app.check_statuses());

    terminal_session.restore()?;

    Ok(())
}

fn edit_memory(app: &mut App, session: &mut TerminalSession, bot_id: &str) -> Result<()> {
    session.restore()?;
    app.run_memory_edit(bot_id);
    *session = TerminalSession::start()?;
    Ok(())
}

fn handle_event(app: &mut App, event: AppEvent, last_preview_refresh: &mut std::time::Instant) {
    match event {
        AppEvent::Terminal(terminal_event, read_at) => {
            handle_terminal_event(app, terminal_event, read_at, last_preview_refresh);
        }
        bg_event => app.apply_event(bg_event),
    }
}

fn handle_terminal_event(
    app: &mut App,
    event: Event,
    read_at: std::time::Instant,
    last_preview_refresh: &mut std::time::Instant,
) {
    app.key_read_at = read_at;
    if matches!(&event, Event::Key(key) if key.kind == KeyEventKind::Press) {
        app.bots.saved_card = None;
    }
    route_terminal_event(app, event, last_preview_refresh);
    app.forget_covered_card();
}

fn route_terminal_event(
    app: &mut App,
    event: Event,
    last_preview_refresh: &mut std::time::Instant,
) {
    if app.sweep_progress.is_some() || app.resurrect_progress.is_some() {
        if let Event::Key(key) = &event
            && key.kind == KeyEventKind::Press
            && key.code == crossterm::event::KeyCode::Char('c')
            && key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
        {
            app.should_quit = true;
        }
        return;
    }

    if matches!(
        &event,
        Event::Key(crossterm::event::KeyEvent {
            kind: KeyEventKind::Press,
            ..
        }) | Event::Paste(_)
            | Event::Mouse(crossterm::event::MouseEvent {
                kind: crossterm::event::MouseEventKind::Down(_)
                    | crossterm::event::MouseEventKind::ScrollUp
                    | crossterm::event::MouseEventKind::ScrollDown,
                ..
            })
    ) {
        app.pending_orchestrator = None;
    }

    if let Event::Mouse(mouse) = event {
        if handle_mouse_event(app, mouse) {
            *last_preview_refresh = std::time::Instant::now();
        }
        return;
    }

    if let Event::Paste(text) = &event {
        if app.bots.popup.is_some() {
            app.bot_popup_paste(text);
        } else if get_context(app) == Context::DashboardInput {
            app.paste_text_to_input(text);
            app.refresh_preview();
            *last_preview_refresh = std::time::Instant::now();
        }
        return;
    }

    let Event::Key(key) = event else { return };
    if key.kind != KeyEventKind::Press {
        return;
    }

    if app.show_help {
        app.show_help = false;
        return;
    }

    if app.pending_row_context.is_some() {
        let action = match key.code {
            crossterm::event::KeyCode::Esc | crossterm::event::KeyCode::Char('q') => {
                app.pending_row_context = None;
                return;
            }
            crossterm::event::KeyCode::Down | crossterm::event::KeyCode::Char('j') => {
                if let Some(menu) = &mut app.pending_row_context {
                    menu.move_next();
                }
                return;
            }
            crossterm::event::KeyCode::Up | crossterm::event::KeyCode::Char('k') => {
                if let Some(menu) = &mut app.pending_row_context {
                    menu.move_previous();
                }
                return;
            }
            crossterm::event::KeyCode::Enter => app
                .pending_row_context
                .as_ref()
                .and_then(|menu| menu.selected_action()),
            crossterm::event::KeyCode::Char(character) => app
                .pending_row_context
                .as_ref()
                .and_then(|menu| menu.action_for_hint(&character.to_string())),
            _ => None,
        };
        if let Some(action) = action {
            app.pending_row_context = None;
            if apply_action(app, action) {
                *last_preview_refresh = std::time::Instant::now();
            }
        }
        return;
    }

    if app.bots.popup.is_some() {
        app.bot_popup_key(key);
        return;
    }

    if app.bots.confirm_stop.is_some() {
        match key.code {
            crossterm::event::KeyCode::Char('y') => {
                app.bots_command(app::BotsCommand::ConfirmStop);
            }
            crossterm::event::KeyCode::Char('n') | crossterm::event::KeyCode::Esc => {
                app.bots_command(app::BotsCommand::CancelStop);
            }
            _ => {}
        }
        return;
    }

    if let Some(tab) = app.focused_chat_tab_mut()
        && tab.confirm_new
    {
        if tab.confirm_new_chat(key.code) {
            app.start_chat(true);
        }
        return;
    }

    if app.pending_kill_pane_id.is_some() {
        if key.code == crossterm::event::KeyCode::Char('y') {
            app.confirm_kill();
        } else {
            app.pending_kill_pane_id = None;
        }
        return;
    }

    if app.pending_approve.is_some() {
        if key.code == crossterm::event::KeyCode::Char('y') {
            app.confirm_approve();
        } else {
            app.pending_approve = None;
        }
        return;
    }

    if app.pending_resurrect_all.is_some() {
        match key.code {
            crossterm::event::KeyCode::Char('y') | crossterm::event::KeyCode::Enter => {
                app.confirm_resurrect_all()
            }
            _ => app.pending_resurrect_all = None,
        }
        return;
    }

    if app.pending_remove.is_some() {
        match key.code {
            crossterm::event::KeyCode::Char('y') => app.confirm_remove(),
            crossterm::event::KeyCode::Char('k') => app.toggle_remove_keep_branch(),
            crossterm::event::KeyCode::Char('f') => app.arm_remove_force(),
            _ => app.pending_remove = None,
        }
        return;
    }

    if app.pending_orchestrator_list.is_some() {
        app.handle_orchestrator_list_key(key);
        return;
    }

    if app.pending_orchestrator_picker.is_some() {
        app.handle_orchestrator_picker_key(key);
        return;
    }

    if app.pending_base_picker.is_some() {
        match key.code {
            crossterm::event::KeyCode::Char('j') | crossterm::event::KeyCode::Down => {
                app.base_picker_down()
            }
            crossterm::event::KeyCode::Char('k') | crossterm::event::KeyCode::Up => {
                app.base_picker_up()
            }
            crossterm::event::KeyCode::Enter => app.confirm_base_picker(),
            crossterm::event::KeyCode::Backspace => app.base_picker_filter_delete(),
            crossterm::event::KeyCode::Esc => app.pending_base_picker = None,
            crossterm::event::KeyCode::Char(c) => app.base_picker_filter_append(c),
            _ => {}
        }
        return;
    }

    if app.pending_project_picker.is_some() {
        match key.code {
            crossterm::event::KeyCode::Char('j') | crossterm::event::KeyCode::Down => {
                app.project_picker_down()
            }
            crossterm::event::KeyCode::Char('k') | crossterm::event::KeyCode::Up => {
                app.project_picker_up()
            }
            crossterm::event::KeyCode::Enter => app.confirm_project_picker(),
            crossterm::event::KeyCode::Backspace => app.project_picker_filter_delete(),
            crossterm::event::KeyCode::Esc => app.pending_project_picker = None,
            crossterm::event::KeyCode::Char(c) => app.project_picker_filter_append(c),
            _ => {}
        }
        return;
    }

    if app.web_panel.is_some() {
        app.handle_web_panel_key(key.code);
        return;
    }

    if app.pending_command_palette.is_some() {
        match key.code {
            crossterm::event::KeyCode::Esc => app.pending_command_palette = None,
            crossterm::event::KeyCode::Enter => {
                if let Some(palette) = app.pending_command_palette.take()
                    && let Some(action) = palette.selected_action()
                {
                    let refreshed = apply_action(app, action);
                    if refreshed {
                        *last_preview_refresh = std::time::Instant::now();
                    }
                }
            }
            crossterm::event::KeyCode::Down | crossterm::event::KeyCode::Char('j')
                if !key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                if let Some(ref mut palette) = app.pending_command_palette {
                    palette.move_next();
                }
            }
            crossterm::event::KeyCode::Up | crossterm::event::KeyCode::Char('k')
                if !key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                if let Some(ref mut palette) = app.pending_command_palette {
                    palette.move_previous();
                }
            }
            crossterm::event::KeyCode::Char('n')
                if key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                if let Some(ref mut palette) = app.pending_command_palette {
                    palette.move_next();
                }
            }
            crossterm::event::KeyCode::Char('p')
                if key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                if let Some(ref mut palette) = app.pending_command_palette {
                    palette.move_previous();
                }
            }
            crossterm::event::KeyCode::Backspace => {
                if let Some(ref mut palette) = app.pending_command_palette {
                    palette.delete_char();
                }
            }
            crossterm::event::KeyCode::Char('w')
                if key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                if let Some(ref mut palette) = app.pending_command_palette {
                    palette.delete_word();
                }
            }
            crossterm::event::KeyCode::Char('u')
                if key
                    .modifiers
                    .contains(crossterm::event::KeyModifiers::CONTROL) =>
            {
                if let Some(ref mut palette) = app.pending_command_palette {
                    palette.clear_filter();
                }
            }
            crossterm::event::KeyCode::Char(c) => {
                if let Some(ref mut palette) = app.pending_command_palette {
                    palette.push_filter_char(c);
                }
            }
            _ => {}
        }
        return;
    }

    if let Some(ref state) = app.pending_add_worktree {
        if state.editing_base {
            match key.code {
                crossterm::event::KeyCode::Tab => app.add_worktree_base_tab_complete(),
                crossterm::event::KeyCode::Enter => app.add_worktree_toggle_base(),
                crossterm::event::KeyCode::Backspace => app.add_worktree_base_delete(),
                crossterm::event::KeyCode::Esc => app.add_worktree_toggle_base(),
                crossterm::event::KeyCode::Char('w')
                    if key
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    app.add_worktree_base_delete_word()
                }
                crossterm::event::KeyCode::Char('u')
                    if key
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    app.add_worktree_base_clear()
                }
                crossterm::event::KeyCode::Char('b')
                    if key
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    app.add_worktree_toggle_base()
                }
                crossterm::event::KeyCode::Char(c) => app.add_worktree_base_append(c),
                _ => {}
            }
        } else {
            match key.code {
                crossterm::event::KeyCode::Down => app.add_worktree_down(),
                crossterm::event::KeyCode::Up => app.add_worktree_up(),
                crossterm::event::KeyCode::Tab => app.add_worktree_tab_complete(),
                crossterm::event::KeyCode::Enter => app.add_worktree_confirm_selection(),
                crossterm::event::KeyCode::Backspace => app.add_worktree_delete(),
                crossterm::event::KeyCode::Esc => app.pending_add_worktree = None,
                crossterm::event::KeyCode::Char('w')
                    if key
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    app.add_worktree_delete_word()
                }
                crossterm::event::KeyCode::Char('u')
                    if key
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    app.add_worktree_clear()
                }
                crossterm::event::KeyCode::Char('b')
                    if key
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    app.add_worktree_toggle_base()
                }
                crossterm::event::KeyCode::Char('p')
                    if key
                        .modifiers
                        .contains(crossterm::event::KeyModifiers::CONTROL) =>
                {
                    app.add_worktree_toggle_pr_mode()
                }
                crossterm::event::KeyCode::Char(c) => app.add_worktree_append(c),
                _ => {}
            }
        }
        return;
    }

    if app.pending_sweep.is_some() {
        match key.code {
            crossterm::event::KeyCode::Char(' ') => app.sweep_toggle(),
            crossterm::event::KeyCode::Char('j') | crossterm::event::KeyCode::Down => {
                app.sweep_down()
            }
            crossterm::event::KeyCode::Char('k') | crossterm::event::KeyCode::Up => app.sweep_up(),
            crossterm::event::KeyCode::Enter => app.confirm_sweep(),
            _ => app.pending_sweep = None,
        }
        return;
    }

    let ctx = get_context(app);

    if ctx == Context::DiffNormal
        && let ViewMode::Diff(ref diff) = app.view_mode
        && diff.is_branch_diff
        && let Some(actions::Action::EnterPatchMode) =
            action_for_key(ctx, key, app.input_exit_key())
    {
        return;
    }

    if let Some(action) = action_for_key(ctx, key, app.input_exit_key()) {
        let refreshed_preview = apply_action(app, action);
        if refreshed_preview {
            *last_preview_refresh = std::time::Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{enter_terminal, leave_terminal, next_timeout};
    use std::time::Duration;

    #[test]
    fn disabled_preview_deadline_does_not_shorten_tick_wait() {
        let tick = Duration::from_millis(250);
        for preview_elapsed in [Duration::ZERO, Duration::from_secs(10)] {
            for tick_elapsed_ms in [0, 50, 249, 250, 300] {
                let elapsed = Duration::from_millis(tick_elapsed_ms);
                assert_eq!(
                    next_timeout(tick, elapsed, None, preview_elapsed),
                    tick.saturating_sub(elapsed),
                );
            }
        }
    }

    #[test]
    fn enabled_preview_deadline_preserves_normal_and_input_cadence() {
        let tick = Duration::from_millis(250);
        for (interval_ms, elapsed_ms, expected_ms) in [
            (500, 0, 200),
            (500, 450, 50),
            (100, 80, 20),
            (500, 500, 0),
            (500, 600, 0),
            (100, 100, 0),
            (100, 150, 0),
        ] {
            assert_eq!(
                next_timeout(
                    tick,
                    Duration::from_millis(50),
                    Some(Duration::from_millis(interval_ms)),
                    Duration::from_millis(elapsed_ms),
                ),
                Duration::from_millis(expected_ms),
                "preview interval {interval_ms}ms, elapsed {elapsed_ms}ms",
            );
        }
    }

    #[test]
    fn due_tick_wakes_even_when_preview_is_not_due() {
        for elapsed_ms in [250, 300] {
            assert_eq!(
                next_timeout(
                    Duration::from_millis(250),
                    Duration::from_millis(elapsed_ms),
                    Some(Duration::from_millis(500)),
                    Duration::ZERO,
                ),
                Duration::ZERO,
            );
        }
    }

    #[test]
    fn preview_refresh_timers_remain_500ms_and_100ms() {
        assert_eq!(
            super::PREVIEW_REFRESH_INTERVAL_NORMAL,
            Duration::from_millis(500)
        );
        assert_eq!(
            super::PREVIEW_REFRESH_INTERVAL_INPUT,
            Duration::from_millis(100)
        );
    }

    #[test]
    fn terminal_control_sequences_enable_and_disable_mouse_capture() {
        let mut enter = Vec::new();
        enter_terminal(&mut enter).unwrap();
        let mut leave = Vec::new();
        leave_terminal(&mut leave).unwrap();

        let enter = String::from_utf8(enter).unwrap();
        let leave = String::from_utf8(leave).unwrap();
        assert!(enter.contains("\u{1b}[?1049h"));
        assert!(enter.contains("\u{1b}[?1000h"));
        assert!(enter.contains("\u{1b}[?2004h"));
        assert!(leave.contains("\u{1b}[?2004l"));
        assert!(leave.contains("\u{1b}[?1000l"));
        assert!(leave.contains("\u{1b}[?1049l"));
    }
}
