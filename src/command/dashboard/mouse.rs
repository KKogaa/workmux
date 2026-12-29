use std::time::{Duration, Instant};

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Constraint, Layout, Rect};
use unicode_width::UnicodeWidthStr;

use super::actions::{Action, apply_action, kill_label};
use super::app::{
    App, DashboardTab, GraphCommand, MouseRowClick, MouseRowId, PaletteCommand, RowContextKind,
    RowContextMenu, ViewMode,
};
use super::layout::{
    AgentFooterHint, FOOTER_HELP_WIDTH, REMOTE_TIP_GUIDE_COLUMNS, REMOTE_TIP_HIDE_COLUMNS,
    RemoteTipFooter, RowLines, TABLE_HEADER_HEIGHT, agent_footer_command_count, agent_footer_hints,
    agent_row_height, chat_footer_hints, dashboard_content_areas, dashboard_outer_areas,
    remote_tip_footer, split_foreman_row,
};
use super::ui::{foreman_stack_height, graph_click, graph_footer_hints};
use crate::config::DashboardLayout;

const SCROLL_LINES: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
enum MouseTarget {
    Tab(DashboardTab),
    Row(usize),
    Preview,
    Usage,
    Diff,
    DiffFile(usize),
    Action(Action),
    None,
}

#[derive(Debug, Clone)]
struct FooterItem {
    text: String,
    action: Option<Action>,
}

impl FooterItem {
    fn action(text: impl Into<String>, action: Action) -> Self {
        Self {
            text: text.into(),
            action: Some(action),
        }
    }

    fn label(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            action: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MouseInput {
    Activate,
    Context,
    ScrollUp,
    ScrollDown,
    Ignore,
}

fn route_mouse(kind: MouseEventKind) -> MouseInput {
    match kind {
        MouseEventKind::Down(MouseButton::Left) => MouseInput::Activate,
        MouseEventKind::Down(MouseButton::Right) => MouseInput::Context,
        MouseEventKind::ScrollUp => MouseInput::ScrollUp,
        MouseEventKind::ScrollDown => MouseInput::ScrollDown,
        _ => MouseInput::Ignore,
    }
}

pub(super) fn handle_mouse_event(app: &mut App, mouse: MouseEvent) -> bool {
    if let Some(result) = handle_row_context_mouse(app, mouse) {
        return result;
    }
    if has_modal(app) {
        return false;
    }

    let target = target_at(app, mouse.column, mouse.row);
    if app.active_tab == DashboardTab::Bots
        && matches!(route_mouse(mouse.kind), MouseInput::Activate)
        && matches!(target, MouseTarget::None)
    {
        if let Some(hit) = app.bots.hits.iter().find(|hit| hit.y == mouse.row).cloned() {
            let double = hit
                .node
                .node_id()
                .map(|id| {
                    register_row_click(
                        &mut app.last_mouse_row_click,
                        MouseRowId::Bot(id),
                        Instant::now(),
                    )
                })
                .unwrap_or(false);
            app.bots_click(mouse.row, mouse.column, double);
        }
        return false;
    }
    match route_mouse(mouse.kind) {
        MouseInput::Activate => activate_target(app, target),
        MouseInput::Context => open_row_context(app, target, mouse.column, mouse.row),
        MouseInput::ScrollUp => scroll_target(app, target, false),
        MouseInput::ScrollDown => scroll_target(app, target, true),
        MouseInput::Ignore => false,
    }
}

fn handle_row_context_mouse(app: &mut App, mouse: MouseEvent) -> Option<bool> {
    let menu = app.pending_row_context.as_ref()?;
    let item = menu.item_at(app.terminal_area, mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            let Some(index) = item else {
                app.pending_row_context = None;
                return Some(false);
            };
            let action = if let Some(mut menu) = app.pending_row_context.take() {
                menu.cursor = index;
                menu.selected_action()
            } else {
                None
            };
            Some(action.is_some_and(|action| apply_action(app, action)))
        }
        MouseEventKind::Down(MouseButton::Right) if item.is_none() => {
            app.pending_row_context = None;
            None
        }
        MouseEventKind::ScrollDown => {
            if let Some(menu) = &mut app.pending_row_context {
                menu.move_next();
            }
            Some(false)
        }
        MouseEventKind::ScrollUp => {
            if let Some(menu) = &mut app.pending_row_context {
                menu.move_previous();
            }
            Some(false)
        }
        _ => Some(false),
    }
}

fn open_row_context(app: &mut App, target: MouseTarget, column: u16, row: u16) -> bool {
    let MouseTarget::Row(index) = target else {
        return false;
    };
    let (kind, commands) = match app.active_tab {
        DashboardTab::Agents => {
            app.select_agent(index);
            let commands = if app.selected_recoverable().is_some() {
                recoverable_context_commands()
            } else {
                agent_context_commands(app.selected_is_orchestrator())
            };
            (RowContextKind::Agent, commands)
        }
        DashboardTab::Worktrees => {
            app.select_worktree(index);
            (RowContextKind::Worktree, worktree_context_commands())
        }
        DashboardTab::Graph
        | DashboardTab::Bots
        | DashboardTab::Usage
        | DashboardTab::Costs
        | DashboardTab::Chat => {
            return false;
        }
    };
    app.last_mouse_row_click = None;
    app.pending_row_context = Some(RowContextMenu {
        kind,
        commands,
        cursor: 0,
        column,
        row,
    });
    false
}

fn recoverable_context_commands() -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            label: "Resurrect selected",
            key_hint: "u",
            action: Action::ResurrectSelected,
        },
        PaletteCommand {
            label: "Resurrect all",
            key_hint: "U",
            action: Action::ResurrectAll,
        },
    ]
}

fn agent_context_commands(is_orchestrator: bool) -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            label: "View diff",
            key_hint: "d",
            action: Action::LoadWipDiff,
        },
        PaletteCommand {
            label: "Enter input mode",
            key_hint: "i",
            action: Action::EnterInputMode,
        },
        PaletteCommand {
            label: "Open PR",
            key_hint: "o",
            action: Action::OpenPr,
        },
        PaletteCommand {
            label: "Open PR checks",
            key_hint: "O",
            action: Action::OpenPrChecks,
        },
        PaletteCommand {
            label: "Change base branch",
            key_hint: "b",
            action: Action::ShowBaseBranchPicker,
        },
        PaletteCommand {
            label: "Remove worktree",
            key_hint: "r",
            action: Action::RemoveSelectedWorktree,
        },
        PaletteCommand {
            label: kill_label(is_orchestrator),
            key_hint: "X",
            action: Action::KillSelected,
        },
    ]
}

fn worktree_context_commands() -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            label: "Open PR",
            key_hint: "o",
            action: Action::OpenPr,
        },
        PaletteCommand {
            label: "Open PR checks",
            key_hint: "O",
            action: Action::OpenPrChecks,
        },
        PaletteCommand {
            label: "Change base branch",
            key_hint: "b",
            action: Action::ShowBaseBranchPicker,
        },
        PaletteCommand {
            label: "Close mux window",
            key_hint: "c",
            action: Action::CloseSelectedWorktreeWindow,
        },
        PaletteCommand {
            label: "Remove worktree",
            key_hint: "r",
            action: Action::RemoveSelectedWorktree,
        },
    ]
}

