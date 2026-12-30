use super::app::{
    App, BotSection, BotsCommand, ChatTab, CommandPaletteState, DashboardTab, FilterEdit,
    GraphCommand, PaletteCommand, ViewMode, bot_offers,
};
use super::diff_ops::DiffOps;
use super::foreman_panel::Offer;
use super::keymap::Context;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    ShowHelp,
    Quit,

    Next,
    Previous,
    SelectIndex(usize),

    SwitchTab,
    RefreshUsage,
    RefreshCosts,
    CycleCostsGroupBy,
    CycleCostsWindow,
    CostsNext,
    CostsPrevious,

    CycleColorScheme,
    ToggleCodemaxxing,
    CycleSortMode,
    EnterInputMode,
    ExitInputMode,
    ScrollPreviewUp,
    ScrollPreviewDown,
    IncreasePreviewSize,
    DecreasePreviewSize,
    LoadWipDiff,
    OpenRemoteGuide,
    DismissRemoteTip,
    SendCommitDashboard,
    TriggerMergeDashboard,
    KillSelected,
    ApproveSelected,
    MergePr,

    SendKey(String),

    CloseDiff,
    ScrollUp,
    ScrollDown,
    ScrollPageUp,
    ScrollPageDown,
    ToggleDiffType,
    ToggleDiffLayout,
    EnterPatchMode,
    SendCommitDiff,
    TriggerMergeDiff,

    StageAndNext,
    SkipHunk,
    UndoStagedHunk,
    SplitHunk,
    StartComment,
    PrevHunk,
    NextHunk,
    ExitPatchMode,

    OpenPr,
    OpenPrChecks,
    LaunchOrchestrator,

    WorktreeNext,
    WorktreePrevious,
    WorktreeSelectIndex(usize),
    RemoveSelectedWorktree,
    CloseSelectedWorktreeWindow,
    StartSweep,
    CycleWorktreeSortMode,
    ShowProjectPicker,
    ShowBaseBranchPicker,
    AddWorktree,

    EnterFilterMode,
    AcceptFilter,
    ClearFilter,
    FilterAppendChar(char),
    FilterDeleteChar,

    CancelComment,
    SendComment,
    DeleteChar,
    AppendChar(char),

    ToggleWebPanel,
    OpenWebGraph,

    GoToBots,

    ResurrectSelected,
    ResurrectAll,

    ShowCommandPalette,
    NewChat,
    RetryChat,

    Graph(GraphCommand),
    Bots(BotsCommand),
    ViewInGraph,
}

