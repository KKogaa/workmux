use std::ops::Range;

use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Padding, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::command::dashboard::app::{
    App, BotForm, BotKind, BotPopup, FormField, FormMode, REPO_ROWS, RepoList, RepoPicker, RepoRow,
};
use crate::command::dashboard::text_field::TextField;

use super::bots::{WIDE_MIN_WIDTH, pad_to};
use super::popup::{centered_rect, popup_block, render_popup};
use super::theme::ThemePalette;

const FORM_WIDTH: u16 = 76;
const SETTINGS_WIDTH: u16 = 60;
const REMOVE_WIDTH: u16 = 66;
const LABEL_WIDTH: usize = 9;
const REPO_NAME_WIDTH: usize = 40;
const FRAME_SIZE: u16 = 4;
const FRAME_ROWS: u16 = 2;

struct Look<'a> {
    palette: &'a ThemePalette,
    label_width: usize,
    width: usize,
    agent: String,
}

impl Look<'_> {
    fn text(&self) -> Style {
        Style::default().fg(self.palette.text)
    }

    fn dim(&self) -> Style {
        Style::default().fg(self.palette.dimmed)
    }

    fn danger(&self) -> Style {
        Style::default().fg(self.palette.danger)
    }

    fn warning(&self) -> Style {
        Style::default().fg(self.palette.warning)
    }

    fn accent(&self) -> Style {
        Style::default()
            .fg(self.palette.accent)
            .add_modifier(Modifier::BOLD)
    }
}

struct Rows {
    lines: Vec<Line<'static>>,
    cursor: Option<usize>,
}

impl Rows {
    fn plain(lines: Vec<Line<'static>>) -> Self {
        Self {
            lines,
            cursor: None,
        }
    }
}

#[derive(Default)]
struct Body {
    lines: Vec<Line<'static>>,
    focus: Range<usize>,
}

impl Body {
    fn labelled(&mut self, look: &Look, label: &str, is_focused: bool, rows: Vec<Line<'static>>) {
        let style = if is_focused {
            look.accent()
        } else {
            look.dim()
        };
        if look.label_width == 0 {
            self.lines.push(Line::styled(label.to_string(), style));
            self.lines.extend(rows);
            return;
        }
        let labels = std::iter::once(label).chain(std::iter::repeat(""));
        let lines = rows.into_iter().zip(labels).map(|(mut row, label)| {
            let label = pad_to(label, look.label_width);
            row.spans.insert(0, Span::styled(label, style));
            row
        });
        self.lines.extend(lines);
    }

    fn field(&mut self, look: &Look, form: &BotForm, field: FormField) {
        let is_focused = form.focus == field;
        let mut rows = field_rows(look, form, field, is_focused);
        let start = self.lines.len();
        let error = form.error(field).unwrap_or_default();
        rows.lines.extend(wrap(error, look.width, look.danger()));
        self.labelled(look, field_label(form, field), is_focused, rows.lines);
        if is_focused {
            let label_rows = usize::from(look.label_width == 0);
            self.focus = match rows.cursor {
                Some(row) => start + label_rows + row..start + label_rows + row + 1,
                None => start..self.lines.len(),
            };
        }
    }

    fn gap(&mut self) {
        self.lines.push(Line::raw(""));
    }

    fn first_line(&self, height: usize) -> usize {
        let wanted = self.focus.end.saturating_sub(height);
        wanted.min(self.focus.start)
    }
}

pub(super) fn wrap(text: &str, width: usize, style: Style) -> Vec<Line<'static>> {
    if text.is_empty() {
        return Vec::new();
    }
    let field = TextField::new(text);
    let rows = field.wrapped(width).into_iter();
    rows.map(|row| Line::styled(field.text()[row].trim_end().to_string(), style))
        .collect()
}

fn field_label(form: &BotForm, field: FormField) -> &'static str {
    match field {
        FormField::Kind => "Kind",
        FormField::Name => "Name",
        FormField::Job => "Job",
        FormField::Repos if form.kind == BotKind::Foreman => "Repo",
        FormField::Repos => "Repos",
        FormField::AtOnce => "At once",
        FormField::Start => "Start",
        FormField::Goal => "Goal",
    }
}