fn has_modal(app: &App) -> bool {
    app.sweep_progress.is_some()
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
        || app.web_panel.is_some()
        || app.foreman_panel.is_some()
        || app.bots.confirm_stop.is_some()
        || app.bots.popup.is_some()
        || app.focused_chat_tab().is_some_and(|tab| tab.confirm_new)
}

fn activate_target(app: &mut App, target: MouseTarget) -> bool {
    match target {
        MouseTarget::Tab(tab) if tab != app.active_tab => {
            app.select_tab(tab);
            false
        }
        MouseTarget::Row(index) => {
            let Some(id) = row_id(app, index) else {
                return false;
            };
            let double_click =
                register_row_click(&mut app.last_mouse_row_click, id, Instant::now());
            match app.active_tab {
                DashboardTab::Agents => {
                    app.select_agent(index);
                    if double_click {
                        return apply_action(app, Action::EnterInputMode);
                    }
                }
                DashboardTab::Worktrees => app.select_worktree(index),
                DashboardTab::Costs => app.select_costs_row(index),
                DashboardTab::Graph
                | DashboardTab::Bots
                | DashboardTab::Usage
                | DashboardTab::Chat => {}
            }
            false
        }
        MouseTarget::DiffFile(index) => {
            if let ViewMode::Diff(diff) = &mut app.view_mode
                && let Some(file) = diff.file_list.get(index)
            {
                if diff.patch_mode {
                    if let Some(hunk) = diff
                        .hunks
                        .iter()
                        .position(|hunk| hunk.filename == file.filename)
                    {
                        diff.current_hunk = hunk;
                        diff.scroll = 0;
                    }
                } else {
                    diff.scroll = file.start_line;
                }
            }
            false
        }
        MouseTarget::Action(action) => apply_action(app, action),
        _ => false,
    }
}

fn row_id(app: &App, index: usize) -> Option<MouseRowId> {
    match app.active_tab {
        DashboardTab::Agents => match index.checked_sub(app.agents.len()) {
            None => app
                .agents
                .get(index)
                .map(|agent| MouseRowId::Agent(agent.pane_id.clone())),
            Some(recoverable) => app
                .recoverable
                .get(recoverable)
                .map(|candidate| MouseRowId::Recoverable(candidate.key.clone())),
        },
        DashboardTab::Worktrees => app
            .worktrees
            .get(index)
            .map(|worktree| MouseRowId::Worktree(worktree.path.clone())),
        DashboardTab::Graph | DashboardTab::Bots | DashboardTab::Usage | DashboardTab::Chat => None,
        DashboardTab::Costs => (index < app.costs.row_count()).then_some(MouseRowId::Cost(index)),
    }
}

fn register_row_click(previous: &mut Option<MouseRowClick>, id: MouseRowId, now: Instant) -> bool {
    let double_click = previous.as_ref().is_some_and(|click| {
        click.id == id && now.duration_since(click.at) <= Duration::from_millis(500)
    });
    *previous = (!double_click).then_some(MouseRowClick { id, at: now });
    double_click
}

fn scrolled_index(selected: Option<usize>, count: usize, down: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let selected = selected.unwrap_or(0).min(count - 1);
    Some(if down {
        selected.saturating_add(1).min(count - 1)
    } else {
        selected.saturating_sub(1)
    })
}

fn scroll_target(app: &mut App, target: MouseTarget, down: bool) -> bool {
    match target {
        MouseTarget::Preview => {
            if app.active_tab == DashboardTab::Costs {
                if down {
                    app.costs.scroll_detail_down(SCROLL_LINES);
                } else {
                    app.costs.scroll_detail_up(SCROLL_LINES);
                }
            } else {
                app.scroll_preview_lines(if down {
                    SCROLL_LINES as isize
                } else {
                    -(SCROLL_LINES as isize)
                });
            }
            false
        }
        MouseTarget::Usage => {
            app.usage.scroll_by(down, SCROLL_LINES);
            false
        }
        MouseTarget::Diff | MouseTarget::DiffFile(_) => {
            scroll_diff(app, down);
            false
        }
        MouseTarget::Row(_) | MouseTarget::None | MouseTarget::Tab(_) => {
            match app.active_tab {
                DashboardTab::Agents => {
                    if let Some(index) =
                        scrolled_index(app.table_state.selected(), app.total_agent_rows(), down)
                    {
                        app.select_agent(index);
                    }
                }
                DashboardTab::Worktrees => {
                    if let Some(index) = scrolled_index(
                        app.worktree_table_state.selected(),
                        app.worktrees.len(),
                        down,
                    ) {
                        app.select_worktree(index);
                    }
                }
                DashboardTab::Graph => step_graph(app, down),
                DashboardTab::Bots if app.focused_chat().is_some() && !app.bots.in_work => {
                    app.scroll_preview_lines(if down {
                        SCROLL_LINES as isize
                    } else {
                        -(SCROLL_LINES as isize)
                    });
                }
                DashboardTab::Bots => {
                    app.bots_command(if down {
                        super::app::BotsCommand::Next
                    } else {
                        super::app::BotsCommand::Previous
                    });
                }
                DashboardTab::Usage => app.usage.scroll_by(down, SCROLL_LINES),
                DashboardTab::Chat => {}
                DashboardTab::Costs => {
                    if let Some(index) = scrolled_index(
                        app.costs.table_state.selected(),
                        app.costs.row_count(),
                        down,
                    ) {
                        app.select_costs_row(index);
                    }
                }
            }
            false
        }
        MouseTarget::Action(Action::Graph(GraphCommand::Select(_))) => {
            step_graph(app, down);
            false
        }
        MouseTarget::Action(_) => false,
    }
}

fn step_graph(app: &mut App, down: bool) {
    app.graph_command(if down {
        GraphCommand::Next
    } else {
        GraphCommand::Previous
    });
}

fn scroll_diff(app: &mut App, down: bool) {
    let ViewMode::Diff(diff) = &mut app.view_mode else {
        return;
    };
    let total_lines = diff.line_count;
    if down {
        let max_scroll = total_lines.saturating_sub(diff.viewport_height as usize);
        diff.scroll = (diff.scroll + SCROLL_LINES).min(max_scroll);
    } else {
        diff.scroll = diff.scroll.saturating_sub(SCROLL_LINES);
    }
}

fn target_at(app: &App, column: u16, row: u16) -> MouseTarget {
    match &app.view_mode {
        ViewMode::Dashboard => dashboard_target_at(app, column, row),
        ViewMode::Diff(diff) => diff_target_at(app.terminal_area, diff, column, row),
    }
}