pub fn apply_action(app: &mut App, action: Action) -> bool {
    if matches!(
        action,
        Action::EnterInputMode
            | Action::LoadWipDiff
            | Action::SendCommitDashboard
            | Action::TriggerMergeDashboard
            | Action::KillSelected
            | Action::ApproveSelected
            | Action::MergePr
    ) && app.active_tab == DashboardTab::Agents
        && let Some(remote) = app.selected_detached()
    {
        if action == Action::EnterInputMode {
            app.open_detached(&remote);
        } else {
            app.report_detached(&remote);
        }
        return false;
    }
    if app.active_tab == DashboardTab::Agents && app.selected_recoverable().is_some() {
        match action {
            Action::EnterInputMode => {
                app.resurrect_selected();
                return false;
            }
            Action::LoadWipDiff
            | Action::SendCommitDashboard
            | Action::TriggerMergeDashboard
            | Action::KillSelected
            | Action::ApproveSelected
            | Action::MergePr
            | Action::RemoveSelectedWorktree
            | Action::ShowBaseBranchPicker
            | Action::OpenPr
            | Action::OpenPrChecks
            | Action::ViewInGraph => {
                app.report_not_running();
                return false;
            }
            _ => {}
        }
    }
    match action {
        Action::ShowHelp => {
            app.show_help = true;
            false
        }
        Action::ToggleWebPanel => {
            app.open_web_panel();
            false
        }
        Action::OpenWebGraph => {
            app.open_web_graph();
            false
        }
        Action::GoToBots => {
            app.go_to_bots();
            false
        }
        Action::Quit => {
            match app.active_tab {
                DashboardTab::Agents => {
                    if !app.filter_text.is_empty() {
                        app.filter_text.clear();
                        app.apply_filters();
                    } else {
                        app.should_quit = true;
                    }
                }
                DashboardTab::Worktrees => {
                    if !app.worktree_filter_text.is_empty() {
                        app.worktree_filter_text.clear();
                        app.trigger_worktree_refetch();
                    } else {
                        app.should_quit = true;
                    }
                }
                DashboardTab::Graph
                | DashboardTab::Bots
                | DashboardTab::Usage
                | DashboardTab::Costs
                | DashboardTab::Chat => {
                    app.should_quit = true;
                }
            }
            false
        }

        Action::Next => {
            app.next();
            false
        }
        Action::Previous => {
            app.previous();
            false
        }
        Action::SelectIndex(idx) => {
            app.select_agent(idx);
            false
        }

        Action::CycleColorScheme => {
            app.cycle_color_scheme();
            false
        }
        Action::ToggleCodemaxxing => {
            app.toggle_codemaxxing();
            false
        }
        Action::ResurrectSelected => {
            app.resurrect_selected();
            false
        }
        Action::ResurrectAll => {
            app.request_resurrect_all();
            false
        }
        Action::CycleSortMode => {
            app.cycle_sort_mode();
            false
        }
        Action::EnterInputMode => {
            if app.focused_chat().is_some() {
                app.type_to_chat();
            } else if app.table_state.selected().is_some() && !app.agents.is_empty() {
                app.input_mode = true;
            }
            false
        }
        Action::ExitInputMode => {
            app.input_mode = false;
            false
        }
        Action::ScrollPreviewUp => {
            app.scroll_preview_up(app.preview_height, app.preview_line_count);
            false
        }
        Action::ScrollPreviewDown => {
            app.scroll_preview_down(app.preview_height, app.preview_line_count);
            false
        }
        Action::IncreasePreviewSize => {
            app.increase_preview_size();
            false
        }
        Action::DecreasePreviewSize => {
            app.decrease_preview_size();
            false
        }
        Action::LoadWipDiff => {
            app.load_diff(false);
            false
        }
        Action::SendCommitDashboard => {
            app.send_commit_to_selected();
            false
        }
        Action::TriggerMergeDashboard => {
            app.trigger_merge_for_selected();
            false
        }
        Action::KillSelected => {
            app.kill_selected();
            false
        }
        Action::ApproveSelected => {
            app.approve_selected();
            false
        }
        Action::MergePr => {
            app.merge_pr_selected();
            false
        }
        Action::OpenRemoteGuide => {
            app.open_remote_guide();
            false
        }
        Action::DismissRemoteTip => {
            app.dismiss_remote_tip();
            false
        }

        Action::OpenPr => {
            app.open_pr_for_selected();
            false
        }
        Action::OpenPrChecks => {
            app.open_pr_checks_for_selected();
            false
        }
        Action::LaunchOrchestrator => {
            app.trigger_orchestrator();
            false
        }

        Action::SwitchTab => {
            app.switch_tab();
            false
        }
        Action::RefreshUsage => {
            app.refresh_usage_now();
            false
        }
        Action::RefreshCosts => {
            app.refresh_costs_now();
            false
        }
        Action::CycleCostsGroupBy => {
            app.cycle_costs_group_by();
            false
        }
        Action::CycleCostsWindow => {
            app.cycle_costs_window();
            false
        }
        Action::CostsNext => {
            app.costs_next();
            false
        }
        Action::CostsPrevious => {
            app.costs_previous();
            false
        }

        Action::WorktreeNext => {
            app.worktree_next();
            false
        }
        Action::WorktreePrevious => {
            app.worktree_previous();
            false
        }
        Action::WorktreeSelectIndex(idx) => {
            app.select_worktree(idx);
            false
        }
        Action::RemoveSelectedWorktree => {
            app.remove_selected_worktree();
            false
        }
        Action::CloseSelectedWorktreeWindow => {
            app.close_selected_worktree_window();
            false
        }
        Action::StartSweep => {
            app.start_sweep();
            false
        }
        Action::CycleWorktreeSortMode => {
            app.cycle_worktree_sort_mode();
            false
        }
        Action::ShowProjectPicker => {
            app.show_project_picker();
            false
        }
        Action::ShowBaseBranchPicker => {
            app.show_base_branch_picker();
            false
        }
        Action::AddWorktree => {
            app.show_add_worktree();
            false
        }

        Action::EnterFilterMode => {
            match app.active_tab {
                DashboardTab::Agents => app.filter_active = true,
                DashboardTab::Worktrees => app.worktree_filter_active = true,
                DashboardTab::Graph => app.graph_filter(FilterEdit::Start),
                DashboardTab::Bots
                | DashboardTab::Usage
                | DashboardTab::Costs
                | DashboardTab::Chat => {}
            }
            false
        }
        Action::AcceptFilter => {
            match app.active_tab {
                DashboardTab::Agents => app.filter_active = false,
                DashboardTab::Worktrees => app.worktree_filter_active = false,
                DashboardTab::Graph => app.graph_filter(FilterEdit::Accept),
                DashboardTab::Bots
                | DashboardTab::Usage
                | DashboardTab::Costs
                | DashboardTab::Chat => {}
            }
            false
        }
        Action::ClearFilter => {
            match app.active_tab {
                DashboardTab::Agents => {
                    app.filter_active = false;
                    app.filter_text.clear();
                    app.apply_filters();
                }
                DashboardTab::Worktrees => {
                    app.worktree_filter_active = false;
                    app.worktree_filter_text.clear();
                    app.trigger_worktree_refetch();
                }
                DashboardTab::Graph => app.graph_filter(FilterEdit::Clear),
                DashboardTab::Bots
                | DashboardTab::Usage
                | DashboardTab::Costs
                | DashboardTab::Chat => {}
            }
            false
        }
        Action::FilterAppendChar(c) => {
            match app.active_tab {
                DashboardTab::Agents => {
                    app.filter_text.push(c);
                    app.apply_filters();
                }
                DashboardTab::Worktrees => {
                    app.worktree_filter_text.push(c);
                    app.trigger_worktree_refetch();
                }
                DashboardTab::Graph => app.graph_filter(FilterEdit::Push(c)),
                DashboardTab::Bots
                | DashboardTab::Usage
                | DashboardTab::Costs
                | DashboardTab::Chat => {}
            }
            false
        }
        Action::FilterDeleteChar => {
            match app.active_tab {
                DashboardTab::Agents => {
                    app.filter_text.pop();
                    app.apply_filters();
                }
                DashboardTab::Worktrees => {
                    app.worktree_filter_text.pop();
                    app.trigger_worktree_refetch();
                }
                DashboardTab::Graph => app.graph_filter(FilterEdit::Pop),
                DashboardTab::Bots
                | DashboardTab::Usage
                | DashboardTab::Costs
                | DashboardTab::Chat => {}
            }
            false
        }

        Action::SendKey(key) => {
            app.send_key_to_input(&key);
            app.refresh_preview();
            true
        }

        Action::Graph(command) => {
            app.graph_command(command);
            false
        }
        Action::Bots(command) => {
            app.bots_command(command);
            false
        }
        Action::ViewInGraph => {
            app.view_in_graph();
            false
        }
        Action::NewChat => {
            if let Some(tab) = app.focused_chat_tab_mut() {
                tab.confirm_new = tab.pane_id().is_some();
            }
            false
        }
        Action::RetryChat => {
            if app.focused_chat_tab().is_some_and(ChatTab::can_retry) {
                app.start_chat(false);
            }
            false
        }

        Action::CloseDiff => {
            app.close_diff();
            false
        }
        Action::ScrollUp => {
            scroll_active_view(app, ScrollDirection::Up);
            false
        }
        Action::ScrollDown => {
            scroll_active_view(app, ScrollDirection::Down);
            false
        }
        Action::ScrollPageUp => {
            scroll_active_view(app, ScrollDirection::PageUp);
            false
        }
        Action::ScrollPageDown => {
            scroll_active_view(app, ScrollDirection::PageDown);
            false
        }
        Action::ToggleDiffLayout => {
            if let ViewMode::Diff(ref diff) = app.view_mode {
                app.diff_layout = Some(diff.canvas.layout().flipped());
            }
            false
        }
        Action::ToggleDiffType => {
            let is_branch_diff = if let ViewMode::Diff(ref diff) = app.view_mode {
                diff.is_branch_diff
            } else {
                false
            };
            app.load_diff(!is_branch_diff);
            false
        }
        Action::EnterPatchMode => {
            app.enter_patch_mode();
            false
        }
        Action::SendCommitDiff => {
            app.send_commit_to_agent();
            false
        }
        Action::TriggerMergeDiff => {
            app.trigger_merge();
            false
        }

        Action::StageAndNext => {
            app.stage_and_next();
            false
        }
        Action::SkipHunk => {
            app.skip_hunk();
            false
        }
        Action::UndoStagedHunk => {
            app.undo_staged_hunk();
            false
        }
        Action::SplitHunk => {
            app.split_current_hunk();
            false
        }
        Action::StartComment => {
            if let ViewMode::Diff(ref mut diff) = app.view_mode {
                diff.comment_input = Some(String::new());
            }
            false
        }
        Action::PrevHunk => {
            app.prev_hunk();
            false
        }
        Action::NextHunk => {
            let _ = app.next_hunk();
            false
        }
        Action::ExitPatchMode => {
            app.exit_patch_mode();
            false
        }

        Action::CancelComment => {
            if let ViewMode::Diff(ref mut diff) = app.view_mode {
                diff.comment_input = None;
            }
            false
        }
        Action::SendComment => {
            app.send_hunk_comment();
            false
        }
        Action::DeleteChar => {
            if let ViewMode::Diff(ref mut diff) = app.view_mode
                && let Some(ref mut input) = diff.comment_input
            {
                input.pop();
            }
            false
        }
        Action::AppendChar(c) => {
            if let ViewMode::Diff(ref mut diff) = app.view_mode
                && let Some(ref mut input) = diff.comment_input
            {
                input.push(c);
            }
            false
        }

        Action::ShowCommandPalette => {
            let ctx = super::get_context(app);
            let commands = palette_commands(ctx, app);
            app.pending_command_palette = Some(CommandPaletteState {
                commands,
                filter: String::new(),
                cursor: 0,
            });
            false
        }
    }
}