fn field_rows(look: &Look, form: &BotForm, field: FormField, is_focused: bool) -> Rows {
    match field {
        FormField::Kind => Rows::plain(choice(
            look,
            is_focused,
            form.kind == BotKind::Foreman,
            [
                ("Chat bot", "you talk to it, it starts work on its own"),
                ("Foreman bot", "a command picks issues in one repository"),
            ],
        )),
        FormField::Name => single_line(look, &form.name, is_focused, ""),
        FormField::Goal => single_line(look, &form.goal, is_focused, ""),
        FormField::AtOnce => {
            single_line(look, &form.at_once, is_focused, " workers or orchestrators")
        }
        FormField::Job => job_rows(look, &form.job, is_focused),
        FormField::Repos => repo_rows(look, form, is_focused),
        FormField::Start => {
            let at_once = form.at_once.text();
            let limit = format!("only in these repositories, up to {at_once} at once");
            let own = if at_once.is_empty() {
                "only in these repositories"
            } else {
                &limit
            };
            let choices = [("On its own", own), ("Ask me first", "")];
            Rows::plain(choice(look, is_focused, form.ask_first, choices))
        }
    }
}

fn choice(
    look: &Look,
    is_focused: bool,
    second: bool,
    choices: [(&str, &str); 2],
) -> Vec<Line<'static>> {
    let name_width = choices.iter().map(|(name, _)| name.width()).max();
    let name_width = name_width.unwrap_or(0) + 3;
    let rows = choices.into_iter().zip([!second, second]);
    rows.map(|((name, about), is_chosen)| {
        let mark = if is_chosen { "> " } else { "  " };
        let name_style = if is_chosen && is_focused {
            look.text().add_modifier(Modifier::BOLD)
        } else {
            look.text()
        };
        let about = super::bots::fit_width(about, look.width.saturating_sub(name_width + 2));
        Line::from(vec![
            Span::styled(mark, look.accent()),
            Span::styled(pad_to(name, name_width), name_style),
            Span::styled(about, look.dim()),
        ])
    })
    .collect()
}

fn with_cursor(look: &Look, text: &str, at: usize) -> Vec<Span<'static>> {
    let (before, after) = text.split_at(at);
    let mut spans = vec![Span::styled(before.to_string(), look.text())];
    let mut rest = after.chars();
    match rest.next() {
        Some(ch) => {
            let under = look.text().add_modifier(Modifier::REVERSED);
            spans.push(Span::styled(ch.to_string(), under));
            spans.push(Span::styled(rest.as_str().to_string(), look.text()));
        }
        None => spans.push(Span::styled("_", look.accent())),
    }
    spans
}

fn single_line(look: &Look, field: &TextField, is_focused: bool, unit: &'static str) -> Rows {
    let line = if is_focused {
        let start = field.first_visible(look.width);
        with_cursor(look, &field.text()[start..], field.cursor() - start)
    } else {
        let text = super::bots::fit_width(field.text(), look.width);
        vec![Span::styled(text, look.text())]
    };
    let mut line = Line::from(line);
    line.push_span(Span::styled(unit, look.dim()));
    Rows::plain(vec![line])
}

fn job_rows(look: &Look, field: &TextField, is_focused: bool) -> Rows {
    let rows = field.wrapped(look.width - 1);
    let cursor = is_focused.then(|| field.cursor_row(&rows));
    let lines = rows.into_iter().enumerate().map(|(index, row)| {
        let text = &field.text()[row.clone()];
        if cursor == Some(index) {
            Line::from(with_cursor(look, text, field.cursor() - row.start))
        } else {
            Line::styled(text.to_string(), look.text())
        }
    });
    Rows {
        lines: lines.collect(),
        cursor,
    }
}