fn dashboard_target_at(app: &App, column: u16, row: u16) -> MouseTarget {
    let area = app.terminal_area;
    if !contains(area, column, row) {
        return MouseTarget::None;
    }

    let outer = dashboard_outer_areas(area);
    if row == outer[2].y {
        return dashboard_footer_target(app, column);
    }

    let offset = match app.active_tab {
        DashboardTab::Agents => app.table_state.offset(),
        DashboardTab::Worktrees => app.worktree_table_state.offset(),
        DashboardTab::Graph | DashboardTab::Bots | DashboardTab::Usage | DashboardTab::Chat => 0,
        DashboardTab::Costs => app.costs.table_state.offset(),
    };
    let count = match app.active_tab {
        DashboardTab::Agents => app.layout.display_len(app.total_agent_rows()),
        DashboardTab::Worktrees => app.worktrees.len(),
        DashboardTab::Graph | DashboardTab::Bots | DashboardTab::Usage | DashboardTab::Chat => 0,
        DashboardTab::Costs => app.costs.row_count(),
    };
    let target = dashboard_surface_target(
        &SurfaceLayout {
            area,
            active_tab: app.active_tab,
            bots_label: app.bots.tab_label(),
            has_worktrees_tab: app.has_worktrees_tab(),
            has_usage_tab: app.has_usage_tab(),
            has_costs_tab: app.has_costs_tab(),
            has_chat_tab: app.has_chat_tab(),
            supports_preview: app.mux.supports_preview(),
            preview_size: app.preview_size,
            layout: app.config.dashboard.layout.unwrap_or_default(),
            offset,
            count,
            heading_rows: app.layout.heading_rows(),
            foreman_lines: foreman_stack_height(app, dashboard_outer_areas(area)[1]),
            foreman_multi: !app.is_single_default_foreman_view(),
            foreman_visible_count: app.visible_foreman_entries().len(),
        },
        (column, row),
    );
    match target {
        MouseTarget::Row(display) if app.active_tab == DashboardTab::Agents => app
            .layout
            .agent_at(display, app.total_agent_rows())
            .map_or(MouseTarget::None, MouseTarget::Row),
        MouseTarget::None if app.active_tab == DashboardTab::Graph => {
            let body = dashboard_outer_areas(area)[1];
            let command = contains(body, column, row)
                .then(|| graph_click(app, body, column, row))
                .flatten();
            command.map_or(MouseTarget::None, |command| {
                MouseTarget::Action(Action::Graph(command))
            })
        }
        other => other,
    }
}

#[derive(Clone)]
struct SurfaceLayout {
    area: Rect,
    active_tab: DashboardTab,
    bots_label: String,
    has_worktrees_tab: bool,
    has_usage_tab: bool,
    has_costs_tab: bool,
    has_chat_tab: bool,
    supports_preview: bool,
    preview_size: u8,
    layout: DashboardLayout,
    offset: usize,
    count: usize,
    heading_rows: Vec<usize>,
    foreman_lines: u16,
    foreman_multi: bool,
    foreman_visible_count: usize,
}

fn dashboard_surface_target(surface: &SurfaceLayout, position: (u16, u16)) -> MouseTarget {
    let (column, row) = position;
    let area = surface.area;
    let outer = dashboard_outer_areas(area);
    if row == outer[0].y {
        let mut cursor = area.x + 2;
        for (idx, (tab, label)) in super::ui::tab_header_items(
            surface.bots_label.clone(),
            surface.has_worktrees_tab,
            surface.has_usage_tab,
            surface.has_costs_tab,
            surface.has_chat_tab,
        )
        .into_iter()
        .enumerate()
        {
            if idx > 0 {
                cursor = cursor.saturating_add(3);
            }
            let width = unicode_width::UnicodeWidthStr::width(label.as_str()) as u16;
            if (cursor..cursor.saturating_add(width)).contains(&column) {
                return MouseTarget::Tab(tab);
            }
            cursor = cursor.saturating_add(width);
        }
    }

    if surface.active_tab == DashboardTab::Chat {
        return if contains(outer[1], column, row) {
            MouseTarget::Preview
        } else {
            MouseTarget::None
        };
    }

    if surface.active_tab == DashboardTab::Graph || surface.active_tab == DashboardTab::Bots {
        return MouseTarget::None;
    }

    if surface.active_tab == DashboardTab::Usage {
        return if contains(outer[1], column, row) {
            MouseTarget::Usage
        } else {
            MouseTarget::None
        };
    }

    let lines = if surface.active_tab == DashboardTab::Agents {
        surface.foreman_lines
    } else {
        0
    };
    let (foreman_area, content) = split_foreman_row(outer[1], lines);
    if lines > 0 && contains(foreman_area, column, row) {
        if surface.foreman_multi {
            let idx = usize::from(row - foreman_area.y);
            let capped = surface.foreman_visible_count > usize::from(lines);
            if capped && idx + 1 >= usize::from(lines) {
                return MouseTarget::Action(Action::OpenForeman);
            }
            return MouseTarget::Action(Action::OpenForemanRepo(idx));
        }
        return MouseTarget::Action(Action::OpenForeman);
    }
    let (table_area, preview_area) = dashboard_content_areas(
        content,
        surface.supports_preview,
        surface.preview_size,
        surface.layout,
    );
    if contains(table_area, column, row) {
        let body_offset = TABLE_HEADER_HEIGHT
            + if surface.active_tab == DashboardTab::Costs {
                1
            } else {
                0
            };
        let body_y = table_area.y.saturating_add(body_offset);
        if row >= body_y {
            let lines = RowLines {
                offset: surface.offset,
                row_height: if surface.active_tab == DashboardTab::Agents {
                    agent_row_height(table_area.width)
                } else {
                    1
                },
                headings: &surface.heading_rows,
            };
            if let Some(index) = lines.row_at(usize::from(row - body_y), surface.count) {
                return MouseTarget::Row(index);
            }
        }
        return MouseTarget::None;
    }
    if preview_area.is_some_and(|preview| contains(preview, column, row)) {
        return MouseTarget::Preview;
    }

    MouseTarget::None
}

fn dashboard_footer_target(app: &App, column: u16) -> MouseTarget {
    if column >= app.terminal_area.right().saturating_sub(FOOTER_HELP_WIDTH) {
        return MouseTarget::Action(Action::ShowHelp);
    }
    if app.status_message.is_some() {
        return MouseTarget::None;
    }

    match app.active_tab {
        DashboardTab::Agents if app.filter_active => {
            return filter_footer_target(
                app.terminal_area.x,
                column,
                UnicodeWidthStr::width(app.filter_text.as_str()),
            );
        }
        DashboardTab::Agents | DashboardTab::Chat | DashboardTab::Bots if app.input_mode => {
            return input_footer_target(
                app.terminal_area.x,
                column,
                &app.input_exit_key().to_string(),
            );
        }
        DashboardTab::Worktrees if app.worktree_filter_active => {
            return filter_footer_target(
                app.terminal_area.x,
                column,
                UnicodeWidthStr::width(app.worktree_filter_text.as_str()),
            );
        }
        DashboardTab::Graph if app.graph.filter_active => {
            return filter_footer_target(
                app.terminal_area.x,
                column,
                UnicodeWidthStr::width(app.graph.filter.as_str()),
            );
        }
        _ => {}
    }

    let footer = dashboard_outer_areas(app.terminal_area)[2];
    match app.active_tab {
        DashboardTab::Agents if remote_tip_may_show(app) => {
            let commands = agent_footer_command_count(&agent_footer_hints(app));
            agent_footer_target_with_tip(footer, agent_footer_items(app), commands, column)
        }
        DashboardTab::Agents => footer_target_at(footer.x + 2, column, &agent_footer_items(app)),
        DashboardTab::Worktrees => {
            footer_target_at(footer.x + 2, column, &worktree_footer_items(app))
        }
        DashboardTab::Graph => {
            footer_target_at(footer.x + 2, column, &graph_footer_items(app, footer))
        }
        DashboardTab::Bots => MouseTarget::None,
        DashboardTab::Usage => footer_target_at(
            footer.x + 2,
            column,
            &usage_footer_items(
                app.next_tab_from(DashboardTab::Usage).label(),
                app.web_running,
            ),
        ),
        DashboardTab::Costs => footer_target_at(footer.x + 2, column, &costs_footer_items(app)),
        DashboardTab::Chat => {
            footer_target_at(footer.x + 2, column, &chat_footer_items(app, footer))
        }
    }
}