#[derive(Clone, Copy)]
enum ScrollDirection {
    Up,
    Down,
    PageUp,
    PageDown,
}

fn scroll_active_view(app: &mut App, direction: ScrollDirection) {
    let is_chat = app.focused_chat().is_some();
    match &mut app.view_mode {
        ViewMode::Diff(diff) => scroll_diff_view(diff, direction),
        ViewMode::Dashboard if app.active_tab == DashboardTab::Usage => {
            scroll_usage_view(&mut app.usage, direction);
        }
        ViewMode::Dashboard if app.active_tab == DashboardTab::Costs => {
            scroll_costs_view(&mut app.costs, direction);
        }
        ViewMode::Dashboard if is_chat => match direction {
            ScrollDirection::Up => app.scroll_chat_lines(-1),
            ScrollDirection::Down => app.scroll_chat_lines(1),
            ScrollDirection::PageUp => app.scroll_chat_page(false),
            ScrollDirection::PageDown => app.scroll_chat_page(true),
        },
        ViewMode::Dashboard => {}
    }
}

fn scroll_costs_view(costs: &mut super::app::costs::CostsState, direction: ScrollDirection) {
    let page = costs.detail_viewport_height as usize;
    match direction {
        ScrollDirection::Up => costs.scroll_detail_up(1),
        ScrollDirection::Down => costs.scroll_detail_down(1),
        ScrollDirection::PageUp => costs.scroll_detail_up(page),
        ScrollDirection::PageDown => costs.scroll_detail_down(page),
    }
}

