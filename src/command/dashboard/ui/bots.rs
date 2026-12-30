use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Padding, Paragraph, Wrap},
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::agent_display::extract_project_name;
use crate::bot_answer::{Offer as RuleOffer, Saved};
use crate::bot_rules::{Covers, MAX_RULES_PER_ANSWER};
use crate::codemaxxing::bot_guard;
use crate::command::dashboard::app::{
    App, CardOnScreen, ChatTab, ChatView, HitArea, RowKind, bot_offers, card_on_screen,
    exact_words, replaced_words, stop_agents_sentence,
};
use crate::command::dashboard::bots::{
    self, AgentChip, Asker, BotNode, ChatDetails, ChatPhase, DamagedBot, DecisionRun, ForemanView,
    Need, Node, NodeContent, NodeId, NoteTone, Question, Tone, Word,
};
use crate::command::dashboard::foreman_panel::Offer;
use crate::command::dashboard::layout::FOOTER_HELP_WIDTH;
use crate::command::foreman_state::ForemanState;
use crate::util::format_compact_age;

use super::bot_page;
use super::chat::{render_chat, screen_text};
use super::dashboard::{footer_cmd, render_footer_input, render_pinned_footer};
use super::popup::{centered_rect, popup_block, render_popup};
use super::theme::ThemePalette;
use crate::command::dashboard::app::OpenedView;

pub(super) const WIDE_MIN_WIDTH: u16 = 80;
const MIN_PANEL_HEIGHT: u16 = 11;
/// The bot's own row and the one that leads back to the other bots.
const MIN_CHAT_ROWS_ABOVE: u16 = 2;
const SMALL_HEIGHT: u16 = 24;
const SMALL_MIN_PANEL: u16 = 4;
// lint-allow(hardcoded-limit): the design keeps two borders and four rows of conversation
const MIN_CHAT_HEIGHT: u16 = 6;
const TOO_SMALL_WIDTH: u16 = 30;
const TOO_SMALL_HEIGHT: u16 = 8;
const NAME_KIND_COL: usize = 50;
const MIN_AGENT_NAME: usize = 16;
const STATE_COL: usize = 15;
const STOP_POPUP_WIDTH: u16 = 56;

fn tone_color(tone: Tone, palette: &ThemePalette) -> Color {
    match tone {
        Tone::Waiting => palette.accent,
        Tone::Working => palette.info,
        Tone::Done => palette.success,
        Tone::Danger => palette.danger,
        Tone::Paused => palette.warning,
        Tone::Quiet => palette.text,
        Tone::Dimmed => palette.dimmed,
    }
}

pub(super) fn fit_width(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.to_string();
    }
    let mut used = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w >= width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

pub(super) fn pad_to(text: &str, width: usize) -> String {
    let w = text.width();
    if w >= width {
        fit_width(text, width)
    } else {
        format!("{text}{}", " ".repeat(width - w))
    }
}

const AGE_WIDTH: usize = 4;

fn decision_age(raw: &str, now: u64) -> String {
    let Some(parsed) = OffsetDateTime::parse(raw, &Rfc3339).ok() else {
        return String::new();
    };
    let ts = parsed.unix_timestamp();
    if ts < 0 {
        return String::new();
    }
    format_compact_age(now.saturating_sub(ts as u64))
}

fn run_text(run: &DecisionRun, width: usize) -> String {
    let text = bots::decision_text(&run.latest);
    if run.count == 1 {
        return text;
    }
    let count = format!(" ×{}", run.count);
    format!(
        "{}{count}",
        fit_width(&text, width.saturating_sub(count.width()))
    )
}

struct TreeRow {
    spans: Vec<Span<'static>>,
    kind: Option<RowKind>,
    fold_end_x: Option<u16>,
    is_selected: bool,
}

pub fn render_bots(f: &mut Frame, app: &mut App, area: Rect) {
    let seen_card = app.bots.card.take();
    let palette = &app.palette;
    app.bots.hits.clear();

    if area.width < TOO_SMALL_WIDTH || area.height < TOO_SMALL_HEIGHT {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Terminal too small for Bots",
                Style::default().fg(palette.dimmed),
            ))),
            area,
        );
        return;
    }

    if app.bots.loaded.is_none() {
        let line = match &app.bots.load_error {
            Some(err) => Line::from(Span::styled(
                format!("Could not load bots: {err}"),
                Style::default().fg(palette.danger),
            )),
            None => Line::from(Span::styled(
                "Loading bots...",
                Style::default().fg(palette.dimmed),
            )),
        };
        f.render_widget(Paragraph::new(vec![Line::raw(""), line]), area);
        return;
    }

    if app.bots.nodes.is_empty() && app.bots.damaged.is_empty() {
        render_empty(f, palette, area);
        return;
    }

    let is_wide = area.width >= WIDE_MIN_WIDTH;
    let is_opened = app.bots.opened.is_some();
    let count_height = u16::from(!is_opened);
    let [count_area, body] =
        Layout::vertical([Constraint::Length(count_height), Constraint::Min(0)]).areas(area);

    if !is_opened {
        render_count_line(f, app, count_area);
    }

    let is_page = app.bots.page().is_some();
    let alert_height = if is_opened && !is_page {
        opened_alert_height(app, body.width).min(body.height / 2)
    } else {
        0
    };
    let chat_id = app.focused_chat();
    let seen_card = seen_card.filter(|_| !is_page);
    let max_card_height = if chat_id.is_some() {
        let others = alert_height + MIN_CHAT_HEIGHT + MIN_CHAT_ROWS_ABOVE;
        body.height.saturating_sub(others)
    } else {
        body.height / 2
    };
    let mut card = answer_card(app, seen_card.as_ref(), body.width, is_wide).filter(|_| !is_page);
    if card
        .as_ref()
        .is_some_and(|card| card.height() > max_card_height)
    {
        card = card.map(AnswerCard::cut);
    }
    let card_height = card.as_ref().map_or(0, AnswerCard::height);
    let min_panel = if is_page {
        bot_page::MIN_HEIGHT
    } else if chat_id.is_some() {
        MIN_CHAT_HEIGHT
    } else if body.height < SMALL_HEIGHT {
        SMALL_MIN_PANEL
    } else {
        MIN_PANEL_HEIGHT.saturating_sub(card_height)
    };
    let drop_agents = body.height < SMALL_HEIGHT
        && body
            .height
            .saturating_sub(card_height + min_panel + alert_height)
            < 3;

    let available_for_tree = body
        .height
        .saturating_sub(card_height + alert_height + min_panel);
    let fits = |rows: &[TreeRow]| chat_id.is_none() || rows.len() <= available_for_tree as usize;
    let mut rows = build_tree_rows(app, body.width, is_wide, drop_agents, !drop_agents);
    if !fits(&rows) {
        rows = build_tree_rows(app, body.width, is_wide, drop_agents, false);
    }
    if !fits(&rows) {
        rows = build_tree_rows(app, body.width, is_wide, true, false);
    }
    let tree_height = (rows.len() as u16)
        .min(available_for_tree.max(1))
        .min(body.height);
    app.bots.list_height = tree_height as usize;

    let (tree_area, lower_area) = split_vertical(body, tree_height);
    render_tree(f, app, &mut rows, tree_area);

    let (alert_area, rest) = split_vertical(lower_area, alert_height.min(lower_area.height));
    if alert_height > 0 && alert_area.height > 0 {
        render_opened_alert(f, app, alert_area);
    }
    let (panel_area, card_area) = split_vertical(
        rest,
        rest.height.saturating_sub(card_height.min(rest.height)),
    );
    if is_page {
        bot_page::render(f, app, panel_area);
    } else if let Some(id) = &chat_id {
        render_chat(f, app, id, panel_area);
    } else if panel_area.height > 0 {
        render_bot_panel(f, app, panel_area);
    }
    if let Some(card) = card
        && card_area.height > 0
    {
        render_answer_card(f, app, card, card_area);
    }
}

fn split_vertical(area: Rect, top: u16) -> (Rect, Rect) {
    let top = top.min(area.height);
    (
        Rect::new(area.x, area.y, area.width, top),
        Rect::new(area.x, area.y + top, area.width, area.height - top),
    )
}