fn repo_rows(look: &Look, form: &BotForm, is_focused: bool) -> Rows {
    let picker = form.picker();
    if picker.rows.is_empty() {
        let (text, style) = no_repositories(look, form);
        return Rows::plain(wrap(&text, look.width, style));
    }
    let visible = picker.visible();
    let top = picker.cursor.saturating_sub(REPO_ROWS / 2);
    let top = top.min(visible.len().saturating_sub(REPO_ROWS));
    let shown = visible.iter().enumerate().skip(top).take(REPO_ROWS);
    let mut lines: Vec<_> = shown
        .map(|(index, row)| {
            let is_here = is_focused && index == picker.cursor;
            repo_line(look, form.kind, picker, row, is_here)
        })
        .collect();
    if visible.is_empty() {
        lines.push(Line::styled("No repository matches", look.dim()));
    }
    lines.extend(picker_status(look, picker, visible.len(), is_focused));
    match form.kind {
        BotKind::Chat => {
            let is_marked_on = |row: &RepoRow| row.codemaxxing && picker.is_marked(row);
            if picker.rows.iter().any(is_marked_on) {
                lines.push(Line::from(vec![
                    Span::styled("⚡ on ", look.warning()),
                    Span::styled("what it starts there works without asking you", look.text()),
                ]));
            }
        }
        BotKind::Foreman => lines.push(Line::styled(ONLY_FREE, look.dim())),
    }
    Rows::plain(lines)
}

const ONLY_FREE: &str = "Only repositories without a foreman bot are listed.";
const NONE_KNOWN: &str =
    "workmux knows no repositories yet. Add one with workmux repos add <path>.";

const NONE_FREE: &str = "Every repository workmux knows already has a foreman bot.";

fn no_repositories(look: &Look, form: &BotForm) -> (String, Style) {
    match &form.repo_list {
        RepoList::Loading => ("Loading the repositories...".to_string(), look.text()),
        RepoList::Failed(reason) => {
            let text = format!("Could not list the repositories: {reason}");
            (text, look.danger())
        }
        RepoList::Ready if form.repos.rows.is_empty() => (NONE_KNOWN.to_string(), look.dim()),
        RepoList::Ready => (NONE_FREE.to_string(), look.dim()),
    }
}

fn repo_line(
    look: &Look,
    kind: BotKind,
    picker: &RepoPicker,
    row: &RepoRow,
    is_here: bool,
) -> Line<'static> {
    let mark = match (kind, picker.is_marked(row)) {
        (BotKind::Chat, true) => "[x] ",
        (BotKind::Chat, false) => "[ ] ",
        (BotKind::Foreman, true) => "> ",
        (BotKind::Foreman, false) => "  ",
    };
    let style = if is_here {
        look.text().add_modifier(Modifier::REVERSED)
    } else {
        look.text()
    };
    let name = super::bots::fit_width(&row.name, REPO_NAME_WIDTH);
    let mut spans = vec![Span::styled(format!("{mark}{name}"), style)];
    if row.codemaxxing {
        spans.push(Span::styled(" ⚡ on", look.warning()));
    }
    if row.missing {
        spans.push(Span::styled(" not found", look.danger()));
    }
    Line::from(spans)
}

fn picker_status(
    look: &Look,
    picker: &RepoPicker,
    found: usize,
    is_focused: bool,
) -> Option<Line<'static>> {
    let is_filtering = !picker.filter.text().is_empty();
    if !is_filtering && picker.rows.len() <= REPO_ROWS {
        return None;
    }
    let mut spans = vec![Span::styled("Filter: ", look.dim())];
    if is_focused {
        let filter = &picker.filter;
        spans.extend(with_cursor(look, filter.text(), filter.cursor()));
    } else {
        let filter = picker.filter.text().to_string();
        spans.push(Span::styled(filter, look.text()));
    }
    let (marked, all) = (picker.marked.len(), picker.rows.len());
    let counts = format!("   {found} of {all}, {marked} marked");
    spans.push(Span::styled(counts, look.dim()));
    Some(Line::from(spans))
}