fn remote_tip_may_show(app: &App) -> bool {
    app.show_remote_tip
        && app.active_tab == DashboardTab::Agents
        && app.selected_recoverable().is_none()
        && !app.filter_active
        && !app.input_mode
        && app.status_message.is_none()
}

pub(super) fn visible_remote_tip_footer(app: &App) -> Option<RemoteTipFooter> {
    if !remote_tip_may_show(app) {
        return None;
    }
    let footer = dashboard_outer_areas(app.terminal_area)[2];
    let commands = agent_footer_command_count(&agent_footer_hints(app));
    remote_tip_footer(footer, &item_widths(&agent_footer_items(app)), commands)
}

fn agent_footer_target_with_tip(
    footer: Rect,
    items: Vec<FooterItem>,
    commands: usize,
    column: u16,
) -> MouseTarget {
    let Some(layout) = remote_tip_footer(footer, &item_widths(&items), commands) else {
        return footer_target_at(footer.x + 2, column, &items);
    };
    if let Some(target) = remote_tip_target(layout.tip, column) {
        return target;
    }
    let kept: Vec<FooterItem> = items
        .into_iter()
        .zip(&layout.keep)
        .filter_map(|(item, keep)| keep.then_some(item))
        .collect();
    footer_target_at(footer.x + 2, column, &kept)
}

fn remote_tip_target(tip: Rect, column: u16) -> Option<MouseTarget> {
    if !(tip.x..tip.right()).contains(&column) {
        return None;
    }
    let offset = column - tip.x;
    Some(if REMOTE_TIP_GUIDE_COLUMNS.contains(&offset) {
        MouseTarget::Action(Action::OpenRemoteGuide)
    } else if REMOTE_TIP_HIDE_COLUMNS.contains(&offset) {
        MouseTarget::Action(Action::DismissRemoteTip)
    } else {
        MouseTarget::None
    })
}

fn item_widths(items: &[FooterItem]) -> Vec<u16> {
    items.iter().map(|item| item.text.width() as u16).collect()
}

fn filter_footer_target(start: u16, column: u16, filter_width: usize) -> MouseTarget {
    let accept = start.saturating_add(6 + filter_width as u16);
    let clear = accept.saturating_add(14);
    if (accept..accept.saturating_add(12)).contains(&column) {
        MouseTarget::Action(Action::AcceptFilter)
    } else if (clear..clear.saturating_add(9)).contains(&column) {
        MouseTarget::Action(Action::ClearFilter)
    } else {
        MouseTarget::None
    }
}

fn input_footer_target(start: u16, column: u16, exit_key: &str) -> MouseTarget {
    const EXIT_START: u16 = 43;
    if (start + EXIT_START..start + EXIT_START + UnicodeWidthStr::width(exit_key) as u16 + 5)
        .contains(&column)
    {
        MouseTarget::Action(Action::ExitInputMode)
    } else {
        MouseTarget::None
    }
}

fn agent_footer_items(app: &App) -> Vec<FooterItem> {
    agent_footer_items_from(agent_footer_hints(app))
}

fn agent_footer_items_from(hints: Vec<AgentFooterHint>) -> Vec<FooterItem> {
    hints
        .into_iter()
        .map(|hint| FooterItem::action(hint.text(), hint.action))
        .collect()
}

fn worktree_footer_items(app: &App) -> Vec<FooterItem> {
    let (codemaxxing, on) = app.selected_codemaxxing_switch();
    let state = if on { "on" } else { "off" };
    let mut items = vec![
        FooterItem::action("a Add", Action::AddWorktree),
        FooterItem::action("r Remove", Action::RemoveSelectedWorktree),
        FooterItem::action("R Sweep", Action::StartSweep),
        FooterItem::action("c Close", Action::CloseSelectedWorktreeWindow),
        FooterItem::action("o PR", Action::OpenPr),
        FooterItem::action(
            format!("C {codemaxxing} ({state})"),
            Action::ToggleCodemaxxing,
        ),
        web_footer_item(app.web_running),
        FooterItem::action("p Project", Action::ShowProjectPicker),
    ];
    if !app.worktree_filter_text.is_empty() {
        items.push(FooterItem::action(
            format!("/ {}", app.worktree_filter_text),
            Action::EnterFilterMode,
        ));
    }
    let next_tab = app.next_tab_from(DashboardTab::Worktrees).label();
    items.extend([
        FooterItem::action(format!("Tab {next_tab}"), Action::SwitchTab),
        FooterItem::action("q Quit", Action::Quit),
    ]);
    items
}

fn web_footer_item(running: bool) -> FooterItem {
    let state = if running { "on" } else { "off" };
    FooterItem::action(format!("W Web ({state})"), Action::ToggleWebPanel)
}

fn usage_footer_items(next_tab: &str, web_running: bool) -> Vec<FooterItem> {
    vec![
        FooterItem::label("j/k Scroll"),
        FooterItem::label("PgUp/PgDn Page"),
        FooterItem::action("r Refresh", Action::RefreshUsage),
        web_footer_item(web_running),
        FooterItem::action(format!("Tab {next_tab}"), Action::SwitchTab),
        FooterItem::action("q Quit", Action::Quit),
    ]
}

fn chat_footer_items(app: &App, footer: Rect) -> Vec<FooterItem> {
    let next_tab = app.next_tab_from(DashboardTab::Chat).label();
    chat_footer_hints(&app.chat.view, next_tab, app.web_running, footer.width)
        .into_iter()
        .map(|hint| FooterItem::action(hint.text(), hint.action))
        .collect()
}

fn graph_footer_items(app: &App, footer: Rect) -> Vec<FooterItem> {
    graph_footer_hints(app, footer.width)
        .into_iter()
        .map(|hint| match hint.action.clone() {
            Some(action) => FooterItem::action(hint.text(), action),
            None => FooterItem::label(hint.text()),
        })
        .collect()
}

fn costs_footer_items(app: &App) -> Vec<FooterItem> {
    let next_tab = app.next_tab_from(DashboardTab::Costs).label();
    vec![
        FooterItem::label("PgUp/PgDn Detail"),
        FooterItem::action("g Group", Action::CycleCostsGroupBy),
        FooterItem::action("w Window", Action::CycleCostsWindow),
        FooterItem::action("r Refresh", Action::RefreshCosts),
        web_footer_item(app.web_running),
        FooterItem::action(format!("Tab {next_tab}"), Action::SwitchTab),
        FooterItem::action("q Quit", Action::Quit),
    ]
}
fn diff_target_at(area: Rect, diff: &super::diff::DiffView, column: u16, row: u16) -> MouseTarget {
    if !contains(area, column, row) {
        return MouseTarget::None;
    }
    let chunks = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(area);
    if row == chunks[1].y {
        return footer_target_at(area.x + 2, column, &diff_footer_items(diff));
    }
    if diff.file_list.is_empty() {
        return MouseTarget::Diff;
    }
    let content =
        Layout::horizontal([Constraint::Min(40), Constraint::Percentage(25)]).split(chunks[0]);
    if contains(content[1], column, row) {
        let first_row = content[1].y.saturating_add(1);
        if row >= first_row {
            let index = usize::from(row - first_row);
            if index < diff.file_list.len() {
                return MouseTarget::DiffFile(index);
            }
        }
        return MouseTarget::DiffFile(diff.file_list.len());
    }
    MouseTarget::Diff
}