fn render_empty(f: &mut Frame, palette: &ThemePalette, area: Rect) {
    let bold = Style::default()
        .fg(palette.text)
        .add_modifier(Modifier::BOLD);
    let text = Style::default().fg(palette.text);
    let dim = Style::default().fg(palette.dimmed);
    let lines = vec![
        Line::raw(""),
        Line::from(Span::styled("  No bots yet", bold)),
        Line::raw(""),
        Line::from(Span::styled(
            "  A bot keeps working on a job you give it. It starts workers and orchestrators,",
            text,
        )),
        Line::from(Span::styled(
            "  follows them, and comes back to you when it needs an answer.",
            text,
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled("  c", bold),
            Span::styled("  new bot", dim),
        ]),
        Line::raw(""),
        Line::from(vec![
            Span::styled("  Chat bot      ", bold),
            Span::styled(
                "you talk to it. It starts work on its own, in the repositories you choose.",
                dim,
            ),
        ]),
        Line::from(vec![
            Span::styled("  Foreman bot   ", bold),
            Span::styled(
                "a command you wrote picks the next issue of one repository.",
                dim,
            ),
        ]),
        Line::from(vec![
            Span::raw("                "),
            Span::styled("There is no chat with it.", dim),
        ]),
    ];
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

fn render_count_line(f: &mut Frame, app: &App, area: Rect) {
    let palette = &app.palette;
    let need = bots::needs_you_count(&app.bots.nodes);
    let working = bots::active_not_needing_count(&app.bots.nodes);
    let total = app.bots.nodes.len();

    let mut left = vec![Span::raw("  ")];
    if need > 0 {
        left.push(Span::styled(
            format!("{need} need you"),
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if working > 0 {
        if need > 0 {
            left.push(Span::styled(" · ", Style::default().fg(palette.dimmed)));
        }
        left.push(Span::styled(
            format!("{working} working"),
            Style::default().fg(palette.info),
        ));
    }
    if let Some(err) = &app.bots.load_error {
        if need > 0 || working > 0 {
            left.push(Span::styled(" · ", Style::default().fg(palette.dimmed)));
        }
        left.push(Span::styled(
            fit_width(err, area.width.saturating_sub(20) as usize),
            Style::default().fg(palette.danger),
        ));
    }
    let right_text = match (total, app.bots.damaged.len()) {
        (0, 0) => String::new(),
        (0, 1) => "1 unreadable".to_string(),
        (0, n) => format!("{n} unreadable"),
        (1, _) => "1 bot".to_string(),
        (n, _) => format!("{n} bots"),
    };
    let [left_area, right_area] = Layout::horizontal([
        Constraint::Min(0),
        Constraint::Length(if right_text.is_empty() {
            0
        } else {
            right_text.len() as u16 + 2
        }),
    ])
    .areas(area);
    f.render_widget(Paragraph::new(Line::from(left)), left_area);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(right_text, Style::default().fg(palette.dimmed)),
            Span::raw("  "),
        ])),
        right_area,
    );
}

fn build_tree_rows(
    app: &App,
    width: u16,
    is_wide: bool,
    drop_agents: bool,
    with_triggers: bool,
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    if let Some(opened_id) = &app.bots.opened
        && let Some(bot) = app.bots.nodes.iter().find(|b| b.id == *opened_id)
    {
        rows.push(build_bot_row(app, bot, width, is_wide, true));
        let is_page = app.bots.page().is_some();
        if let Some(chat) = &bot.chat {
            if !is_wide && !app.bots.in_work() {
                rows.extend(narrow_note_row(app, bot, width));
            }
            if app.bots.in_work() || (!drop_agents && !is_page) {
                rows.extend(chat_work_rows(app, bot, chat, width, is_wide));
            }
            if with_triggers && app.bots.view == OpenedView::Chat {
                let facts = &chat.facts;
                let notes = facts.memory.count();
                let above = bot_page::rows_above_chat(&facts.triggers, notes, width, &app.palette);
                rows.extend(above.into_iter().map(|(trigger, spans)| TreeRow {
                    kind: trigger.map(RowKind::Trigger),
                    ..info_row(spans)
                }));
            }
        } else {
            push_bot_children(app, bot, width, is_wide, true, &mut rows);
        }
        let has_others = app.bots.nodes.len() > 1 || !app.bots.damaged.is_empty();
        if has_others && (is_wide || !is_page) {
            rows.push(build_more_bots_row(app, opened_id, width, is_wide));
        }
        return rows;
    }

    for bot in &app.bots.nodes {
        let is_open = app.bots.is_open(&NodeId::Bot(bot.id.clone()));
        rows.push(build_bot_row(app, bot, width, is_wide, false));
        if !is_wide && let Some(note_row) = narrow_note_row(app, bot, width) {
            rows.push(note_row);
        }
        if is_open {
            push_bot_children(app, bot, width, is_wide, false, &mut rows);
        } else if !drop_agents {
            let summary = bot.agent_summary();
            if !summary.is_empty() {
                rows.push(build_agents_line(app, bot, &summary, width));
            }
        }
    }
    for dmg in &app.bots.damaged {
        rows.push(build_damaged_row(app, dmg, width, is_wide));
    }
    rows
}

fn note_spans(app: &App, bot: &BotNode, width: usize) -> Vec<Span<'static>> {
    let palette = &app.palette;
    let failed_verb = app.bots.failed_verb.get(&bot.id).copied();
    let failed_retry = app.bots.failed_retry.get(&bot.id).copied();
    if bot.note_tone == NoteTone::Danger
        && let Some(verb) = failed_verb
    {
        let (key, retry) = failed_retry.unwrap_or(("r", "tries again"));
        let text = format!("could not {verb} it, {key} {retry}");
        return vec![Span::styled(
            fit_width(&text, width),
            Style::default().fg(palette.danger),
        )];
    }

    let more = bots::more_questions(&bot.questions);
    let (note, more) = match bot.note.strip_suffix(&more) {
        Some(note) => (note, more),
        None => (bot.note.as_str(), String::new()),
    };
    let note = fit_width(note, width.saturating_sub(more.width()));
    let more = Span::styled(more, Style::default().fg(palette.text));
    let with_count = |mut spans: Vec<Span<'static>>| {
        spans.push(more);
        spans
    };
    match bot.note_tone {
        NoteTone::NeedsYou => with_count(needs_you_note_spans(note, palette)),
        NoteTone::WorkerAsks => with_count(worker_asks_note_spans(note, palette)),
        NoteTone::Danger => vec![Span::styled(note, Style::default().fg(palette.danger))],
        NoteTone::Dimmed => vec![Span::styled(note, Style::default().fg(palette.dimmed))],
        NoteTone::Normal => vec![Span::styled(note, Style::default().fg(palette.text))],
    }
}

fn needs_you_note_spans(note: String, palette: &ThemePalette) -> Vec<Span<'static>> {
    let accent_bold = Style::default()
        .fg(palette.accent)
        .add_modifier(Modifier::BOLD);
    let prefixes = ["needs you: ", "asks you: "];
    let split = prefixes
        .iter()
        .find_map(|prefix| Some((*prefix, note.strip_prefix(prefix)?)));
    let Some((prefix, rest)) = split else {
        return vec![Span::styled(note, accent_bold)];
    };
    vec![
        Span::styled(prefix, accent_bold),
        Span::styled(rest.to_string(), Style::default().fg(palette.text)),
    ]
}

fn worker_asks_note_spans(note: String, palette: &ThemePalette) -> Vec<Span<'static>> {
    let Some((before, after)) = note.split_once("asks you") else {
        return vec![Span::styled(note, Style::default().fg(palette.accent))];
    };
    vec![
        Span::styled(before.to_string(), Style::default().fg(palette.text)),
        Span::styled(
            "asks you",
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(after.to_string(), Style::default().fg(palette.text)),
    ]
}