fn scroll_diff_view(diff: &mut super::diff::DiffView, direction: ScrollDirection) {
    match direction {
        ScrollDirection::Up => diff.scroll_up(),
        ScrollDirection::Down => diff.scroll_down(),
        ScrollDirection::PageUp => diff.scroll_page_up(),
        ScrollDirection::PageDown => diff.scroll_page_down(),
    }
}

fn scroll_usage_view(usage: &mut super::app::usage::UsageState, direction: ScrollDirection) {
    match direction {
        ScrollDirection::Up => usage.scroll_up(1),
        ScrollDirection::Down => usage.scroll_down(1),
        ScrollDirection::PageUp => usage.scroll_page_up(),
        ScrollDirection::PageDown => usage.scroll_page_down(),
    }
}

pub(super) fn kill_label(is_orchestrator: bool) -> &'static str {
    if is_orchestrator {
        "Kill orchestrator"
    } else {
        "Kill agent"
    }
}

fn bot_page_commands(app: &App) -> Vec<PaletteCommand> {
    let bots = |command| Action::Bots(command);
    let section = if app.bots.in_memory() {
        vec![
            (
                "Show its triggers",
                "1",
                bots(BotsCommand::Section(BotSection::Triggers)),
            ),
            ("Edit the memory file", "e", bots(BotsCommand::EditMemory)),
            ("Undo the newest note", "u", bots(BotsCommand::UndoNote)),
        ]
    } else {
        vec![
            (
                "Show its memory",
                "2",
                bots(BotsCommand::Section(BotSection::Memory)),
            ),
            ("Pause trigger", "p", bots(BotsCommand::Pause)),
            (
                "Resume trigger / start updates",
                "r",
                bots(BotsCommand::Resume),
            ),
            ("Remove trigger", "D", bots(BotsCommand::Remove)),
        ]
    };
    let first = [
        ("Show help", "?", Action::ShowHelp),
        ("Quit", "q", Action::Quit),
        (
            switch_label(app.next_tab_from(DashboardTab::Bots)),
            "Tab",
            Action::SwitchTab,
        ),
    ];
    let last = [
        ("Back to the chat", "t", bots(BotsCommand::TogglePage)),
        ("Cycle theme", "T", Action::CycleColorScheme),
        ("Toggle web panel", "W", Action::ToggleWebPanel),
    ];
    first
        .into_iter()
        .chain(section)
        .chain(last)
        .map(|(label, key_hint, action)| PaletteCommand {
            label,
            key_hint,
            action,
        })
        .collect()
}