fn form_body(look: &Look, form: &BotForm) -> Body {
    let mut body = Body::default();
    for field in form.fields() {
        if *field == FormField::AtOnce {
            let agent = Line::from(vec![
                Span::styled(look.agent.clone(), look.text()),
                Span::styled("   from the chat settings", look.dim()),
            ]);
            body.labelled(look, "Agent", false, vec![agent]);
        }
        body.field(look, form, *field);
        if *field != FormField::AtOnce {
            body.gap();
        }
    }
    let full_width = look.label_width + look.width;
    let closing = match form.kind {
        BotKind::Chat => {
            "It always asks before it deletes, works in another repository, or changes these settings."
        }
        BotKind::Foreman => {
            "What it may start, how many at once and when it may work are in config.yaml, under foreman."
        }
    };
    body.lines.extend(wrap(closing, full_width, look.text()));
    if let FormMode::Edit {
        chat_running: true, ..
    } = form.mode
    {
        let note = "Its chat uses the old job and repositories until its next start.";
        body.lines.extend(wrap(note, full_width, look.warning()));
    }
    if form.fields().last() == Some(&form.focus) {
        body.focus.end = body.lines.len();
    }
    body
}

fn keys(look: &Look, keys: &[(&'static str, &'static str)]) -> Line<'static> {
    let bold = look.text().add_modifier(Modifier::BOLD);
    let mut line = Line::raw(" ");
    for (key, action) in keys {
        line.push_span(Span::styled(*key, bold));
        line.push_span(Span::styled(format!(" {action}  "), look.dim()));
    }
    line
}

fn form_keys(look: &Look, form: &BotForm) -> Line<'static> {
    let (save, saving) = match (&form.mode, form.kind) {
        (FormMode::Edit { .. }, _) => ("save", "Saving..."),
        (FormMode::New, BotKind::Chat) => ("create", "Creating the bot..."),
        (FormMode::New, BotKind::Foreman) => ("start", "Starting the foreman bot..."),
    };
    if form.saving {
        return Line::styled(saving, look.accent());
    }
    let mut hints = vec![("Tab", "next field")];
    if matches!(form.focus, FormField::Repos) {
        hints.push(("Space", "mark"));
    }
    if matches!(form.focus, FormField::Kind | FormField::Start) {
        hints.push(("Space", "change"));
    }
    hints.extend([("Ctrl+s", save), ("Esc", "cancel")]);
    keys(look, &hints)
}

fn form_title(form: &BotForm) -> String {
    match &form.mode {
        FormMode::New => "New bot".to_string(),
        FormMode::Edit { original, .. } => format!("Edit {}", original.name),
    }
}

fn render_form(f: &mut Frame, look: &mut Look, form: &mut BotForm) {
    let area = f.area();
    let is_wide = area.width >= WIDE_MIN_WIDTH;
    let popup_width = if is_wide { FORM_WIDTH } else { area.width };
    let full_width = popup_width.saturating_sub(FRAME_SIZE).max(2) as usize;
    look.label_width = if is_wide { LABEL_WIDTH } else { 0 };
    look.width = full_width - look.label_width;
    form.job_width = look.width - 1;

    let body = form_body(look, form);
    let failure = form.failure.as_deref().unwrap_or_default();
    let mut foot = wrap(failure, full_width, look.danger());
    foot.push(Line::raw(""));
    foot.push(form_keys(look, form));

    let height = body.lines.len() + foot.len() + usize::from(FRAME_ROWS);
    let popup = centered_rect(area, popup_width, height.min(area.height.into()) as u16);
    let title = form_title(form);
    let block = popup_block(Some(&title), look.palette).padding(Padding::horizontal(1));
    let inner = block.inner(popup);
    render_popup(f, popup, block);
    let foot_height = Constraint::Length(foot.len() as u16);
    let [top, bottom] = Layout::vertical([Constraint::Min(0), foot_height]).areas(inner);
    let first = body.first_line(top.height.into());
    let lines: Vec<_> = body.lines.into_iter().skip(first).collect();
    f.render_widget(Paragraph::new(lines), top);
    f.render_widget(Paragraph::new(foot), bottom);
}