fn build_bot_row(app: &App, bot: &BotNode, width: u16, is_wide: bool, opened: bool) -> TreeRow {
    let palette = &app.palette;
    let id = NodeId::Bot(bot.id.clone());
    let is_selected = app.bots.selected.as_ref() == Some(&id);
    let is_open = app.bots.is_open(&id);
    let fold = if !bot.has_children() {
        "  "
    } else if is_open {
        "▾ "
    } else {
        "▸ "
    };
    let dimmed_row = bot.state.tone == Tone::Dimmed && !bot.needs_you();
    let shape_color = if dimmed_row {
        palette.dimmed
    } else {
        tone_color(bot.state.tone, palette)
    };
    let name_style = if dimmed_row {
        Style::default().fg(palette.dimmed)
    } else {
        Style::default()
            .fg(palette.text)
            .add_modifier(Modifier::BOLD)
    };
    let state_style = Style::default().fg(shape_color);

    let mut spans = vec![
        Span::raw(" "),
        Span::styled(fold, Style::default().fg(palette.dimmed)),
        Span::styled(
            format!("{} ", bot.state.shape),
            Style::default().fg(shape_color),
        ),
    ];

    if is_wide {
        let kind = bot.kind.word();
        let max_name = NAME_KIND_COL.saturating_sub(5 + kind.len() + 2);
        let name = fit_width(&bot.name, max_name);
        let left_used = 5 + name.width() + 2 + kind.len();
        let pad = NAME_KIND_COL.saturating_sub(left_used);
        spans.push(Span::styled(name, name_style));
        spans.push(Span::raw("  "));
        spans.push(Span::styled(kind, Style::default().fg(palette.dimmed)));
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            pad_to(&bot.state.text, STATE_COL),
            state_style,
        ));

        let esc_hint = if opened { "Esc all bots" } else { "" };
        let used_right = if opened { esc_hint.len() + 3 } else { 1 };
        let note_budget = (width as usize).saturating_sub(NAME_KIND_COL + STATE_COL + used_right);
        let mut note = note_spans(app, bot, note_budget);
        let note_width: usize = note.iter().map(|s| s.content.width()).sum();
        spans.append(&mut note);
        if opened && width as usize > NAME_KIND_COL + STATE_COL + esc_hint.len() + 2 {
            let gap = (width as usize)
                .saturating_sub(NAME_KIND_COL + STATE_COL + note_width + esc_hint.len() + 2);
            spans.push(Span::raw(" ".repeat(gap)));
            spans.push(Span::styled(esc_hint, Style::default().fg(palette.dimmed)));
        }
    } else {
        let state_text = &bot.state.text;
        let state_w = state_text.width();
        let name_budget = (width as usize).saturating_sub(5 + state_w + 2);
        let name = fit_width(&bot.name, name_budget);
        let gap = (width as usize).saturating_sub(5 + name.width() + state_w + 1);
        spans.push(Span::styled(name, name_style));
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(state_text.clone(), state_style));
    }

    TreeRow {
        spans,
        kind: Some(RowKind::Bot(bot.id.clone())),
        fold_end_x: bot.has_children().then_some(3),
        is_selected,
    }
}

fn narrow_note_row(app: &App, bot: &BotNode, width: u16) -> Option<TreeRow> {
    let show = bot.needs_you()
        || bot.note_tone == NoteTone::Danger
        || app.bots.busy.contains_key(&bot.id)
        || (bot.note_tone == NoteTone::WorkerAsks);
    if !show || bot.note.is_empty() {
        return None;
    }
    let mut spans = vec![Span::raw("   ")];
    spans.append(&mut note_spans(
        app,
        bot,
        (width as usize).saturating_sub(4),
    ));
    Some(TreeRow {
        spans,
        kind: Some(RowKind::Bot(bot.id.clone())),
        fold_end_x: None,
        is_selected: false,
    })
}

fn build_agents_line(app: &App, bot: &BotNode, summary: &bots::AgentLine, width: u16) -> TreeRow {
    let palette = &app.palette;
    let rail = Style::default().fg(palette.help_border);
    let dim = Style::default().fg(palette.dimmed);
    let mut spans = vec![Span::raw("     "), Span::styled("╰─ ", rail)];
    let mut used = 8usize;
    let parked_text = if summary.parked_count == 0 {
        String::new()
    } else if summary.chips.is_empty() {
        format!("· {} parked", summary.parked_count)
    } else {
        format!("  · {} parked", summary.parked_count)
    };
    let budget = (width as usize).saturating_sub(parked_text.width() + 5);
    let mut hidden = 0usize;

    for (idx, chip) in summary.chips.iter().enumerate() {
        let chip_w = chip_width(chip);
        let sep_w = if idx > 0 { 2 } else { 0 };
        if used + sep_w + chip_w > budget && idx > 0 {
            hidden = summary.chips.len() - idx;
            break;
        }
        if idx > 0 {
            spans.push(Span::raw("  "));
            used += 2;
        }
        push_chip_spans(chip, palette, &mut spans);
        used += chip_w;
    }
    if hidden > 0 {
        spans.push(Span::styled(format!("  +{hidden}"), dim));
    }
    if !parked_text.is_empty() {
        spans.push(Span::styled(parked_text, dim));
    }
    TreeRow {
        spans,
        kind: Some(RowKind::Bot(bot.id.clone())),
        fold_end_x: None,
        is_selected: false,
    }
}

fn chip_width(chip: &AgentChip) -> usize {
    let mut w = 2 + chip.name.width();
    if chip.is_orchestrator {
        w += 5;
    }
    if let Some(pr) = chip.pr_number {
        w += format!(" #{pr}").width();
    }
    if chip.failing_checks > 0 {
        w += format!(" {} failing", chip.failing_checks).width();
    }
    w
}

fn push_chip_spans(chip: &AgentChip, palette: &ThemePalette, spans: &mut Vec<Span<'static>>) {
    let color = tone_color(chip.tone, palette);
    spans.push(Span::styled(
        format!("{} ", chip.shape),
        Style::default().fg(color),
    ));
    if chip.is_orchestrator {
        spans.push(Span::styled("orch ", Style::default().fg(palette.dimmed)));
    }
    spans.push(Span::styled(
        chip.name.clone(),
        Style::default().fg(if chip.tone == Tone::Dimmed {
            palette.dimmed
        } else {
            palette.text
        }),
    ));
    if let Some(pr) = chip.pr_number {
        spans.push(Span::styled(
            format!(" #{pr}"),
            Style::default().fg(palette.dimmed),
        ));
    }
    if chip.failing_checks > 0 {
        spans.push(Span::styled(
            format!(" {} failing", chip.failing_checks),
            Style::default().fg(palette.danger),
        ));
    }
}

fn push_bot_children(
    app: &App,
    bot: &BotNode,
    width: u16,
    is_wide: bool,
    opened: bool,
    rows: &mut Vec<TreeRow>,
) {
    let count = bot.children.len();
    for (idx, child) in bot.children.iter().enumerate() {
        let is_last = idx + 1 == count;
        let prefix = if is_last { "╰─ " } else { "├─ " };
        let worker_rail = if is_last { "   " } else { "│  " };
        match &child.content {
            NodeContent::Item { .. } => {
                rows.push(build_item_row(app, child, prefix, width, is_wide));
                let show_workers = opened || app.bots.folds.get(&child.id).copied().unwrap_or(true);
                if show_workers {
                    push_worker_rows(app, &child.children, worker_rail, width, is_wide, rows);
                }
            }
            NodeContent::Worker { .. } => {
                rows.push(build_worker_row(app, child, prefix, width, is_wide, true));
            }
            NodeContent::ParkedItem { .. } => {
                rows.push(build_parked_row(app, child, prefix, width, is_wide));
            }
        }
    }
}

fn push_worker_rows(
    app: &App,
    workers: &[Node],
    parent_rail: &str,
    width: u16,
    is_wide: bool,
    rows: &mut Vec<TreeRow>,
) {
    let count = workers.len();
    for (idx, worker) in workers.iter().enumerate() {
        let is_last = idx + 1 == count;
        let prefix = format!("{parent_rail}{}", if is_last { "╰─ " } else { "├─ " });
        rows.push(build_worker_row(
            app, worker, &prefix, width, is_wide, false,
        ));
    }
}

struct AgentRow<'a> {
    prefix: &'a str,
    label: String,
    /// Drawn after the label. The last ones go first when the row is too narrow.
    tags: Vec<Line<'static>>,
    state: &'a Word,
    note: Vec<Span<'static>>,
}

fn agent_row_spans(
    row: AgentRow,
    width: u16,
    is_wide: bool,
    palette: &ThemePalette,
) -> Vec<Span<'static>> {
    let state_style = Style::default().fg(tone_color(row.state.tone, palette));
    let left_col = if is_wide {
        NAME_KIND_COL
    } else {
        (width as usize).saturating_sub(row.state.text.width() + 1)
    };
    let room = left_col.saturating_sub(3 + row.prefix.width() + 2 + 1);
    let room_for_tags = room.saturating_sub(row.label.width().min(MIN_AGENT_NAME));
    let mut tags_width = 0;
    let tags: Vec<_> = row
        .tags
        .into_iter()
        .take_while(|tag| {
            tags_width += 2 + tag.width();
            tags_width <= room_for_tags
        })
        .collect();
    let tags_width: usize = tags.iter().map(|tag| 2 + tag.width()).sum();
    let label = fit_width(&row.label, room - tags_width);
    let pad = room - tags_width - label.width() + 1;

    let mut spans = vec![
        Span::raw("   "),
        Span::styled(
            row.prefix.to_string(),
            Style::default().fg(palette.help_border),
        ),
        Span::styled(format!("{} ", row.state.shape), state_style),
        Span::styled(label, Style::default().fg(palette.text)),
    ];
    for tag in tags {
        spans.push(Span::raw("  "));
        spans.extend(tag.spans);
    }
    spans.push(Span::raw(" ".repeat(pad)));
    if is_wide {
        spans.push(Span::styled(
            pad_to(&row.state.text, STATE_COL),
            state_style,
        ));
        spans.extend(row.note);
    } else {
        spans.push(Span::styled(row.state.text.clone(), state_style));
    }
    spans
}