fn switch_label(next: DashboardTab) -> &'static str {
    match next {
        DashboardTab::Agents => "Switch to agents",
        DashboardTab::Graph => "Switch to graph",
        DashboardTab::Bots => "Switch to bots",
        DashboardTab::Worktrees => "Switch to worktrees",
        DashboardTab::Usage => "Switch to usage",
        DashboardTab::Costs => "Switch to costs",
        DashboardTab::Chat => "Switch to chat",
    }
}

fn palette_commands(ctx: Context, app: &App) -> Vec<PaletteCommand> {
    match ctx {
        Context::ChatNormal | Context::BotChatNormal => {
            let in_a_bot = ctx == Context::BotChatNormal;
            let chat = app.focused_chat_tab();
            let mut cmds = Vec::new();
            let mut add = |label, key_hint, action| {
                cmds.push(PaletteCommand {
                    label,
                    key_hint,
                    action,
                })
            };
            add("Show help", "?", Action::ShowHelp);
            if chat.is_some_and(|chat| chat.pane_id().is_some()) {
                add("Type to the chat", "i", Action::EnterInputMode);
                let new_chat_key = if in_a_bot { "N" } else { "n" };
                add("New chat", new_chat_key, Action::NewChat);
            }
            if chat.is_some_and(ChatTab::can_retry) {
                add("Try the chat again", "r", Action::RetryChat);
            }
            if in_a_bot {
                if app.bots.opened_bot_has_work() {
                    add(
                        "Go to its agents",
                        "w",
                        Action::Bots(BotsCommand::ToggleWork),
                    );
                }
                if app.bots.opened_chat_bot().is_some() {
                    add(
                        "Its triggers and memory",
                        "t",
                        Action::Bots(BotsCommand::TogglePage),
                    );
                }
                let offers = app.bots.selected_bot().map(bot_offers).unwrap_or_default();
                if offers.contains(&Offer::Pause) {
                    add("Pause bot", "p", Action::Bots(BotsCommand::Pause));
                }
                if offers.contains(&Offer::Resume) && !chat.is_some_and(ChatTab::can_retry) {
                    add("Resume bot", "r", Action::Bots(BotsCommand::Resume));
                }
                add("Edit bot", "e", Action::Bots(BotsCommand::Edit));
                add("Remove bot", "D", Action::Bots(BotsCommand::Remove));
                add("Back to all bots", "Esc", Action::Bots(BotsCommand::Back));
            }
            add(
                switch_label(app.next_tab_from(app.active_tab)),
                "Tab",
                Action::SwitchTab,
            );
            add("Cycle theme", "T", Action::CycleColorScheme);
            add("Toggle web panel", "W", Action::ToggleWebPanel);
            add("Quit", "q", Action::Quit);
            cmds
        }
        Context::DashboardNormal => {
            let mut cmds = vec![
                PaletteCommand {
                    label: "Show help",
                    key_hint: "?",
                    action: Action::ShowHelp,
                },
                PaletteCommand {
                    label: "Quit",
                    key_hint: "q",
                    action: Action::Quit,
                },
                PaletteCommand {
                    label: switch_label(app.next_tab_from(DashboardTab::Agents)),
                    key_hint: "Tab",
                    action: Action::SwitchTab,
                },
                PaletteCommand {
                    label: "View in graph",
                    key_hint: "v",
                    action: Action::ViewInGraph,
                },
                PaletteCommand {
                    label: "View diff",
                    key_hint: "d",
                    action: Action::LoadWipDiff,
                },
                PaletteCommand {
                    label: "Commit changes",
                    key_hint: "c",
                    action: Action::SendCommitDashboard,
                },
                PaletteCommand {
                    label: "Merge branch",
                    key_hint: "m",
                    action: Action::TriggerMergeDashboard,
                },
                PaletteCommand {
                    label: "Merge PR",
                    key_hint: "M",
                    action: Action::MergePr,
                },
                PaletteCommand {
                    label: "Change base branch",
                    key_hint: "b",
                    action: Action::ShowBaseBranchPicker,
                },
                PaletteCommand {
                    label: "Open PR in browser",
                    key_hint: "o",
                    action: Action::OpenPr,
                },
                PaletteCommand {
                    label: "Open PR checks",
                    key_hint: "O",
                    action: Action::OpenPrChecks,
                },
                PaletteCommand {
                    label: "Start/select orchestrator",
                    key_hint: "n",
                    action: Action::LaunchOrchestrator,
                },
                PaletteCommand {
                    label: kill_label(app.selected_is_orchestrator()),
                    key_hint: "X",
                    action: Action::KillSelected,
                },
                PaletteCommand {
                    label: "Remove worktree",
                    key_hint: "r",
                    action: Action::RemoveSelectedWorktree,
                },
                PaletteCommand {
                    label: "Sweep cleanup",
                    key_hint: "R",
                    action: Action::StartSweep,
                },
                PaletteCommand {
                    label: "Cycle sort mode",
                    key_hint: "s",
                    action: Action::CycleSortMode,
                },
                PaletteCommand {
                    label: "Enter input mode",
                    key_hint: "Enter",
                    action: Action::EnterInputMode,
                },
                PaletteCommand {
                    label: "Cycle theme",
                    key_hint: "T",
                    action: Action::CycleColorScheme,
                },
                PaletteCommand {
                    label: "Toggle web panel",
                    key_hint: "W",
                    action: Action::ToggleWebPanel,
                },
                PaletteCommand {
                    label: "Go to bots",
                    key_hint: "F",
                    action: Action::GoToBots,
                },
                PaletteCommand {
                    label: "Toggle codemaxxing",
                    key_hint: "C",
                    action: Action::ToggleCodemaxxing,
                },
                PaletteCommand {
                    label: "Filter agents",
                    key_hint: "/",
                    action: Action::EnterFilterMode,
                },
            ];
            if app.selected_recoverable().is_some() {
                cmds.push(PaletteCommand {
                    label: "Resurrect selected",
                    key_hint: "u",
                    action: Action::ResurrectSelected,
                });
            }
            if !app.recoverable.is_empty() {
                cmds.push(PaletteCommand {
                    label: "Resurrect all",
                    key_hint: "U",
                    action: Action::ResurrectAll,
                });
            }
            if app.active_tab == DashboardTab::Agents {
                cmds.push(PaletteCommand {
                    label: "Add worktree",
                    key_hint: "",
                    action: Action::AddWorktree,
                });
            }
            cmds
        }
        Context::WorktreeNormal => vec![
            PaletteCommand {
                label: "Show help",
                key_hint: "?",
                action: Action::ShowHelp,
            },
            PaletteCommand {
                label: "Quit",
                key_hint: "q",
                action: Action::Quit,
            },
            PaletteCommand {
                label: switch_label(app.next_tab_from(DashboardTab::Worktrees)),
                key_hint: "Tab",
                action: Action::SwitchTab,
            },
            PaletteCommand {
                label: "Open PR in browser",
                key_hint: "o",
                action: Action::OpenPr,
            },
            PaletteCommand {
                label: "Open PR checks",
                key_hint: "O",
                action: Action::OpenPrChecks,
            },
            PaletteCommand {
                label: "Start/select orchestrator",
                key_hint: "n",
                action: Action::LaunchOrchestrator,
            },
            PaletteCommand {
                label: "Add worktree",
                key_hint: "a",
                action: Action::AddWorktree,
            },
            PaletteCommand {
                label: "Remove worktree",
                key_hint: "r",
                action: Action::RemoveSelectedWorktree,
            },
            PaletteCommand {
                label: "Close mux window",
                key_hint: "c",
                action: Action::CloseSelectedWorktreeWindow,
            },
            PaletteCommand {
                label: "Sweep cleanup",
                key_hint: "R",
                action: Action::StartSweep,
            },
            PaletteCommand {
                label: "Cycle sort mode",
                key_hint: "s",
                action: Action::CycleWorktreeSortMode,
            },
            PaletteCommand {
                label: "Change base branch",
                key_hint: "b",
                action: Action::ShowBaseBranchPicker,
            },
            PaletteCommand {
                label: "Switch project",
                key_hint: "p",
                action: Action::ShowProjectPicker,
            },
            PaletteCommand {
                label: "Filter worktrees",
                key_hint: "/",
                action: Action::EnterFilterMode,
            },
            PaletteCommand {
                label: "Cycle theme",
                key_hint: "T",
                action: Action::CycleColorScheme,
            },
            PaletteCommand {
                label: "Toggle web panel",
                key_hint: "W",
                action: Action::ToggleWebPanel,
            },
            PaletteCommand {
                label: "Toggle codemaxxing",
                key_hint: "C",
                action: Action::ToggleCodemaxxing,
            },
        ],
        Context::BotsNormal => [
            ("Show help", "?", Action::ShowHelp),
            ("Quit", "q", Action::Quit),
            (
                switch_label(app.next_tab_from(DashboardTab::Bots)),
                "Tab",
                Action::SwitchTab,
            ),
            (
                "Open / go to agent",
                "Enter",
                Action::Bots(BotsCommand::Open),
            ),
            (
                "Type to chat bot",
                "i",
                Action::Bots(BotsCommand::OpenAndType),
            ),
            ("Back to all bots", "Esc", Action::Bots(BotsCommand::Back)),
            ("Fold", "h", Action::Bots(BotsCommand::Fold)),
            ("Unfold", "l", Action::Bots(BotsCommand::Unfold)),
            ("Fold all", "H", Action::Bots(BotsCommand::FoldAll)),
            ("Unfold all", "L", Action::Bots(BotsCommand::UnfoldAll)),
            ("Start bot", "s", Action::Bots(BotsCommand::Start)),
            ("Pause bot", "p", Action::Bots(BotsCommand::Pause)),
            ("Resume bot", "r", Action::Bots(BotsCommand::Resume)),
            ("Stop bot", "X", Action::Bots(BotsCommand::Stop)),
            ("Unpark item", "u", Action::Bots(BotsCommand::Unpark)),
            ("New bot", "c", Action::Bots(BotsCommand::New)),
            ("Edit bot", "e", Action::Bots(BotsCommand::Edit)),
            ("Remove bot", "D", Action::Bots(BotsCommand::Remove)),
            ("Open pull request", "o", Action::Bots(BotsCommand::OpenPr)),
            ("Cycle theme", "T", Action::CycleColorScheme),
            ("Toggle web panel", "W", Action::ToggleWebPanel),
        ]
        .into_iter()
        .map(|(label, key_hint, action)| PaletteCommand {
            label,
            key_hint,
            action,
        })
        .collect(),
        Context::BotPageNormal => bot_page_commands(app),
        Context::BotWorkNormal => [
            ("Show help", "?", Action::ShowHelp),
            ("Quit", "q", Action::Quit),
            (
                switch_label(app.next_tab_from(DashboardTab::Bots)),
                "Tab",
                Action::SwitchTab,
            ),
            ("Go to agent", "Enter", Action::Bots(BotsCommand::Open)),
            ("Open pull request", "o", Action::Bots(BotsCommand::OpenPr)),
            (
                "Back to the chat",
                "w",
                Action::Bots(BotsCommand::ToggleWork),
            ),
            ("Edit bot", "e", Action::Bots(BotsCommand::Edit)),
            ("Cycle theme", "T", Action::CycleColorScheme),
            ("Toggle web panel", "W", Action::ToggleWebPanel),
        ]
        .into_iter()
        .map(|(label, key_hint, action)| PaletteCommand {
            label,
            key_hint,
            action,
        })
        .collect(),
        Context::GraphNormal => [
            ("Show help", "?", Action::ShowHelp),
            ("Quit", "q", Action::Quit),
            (
                switch_label(app.next_tab_from(DashboardTab::Graph)),
                "Tab",
                Action::SwitchTab,
            ),
            ("Open in agents", "Enter", Action::Graph(GraphCommand::Open)),
            (
                "Show or hide details",
                "Space",
                Action::Graph(GraphCommand::ToggleDetails),
            ),
            (
                "Show this tree only",
                "v",
                Action::Graph(GraphCommand::ToggleTree),
            ),
            (
                "Show or hide ended agents",
                "f",
                Action::Graph(GraphCommand::ToggleFinished),
            ),
            (
                "Next agent that needs you",
                "n",
                Action::Graph(GraphCommand::NextWaiting),
            ),
            ("Show cards", "+", Action::Graph(GraphCommand::Cards)),
            ("Show rows", "-", Action::Graph(GraphCommand::Rows)),
            ("Open graph in the browser", "o", Action::OpenWebGraph),
            ("Fold all", "H", Action::Graph(GraphCommand::FoldAll)),
            ("Unfold all", "L", Action::Graph(GraphCommand::UnfoldAll)),
            ("Cycle theme", "T", Action::CycleColorScheme),
            ("Toggle web panel", "W", Action::ToggleWebPanel),
        ]
        .into_iter()
        .map(|(label, key_hint, action)| PaletteCommand {
            label,
            key_hint,
            action,
        })
        .collect(),
        Context::UsageNormal => vec![
            PaletteCommand {
                label: "Show help",
                key_hint: "?",
                action: Action::ShowHelp,
            },
            PaletteCommand {
                label: "Quit",
                key_hint: "q",
                action: Action::Quit,
            },
            PaletteCommand {
                label: switch_label(app.next_tab_from(DashboardTab::Usage)),
                key_hint: "Tab",
                action: Action::SwitchTab,
            },
            PaletteCommand {
                label: "Refresh usage",
                key_hint: "r",
                action: Action::RefreshUsage,
            },
            PaletteCommand {
                label: "Cycle theme",
                key_hint: "T",
                action: Action::CycleColorScheme,
            },
            PaletteCommand {
                label: "Toggle web panel",
                key_hint: "W",
                action: Action::ToggleWebPanel,
            },
        ],
        Context::CostsNormal => vec![
            PaletteCommand {
                label: "Show help",
                key_hint: "?",
                action: Action::ShowHelp,
            },
            PaletteCommand {
                label: "Quit",
                key_hint: "q",
                action: Action::Quit,
            },
            PaletteCommand {
                label: "Switch view",
                key_hint: "Tab",
                action: Action::SwitchTab,
            },
            PaletteCommand {
                label: "Cycle grouping",
                key_hint: "g",
                action: Action::CycleCostsGroupBy,
            },
            PaletteCommand {
                label: "Cycle time window",
                key_hint: "w",
                action: Action::CycleCostsWindow,
            },
            PaletteCommand {
                label: "Refresh costs",
                key_hint: "r",
                action: Action::RefreshCosts,
            },
            PaletteCommand {
                label: "Cycle theme",
                key_hint: "T",
                action: Action::CycleColorScheme,
            },
            PaletteCommand {
                label: "Toggle web panel",
                key_hint: "W",
                action: Action::ToggleWebPanel,
            },
        ],
        Context::DiffNormal => {
            let mut cmds = vec![
                PaletteCommand {
                    label: "Close diff",
                    key_hint: "q",
                    action: Action::CloseDiff,
                },
                PaletteCommand {
                    label: "Toggle WIP/Review",
                    key_hint: "Tab",
                    action: Action::ToggleDiffType,
                },
                PaletteCommand {
                    label: "Toggle side-by-side/unified",
                    key_hint: "v",
                    action: Action::ToggleDiffLayout,
                },
                PaletteCommand {
                    label: "Commit changes",
                    key_hint: "c",
                    action: Action::SendCommitDiff,
                },
                PaletteCommand {
                    label: "Merge branch",
                    key_hint: "m",
                    action: Action::TriggerMergeDiff,
                },
            ];
            if let ViewMode::Diff(ref diff) = app.view_mode
                && !diff.is_branch_diff
            {
                cmds.push(PaletteCommand {
                    label: "Enter patch mode",
                    key_hint: "a",
                    action: Action::EnterPatchMode,
                });
            }
            cmds
        }
        Context::Patch => vec![
            PaletteCommand {
                label: "Stage hunk",
                key_hint: "y",
                action: Action::StageAndNext,
            },
            PaletteCommand {
                label: "Toggle side-by-side/unified",
                key_hint: "v",
                action: Action::ToggleDiffLayout,
            },
            PaletteCommand {
                label: "Skip hunk",
                key_hint: "n",
                action: Action::SkipHunk,
            },
            PaletteCommand {
                label: "Undo last staged",
                key_hint: "u",
                action: Action::UndoStagedHunk,
            },
            PaletteCommand {
                label: "Split hunk",
                key_hint: "s",
                action: Action::SplitHunk,
            },
            PaletteCommand {
                label: "Add comment",
                key_hint: "o",
                action: Action::StartComment,
            },
            PaletteCommand {
                label: "Commit changes",
                key_hint: "c",
                action: Action::SendCommitDiff,
            },
            PaletteCommand {
                label: "Merge branch",
                key_hint: "m",
                action: Action::TriggerMergeDiff,
            },
            PaletteCommand {
                label: "Exit patch mode",
                key_hint: "Esc",
                action: Action::ExitPatchMode,
            },
        ],
        _ => Vec::new(),
    }
}
