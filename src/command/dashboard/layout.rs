use ratatui::layout::{Constraint, Layout, Rect};

use super::actions::Action;
use super::app::{App, ChatView, DashboardTab};
use crate::config::DashboardLayout;

pub const TABLE_HEADER_HEIGHT: u16 = 1;

const TWO_LINE_BELOW_WIDTH: u16 = 80;

pub(super) fn agent_row_height(table_width: u16) -> u16 {
    if table_width < TWO_LINE_BELOW_WIDTH {
        2
    } else {
        1
    }
}

pub(super) struct RowLines<'a> {
    pub offset: usize,
    pub row_height: u16,
    pub headings: &'a [usize],
}

impl RowLines<'_> {
    fn height(&self, display: usize) -> usize {
        if self.headings.contains(&display) {
            1
        } else {
            usize::from(self.row_height)
        }
    }

    pub fn line_of(&self, display: usize) -> Option<usize> {
        (display >= self.offset).then(|| (self.offset..display).map(|row| self.height(row)).sum())
    }

    pub fn row_at(&self, line: usize, count: usize) -> Option<usize> {
        let mut end = 0;
        (self.offset..count).find(|row| {
            end += self.height(*row);
            line < end
        })
    }
}

pub(super) fn dashboard_outer_areas(area: Rect) -> std::rc::Rc<[Rect]> {
    Layout::vertical([
        Constraint::Length(2),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .split(area)
}

pub(super) fn dashboard_content_areas(
    content: Rect,
    supports_preview: bool,
    preview_size: u8,
    layout: DashboardLayout,
) -> (Rect, Option<Rect>) {
    if !supports_preview {
        return (content, None);
    }
    let preview_size = u16::from(preview_size);
    let table_size = 100u16.saturating_sub(preview_size);
    match layout {
        DashboardLayout::Stacked => {
            let chunks =
                Layout::vertical([Constraint::Fill(table_size), Constraint::Fill(preview_size)])
                    .split(content);
            (chunks[0], Some(chunks[1]))
        }
        DashboardLayout::SideBySide => {
            let chunks =
                Layout::horizontal([Constraint::Fill(preview_size), Constraint::Fill(table_size)])
                    .split(content);
            (chunks[1], Some(chunks[0]))
        }
    }
}

pub(super) fn split_foreman_row(content: Rect, lines: u16) -> (Rect, Rect) {
    let height = lines.min(content.height);
    let row = Rect { height, ..content };
    let rest = Rect {
        y: content.y + height,
        height: content.height - height,
        ..content
    };
    (row, rest)
}

pub(super) const FOOTER_HELP_WIDTH: u16 = 7;

pub(super) const REMOTE_TIP_WIDTH: u16 = 39;
pub(super) const REMOTE_TIP_GUIDE_COLUMNS: std::ops::Range<u16> = 5..28;
pub(super) const REMOTE_TIP_HIDE_COLUMNS: std::ops::Range<u16> = 30..36;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ChatFooterHint {
    pub key: &'static str,
    pub label: String,
    pub action: Action,
}

impl ChatFooterHint {
    fn new(key: &'static str, label: impl Into<String>, action: Action) -> Self {
        Self {
            key,
            label: label.into(),
            action,
        }
    }

    pub fn text(&self) -> String {
        format!("{} {}", self.key, self.label)
    }
}

pub(super) fn chat_footer_hints(
    view: &ChatView,
    next_tab: &str,
    web_running: bool,
    width: u16,
) -> Vec<ChatFooterHint> {
    let mut hints = match view {
        ChatView::Running { .. } => vec![
            ChatFooterHint::new("i", "Input", Action::EnterInputMode),
            ChatFooterHint::new("n", "New chat", Action::NewChat),
        ],
        ChatView::Failed { .. } => {
            vec![ChatFooterHint::new("r", "Try again", Action::RetryChat)]
        }
        ChatView::Ended { .. } => {
            vec![ChatFooterHint::new("r", "Start again", Action::RetryChat)]
        }
        ChatView::Closed | ChatView::Starting | ChatView::Unavailable { .. } => Vec::new(),
    };
    let web = if web_running { "Web (on)" } else { "Web (off)" };
    hints.extend([
        ChatFooterHint::new("W", web, Action::ToggleWebPanel),
        ChatFooterHint::new("Tab", next_tab, Action::SwitchTab),
        ChatFooterHint::new("q", "Quit", Action::Quit),
    ]);
    let text: usize = hints.iter().map(|hint| hint.text().len()).sum();
    let (indent, divider) = (2, 3);
    let needed = indent + text + divider * (hints.len() - 1) + usize::from(FOOTER_HELP_WIDTH);
    if needed > usize::from(width) {
        hints.retain(|hint| hint.action != Action::ToggleWebPanel);
    }
    hints
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RemoteTipFooter {
    pub keep: Vec<bool>,
    pub tip: Rect,
}

pub(super) fn remote_tip_footer(
    footer: Rect,
    hint_widths: &[u16],
    commands: usize,
) -> Option<RemoteTipFooter> {
    let available = footer
        .width
        .checked_sub(REMOTE_TIP_WIDTH + FOOTER_HELP_WIDTH + 1)?;
    let mut keep = vec![true; hint_widths.len()];
    let mut drops = agent_hint_drop_order(hint_widths.len(), commands).into_iter();
    while footer_hints_width(hint_widths, &keep) > available {
        keep[drops.next()?] = false;
    }
    let tip = Rect::new(
        footer.right() - FOOTER_HELP_WIDTH - REMOTE_TIP_WIDTH,
        footer.y,
        REMOTE_TIP_WIDTH,
        1,
    );
    Some(RemoteTipFooter { keep, tip })
}

fn agent_hint_drop_order(hint_count: usize, commands: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..commands.min(hint_count)).rev().collect();
    order.extend(commands..hint_count.saturating_sub(1));
    order
}

pub(super) fn agent_footer_command_count(hints: &[AgentFooterHint]) -> usize {
    hints
        .iter()
        .take_while(|hint| {
            !matches!(
                hint.action,
                Action::EnterFilterMode | Action::SwitchTab | Action::Quit
            )
        })
        .count()
}

pub(super) fn footer_hints_width(widths: &[u16], keep: &[bool]) -> u16 {
    let kept: Vec<u16> = widths
        .iter()
        .zip(keep)
        .filter_map(|(width, keep)| keep.then_some(*width))
        .collect();
    2 + kept.iter().sum::<u16>() + 3 * kept.len().saturating_sub(1) as u16
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FooterToggleTone {
    Warning,
    Success,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AgentFooterHint {
    pub key: &'static str,
    pub label: String,
    pub toggle: Option<(bool, FooterToggleTone)>,
    pub action: Action,
}

impl AgentFooterHint {
    fn cmd(key: &'static str, label: impl Into<String>, action: Action) -> Self {
        Self {
            key,
            label: label.into(),
            toggle: None,
            action,
        }
    }

    fn toggle(
        key: &'static str,
        label: &'static str,
        active: bool,
        tone: FooterToggleTone,
        action: Action,
    ) -> Self {
        Self {
            key,
            label: label.to_string(),
            toggle: Some((active, tone)),
            action,
        }
    }

    pub(super) fn text(&self) -> String {
        match self.toggle {
            Some((active, _)) => {
                let state = if active { "on" } else { "off" };
                format!("{} {} ({state})", self.key, self.label)
            }
            None => format!("{} {}", self.key, self.label),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct AgentFooterState<'a> {
    pub can_approve: bool,
    pub can_merge: bool,
    pub codemaxxing: (&'static str, bool),
    pub web_running: bool,
    pub foreman: bool,
    pub filter_text: &'a str,
    pub next_tab: Option<&'static str>,
    pub selected_recoverable: bool,
    pub recoverable_count: usize,
}

pub(super) fn agent_footer_hints(app: &App) -> Vec<AgentFooterHint> {
    let next_tab = app.next_tab_from(DashboardTab::Agents);
    agent_footer_hints_for(AgentFooterState {
        can_approve: app.selected_agent_can_approve(),
        can_merge: app.selected_agent_can_merge(),
        codemaxxing: app.selected_codemaxxing_switch(),
        web_running: app.web_running,
        foreman: true,
        filter_text: app.filter_text.as_str(),
        next_tab: (next_tab != DashboardTab::Agents).then(|| next_tab.label()),
        selected_recoverable: app.selected_recoverable().is_some(),
        recoverable_count: app.recoverable.len(),
    })
}

pub(super) fn agent_footer_hints_for(state: AgentFooterState<'_>) -> Vec<AgentFooterHint> {
    let web = AgentFooterHint::toggle(
        "W",
        "Web",
        state.web_running,
        FooterToggleTone::Success,
        Action::ToggleWebPanel,
    );
    let foreman = state
        .foreman
        .then(|| AgentFooterHint::cmd("F", "Foreman", Action::OpenForeman));
    let tail: Vec<AgentFooterHint> = foreman.into_iter().chain([web]).collect();
    let mut items = if state.selected_recoverable {
        recoverable_footer_commands(state.recoverable_count, tail)
    } else {
        live_footer_commands(&state, tail)
    };
    if !state.filter_text.is_empty() {
        items.push(AgentFooterHint::cmd(
            "/",
            state.filter_text,
            Action::EnterFilterMode,
        ));
    }
    if let Some(next_tab) = state.next_tab {
        items.push(AgentFooterHint::cmd("Tab", next_tab, Action::SwitchTab));
    }
    items.push(AgentFooterHint::cmd("q", "Quit", Action::Quit));
    items
}

fn recoverable_footer_commands(count: usize, tail: Vec<AgentFooterHint>) -> Vec<AgentFooterHint> {
    let mut items = vec![
        AgentFooterHint::cmd("u", "Resurrect", Action::ResurrectSelected),
        AgentFooterHint::cmd(
            "U",
            format!("Resurrect all ({count})"),
            Action::ResurrectAll,
        ),
        AgentFooterHint::cmd("n", "Orchestrator", Action::LaunchOrchestrator),
    ];
    items.extend(tail);
    items
}

fn live_footer_commands(
    state: &AgentFooterState<'_>,
    tail: Vec<AgentFooterHint>,
) -> Vec<AgentFooterHint> {
    let (codemaxxing_label, codemaxxing_on) = state.codemaxxing;
    let mut items = vec![AgentFooterHint::cmd("i", "Input", Action::EnterInputMode)];
    if state.can_approve {
        items.push(AgentFooterHint::cmd(
            "a",
            "Approve",
            Action::ApproveSelected,
        ));
    }
    if state.can_merge {
        items.push(AgentFooterHint::cmd("M", "Merge PR", Action::MergePr));
    }
    items.extend([
        AgentFooterHint::cmd("d", "Diff", Action::LoadWipDiff),
        AgentFooterHint::cmd("o", "PR", Action::OpenPr),
        AgentFooterHint::cmd("n", "Orchestrator", Action::LaunchOrchestrator),
        AgentFooterHint::toggle(
            "C",
            codemaxxing_label,
            codemaxxing_on,
            FooterToggleTone::Warning,
            Action::ToggleCodemaxxing,
        ),
    ]);
    items.extend(tail);
    if state.recoverable_count > 0 {
        items.push(AgentFooterHint::cmd(
            "U",
            format!("Resurrect ({})", state.recoverable_count),
            Action::ResurrectAll,
        ));
    }
    items.push(AgentFooterHint::cmd("X", "Kill", Action::KillSelected));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn footer(view: &ChatView, width: u16) -> Vec<String> {
        chat_footer_hints(view, "Agents", false, width)
            .iter()
            .map(ChatFooterHint::text)
            .collect()
    }

    #[test]
    fn the_chat_footer_offers_what_the_chat_can_do_now() {
        let running = ChatView::Running {
            pane_id: "%1".into(),
        };
        let failed = ChatView::Failed { reason: "x".into() };

        assert_eq!(
            footer(&running, 100),
            [
                "i Input",
                "n New chat",
                "W Web (off)",
                "Tab Agents",
                "q Quit"
            ]
        );
        assert_eq!(
            footer(&ChatView::Starting, 100),
            ["W Web (off)", "Tab Agents", "q Quit"]
        );
        assert_eq!(footer(&failed, 100)[0], "r Try again");
    }

    #[test]
    fn a_narrow_chat_footer_drops_web_so_quit_fits() {
        let running = ChatView::Running {
            pane_id: "%1".into(),
        };

        assert_eq!(
            footer(&running, 58),
            ["i Input", "n New chat", "Tab Agents", "q Quit"]
        );
    }

    #[test]
    fn two_line_rows_map_screen_lines_around_one_line_headings() {
        let lines = RowLines {
            offset: 1,
            row_height: 2,
            headings: &[2],
        };
        let tops: Vec<_> = (0..5).map(|row| lines.line_of(row)).collect();
        assert_eq!(tops, [None, Some(0), Some(2), Some(3), Some(5)]);
        let rows: Vec<_> = (0..8).map(|line| lines.row_at(line, 5)).collect();
        assert_eq!(
            rows,
            [1, 1, 2, 3, 3, 4, 4]
                .map(Some)
                .into_iter()
                .chain([None])
                .collect::<Vec<_>>()
        );
        assert_eq!([79, 80].map(agent_row_height), [2, 1]);
    }

    const AGENT_HINTS: [(&str, u16); 9] = [
        ("i Input", 7),
        ("d Diff", 6),
        ("o PR", 4),
        ("n Orchestrator", 14),
        ("C Project codemaxxing (off)", 27),
        ("W Web (off)", 11),
        ("X Kill", 6),
        ("Tab Worktrees", 13),
        ("q Quit", 6),
    ];

    fn kept(footer: &RemoteTipFooter) -> Vec<&'static str> {
        AGENT_HINTS
            .iter()
            .zip(&footer.keep)
            .filter_map(|((label, _), keep)| keep.then_some(*label))
            .collect()
    }

    fn footer_text(selected_recoverable: bool, recoverable_count: usize) -> Vec<String> {
        agent_footer_hints_for(AgentFooterState {
            can_approve: false,
            can_merge: false,
            codemaxxing: ("Project codemaxxing", false),
            web_running: false,
            foreman: false,
            filter_text: "",
            next_tab: None,
            selected_recoverable,
            recoverable_count,
        })
        .iter()
        .map(AgentFooterHint::text)
        .collect()
    }

    #[test]
    fn footer_offers_resurrect_only_when_something_is_recoverable() {
        assert!(
            !footer_text(false, 0)
                .iter()
                .any(|t| t.contains("Resurrect"))
        );
        let live = footer_text(false, 3);
        let resurrect = live.iter().position(|t| t == "U Resurrect (3)").unwrap();
        assert_eq!(live[resurrect + 1], "X Kill");
        assert_eq!(
            footer_text(true, 3),
            [
                "u Resurrect",
                "U Resurrect all (3)",
                "n Orchestrator",
                "W Web (off)",
                "q Quit"
            ]
        );
    }

    #[test]
    fn footer_offers_foreman_before_web_when_the_repo_has_a_foreman() {
        let hints = |selected_recoverable, foreman| {
            agent_footer_hints_for(AgentFooterState {
                can_approve: false,
                can_merge: false,
                codemaxxing: ("Project codemaxxing", false),
                web_running: false,
                foreman,
                filter_text: "",
                next_tab: None,
                selected_recoverable,
                recoverable_count: 3,
            })
        };
        for selected_recoverable in [false, true] {
            let items = hints(selected_recoverable, true);
            let text: Vec<String> = items.iter().map(AgentFooterHint::text).collect();
            let foreman = text.iter().position(|t| t == "F Foreman").unwrap();
            assert_eq!(text[foreman + 1], "W Web (off)");
            assert_eq!(items[foreman].action, Action::OpenForeman);
            let without = hints(selected_recoverable, false);
            assert!(
                without
                    .iter()
                    .all(|hint| hint.action != Action::OpenForeman)
            );
        }
    }

    #[test]
    fn narrow_recoverable_footers_drop_commands_before_quit() {
        assert_eq!(agent_hint_drop_order(6, 4), [3, 2, 1, 0, 4]);
    }

    fn fit(width: u16) -> Option<RemoteTipFooter> {
        let widths: Vec<u16> = AGENT_HINTS.iter().map(|(_, w)| *w).collect();
        remote_tip_footer(Rect::new(0, 39, width, 1), &widths, 7)
    }

    #[test]
    fn wide_footers_keep_every_hint_beside_the_tip() {
        let footer = fit(200).unwrap();
        assert!(footer.keep.iter().all(|keep| *keep));
        assert_eq!(footer.tip, Rect::new(200 - 7 - 39, 39, 39, 1));
    }

    #[test]
    fn ordinary_widths_drop_low_priority_hints_for_the_tip() {
        assert_eq!(
            kept(&fit(120).unwrap()),
            [
                "i Input",
                "d Diff",
                "o PR",
                "n Orchestrator",
                "Tab Worktrees",
                "q Quit"
            ]
        );
        assert_eq!(
            kept(&fit(100).unwrap()),
            ["i Input", "d Diff", "o PR", "Tab Worktrees", "q Quit"]
        );
        assert_eq!(kept(&fit(80).unwrap()), ["Tab Worktrees", "q Quit"]);
        assert_eq!(fit(80).unwrap().tip, Rect::new(80 - 7 - 39, 39, 39, 1));
    }

    #[test]
    fn very_narrow_footers_omit_the_tip() {
        let smallest = 8 + 1 + REMOTE_TIP_WIDTH + FOOTER_HELP_WIDTH;
        assert_eq!(kept(&fit(smallest).unwrap()), ["q Quit"]);
        assert_eq!(fit(smallest - 1), None);
        assert_eq!(fit(40), None);
        assert_eq!(fit(0), None);
    }

    #[test]
    fn active_filter_outranks_input_but_not_worktrees() {
        assert_eq!(agent_hint_drop_order(9, 7), [6, 5, 4, 3, 2, 1, 0, 7]);
        assert_eq!(agent_hint_drop_order(10, 7), [6, 5, 4, 3, 2, 1, 0, 7, 8]);
    }

    #[test]
    fn hints_width_counts_leading_space_and_separators() {
        assert_eq!(footer_hints_width(&[7, 6], &[true, true]), 2 + 7 + 3 + 6);
        assert_eq!(footer_hints_width(&[7, 6], &[false, true]), 2 + 6);
        assert_eq!(footer_hints_width(&[], &[]), 2);
    }

    #[test]
    fn stacked_preserves_table_above_preview() {
        let content = Rect::new(5, 7, 100, 40);
        let (table, preview) = dashboard_content_areas(content, true, 60, DashboardLayout::Stacked);
        assert_eq!(table, Rect::new(5, 7, 100, 16));
        assert_eq!(preview, Some(Rect::new(5, 23, 100, 24)));
    }

    #[test]
    fn side_by_side_places_full_height_preview_on_left() {
        let content = Rect::new(5, 7, 100, 40);
        let (table, preview) =
            dashboard_content_areas(content, true, 60, DashboardLayout::SideBySide);
        assert_eq!(table, Rect::new(65, 7, 40, 40));
        assert_eq!(preview, Some(Rect::new(5, 7, 60, 40)));
    }

    #[test]
    fn unsupported_preview_uses_all_content() {
        let content = Rect::new(5, 7, 100, 40);
        for layout in [DashboardLayout::Stacked, DashboardLayout::SideBySide] {
            assert_eq!(
                dashboard_content_areas(content, false, 60, layout),
                (content, None)
            );
        }
    }

    #[test]
    fn splits_fit_small_and_empty_areas() {
        for width in [0, 1, 2, 20, 80] {
            for height in [0, 1, 2, 24] {
                for size in [10, 60, 90] {
                    for layout in [DashboardLayout::Stacked, DashboardLayout::SideBySide] {
                        let content = Rect::new(5, 7, width, height);
                        let (table, preview) = dashboard_content_areas(content, true, size, layout);
                        let preview = preview.unwrap();
                        for area in [table, preview] {
                            assert!(area.x >= content.x && area.y >= content.y);
                            assert!(area.right() <= content.right());
                            assert!(area.bottom() <= content.bottom());
                        }
                        match layout {
                            DashboardLayout::Stacked => {
                                assert_eq!(table.bottom(), preview.y);
                                assert_eq!(table.height + preview.height, height);
                            }
                            DashboardLayout::SideBySide => {
                                assert_eq!(preview.right(), table.x);
                                assert_eq!(table.width + preview.width, width);
                            }
                        }
                    }
                }
            }
        }
    }
}