fn repo_tag(repo: &str, codemaxxing: bool, palette: &ThemePalette) -> Line<'static> {
    let mut spans = vec![Span::styled(
        repo.to_string(),
        Style::default().fg(palette.dimmed),
    )];
    if codemaxxing {
        spans.push(Span::styled(" ⚡ on", Style::default().fg(palette.warning)));
    }
    Line::from(spans)
}

fn pr_span(note: &str, failing_checks: usize, palette: &ThemePalette) -> Span<'static> {
    let color = if failing_checks > 0 {
        palette.danger
    } else {
        palette.dimmed
    };
    Span::styled(note.to_string(), Style::default().fg(color))
}

fn asks_you_span(palette: &ThemePalette) -> Span<'static> {
    Span::styled(
        "asks you",
        Style::default()
            .fg(palette.accent)
            .add_modifier(Modifier::BOLD),
    )
}

fn build_item_row(app: &App, node: &Node, prefix: &str, width: u16, is_wide: bool) -> TreeRow {
    let palette = &app.palette;
    let dimmed = Style::default().fg(palette.dimmed);
    let NodeContent::Item {
        item,
        label,
        window,
        state,
        started_age,
        pr_note,
        failing_checks,
        repo,
        codemaxxing,
        ..
    } = &node.content
    else {
        unreachable!()
    };
    let (label, tags) = match repo {
        Some(repo) => {
            let kind = if is_wide { "orchestrator" } else { "orch" };
            let tag = repo_tag(repo, *codemaxxing, palette);
            (format!("{kind} {label}"), vec![tag])
        }
        None if is_wide && !window.is_empty() => {
            let window = Line::styled(window.clone(), dimmed);
            (label.clone(), vec![window])
        }
        None => (label.clone(), Vec::new()),
    };
    let mut note = Vec::new();
    if state.tone == Tone::Waiting {
        note.push(asks_you_span(palette));
    } else {
        note.extend(started_age.map(|secs| {
            let started = format!("started {}", format_compact_age(secs));
            Span::styled(started, dimmed)
        }));
        if let Some(pr) = pr_note {
            if !note.is_empty() {
                note.push(Span::styled(", ", dimmed));
            }
            note.push(pr_span(pr, *failing_checks, palette));
        }
    }
    let row = AgentRow {
        prefix,
        label,
        tags,
        state,
        note,
    };
    TreeRow {
        spans: agent_row_spans(row, width, is_wide, palette),
        kind: Some(RowKind::Item {
            bot_id: node.id.bot_id().unwrap_or_default().to_string(),
            item: item.clone(),
        }),
        fold_end_x: None,
        is_selected: app.bots.selected.as_ref() == Some(&node.id),
    }
}

fn build_worker_row(
    app: &App,
    node: &Node,
    prefix: &str,
    width: u16,
    is_wide: bool,
    names_repo: bool,
) -> TreeRow {
    let palette = &app.palette;
    let NodeContent::Worker {
        name,
        pane_id,
        state,
        pr_note,
        failing_checks,
        repo,
        codemaxxing,
        ..
    } = &node.content
    else {
        unreachable!()
    };
    let is_of_chat = repo.is_some();
    let repo = repo.as_deref().filter(|_| names_repo);
    let repo = repo.map(|repo| repo_tag(repo, *codemaxxing, palette));
    let pr = pr_note.as_deref().filter(|_| is_of_chat);
    let pr = pr.map(|note| pr_span(note, *failing_checks, palette));
    let mut note = Vec::new();
    let (label, tags) = if is_wide {
        let is_waiting = state.tone == Tone::Waiting;
        if let Some(pr) = pr {
            note.push(pr);
            note.push(Span::raw("  "));
        } else if is_of_chat && !is_waiting && state.tone != Tone::Dimmed {
            let none = Style::default().fg(palette.dimmed);
            note.push(Span::styled("no pull request yet", none));
        }
        if is_waiting {
            note.push(asks_you_span(palette));
        }
        (format!("worker {name}"), repo.into_iter().collect())
    } else {
        let tags = pr.map(Line::from).into_iter().chain(repo).collect();
        (name.clone(), tags)
    };
    let row = AgentRow {
        prefix,
        label,
        tags,
        state,
        note,
    };
    TreeRow {
        spans: agent_row_spans(row, width, is_wide, palette),
        kind: Some(RowKind::Agent {
            bot_id: node.id.bot_id().unwrap_or_default().to_string(),
            pane_id: pane_id.clone(),
        }),
        fold_end_x: None,
        is_selected: app.bots.selected.as_ref() == Some(&node.id),
    }
}

/// How many agents the bot may still start, where, and whether it asks before.
fn work_info_row(app: &App, chat: &ChatDetails, width: u16) -> TreeRow {
    let palette = &app.palette;
    let dimmed = Style::default().fg(palette.dimmed);
    let running = chat.running.unwrap_or_default();
    let word = if chat.repos.len() == 1 {
        "repository"
    } else {
        "repositories"
    };
    let start = format!("      {running} of {} running · {word} ", chat.limit);
    let end = if chat.ask_first {
        " · asks before it starts work · e settings"
    } else {
        " · starts work on its own · e settings"
    };
    let room = (width as usize).saturating_sub(start.width() + end.width() + 5);
    let mut used = 0;
    let names: Vec<_> = chat
        .repos
        .iter()
        .map(|repo| {
            repo_tag(
                &extract_project_name(repo),
                app.is_project_codemaxxing(repo),
                palette,
            )
        })
        .take_while(|name| {
            used += name.width() + 2;
            used <= room
        })
        .collect();
    let hidden = chat.repos.len() - names.len();
    let mut spans = vec![Span::styled(start, dimmed)];
    for (idx, name) in names.into_iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(", ", dimmed));
        }
        spans.extend(name.spans);
    }
    if hidden > 0 {
        spans.push(Span::styled(format!(" +{hidden}"), dimmed));
    }
    spans.push(Span::styled(end, dimmed));
    info_row(spans)
}

fn info_row(spans: Vec<Span<'static>>) -> TreeRow {
    TreeRow {
        spans,
        kind: None,
        fold_end_x: None,
        is_selected: false,
    }
}

/// What an opened chat bot runs, above its chat.
fn chat_work_rows(
    app: &App,
    bot: &BotNode,
    chat: &ChatDetails,
    width: u16,
    is_wide: bool,
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    let summary = bot.agent_summary();
    if app.bots.in_work() {
        push_bot_children(app, bot, width, is_wide, true, &mut rows);
        if is_wide {
            rows.push(work_info_row(app, chat, width));
        }
    } else if chat.running.is_none() {
        let dimmed = Style::default().fg(app.palette.dimmed);
        rows.push(info_row(vec![Span::styled(
            "     can't tell what it runs",
            dimmed,
        )]));
    } else if !summary.is_empty() {
        rows.push(build_agents_line(app, bot, &summary, width));
    }
    rows
}

fn build_parked_row(app: &App, node: &Node, prefix: &str, width: u16, is_wide: bool) -> TreeRow {
    let palette = &app.palette;
    let is_selected = app.bots.selected.as_ref() == Some(&node.id);
    let NodeContent::ParkedItem {
        item,
        short_item,
        reason,
    } = &node.content
    else {
        unreachable!()
    };
    let mut spans = vec![
        Span::raw("   "),
        Span::styled(prefix.to_string(), Style::default().fg(palette.help_border)),
        Span::styled("○ ", Style::default().fg(palette.dimmed)),
    ];
    if is_wide {
        let pad = NAME_KIND_COL.saturating_sub(8 + short_item.width());
        spans.push(Span::styled(
            short_item.clone(),
            Style::default().fg(palette.dimmed),
        ));
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            pad_to("parked", STATE_COL),
            Style::default().fg(palette.dimmed),
        ));
        let note = match reason {
            Some(why) => format!("{why}, u unparks it"),
            None => "u unparks it".to_string(),
        };
        let budget = (width as usize).saturating_sub(NAME_KIND_COL + STATE_COL + 1);
        spans.push(Span::styled(
            fit_width(&note, budget),
            Style::default().fg(palette.dimmed),
        ));
    } else {
        let gap = (width as usize).saturating_sub(8 + short_item.width() + 7);
        spans.push(Span::styled(
            short_item.clone(),
            Style::default().fg(palette.dimmed),
        ));
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled("parked", Style::default().fg(palette.dimmed)));
    }
    let bot_id = node.id.bot_id().unwrap_or_default().to_string();
    TreeRow {
        spans,
        kind: Some(RowKind::ParkedItem {
            bot_id,
            item: item.clone(),
        }),
        fold_end_x: None,
        is_selected,
    }
}