fn diff_footer_items(diff: &super::diff::DiffView) -> Vec<FooterItem> {
    let toggle = FooterItem::action(
        format!("v {}", diff.canvas.toggle_label()),
        Action::ToggleDiffLayout,
    );
    if diff.patch_mode {
        if diff.comment_input.is_some() {
            return vec![
                FooterItem::action("Enter Send", Action::SendComment),
                FooterItem::action("Esc Cancel", Action::CancelComment),
            ];
        }
        let mut items = vec![
            FooterItem::action("y Stage", Action::StageAndNext),
            FooterItem::action("n Skip", Action::SkipHunk),
        ];
        if !diff.staged_hunks.is_empty() {
            items.push(FooterItem::action("u Undo", Action::UndoStagedHunk));
        }
        items.extend([
            FooterItem::action("s Split", Action::SplitHunk),
            FooterItem::action("o Comment", Action::StartComment),
            FooterItem::label("j/k Nav"),
            toggle,
            FooterItem::action("q Quit", Action::ExitPatchMode),
        ]);
        return items;
    }

    let mut items = vec![FooterItem::action(
        "Tab WIP | review",
        Action::ToggleDiffType,
    )];
    if !diff.is_branch_diff && (diff.lines_added > 0 || diff.lines_removed > 0) {
        items.push(FooterItem::action("a Patch", Action::EnterPatchMode));
    }
    items.extend([
        FooterItem::label("j/k Scroll"),
        toggle,
        FooterItem::action("c Commit", Action::SendCommitDiff),
        FooterItem::action("m Merge", Action::TriggerMergeDiff),
        FooterItem::action("q Close", Action::CloseDiff),
    ]);
    items
}

fn footer_target_at(start: u16, column: u16, items: &[FooterItem]) -> MouseTarget {
    let mut x = start;
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            x = x.saturating_add(3);
        }
        let end = x.saturating_add(item.text.width() as u16);
        if (x..end).contains(&column) {
            return item
                .action
                .clone()
                .map(MouseTarget::Action)
                .unwrap_or(MouseTarget::None);
        }
        x = end;
    }
    MouseTarget::None
}