fn message_popup(f: &mut Frame, look: &Look, title: &str, lines: Vec<Line<'static>>) {
    let height = lines.len() as u16 + FRAME_ROWS;
    let area = centered_rect(f.area(), look.width as u16 + FRAME_SIZE, height);
    let block = popup_block(Some(title), look.palette).padding(Padding::horizontal(1));
    render_popup(f, area, Paragraph::new(lines).block(block));
}

fn foreman_settings_lines(look: &Look) -> Vec<Line<'static>> {
    let settings = [
        ("policy_command", "what to start next"),
        ("max_orchestrators", "how many at once"),
        ("window", "when it may work"),
        ("breaker", "when it stops after failures"),
    ];
    let rows = settings.map(|(name, about)| {
        Line::from(vec![
            Span::styled(pad_to(name, 20), look.text()),
            Span::styled(about, look.dim()),
        ])
    });
    let head = "A foreman bot is set up in config.yaml, under foreman.";
    let mut lines = wrap(head, look.width, look.text());
    lines.push(Line::raw(""));
    lines.extend(rows);
    lines.push(Line::raw(""));
    lines.push(keys(look, &[("o", "open config.yaml"), ("Esc", "close")]));
    lines
}

fn remove_lines(look: &Look, kept: &str) -> Vec<Line<'static>> {
    let lost =
        "Deleted: its name, job, settings and everything else in its folder. Its chat is closed.";
    let mut lines = wrap("Remove this bot?", look.width, look.text());
    lines.push(Line::raw(""));
    lines.extend(wrap(lost, look.width, look.danger()));
    lines.extend(wrap(kept, look.width, look.dim()));
    lines.push(Line::raw(""));
    lines.push(keys(look, &[("y", "remove"), ("n", "cancel")]));
    lines
}

fn remove_trigger_lines(look: &Look, about: &str, count: &str) -> Vec<Line<'static>> {
    let lost = match count {
        "-" | "?" => "Deleted: its instruction and its count.".to_string(),
        count => format!("Deleted: its instruction and its count, {count}."),
    };
    let mut lines = wrap("Remove this trigger?", look.width, look.text());
    lines.push(Line::raw(""));
    lines.extend(wrap(about, look.width, look.text()));
    lines.push(Line::raw(""));
    lines.extend(wrap(&lost, look.width, look.danger()));
    lines.extend(wrap("Kept: what the bot learned.", look.width, look.dim()));
    lines.push(Line::raw(""));
    lines.push(keys(look, &[("y", "remove"), ("n", "cancel")]));
    lines
}

pub fn render_bot_popup(f: &mut Frame, app: &mut App) {
    let chat = &app.config.chat;
    let agent = [Some(chat.harness()), chat.model()];
    let agent: Vec<_> = agent.into_iter().flatten().collect();
    let screen_width = f.area().width;
    let text_width =
        |popup: u16| usize::from(popup.min(screen_width).saturating_sub(FRAME_SIZE).max(2));
    let mut look = Look {
        palette: &app.palette,
        label_width: 0,
        width: text_width(FORM_WIDTH),
        agent: agent.join(" "),
    };
    match &mut app.bots.popup {
        None => {}
        Some(BotPopup::Form(form)) => render_form(f, &mut look, form),
        Some(BotPopup::ForemanSettings { name }) => {
            look.width = text_width(SETTINGS_WIDTH);
            let lines = foreman_settings_lines(&look);
            message_popup(f, &look, &format!("Settings of {name}"), lines);
        }
        Some(BotPopup::ConfirmRemove { name, kept, .. }) => {
            look.width = text_width(REMOVE_WIDTH);
            let lines = remove_lines(&look, kept);
            message_popup(f, &look, &format!("Remove {name}"), lines);
        }
        Some(BotPopup::ConfirmRemoveTrigger {
            event,
            projects,
            count,
            ..
        }) => {
            look.width = text_width(REMOVE_WIDTH);
            let about = format!("{event}, {projects}");
            let lines = remove_trigger_lines(&look, &about, count);
            message_popup(f, &look, "Remove trigger", lines);
        }
    }
}