fn build_damaged_row(app: &App, dmg: &DamagedBot, width: u16, is_wide: bool) -> TreeRow {
    let palette = &app.palette;
    let is_selected = app.bots.selected.as_ref() == Some(&NodeId::Damaged(dmg.id.clone()));
    let mut spans = vec![
        Span::raw("   "),
        Span::styled("✗ ", Style::default().fg(palette.danger)),
    ];
    if is_wide {
        let max_name = NAME_KIND_COL.saturating_sub(5);
        let name = fit_width(&dmg.name, max_name);
        let pad = NAME_KIND_COL.saturating_sub(5 + name.width());
        spans.push(Span::styled(name, Style::default().fg(palette.text)));
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            pad_to("can't read it", STATE_COL),
            Style::default().fg(palette.danger),
        ));
        let budget = (width as usize).saturating_sub(NAME_KIND_COL + STATE_COL + 1);
        spans.push(Span::styled(
            fit_width(&dmg.error, budget),
            Style::default().fg(palette.dimmed),
        ));
    } else {
        let state = "can't read it";
        let budget = (width as usize).saturating_sub(5 + state.len() + 2);
        let name = fit_width(&dmg.name, budget);
        let gap = (width as usize).saturating_sub(5 + name.width() + state.len() + 1);
        spans.push(Span::styled(name, Style::default().fg(palette.text)));
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(state, Style::default().fg(palette.danger)));
    }
    TreeRow {
        spans,
        kind: Some(RowKind::Damaged(dmg.id.clone())),
        fold_end_x: None,
        is_selected,
    }
}

fn build_more_bots_row(app: &App, opened_id: &str, width: u16, is_wide: bool) -> TreeRow {
    let palette = &app.palette;
    let others: Vec<&BotNode> = app
        .bots
        .nodes
        .iter()
        .filter(|b| b.id != opened_id)
        .collect();
    let total = others.len() + app.bots.damaged.len();
    let label = if total == 1 {
        "▸ 1 more bot".to_string()
    } else {
        format!("▸ {total} more bots")
    };
    let mut spans = vec![
        Span::raw("   "),
        Span::styled(label.clone(), Style::default().fg(palette.dimmed)),
    ];
    let mut used = 3 + label.width();
    let cant_wake = |bot: &&BotNode| bot.needs_you.contains(&Need::CantWake);
    let asleep = others.iter().copied().filter(cant_wake).count();
    let counted = !is_wide && asleep > 0;
    let urgent: Vec<&BotNode> = others
        .iter()
        .copied()
        .filter(|b| b.needs_you() && !(counted && cant_wake(b)))
        .collect();
    let counted = counted.then(|| (format!("{asleep} can't wake"), "✗", Tone::Danger));
    let named = urgent.iter().map(|bot| {
        if cant_wake(bot) {
            (format!("{} can't wake", bot.name), "✗", Tone::Danger)
        } else if bot.state.tone == Tone::Danger {
            let text = format!("{} {}", bot.name, bot.state.text);
            (text, bot.state.shape, bot.state.tone)
        } else {
            let text = format!("{} asks you", bot.name);
            (text, bot.state.shape, bot.state.tone)
        }
    });
    let pieces: Vec<_> = counted.into_iter().chain(named).collect();
    for (shown, (text, shape, tone)) in pieces.iter().enumerate() {
        let piece_w = 5 + text.width();
        if used + piece_w > width as usize && shown > 0 {
            let left = pieces.len() - shown;
            spans.push(Span::styled(
                format!("  +{left}"),
                Style::default().fg(palette.dimmed),
            ));
            break;
        }
        spans.push(Span::raw("   "));
        spans.push(Span::styled(
            format!("{shape} "),
            Style::default().fg(tone_color(*tone, palette)),
        ));
        spans.push(Span::styled(
            text.clone(),
            Style::default().fg(palette.dimmed),
        ));
        used += piece_w;
    }
    TreeRow {
        spans,
        kind: Some(RowKind::MoreBots),
        fold_end_x: None,
        is_selected: false,
    }
}

fn render_tree(f: &mut Frame, app: &mut App, rows: &mut [TreeRow], area: Rect) {
    let total = rows.len();
    let height = area.height as usize;
    let selected_idx = rows.iter().position(|row| row.is_selected).unwrap_or(0);
    let max_scroll = total.saturating_sub(height);
    let mut scroll = app.bots.scroll.min(max_scroll);
    if height > 2 {
        let top_pad = usize::from(scroll > 0);
        if selected_idx < scroll + top_pad {
            scroll = selected_idx.saturating_sub(1);
        }
        let bottom_pad = usize::from(scroll + height < total);
        if selected_idx >= scroll + height - bottom_pad {
            scroll = (selected_idx + 2).saturating_sub(height).min(max_scroll);
        }
    } else if selected_idx < scroll {
        scroll = selected_idx;
    } else if height > 0 && selected_idx >= scroll + height {
        scroll = selected_idx + 1 - height;
    }
    app.bots.scroll = scroll;

    let palette = &app.palette;
    let show_above = scroll > 0 && height > 1;
    let show_below = scroll + height < total && height > 1;
    let visible_end = (scroll + height).min(total);

    for offset in 0..(visible_end - scroll) {
        let y = area.y + offset as u16;
        let line_area = Rect::new(area.x, y, area.width, 1);
        if show_above && offset == 0 {
            let above = scroll + 1;
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!("  {above} more above"),
                    Style::default().fg(palette.dimmed),
                ))),
                line_area,
            );
            continue;
        }
        if show_below && offset + 1 == height {
            let below = total.saturating_sub(visible_end - 1);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!("  {below} more below"),
                    Style::default().fg(palette.dimmed),
                ))),
                line_area,
            );
            continue;
        }
        let row = &rows[scroll + offset];
        let mut line = Line::from(row.spans.clone());
        if row.is_selected {
            line = line.style(Style::default().bg(palette.highlight_row_bg));
        }
        f.render_widget(Paragraph::new(line), line_area);
        if let Some(kind) = &row.kind {
            app.bots.hits.push(HitArea {
                y,
                node: kind.clone(),
                fold_end_x: row.fold_end_x,
            });
        }
    }
}