fn contains(area: Rect, column: u16, row: u16) -> bool {
    column >= area.x && column < area.right() && row >= area.y && row < area.bottom()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::dashboard::diff::{DiffView, FileEntry};
    use std::path::PathBuf;

    fn diff_view() -> DiffView {
        DiffView {
            content: String::new(),
            canvas: Default::default(),
            scroll: 0,
            line_count: 0,
            viewport_height: 20,
            title: "Diff".into(),
            worktree_path: PathBuf::new(),
            pane_id: String::new(),
            is_branch_diff: false,
            lines_added: 0,
            lines_removed: 0,
            patch_mode: false,
            hunks: Vec::new(),
            current_hunk: 0,
            hunks_total: 0,
            hunks_processed: 0,
            staged_hunks: Vec::new(),
            comment_input: None,
            file_list: Vec::new(),
            remote: None,
        }
    }

    #[test]
    fn row_context_menu_stays_on_screen_and_hit_tests_items() {
        let terminal = Rect::new(0, 0, 80, 24);
        let menu = RowContextMenu {
            kind: RowContextKind::Worktree,
            commands: worktree_context_commands(),
            cursor: 0,
            column: 79,
            row: 23,
        };
        let area = menu.area(terminal);

        assert!(area.right() <= terminal.right());
        assert!(area.bottom() <= terminal.bottom());
        assert_eq!(menu.item_at(terminal, area.x + 1, area.y + 1), Some(0));
        assert_eq!(menu.item_at(terminal, area.x, area.y), None);
    }

    #[test]
    fn row_context_menu_names_what_kill_will_close() {
        let label = |is_orchestrator| {
            agent_context_commands(is_orchestrator)
                .into_iter()
                .find(|command| command.action == Action::KillSelected)
                .map(|command| command.label)
        };
        assert_eq!(label(true), Some("Kill orchestrator"));
        assert_eq!(label(false), Some("Kill agent"));
    }

    #[test]
    fn row_context_commands_are_specific_to_each_list() {
        let agent = agent_context_commands(false);
        let worktree = worktree_context_commands();

        assert!(
            agent
                .iter()
                .any(|command| command.action == Action::KillSelected)
        );
        assert!(
            !worktree
                .iter()
                .any(|command| command.action == Action::KillSelected)
        );
        assert!(
            worktree
                .iter()
                .any(|command| { command.action == Action::CloseSelectedWorktreeWindow })
        );
    }

    #[test]
    fn repeated_row_clicks_activate_within_double_click_window() {
        let mut previous = None;
        let now = Instant::now();
        let id = MouseRowId::Agent("%1".into());

        assert!(!register_row_click(&mut previous, id.clone(), now));
        assert!(register_row_click(
            &mut previous,
            id,
            now + Duration::from_millis(400)
        ));
        assert!(previous.is_none());
    }

    #[test]
    fn row_wheel_scrolling_stops_at_list_boundaries() {
        assert_eq!(scrolled_index(Some(0), 3, false), Some(0));
        assert_eq!(scrolled_index(Some(2), 3, true), Some(2));
        assert_eq!(scrolled_index(Some(1), 3, false), Some(0));
        assert_eq!(scrolled_index(Some(1), 3, true), Some(2));
        assert_eq!(scrolled_index(None, 0, true), None);
    }

    #[test]
    fn mouse_events_route_by_kind() {
        assert_eq!(
            route_mouse(MouseEventKind::Down(MouseButton::Left)),
            MouseInput::Activate
        );
        assert_eq!(route_mouse(MouseEventKind::ScrollUp), MouseInput::ScrollUp);
        assert_eq!(
            route_mouse(MouseEventKind::Down(MouseButton::Right)),
            MouseInput::Context
        );
    }

    #[test]
    fn hidden_worktrees_tab_is_not_hit_tested_and_shifts_later_tabs() {
        let surface = SurfaceLayout {
            area: Rect::new(0, 0, 100, 24),
            active_tab: DashboardTab::Agents,
            bots_label: "Bots".to_string(),
            has_worktrees_tab: false,
            has_usage_tab: true,
            has_costs_tab: true,
            has_chat_tab: false,
            supports_preview: true,
            preview_size: 40,
            layout: DashboardLayout::Stacked,
            offset: 0,
            count: 20,
            heading_rows: Vec::new(),
            foreman_lines: 0,
            foreman_multi: false,
            foreman_visible_count: 0,
        };
        assert_eq!(
            dashboard_surface_target(&surface, (3, 0)),
            MouseTarget::Tab(DashboardTab::Agents)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (12, 0)),
            MouseTarget::Tab(DashboardTab::Graph)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (20, 0)),
            MouseTarget::Tab(DashboardTab::Bots)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (27, 0)),
            MouseTarget::Tab(DashboardTab::Usage)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (35, 0)),
            MouseTarget::Tab(DashboardTab::Costs)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (41, 0)),
            MouseTarget::None
        );
    }

    #[test]
    fn the_foreman_row_shifts_the_agent_rows_down() {
        let surface = SurfaceLayout {
            area: Rect::new(0, 0, 100, 24),
            active_tab: DashboardTab::Agents,
            bots_label: "Bots".to_string(),
            has_worktrees_tab: false,
            has_usage_tab: false,
            has_costs_tab: false,
            has_chat_tab: false,
            supports_preview: true,
            preview_size: 40,
            layout: DashboardLayout::Stacked,
            offset: 0,
            count: 5,
            heading_rows: Vec::new(),
            foreman_lines: 2,
            foreman_multi: false,
            foreman_visible_count: 1,
        };
        let first_row = dashboard_outer_areas(surface.area)[1].y + TABLE_HEADER_HEIGHT;

        let foreman_row = dashboard_outer_areas(surface.area)[1].y;
        for line in 0..2 {
            assert_eq!(
                dashboard_surface_target(&surface, (3, foreman_row + line)),
                MouseTarget::Action(Action::OpenForeman)
            );
        }
        assert_eq!(
            dashboard_surface_target(&surface, (3, foreman_row + 2)),
            MouseTarget::None
        );
        assert_eq!(
            dashboard_surface_target(&surface, (3, first_row + 2)),
            MouseTarget::Row(0)
        );
    }

    #[test]
    fn clicking_multi_repo_foreman_rows_targets_each_repo_and_overflow() {
        let surface = SurfaceLayout {
            area: Rect::new(0, 0, 80, 24),
            active_tab: DashboardTab::Agents,
            bots_label: "Bots".to_string(),
            has_worktrees_tab: false,
            has_usage_tab: false,
            has_costs_tab: false,
            has_chat_tab: false,
            supports_preview: true,
            preview_size: 40,
            layout: DashboardLayout::Stacked,
            offset: 0,
            count: 5,
            heading_rows: Vec::new(),
            foreman_lines: 4,
            foreman_multi: true,
            foreman_visible_count: 6,
        };
        let foreman_y = dashboard_outer_areas(surface.area)[1].y;
        assert_eq!(
            dashboard_surface_target(&surface, (3, foreman_y)),
            MouseTarget::Action(Action::OpenForemanRepo(0))
        );
        assert_eq!(
            dashboard_surface_target(&surface, (3, foreman_y + 2)),
            MouseTarget::Action(Action::OpenForemanRepo(2))
        );
        assert_eq!(
            dashboard_surface_target(&surface, (3, foreman_y + 3)),
            MouseTarget::Action(Action::OpenForeman)
        );
    }

    #[test]
    fn dashboard_tabs_and_visible_rows_are_hit_tested() {
        let surface = SurfaceLayout {
            area: Rect::new(0, 0, 100, 24),
            active_tab: DashboardTab::Agents,
            bots_label: "Bots".to_string(),
            has_worktrees_tab: true,
            has_usage_tab: false,
            has_costs_tab: false,
            has_chat_tab: false,
            supports_preview: true,
            preview_size: 40,
            layout: DashboardLayout::Stacked,
            offset: 7,
            count: 20,
            heading_rows: Vec::new(),
            foreman_lines: 0,
            foreman_multi: false,
            foreman_visible_count: 0,
        };

        assert_eq!(
            dashboard_surface_target(&surface, (3, 0)),
            MouseTarget::Tab(DashboardTab::Agents)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (12, 0)),
            MouseTarget::Tab(DashboardTab::Graph)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (20, 0)),
            MouseTarget::Tab(DashboardTab::Bots)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (27, 0)),
            MouseTarget::Tab(DashboardTab::Worktrees)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (39, 0)),
            MouseTarget::None
        );
        assert_eq!(
            dashboard_surface_target(&surface, (4, 3)),
            MouseTarget::Row(7)
        );

        let with_usage = SurfaceLayout {
            bots_label: surface.bots_label.clone(),
            has_worktrees_tab: true,
            has_usage_tab: true,
            heading_rows: Vec::new(),
            ..surface.clone()
        };
        assert_eq!(
            dashboard_surface_target(&with_usage, (38, 0)),
            MouseTarget::Tab(DashboardTab::Usage)
        );
        assert_eq!(
            dashboard_surface_target(&with_usage, (42, 0)),
            MouseTarget::Tab(DashboardTab::Usage)
        );
        assert_eq!(
            dashboard_surface_target(&with_usage, (43, 0)),
            MouseTarget::None
        );
        let with_costs = SurfaceLayout {
            bots_label: surface.bots_label.clone(),
            has_costs_tab: true,
            has_chat_tab: false,
            heading_rows: Vec::new(),
            ..surface.clone()
        };
        assert_eq!(
            dashboard_surface_target(&with_costs, (38, 0)),
            MouseTarget::Tab(DashboardTab::Costs)
        );
        let with_both = SurfaceLayout {
            bots_label: surface.bots_label.clone(),
            has_worktrees_tab: true,
            has_usage_tab: true,
            has_costs_tab: true,
            has_chat_tab: false,
            heading_rows: Vec::new(),
            ..surface.clone()
        };
        assert_eq!(
            dashboard_surface_target(&with_both, (46, 0)),
            MouseTarget::Tab(DashboardTab::Costs)
        );
        assert_eq!(
            dashboard_surface_target(&with_both, (50, 0)),
            MouseTarget::Tab(DashboardTab::Costs)
        );

        let with_bots_count = SurfaceLayout {
            bots_label: "Bots 12".to_string(),
            has_worktrees_tab: true,
            has_usage_tab: false,
            has_costs_tab: false,
            has_chat_tab: false,
            heading_rows: Vec::new(),
            ..surface.clone()
        };
        assert_eq!(
            dashboard_surface_target(&with_bots_count, (25, 0)),
            MouseTarget::Tab(DashboardTab::Bots)
        );
        assert_eq!(
            dashboard_surface_target(&with_bots_count, (29, 0)),
            MouseTarget::Tab(DashboardTab::Worktrees)
        );

        let on_costs = SurfaceLayout {
            active_tab: DashboardTab::Costs,
            has_costs_tab: true,
            has_chat_tab: false,
            heading_rows: Vec::new(),
            ..surface
        };
        assert_eq!(
            dashboard_surface_target(&on_costs, (4, 3)),
            MouseTarget::None
        );
        assert_eq!(
            dashboard_surface_target(&on_costs, (4, 4)),
            MouseTarget::Row(7)
        );

        let on_usage = SurfaceLayout {
            active_tab: DashboardTab::Usage,
            ..with_usage
        };
        assert_eq!(
            dashboard_surface_target(&on_usage, (10, 5)),
            MouseTarget::Usage
        );
    }

    #[test]
    fn dashboard_preview_is_a_distinct_scroll_target() {
        let surface = SurfaceLayout {
            area: Rect::new(0, 0, 100, 24),
            active_tab: DashboardTab::Agents,
            bots_label: "Bots".to_string(),
            has_worktrees_tab: true,
            has_usage_tab: false,
            has_costs_tab: false,
            has_chat_tab: false,
            supports_preview: true,
            preview_size: 50,
            layout: DashboardLayout::Stacked,
            offset: 0,
            count: 10,
            heading_rows: Vec::new(),
            foreman_lines: 0,
            foreman_multi: false,
            foreman_visible_count: 0,
        };

        assert_eq!(
            dashboard_surface_target(&surface, (20, 18)),
            MouseTarget::Preview
        );
    }

    #[test]
    fn side_by_side_preview_and_rows_are_hit_tested() {
        let surface = SurfaceLayout {
            area: Rect::new(0, 0, 100, 24),
            active_tab: DashboardTab::Agents,
            bots_label: "Bots".to_string(),
            has_worktrees_tab: true,
            has_usage_tab: false,
            has_costs_tab: false,
            has_chat_tab: false,
            supports_preview: true,
            preview_size: 60,
            layout: DashboardLayout::SideBySide,
            offset: 7,
            count: 30,
            heading_rows: Vec::new(),
            foreman_lines: 0,
            foreman_multi: false,
            foreman_visible_count: 0,
        };
        assert_eq!(
            dashboard_surface_target(&surface, (20, 3)),
            MouseTarget::Preview
        );
        assert_eq!(
            dashboard_surface_target(&surface, (70, 3)),
            MouseTarget::Row(7)
        );
        assert_eq!(
            dashboard_surface_target(&surface, (70, 20)),
            MouseTarget::Row(15)
        );
        let no_preview = SurfaceLayout {
            supports_preview: false,
            heading_rows: Vec::new(),
            ..surface
        };
        assert_eq!(
            dashboard_surface_target(&no_preview, (20, 3)),
            MouseTarget::Row(7)
        );
    }

    #[test]
    fn filter_footer_routes_accept_and_clear_controls() {
        assert_eq!(
            filter_footer_target(0, 10, 4),
            MouseTarget::Action(Action::AcceptFilter)
        );
        assert_eq!(
            filter_footer_target(0, 25, 4),
            MouseTarget::Action(Action::ClearFilter)
        );
    }

    #[test]
    fn footer_targets_actions_and_ignores_labels() {
        let items = vec![
            FooterItem::action("a Add", Action::AddWorktree),
            FooterItem::label("PgUp/PgDn Page"),
            FooterItem::action("q Quit", Action::Quit),
        ];

        assert_eq!(
            footer_target_at(2, 3, &items),
            MouseTarget::Action(Action::AddWorktree)
        );
        assert_eq!(footer_target_at(2, 12, &items), MouseTarget::None);
        assert_eq!(
            footer_target_at(2, 29, &items),
            MouseTarget::Action(Action::Quit)
        );
    }

    use crate::command::dashboard::layout::REMOTE_TIP_WIDTH;

    fn agent_items() -> Vec<FooterItem> {
        vec![
            FooterItem::action("i Input", Action::EnterInputMode),
            FooterItem::action("d Diff", Action::LoadWipDiff),
            FooterItem::action("o PR", Action::OpenPr),
            FooterItem::action("n Orchestrator", Action::LaunchOrchestrator),
            FooterItem::action("C Project codemaxxing (off)", Action::ToggleCodemaxxing),
            FooterItem::action("W Web (off)", Action::ToggleWebPanel),
            FooterItem::action("X Kill", Action::KillSelected),
            FooterItem::action("Tab Worktrees", Action::SwitchTab),
            FooterItem::action("q Quit", Action::Quit),
        ]
    }

    fn tip_target(width: u16, column: u16) -> MouseTarget {
        agent_footer_target_with_tip(Rect::new(0, 23, width, 1), agent_items(), 7, column)
    }

    #[test]
    fn remote_tip_keys_are_hit_tested_at_every_width_that_shows_it() {
        for width in [170, 120, 80] {
            let tip_x = width - FOOTER_HELP_WIDTH - REMOTE_TIP_WIDTH;
            assert_eq!(tip_target(width, tip_x), MouseTarget::None, "{width}");
            for offset in [
                REMOTE_TIP_GUIDE_COLUMNS.start,
                REMOTE_TIP_GUIDE_COLUMNS.end - 1,
            ] {
                assert_eq!(
                    tip_target(width, tip_x + offset),
                    MouseTarget::Action(Action::OpenRemoteGuide),
                    "{width}"
                );
            }
            assert_eq!(
                tip_target(width, tip_x + REMOTE_TIP_HIDE_COLUMNS.start),
                MouseTarget::Action(Action::DismissRemoteTip),
                "{width}"
            );
        }
    }

    #[test]
    fn hints_beside_the_tip_follow_the_compact_footer() {
        assert_eq!(tip_target(80, 2), MouseTarget::Action(Action::SwitchTab));
        assert_eq!(
            tip_target(80, 2 + 13 + 3),
            MouseTarget::Action(Action::Quit)
        );
        let tab = 2 + 7 + 3 + 6 + 3 + 4 + 3 + 14 + 3;
        assert_eq!(tip_target(120, tab), MouseTarget::Action(Action::SwitchTab));
    }

    #[test]
    fn clicking_codemaxxing_footer_item_dispatches_toggle() {
        let items = agent_items();
        let codemaxxing_start = 2 + 7 + 3 + 6 + 3 + 4 + 3 + 14 + 3;
        assert_eq!(
            footer_target_at(2, codemaxxing_start, &items),
            MouseTarget::Action(Action::ToggleCodemaxxing)
        );
        assert_eq!(
            footer_target_at(
                2,
                codemaxxing_start + "C Project codemaxxing (off)".len() as u16 - 1,
                &items
            ),
            MouseTarget::Action(Action::ToggleCodemaxxing)
        );

        let worktree_items = vec![
            FooterItem::action("a Add", Action::AddWorktree),
            FooterItem::action("r Remove", Action::RemoveSelectedWorktree),
            FooterItem::action("R Sweep", Action::StartSweep),
            FooterItem::action("c Close", Action::CloseSelectedWorktreeWindow),
            FooterItem::action("o PR", Action::OpenPr),
            FooterItem::action("C Project codemaxxing (on)", Action::ToggleCodemaxxing),
            FooterItem::action("p Project", Action::ShowProjectPicker),
            FooterItem::action("Tab Agents", Action::SwitchTab),
            FooterItem::action("q Quit", Action::Quit),
        ];
        let wt_start = 2 + 5 + 3 + 8 + 3 + 7 + 3 + 7 + 3 + 4 + 3;
        assert_eq!(
            footer_target_at(2, wt_start, &worktree_items),
            MouseTarget::Action(Action::ToggleCodemaxxing)
        );
    }

    #[test]
    fn very_narrow_footers_keep_their_hints_without_the_tip() {
        let footer = Rect::new(0, 23, 50, 1);
        assert_eq!(
            remote_tip_footer(footer, &item_widths(&agent_items()), 7),
            None
        );
        assert_eq!(
            tip_target(50, 2),
            MouseTarget::Action(Action::EnterInputMode)
        );
        for column in 0..50 {
            assert!(
                !matches!(
                    tip_target(50, column),
                    MouseTarget::Action(Action::OpenRemoteGuide | Action::DismissRemoteTip)
                ),
                "{column}"
            );
        }
    }

    #[test]
    fn input_footer_exit_target_tracks_key_label_width() {
        for label in ["Esc", "Ctrl+q"] {
            let start = 10;
            let first = start + 43;
            let end = first + UnicodeWidthStr::width(label) as u16 + 5;
            assert_eq!(
                input_footer_target(start, first - 1, label),
                MouseTarget::None
            );
            for column in first..end {
                assert_eq!(
                    input_footer_target(start, column, label),
                    MouseTarget::Action(Action::ExitInputMode)
                );
            }
            assert_eq!(input_footer_target(start, end, label), MouseTarget::None);
        }
    }

    #[test]
    fn diff_file_rows_are_hit_tested_inside_sidebar() {
        let mut diff = diff_view();
        diff.file_list = vec![
            FileEntry {
                filename: "src/one.rs".into(),
                start_line: 4,
                lines_added: 1,
                lines_removed: 0,
                is_new: false,
            },
            FileEntry {
                filename: "src/two.rs".into(),
                start_line: 12,
                lines_added: 2,
                lines_removed: 1,
                is_new: false,
            },
        ];
        let area = Rect::new(0, 0, 100, 24);

        assert_eq!(diff_target_at(area, &diff, 90, 1), MouseTarget::DiffFile(0));
        assert_eq!(diff_target_at(area, &diff, 90, 2), MouseTarget::DiffFile(1));
        assert_eq!(diff_target_at(area, &diff, 20, 2), MouseTarget::Diff);
    }

    #[test]
    fn diff_footer_routes_visible_controls() {
        let diff = diff_view();
        let items = diff_footer_items(&diff);

        assert_eq!(
            footer_target_at(2, 3, &items),
            MouseTarget::Action(Action::ToggleDiffType)
        );
    }

    #[test]
    fn usage_footer_routes_refresh_and_tab_controls() {
        let items = usage_footer_items("Agents", false);
        let refresh_x = 2 + 10 + 3 + 14 + 3;
        assert_eq!(
            footer_target_at(2, refresh_x, &items),
            MouseTarget::Action(Action::RefreshUsage)
        );
        let web_x = refresh_x + 9 + 3;
        assert_eq!(
            footer_target_at(2, web_x, &items),
            MouseTarget::Action(Action::ToggleWebPanel)
        );
        let tab_x = web_x + 11 + 3;
        assert_eq!(
            footer_target_at(2, tab_x, &items),
            MouseTarget::Action(Action::SwitchTab)
        );
    }

    #[test]
    fn agent_footer_clicks_hit_approve_merge_and_following_items() {
        use crate::command::dashboard::layout::{AgentFooterState, agent_footer_hints_for};

        let cases = [
            (
                true,
                true,
                vec![
                    ("i Input", Action::EnterInputMode),
                    ("a Approve", Action::ApproveSelected),
                    ("M Merge PR", Action::MergePr),
                    ("d Diff", Action::LoadWipDiff),
                    ("o PR", Action::OpenPr),
                    ("n Orchestrator", Action::LaunchOrchestrator),
                    ("C Project codemaxxing (off)", Action::ToggleCodemaxxing),
                    ("W Web (off)", Action::ToggleWebPanel),
                    ("X Kill", Action::KillSelected),
                    ("Tab Worktrees", Action::SwitchTab),
                    ("q Quit", Action::Quit),
                ],
            ),
            (
                true,
                false,
                vec![
                    ("i Input", Action::EnterInputMode),
                    ("a Approve", Action::ApproveSelected),
                    ("d Diff", Action::LoadWipDiff),
                    ("o PR", Action::OpenPr),
                    ("n Orchestrator", Action::LaunchOrchestrator),
                    ("C Project codemaxxing (off)", Action::ToggleCodemaxxing),
                    ("W Web (off)", Action::ToggleWebPanel),
                    ("X Kill", Action::KillSelected),
                    ("Tab Worktrees", Action::SwitchTab),
                    ("q Quit", Action::Quit),
                ],
            ),
            (
                false,
                true,
                vec![
                    ("i Input", Action::EnterInputMode),
                    ("M Merge PR", Action::MergePr),
                    ("d Diff", Action::LoadWipDiff),
                    ("o PR", Action::OpenPr),
                    ("n Orchestrator", Action::LaunchOrchestrator),
                    ("C Project codemaxxing (off)", Action::ToggleCodemaxxing),
                    ("W Web (off)", Action::ToggleWebPanel),
                    ("X Kill", Action::KillSelected),
                    ("Tab Worktrees", Action::SwitchTab),
                    ("q Quit", Action::Quit),
                ],
            ),
        ];

        for (can_approve, can_merge, expected) in cases {
            let hints = agent_footer_hints_for(AgentFooterState {
                can_approve,
                can_merge,
                codemaxxing: ("Project codemaxxing", false),
                web_running: false,
                foreman: false,
                filter_text: "",
                next_tab: Some("Worktrees"),
                selected_recoverable: false,
                recoverable_count: 0,
            });
            let items = agent_footer_items_from(hints);
            assert_eq!(items.len(), expected.len());

            let mut col = 2u16;
            for (idx, (expected_text, expected_action)) in expected.iter().enumerate() {
                assert_eq!(items[idx].text, *expected_text);
                let width = expected_text.width() as u16;
                assert_eq!(
                    footer_target_at(2, col, &items),
                    MouseTarget::Action(expected_action.clone()),
                    "start of {expected_text} (approve={can_approve}, merge={can_merge})"
                );
                assert_eq!(
                    footer_target_at(2, col + width - 1, &items),
                    MouseTarget::Action(expected_action.clone()),
                    "end of {expected_text} (approve={can_approve}, merge={can_merge})"
                );
                if idx + 1 < expected.len() {
                    assert_eq!(
                        footer_target_at(2, col + width + 1, &items),
                        MouseTarget::None,
                        "separator after {expected_text}"
                    );
                }
                col += width + 3;
            }
        }
    }

    #[test]
    fn agent_footer_with_tip_hits_approve_and_merge() {
        use crate::command::dashboard::layout::{AgentFooterState, agent_footer_hints_for};

        let items = agent_footer_items_from(agent_footer_hints_for(AgentFooterState {
            can_approve: true,
            can_merge: true,
            codemaxxing: ("Project codemaxxing", false),
            web_running: false,
            foreman: false,
            filter_text: "",
            next_tab: Some("Worktrees"),
            selected_recoverable: false,
            recoverable_count: 0,
        }));
        let footer = Rect::new(0, 23, 200, 1);

        let approve_x = 2 + 7 + 3;
        let merge_x = approve_x + 9 + 3;
        let diff_x = merge_x + 10 + 3;
        assert_eq!(
            agent_footer_target_with_tip(footer, items.clone(), 7, approve_x),
            MouseTarget::Action(Action::ApproveSelected)
        );
        assert_eq!(
            agent_footer_target_with_tip(footer, items.clone(), 7, merge_x),
            MouseTarget::Action(Action::MergePr)
        );
        assert_eq!(
            agent_footer_target_with_tip(footer, items, 7, diff_x),
            MouseTarget::Action(Action::LoadWipDiff)
        );
    }

    #[test]
    fn recoverable_footer_hints_are_clickable() {
        use crate::command::dashboard::layout::{AgentFooterState, agent_footer_hints_for};

        let items = agent_footer_items_from(agent_footer_hints_for(AgentFooterState {
            can_approve: false,
            can_merge: false,
            codemaxxing: ("Project codemaxxing", false),
            web_running: false,
            foreman: false,
            filter_text: "",
            next_tab: None,
            selected_recoverable: true,
            recoverable_count: 2,
        }));
        let resurrect_all_x = 2 + 11 + 3;

        assert_eq!(
            footer_target_at(2, 2, &items),
            MouseTarget::Action(Action::ResurrectSelected)
        );
        assert_eq!(
            footer_target_at(2, resurrect_all_x, &items),
            MouseTarget::Action(Action::ResurrectAll)
        );
    }
}
