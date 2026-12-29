use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::multiplexer::AgentPane;

use super::super::app::App;
use super::super::row_meta::AgentRowMeta;
use super::dashboard::{agent_git_spans, agent_title, is_orchestrator_row, wrap_line};

const MIN_PREVIEW_HEIGHT: u16 = 3;

pub(super) fn render_details(f: &mut Frame, app: &App, area: Rect) -> Rect {
    let Some(agent) = app
        .table_state
        .selected()
        .and_then(|index| app.agents.get(index))
    else {
        return area;
    };
    let rows = wrap_line(&details_line(app, agent), area.width.into());
    let height = (rows.len() as u16).min(area.height.saturating_sub(MIN_PREVIEW_HEIGHT));
    let [details, preview] =
        Layout::vertical([Constraint::Length(height), Constraint::Min(0)]).areas(area);
    f.render_widget(Paragraph::new(rows), details);
    preview
}

fn details_line(app: &App, agent: &AgentPane) -> Line<'static> {
    let dimmed = Style::default().fg(app.palette.dimmed);
    let meta = app.row_meta.get(&agent.pane_id);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let main_checkout = is_orchestrator_row(app, agent) && app.is_main_checkout(&agent.path);

    let worktree = plain(app.extract_worktree_name(agent).0);
    let role = meta.and_then(|meta| meta.role.clone()).map(plain);
    let model = app.model_label(agent).map(|label| {
        let name = match meta.and_then(|meta| meta.effort.as_deref()) {
            Some(effort) => format!("{} ({effort})", label.name),
            None => label.name,
        };
        let style = if label.guess {
            dimmed
        } else {
            Style::default()
        };
        vec![Span::styled(name, style)]
    });
    let origin = origin_spans(meta, dimmed);
    let git: Vec<Span<'static>> = agent_git_spans(app, agent, main_checkout)
        .into_iter()
        .map(|(text, style)| Span::styled(text, style))
        .collect();
    let pr = app
        .get_pr_for_agent(agent)
        .map(|pr| plain(format!("PR #{} {}", pr.number, pr.title)));
    let title = plain(agent_title(agent, now));

    let mut line = Line::default();
    let fields = [
        Some(worktree),
        role,
        model,
        Some(origin),
        Some(git),
        pr,
        Some(title),
    ];
    for field in fields.into_iter().flatten() {
        if field.iter().all(|span| span.content.trim().is_empty()) {
            continue;
        }
        if !line.spans.is_empty() {
            line.push_span(Span::styled(" · ", dimmed));
        }
        line.spans.extend(field);
    }
    line
}

fn origin_spans(meta: Option<&AgentRowMeta>, dimmed: Style) -> Vec<Span<'static>> {
    let Some(meta) = meta.filter(|meta| meta.origin.is_foreman()) else {
        return vec![Span::styled("manual", dimmed)];
    };
    match meta.origin.repo().filter(|repo| !repo.is_empty()) {
        Some(repo) => plain(format!("foreman bot · {repo}")),
        None => plain("foreman bot".to_string()),
    }
}

fn plain(text: String) -> Vec<Span<'static>> {
    vec![Span::raw(text)]
}