fn opened_alert_parts(app: &App) -> Option<(Block<'static>, Vec<Line<'static>>)> {
    let palette = &app.palette;
    let id = app.bots.opened.as_deref()?;
    let bot = app.bots.bot_by_id(id)?;
    let foreman = bot.foreman.as_ref()?;
    let (border, shape, line1, line2, key, hint) = match foreman.state {
        ForemanState::Dead => (
            palette.danger,
            "✗ ",
            "Its loop ended without being told to, so it is not picking up new work.".to_string(),
            "Agents it already started go on, but nobody follows them.   ",
            "s",
            " start it again",
        ),
        ForemanState::Paused if !foreman.paused_by_user => {
            let reason = foreman
                .pause_reason
                .as_deref()
                .unwrap_or("it paused itself");
            (
                palette.warning,
                "‖ ",
                format!("It paused itself: {reason}."),
                "Nothing new starts until you resume it. Its running work goes on.   ",
                "r",
                " resume it",
            )
        }
        _ => return None,
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .padding(Padding::horizontal(1))
        .border_style(Style::default().fg(border));
    let lines = vec![
        Line::from(vec![
            Span::styled(shape, Style::default().fg(border)),
            Span::styled(
                line1,
                Style::default()
                    .fg(palette.text)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::raw("  "),
            Span::styled(line2, Style::default().fg(palette.dimmed)),
            Span::styled(
                key,
                Style::default()
                    .fg(palette.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(hint, Style::default().fg(palette.dimmed)),
        ]),
    ];
    Some((block, lines))
}

fn wrapped_lines_height(lines: &[Line<'_>], width: u16) -> u16 {
    let inner_width = width.saturating_sub(4).max(1) as usize;
    let content_rows: usize = lines
        .iter()
        .map(|line| {
            let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            if text.is_empty() {
                1
            } else {
                textwrap::wrap(&text, inner_width).len().max(1)
            }
        })
        .sum();
    content_rows as u16 + 2
}

fn opened_alert_height(app: &App, width: u16) -> u16 {
    opened_alert_parts(app)
        .map(|(_, lines)| wrapped_lines_height(&lines, width))
        .unwrap_or(0)
}

fn render_opened_alert(f: &mut Frame, app: &App, area: Rect) {
    if let Some((block, lines)) = opened_alert_parts(app) {
        f.render_widget(
            Paragraph::new(lines)
                .block(block)
                .wrap(Wrap { trim: false }),
            area,
        );
    }
}

pub fn render_bot_panel(f: &mut Frame, app: &App, area: Rect) {
    let palette = &app.palette;
    if let Some(dmg) = app.bots.selected_damaged() {
        render_damaged_panel(f, dmg, palette, area);
        return;
    }
    let Some(bot) = app.bots.selected_bot() else {
        return;
    };
    if let Some(opened_id) = &app.bots.opened
        && *opened_id == bot.id
        && let Some(foreman) = &bot.foreman
    {
        render_opened_foreman_panel(f, app, bot, foreman, palette, area);
        return;
    }
    if let Some(foreman) = &bot.foreman {
        render_foreman_list_panel(f, app, bot, foreman, palette, area);
        return;
    }
    if let Some(chat) = &bot.chat {
        render_chat_list_panel(f, app, bot, chat, palette, area);
    }
}

fn render_chat_list_panel(
    f: &mut Frame,
    app: &App,
    bot: &BotNode,
    chat: &ChatDetails,
    palette: &ThemePalette,
    area: Rect,
) {
    let block = Block::bordered()
        .border_style(Style::default().fg(palette.border))
        .padding(Padding::horizontal(1));
    let phase = app.bots.chat_phases.get(&bot.id);
    if chat.pane_id.is_some() && phase.is_none() {
        let block = block
            .title(Line::styled(
                format!(" {} ", bot.name),
                Style::default().fg(palette.text),
            ))
            .title_top(enter_opens_it(palette));
        let screen = app
            .bots
            .chat_preview
            .as_ref()
            .filter(|(id, _)| *id == bot.id)
            .map_or("", |(_, screen)| screen);
        let mut lines = screen_text(screen).lines;
        let visible = usize::from(block.inner(area).height);
        lines.drain(..lines.len().saturating_sub(visible));
        f.render_widget(Paragraph::new(lines).block(block), area);
        return;
    }

    let block = block.title(Line::styled(
        format!(" {} · chat bot ", bot.name),
        Style::default().fg(palette.text),
    ));
    let mut lines = Vec::new();
    if phase != Some(&ChatPhase::Starting) {
        lines.push(Line::from(vec![
            Span::styled("Enter", Style::default().fg(palette.keycap)),
            Span::styled(" starts its chat", Style::default().fg(palette.text)),
        ]));
        lines.push(Line::raw(""));
    }
    lines.push(Line::from(vec![
        Span::styled("Job    ", Style::default().fg(palette.dimmed)),
        Span::styled(
            chat.job.lines().next().unwrap_or("").trim().to_string(),
            Style::default().fg(palette.text),
        ),
    ]));
    let repos = chat
        .repos
        .iter()
        .map(|r| {
            r.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| r.display().to_string())
        })
        .collect::<Vec<_>>()
        .join(", ");
    lines.push(Line::from(vec![
        Span::styled("Repos  ", Style::default().fg(palette.dimmed)),
        Span::styled(repos, Style::default().fg(palette.text)),
    ]));
    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn enter_opens_it(palette: &ThemePalette) -> Line<'static> {
    Line::styled(" Enter opens it ", Style::default().fg(palette.dimmed)).right_aligned()
}

fn render_damaged_panel(f: &mut Frame, dmg: &DamagedBot, palette: &ThemePalette, area: Rect) {
    let block = Block::bordered()
        .border_style(Style::default().fg(palette.border))
        .padding(Padding::horizontal(1))
        .title(format!(" {} ", dmg.name));
    let lines = vec![
        Line::from(Span::styled(
            format!("Its saved state cannot be read: {}", dmg.error),
            Style::default().fg(palette.danger),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            "workmux cannot tell what this bot is or what it is doing, so no key works on it.",
            Style::default().fg(palette.dimmed),
        )),
        Line::from(Span::styled(
            "Once the file is repaired or moved away, this line changes by itself.",
            Style::default().fg(palette.dimmed),
        )),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_foreman_list_panel(
    f: &mut Frame,
    app: &App,
    bot: &BotNode,
    foreman: &ForemanView,
    palette: &ThemePalette,
    area: Rect,
) {
    let block = Block::bordered()
        .border_style(Style::default().fg(palette.border))
        .padding(Padding::horizontal(1))
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!("{} · last decisions", bot.name),
                Style::default().fg(palette.text),
            ),
            Span::raw(" "),
        ]))
        .title_top(enter_opens_it(palette));
    let now = bots::now_secs();
    let mut lines = Vec::new();
    push_failure_lines(app, bot, foreman, palette, &mut lines);
    let width = block.inner(area).width;
    push_decision_lines(&foreman.decisions, now, width, palette, &mut lines);
    f.render_widget(decisions_panel(lines, block, foreman), area);
}

fn decisions_panel(
    lines: Vec<Line<'static>>,
    block: Block<'static>,
    foreman: &ForemanView,
) -> Paragraph<'static> {
    let panel = Paragraph::new(lines).block(block);
    if foreman.failed_action.is_some() {
        panel.wrap(Wrap { trim: false })
    } else {
        panel
    }
}

fn push_failure_lines(
    app: &App,
    bot: &BotNode,
    foreman: &ForemanView,
    palette: &ThemePalette,
    lines: &mut Vec<Line<'static>>,
) {
    let Some(reason) = &foreman.failed_action else {
        return;
    };
    let verb = app
        .bots
        .failed_verb
        .get(&bot.id)
        .copied()
        .unwrap_or("update");
    let (retry_key, _) = app
        .bots
        .failed_retry
        .get(&bot.id)
        .copied()
        .unwrap_or(("r", "tries again"));
    lines.push(Line::from(Span::styled(
        format!("Could not {verb} it: {reason}"),
        Style::default().fg(palette.danger),
    )));
    lines.push(Line::from(vec![
        Span::styled(
            format!("It is still {}.   ", bot.state.text),
            Style::default().fg(palette.text),
        ),
        Span::styled(
            retry_key,
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" try again", Style::default().fg(palette.dimmed)),
    ]));
    lines.push(Line::raw(""));
}

fn render_opened_foreman_panel(
    f: &mut Frame,
    app: &App,
    bot: &BotNode,
    foreman: &ForemanView,
    palette: &ThemePalette,
    area: Rect,
) {
    let now = bots::now_secs();
    let (decisions_area, about_area) = if area.width >= WIDE_MIN_WIDTH {
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)])
                .areas(area);
        (left, Some(right))
    } else {
        (area, None)
    };

    let dec_block = Block::bordered()
        .border_style(Style::default().fg(palette.border))
        .padding(Padding::horizontal(1))
        .title(" Last decisions ");
    let mut dec_lines = Vec::new();
    push_failure_lines(app, bot, foreman, palette, &mut dec_lines);
    let width = dec_block.inner(decisions_area).width;
    push_decision_lines(&foreman.decisions, now, width, palette, &mut dec_lines);
    f.render_widget(
        decisions_panel(dec_lines, dec_block, foreman),
        decisions_area,
    );

    if let Some(about_area) = about_area {
        let about_block = Block::bordered()
            .border_style(Style::default().fg(palette.border))
            .padding(Padding::horizontal(1))
            .title(" About ");
        let running = match foreman.max_orchestrators {
            Some(max) => format!("{} of {max}", foreman.running_items),
            None => foreman.running_items.to_string(),
        };
        let repo = foreman
            .repo
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| foreman.repo.display().to_string());
        let about_lines = vec![
            Line::from(vec![
                Span::styled("Goal     ", Style::default().fg(palette.dimmed)),
                Span::styled(foreman.job.clone(), Style::default().fg(palette.text)),
            ]),
            Line::from(vec![
                Span::styled("Running  ", Style::default().fg(palette.dimmed)),
                Span::styled(running, Style::default().fg(palette.text)),
            ]),
            Line::from(vec![
                Span::styled("Repo     ", Style::default().fg(palette.dimmed)),
                Span::styled(repo, Style::default().fg(palette.text)),
            ]),
            Line::raw(""),
            Line::from(Span::styled(
                "Its settings are in config.yaml.",
                Style::default().fg(palette.dimmed),
            )),
            Line::from(Span::styled(
                "A foreman bot has no chat.",
                Style::default().fg(palette.dimmed),
            )),
        ];
        f.render_widget(
            Paragraph::new(about_lines)
                .block(about_block)
                .wrap(Wrap { trim: false }),
            about_area,
        );
    }
    let _ = bot;
}

fn push_decision_lines(
    decisions: &[DecisionRun],
    now: u64,
    width: u16,
    palette: &ThemePalette,
    lines: &mut Vec<Line<'static>>,
) {
    if decisions.is_empty() {
        lines.push(Line::from(Span::styled(
            "No decisions recorded yet.",
            Style::default().fg(palette.dimmed),
        )));
        return;
    }
    let text_width = usize::from(width).saturating_sub(AGE_WIDTH + 1);
    for run in decisions {
        let age = pad_to(&decision_age(&run.latest.time, now), AGE_WIDTH);
        lines.push(Line::from(vec![
            Span::styled(age, Style::default().fg(palette.dimmed)),
            Span::raw(" "),
            Span::styled(run_text(run, text_width), Style::default().fg(palette.text)),
        ]));
    }
}

fn agent_question(app: &App) -> Option<&Question> {
    let question = app.bots.card_question()?;
    (question.asker != Asker::Chat).then_some(question)
}

const ASKS: &str = "Needs your answer";

/// The question of the selected row, already wrapped, so its height is the height it needs.
struct AnswerCard {
    heading: &'static str,
    color: Color,
    title: String,
    lines: Vec<Line<'static>>,
    /// What stays on the screen when `lines` don't fit.
    short: Vec<Line<'static>>,
    /// Set when the keys of the card answer the question.
    on_screen: Option<CardOnScreen>,
}

impl AnswerCard {
    fn height(&self) -> u16 {
        self.lines.len() as u16 + 2
    }

    fn cut(self) -> Self {
        Self {
            lines: self.short.clone(),
            on_screen: None,
            ..self
        }
    }
}

fn wrapped(text: &str, style: Style, width: usize) -> Vec<Line<'static>> {
    textwrap::wrap(text, width.max(1))
        .into_iter()
        .map(|row| Line::from(Span::styled(row.into_owned(), style)))
        .collect()
}

fn answer_card(
    app: &App,
    seen: Option<&CardOnScreen>,
    area_width: u16,
    is_wide: bool,
) -> Option<AnswerCard> {
    let palette = &app.palette;
    let width = area_width.saturating_sub(4) as usize;
    if let Some(saved) = app.bots.saved_card() {
        return Some(saved_card(palette, saved, width));
    }
    let bot = app.bots.selected_bot()?;
    let question = app.bots.card_question()?;
    let text = Style::default().fg(palette.text);
    let bold = text.add_modifier(Modifier::BOLD);
    let dimmed = Style::default().fg(palette.dimmed);
    let danger = Style::default().fg(palette.danger);

    let age = question.age(bots::now_secs()).map(format_compact_age);
    let asked = age.map(|age| {
        let stays = if is_wide {
            ", stays until you answer"
        } else {
            ""
        };
        format!("asked {age} ago{stays}")
    });
    let place = bot.questions.iter().position(|q| q == question);
    let count = place
        .filter(|_| bot.questions.len() > 1)
        .map(|place| format!("{} of {}", place + 1, bot.questions.len()));
    let title: Vec<String> = count.into_iter().chain(asked).collect();
    let title = title.join(" · ");

    let detail = question.dialog.iter().flat_map(|dialog| &dialog.detail);
    if question.asker != Asker::Chat {
        let who = question.asker.who();
        let ask = match &question.dialog {
            Some(dialog) => format!("{who} asks: {}", dialog.question),
            None => format!("{who} waits for your answer"),
        };
        let opens_bot = app.bots.opened.is_none() && app.bots.selected_agent_pane_id().is_none();
        let hint = if opens_bot {
            " open the bot, then Enter again to go to it"
        } else {
            " go to it and answer there"
        };
        let hint = Line::from(vec![
            Span::styled("Enter", bold),
            Span::styled(hint, dimmed),
        ]);
        let ask = wrapped(&ask, bold, width);
        let mut short = ask.clone();
        short.truncate(1);
        short.push(hint.clone());
        let mut lines = ask;
        lines.extend(detail.flat_map(|row| wrapped(row, text, width)));
        lines.extend([Line::raw(""), hint]);
        return Some(AnswerCard {
            heading: ASKS,
            color: palette.accent,
            title,
            lines,
            short,
            on_screen: None,
        });
    }

    if question.trust {
        let ask = format!("Trust the folder {}?", bots::CHAT_FOLDER);
        let has_triggers = bot
            .chat
            .as_ref()
            .is_some_and(|chat| !chat.facts.triggers.is_empty());
        let held =
            has_triggers.then_some("Its triggers are held until you answer, and nothing is lost.");
        let never = "workmux never answers this for you.";
        let why: Vec<&str> = held.into_iter().chain([never]).collect();
        let hint = if app.bots.opened.is_some() {
            ("i", " answer it in the chat")
        } else {
            ("Enter", " opens its chat")
        };
        let hint = Line::from(vec![
            Span::styled(hint.0, bold),
            Span::styled(hint.1, dimmed),
        ]);
        let ask = wrapped(&ask, bold, width);
        let mut short = ask.clone();
        short.truncate(1);
        short.push(hint.clone());
        let mut lines = ask;
        lines.extend(wrapped(&why.join(" "), text, width));
        lines.push(hint);
        return Some(AnswerCard {
            heading: ASKS,
            color: palette.accent,
            title,
            lines,
            short,
            on_screen: None,
        });
    }

    let dialog = question.dialog.as_ref()?;
    let offer = app.bots.offer(question);
    let on_screen = card_on_screen(question, offer, seen);
    let deletes = bot_guard::deletes(&dialog.detail.join(" "));
    let mut lines = wrapped(&dialog.question, bold, width);
    if deletes {
        lines.extend(wrapped("This deletes something.", danger, width));
    }
    let detail_style = if deletes { danger } else { text };
    lines.extend(detail.flat_map(|row| wrapped(row, detail_style, width)));
    if let Some(reason) = app.bots.card_error(question) {
        lines.extend(wrapped(reason, danger, width));
    }
    lines.push(Line::raw(""));
    let rule_lines = offer.into_iter().flat_map(offer_lines);
    lines.extend(rule_lines.flat_map(|line| wrapped(&line, text, width)));
    let is_ready = on_screen
        .as_ref()
        .is_some_and(CardOnScreen::has_working_keys);
    let key = if is_ready && app.card_has_the_keys() {
        bold
    } else {
        dimmed
    };
    let mut keys = vec![Span::styled(" y", key), Span::styled(" allow once", dimmed)];
    if matches!(offer, Some(RuleOffer::Always(_))) {
        keys.extend([
            Span::styled("   a", key),
            Span::styled(" always allow", dimmed),
        ]);
    }
    if dialog.deny_key().is_some() {
        keys.extend([Span::styled("   n", key), Span::styled(" deny", dimmed)]);
    }
    lines.push(Line::from(keys));
    let is_opened = app.bots.opened.is_some();
    let too_long = if is_opened {
        "Too long to show here. Press i to read and answer it in the chat."
    } else {
        "Too long to show here. i opens the chat to read and answer it."
    };
    let fits_across = lines.iter().all(|line| line.width() <= width);
    let card = AnswerCard {
        heading: ASKS,
        color: palette.accent,
        title,
        lines,
        short: wrapped(too_long, text, width),
        on_screen,
    };
    Some(if fits_across { card } else { card.cut() })
}

fn offer_lines(offer: &RuleOffer) -> Vec<String> {
    let line = match offer {
        RuleOffer::Always(rule) => {
            format!("Always allow saves a rule for {}.", exact_words(rule))
        }
        RuleOffer::AsksFirst(rule) => {
            let what = match rule.covers {
                Covers::StartsWith(_) => "commands that start with",
                Covers::Exactly(_) => "this exact command",
            };
            return vec![
                format!("Your rule asks first for {what}: {}", rule.covers),
                "Edit it with: workmux bot rule".to_string(),
            ];
        }
        RuleOffer::Deletes => {
            "No rule can allow a command that deletes, so it asks every time.".to_string()
        }
        RuleOffer::NoRule => "No rule can allow this, so it asks every time.".to_string(),
        RuleOffer::BotMessage => {
            "Another bot's message started this, so you can only allow it once.".to_string()
        }
    };
    vec![line]
}

fn saved_card(palette: &ThemePalette, saved: &Saved, width: usize) -> AnswerCard {
    let text = Style::default().fg(palette.text);
    let rule = &saved.rule;
    let edit = wrapped("Edit or remove it with: workmux bot rule", text, width);
    let wont_ask = format!("This bot won't ask again for {}.", exact_words(rule));
    let mut lines = wrapped(&rule.covers.to_string(), text, width);
    lines.extend(wrapped(&wont_ask, text, width));
    lines.extend(
        replaced_words(saved)
            .iter()
            .flat_map(|gone| wrapped(gone, text, width)),
    );
    lines.push(Line::raw(""));
    lines.extend(edit.clone());
    AnswerCard {
        heading: "✓ Allowed, and saved as a rule",
        color: palette.success,
        title: format!("{} of {MAX_RULES_PER_ANSWER} allow rules", saved.count),
        lines,
        short: edit,
        on_screen: None,
    }
}

fn render_answer_card(f: &mut Frame, app: &mut App, card: AnswerCard, area: Rect) {
    let card = if area.height < card.height() {
        card.cut()
    } else {
        card
    };
    let palette = &app.palette;
    let color = Style::default().fg(card.color);
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .padding(Padding::horizontal(1))
        .border_style(color)
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(card.heading, color.add_modifier(Modifier::BOLD)),
            Span::raw(" "),
        ]));
    if !card.title.is_empty() {
        let title = Span::styled(
            format!(" {} ", card.title),
            Style::default().fg(palette.dimmed),
        );
        block = block.title_top(Line::from(title).right_aligned());
    }
    f.render_widget(Paragraph::new(card.lines).block(block), area);
    app.bots.card = card.on_screen;
}

pub fn render_confirm_stop(f: &mut Frame, app: &App) {
    let palette = &app.palette;
    let Some(bot_id) = app.bots.confirm_stop.as_deref() else {
        return;
    };
    let Some(bot) = app.bots.bot_by_id(bot_id) else {
        return;
    };
    let Some(foreman) = &bot.foreman else {
        return;
    };
    let agents_line = stop_agents_sentence(foreman.orchestrator_count, foreman.worker_count);
    let height = if agents_line.is_some() { 9 } else { 8 };
    let area = centered_rect(f.area(), STOP_POPUP_WIDTH, height);
    let mut lines = vec![
        Line::from(Span::styled(
            "Stop this foreman bot?",
            Style::default().fg(palette.text),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            "It will not start new work until you start it again.",
            Style::default().fg(palette.text),
        )),
    ];
    if let Some(sentence) = agents_line {
        lines.push(Line::from(Span::styled(
            sentence,
            Style::default().fg(palette.text),
        )));
    }
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(
            "y",
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" stop   ", Style::default().fg(palette.dimmed)),
        Span::styled(
            "n",
            Style::default()
                .fg(palette.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" cancel", Style::default().fg(palette.dimmed)),
    ]));
    let widget = Paragraph::new(lines)
        .block(
            popup_block(Some(&format!("Stop {}", bot.name)), palette)
                .padding(Padding::horizontal(1)),
        )
        .wrap(Wrap { trim: false });
    render_popup(f, area, widget);
}

pub fn render_bots_footer(f: &mut Frame, app: &App, area: Rect) {
    if app.input_mode {
        f.render_widget(render_footer_input(app), area);
        return;
    }
    let hints = bots_footer_hints(app, area.width >= WIDE_MIN_WIDTH);
    let p = &app.palette;
    let dimmed = Style::default().fg(p.dimmed);
    let bold_text = Style::default().fg(p.text).add_modifier(Modifier::BOLD);
    let pipe_style = Style::default().fg(p.border);
    let max_left = area.width.saturating_sub(FOOTER_HELP_WIDTH + 4) as usize;
    let sep_w = 3usize;
    let mut items = Vec::new();
    let mut used = 0usize;
    for (idx, (key, label)) in hints.iter().enumerate() {
        let piece_w = (if idx > 0 { sep_w } else { 0 }) + key.width() + 1 + label.width();
        if used + piece_w > max_left && idx > 0 {
            break;
        }
        items.push(footer_cmd(key, label, dimmed, bold_text));
        used += piece_w;
    }
    render_pinned_footer(f, area, &items, dimmed, bold_text, pipe_style);
}

fn work_hints(app: &App, is_wide: bool) -> Vec<(&'static str, &'static str)> {
    let mut hints = vec![("j/k", "Move")];
    if app.bots.selected_agent_pane_id().is_some() {
        hints.push(("Enter", if is_wide { "Go to agent" } else { "Go" }));
    }
    if app.bots.selected_has_pr() {
        hints.push(("o", "Open PR"));
    }
    hints.extend([("w", "Chat"), ("Esc", "Chat"), ("q", "Quit")]);
    hints
}

fn answer_hint(app: &App) -> Option<(&'static str, &'static str)> {
    let question = app.bots.card.as_ref().and(app.bots.card_question())?;
    let can_deny = question.dialog.as_ref()?.deny_key().is_some();
    let can_save = matches!(app.bots.offer(question), Some(RuleOffer::Always(_)));
    let keys = match (can_save, can_deny) {
        (true, true) => "y/a/n",
        (true, false) => "y/a",
        (false, true) => "y/n",
        (false, false) => "y",
    };
    Some((keys, "Answer"))
}

fn chat_hints(app: &App, chat: &ChatTab) -> Vec<(&'static str, &'static str)> {
    let agent_asks = agent_question(app).is_some();
    let has_work = app.bots.opened_bot_has_work().then_some(("w", "Work"));
    let offers = app.bots.selected_bot().map(bot_offers).unwrap_or_default();
    let is_running = matches!(chat.view, ChatView::Running { .. });
    let mut hints = match chat.view {
        ChatView::Running { .. } => vec![("i", "Type")],
        ChatView::Failed { .. } => vec![("r", "Try again")],
        ChatView::Ended { .. } => vec![("r", "Start again")],
        ChatView::Closed | ChatView::Starting | ChatView::Unavailable { .. } => Vec::new(),
    };
    if agent_asks {
        hints.insert(0, ("Enter", "Go to agent"));
    }
    hints.splice(0..0, answer_hint(app));
    let has_triggers = app
        .bots
        .selected_bot()
        .and_then(|bot| bot.chat.as_ref())
        .is_some_and(|chat| !chat.facts.triggers.is_empty());
    hints.extend(has_triggers.then_some(("t", "Triggers")));
    hints.extend(has_work);
    if is_running {
        hints.push(("j/k", "Scroll"));
    }
    if offers.contains(&Offer::Pause) {
        hints.push(("p", "Pause"));
    }
    if offers.contains(&Offer::Resume) && !chat.can_retry() {
        hints.push(("r", "Resume"));
    }
    hints.extend([("e", "Edit"), ("Esc", "All bots"), ("q", "Quit")]);
    if is_running {
        hints.push(("N", "New chat"));
    }
    hints.push(("D", "Remove"));
    hints
}

fn bots_footer_hints(app: &App, is_wide: bool) -> Vec<(&'static str, &'static str)> {
    if app.bots.in_work() {
        return work_hints(app, is_wide);
    }
    if app.bots.page().is_some() {
        return bot_page::hints(app, is_wide);
    }
    if let Some(chat) = app.focused_chat_tab() {
        return chat_hints(app, chat);
    }
    let mut hints = Vec::from_iter(answer_hint(app));
    let is_opened = app.bots.opened.is_some();
    let on_agent = app.bots.selected_agent_pane_id().is_some();
    let on_parked = app.bots.selected_parked_item().is_some();
    let on_bot = matches!(app.bots.selected, Some(NodeId::Bot(_)));
    let on_foreman = app.bots.selected_bot().is_some_and(|b| b.foreman.is_some());

    if on_agent || (is_opened && agent_question(app).is_some() && (on_bot || on_parked)) {
        hints.push(("Enter", "Go to agent"));
        if app.bots.selected_has_pr() {
            hints.push(("o", "Open PR"));
        }
    } else if on_bot && !is_opened {
        hints.push(("Enter", "Open"));
        if !on_foreman {
            hints.push(("i", "Type"));
        }
    }

    if app.bots.selected_node_has_children()
        && let Some(sel) = &app.bots.selected
        && !is_opened
    {
        if app.bots.is_open(sel) {
            hints.push(("h", "Fold"));
        } else {
            hints.push(("l", "Unfold"));
        }
    }

    if on_parked {
        hints.push(("u", "Unpark"));
    }

    if let Some(bot) = app.bots.selected_bot() {
        let offers = bot_offers(bot);
        if offers.contains(&Offer::Start) {
            hints.push(("s", "Start"));
        }
        if offers.contains(&Offer::Pause) {
            hints.push(("p", "Pause"));
        }
        if offers.contains(&Offer::Resume) {
            hints.push(("r", "Resume"));
        }
        if offers.contains(&Offer::Stop) {
            hints.push(("X", "Stop"));
        }
    }

    if let Some(bot) = app.bots.selected_bot() {
        let label = if bot.foreman.is_some() {
            "Settings"
        } else {
            "Edit"
        };
        hints.push(("e", label));
    }
    if !is_opened {
        hints.push(("c", "New bot"));
    }
    if app.bots.selected_bot().is_some() && !on_foreman {
        hints.push(("D", "Remove"));
    }

    if is_opened {
        hints.push(("Esc", "All bots"));
    }
    if !app.bots.nodes.is_empty() {
        hints.push(("j/k", "Move"));
    }
    let next_tab = app.next_tab_from(super::super::app::DashboardTab::Bots);
    if !is_opened {
        hints.push(("Tab", next_tab.label()));
    }
    hints.push(("q", "Quit"));
    hints
}
