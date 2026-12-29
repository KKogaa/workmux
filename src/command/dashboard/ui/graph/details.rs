use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use crate::dialog::Choice;
use crate::multiplexer::{AgentPane, AgentStatus};
use crate::util::format_elapsed_secs;

use super::super::super::app::App;
use super::super::super::graph::layout::Density;
use super::super::super::graph::{Child, Named, Root, RootKind, Row, RowNode};
use super::super::super::run_history::EndedRun;
use super::shape::{Shape, ended_style};
use super::text::{agent_state, lifeline, pr_text, root_state, short_name};
use super::{count, cut, now_secs};

pub const PANEL_WIDTH: u16 = 48;
pub const PANEL_FROM_WIDTH: u16 = 120;
pub const SHEET_HEIGHT: u16 = 11;
const PANEL_LABEL: usize = 14;
const SHEET_LABEL: usize = 13;
const LIFE_NAME: usize = 19;

#[derive(Debug, Clone, PartialEq)]
pub enum Field {
    State {
        mark: &'static str,
        color: Color,
        words: String,
    },
    Task(String),
    Note(String),
    Ask {
        question: String,
        detail: Vec<String>,
        options: Vec<Choice>,
        is_waiting: bool,
    },
    Pr(String),
    Branch(String),
    Agent(String),
    Project(String),
    SpawnedBy(String),
    Order(String),
    Started(String),
    Ended {
        at: u64,
        ran: u64,
    },
    Life(Team),
    Agents(Vec<Member>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Team {
    pub from: u64,
    pub to: Option<u64>,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub number: Option<usize>,
    pub name: String,
    pub mark: &'static str,
    pub style: Style,
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub words: String,
    pub is_selected: bool,
}

fn clock(at: u64) -> String {
    let time = at as libc::time_t;
    // SAFETY: `tm` is plain data, and `localtime_r` only writes to it.
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the whole call.
    unsafe { libc::localtime_r(&time, &mut parts) };
    format!("{:02}:{:02}", parts.tm_hour, parts.tm_min)
}

fn since(at: u64, now: u64) -> String {
    format_elapsed_secs(now.saturating_sub(at))
}

fn stamp(at: u64, now: u64) -> String {
    format!("{}, {} ago", clock(at), since(at, now))
}

pub fn fields(app: &App, row: Row) -> Vec<Field> {
    let Some(tree) = &app.graph.tree else {
        return Vec::new();
    };
    let root = &tree.roots[row.root];
    let now = now_secs();
    match row.node {
        RowNode::Child(child) => match root.child(child) {
            Child::Running(agent) => running_fields(app, root, child, agent, now),
            Child::Ended(run) => ended_fields(app, root, child, run, now),
        },
        RowNode::Root => root_fields(app, root, now),
        RowNode::Ended => stack_fields(app, root, now),
    }
}

fn running_fields(app: &App, root: &Root, child: usize, named: &Named, now: u64) -> Vec<Field> {
    let agent = &named.agent;
    let state = agent_state(app, agent, now);
    let pr = app.get_pr_for_agent(agent).map(|pr| {
        let checks = app
            .get_checks_for_agent(agent)
            .map(|summary| &summary.state);
        pr_text(pr, pr.checks.as_ref().or(checks), Density::Cards)
    });
    let branch = app
        .git_statuses
        .get(&agent.path)
        .and_then(|status| status.branch.clone());
    let role = app
        .row_meta
        .get(&agent.pane_id)
        .and_then(|meta| meta.role.clone());
    let started = app.run_started.get(&agent.pane_id).copied();
    let head = [
        Some(Field::State {
            mark: state.mark,
            color: state.color,
            words: state.words,
        }),
        Some(Field::Task(app.graph_task(agent))),
        ask(app, agent),
        Some(Field::Pr(pr.unwrap_or_else(|| "none yet".to_string()))),
        branch.map(Field::Branch),
        agent_fact(app, agent, role, agent.codemaxxing),
        project_fact(&named.project),
    ];
    head.into_iter()
        .flatten()
        .chain(lineage(root, child))
        .chain(started.map(|at| Field::Started(stamp(at, now))))
        .chain(life(app, root, child, now))
        .collect()
}

fn ended_fields(app: &App, root: &Root, child: usize, run: &EndedRun, now: u64) -> Vec<Field> {
    let pr = run
        .repo
        .as_ref()
        .and_then(|repo| app.pr_statuses().get(repo)?.get(&run.branch))
        .map(|pr| pr_text(pr, pr.checks.as_ref(), Density::Cards));
    let model = run.model.as_ref().map(|model| match &run.effort {
        Some(effort) => format!("{model}/{effort}"),
        None => model.clone(),
    });
    let agent = joined([run.role.clone(), model]);
    let head = [
        Some(Field::State {
            mark: Shape::Ended.mark(),
            color: ended_style(app, run.last_status.as_deref() == Some("done"))
                .fg
                .unwrap_or(app.palette.dimmed),
            words: format!("ended {} ago", since(run.ended_at, now)),
        }),
        Some(Field::Task(run.task.clone())),
        pr.map(Field::Pr),
        (!run.branch.is_empty()).then(|| Field::Branch(run.branch.clone())),
        agent.map(Field::Agent),
        project_fact(&run.project),
    ];
    let timing = [
        Some(run.started_at)
            .filter(|at| *at > 0)
            .map(|at| Field::Started(stamp(at, now))),
        Some(Field::Ended {
            at: run.ended_at,
            ran: run.ended_at.saturating_sub(run.started_at),
        }),
    ];
    head.into_iter()
        .flatten()
        .chain(lineage(root, child))
        .chain(timing.into_iter().flatten())
        .chain(life(app, root, child, now))
        .collect()
}

fn root_fields(app: &App, root: &Root, now: u64) -> Vec<Field> {
    let agents = Field::Agents(members(app, root, None, now));
    if root.kind == RootKind::NoOrchestrator {
        let number = count(root.child_count(), "agent");
        let note = format!("{number} started without an orchestrator");
        return vec![Field::Note(note), agents];
    }
    let state = root_state(app, root, now);
    let state = Field::State {
        mark: state.mark,
        color: state.color,
        words: state.words,
    };
    let project = project_fact(&root.project);
    let Some(agent) = &root.agent else {
        return [Some(state), project, Some(agents)]
            .into_iter()
            .flatten()
            .collect();
    };
    let codemaxxing = agent.codemaxxing
        || root
            .window_id
            .as_deref()
            .is_some_and(|id| app.orchestrator_codemaxxing(id));
    let foreman = app
        .row_meta
        .get(&agent.pane_id)
        .is_some_and(|meta| meta.origin.is_foreman());
    let role = Some("orchestrator".to_string());
    let pr = app
        .get_pr_for_agent(agent)
        .map(|pr| pr_text(pr, pr.checks.as_ref(), Density::Cards));
    let started = app.run_started.get(&agent.pane_id).copied();
    [
        Some(state),
        Some(Field::Task(app.graph_task(agent))),
        ask(app, agent),
        pr.map(Field::Pr),
        agent_fact(app, agent, role, codemaxxing),
        project,
        foreman.then(|| Field::Note("started by a foreman bot".to_string())),
        started.map(|at| Field::Started(stamp(at, now))),
        Some(agents),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn stack_fields(app: &App, root: &Root, now: u64) -> Vec<Field> {
    let ended = count(root.ended.len(), "ended agent");
    let last = root.ended.iter().map(|run| run.ended_at).max();
    let last = last.map(|at| Field::Note(format!("Last one ended {} ago", since(at, now))));
    let mut agents = members(app, root, None, now);
    agents.retain(|member| member.end.is_some());
    std::iter::once(Field::Note(ended))
        .chain(last)
        .chain(std::iter::once(Field::Agents(agents)))
        .collect()
}

fn ask(app: &App, agent: &AgentPane) -> Option<Field> {
    let is_waiting = agent.status == Some(AgentStatus::Waiting);
    if let Some((pane, dialog)) = &app.graph.dialog
        && is_waiting
        && *pane == agent.pane_id
    {
        return Some(Field::Ask {
            question: dialog.question.clone(),
            detail: dialog.detail.clone(),
            options: dialog.options.clone(),
            is_waiting,
        });
    }
    let asks = matches!(
        agent.status,
        Some(AgentStatus::Waiting | AgentStatus::Check)
    );
    let reason = agent.waiting_reason.clone().filter(|_| asks)?;
    Some(Field::Ask {
        question: reason,
        detail: Vec::new(),
        options: Vec::new(),
        is_waiting,
    })
}

fn joined(parts: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let parts: Vec<String> = parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn agent_fact(
    app: &App,
    agent: &AgentPane,
    role: Option<String>,
    codemaxxing: bool,
) -> Option<Field> {
    let effort = app
        .row_meta
        .get(&agent.pane_id)
        .and_then(|meta| meta.effort.as_deref());
    let model = app.model_label(agent).map(|label| match effort {
        Some(effort) => format!("{}/{effort}", label.name),
        None => label.name,
    });
    let codemaxxing = codemaxxing.then(|| "⚡ codemaxxing".to_string());
    joined([role, model, codemaxxing]).map(Field::Agent)
}

fn project_fact(project: &str) -> Option<Field> {
    (!project.is_empty()).then(|| Field::Project(project.to_string()))
}

fn lineage(root: &Root, child: usize) -> impl Iterator<Item = Field> {
    let has_orchestrator = root.kind != RootKind::NoOrchestrator;
    let parent = root
        .parent_of(child)
        .map(|parent| match root.child(parent) {
            Child::Running(parent) => parent.name.clone(),
            Child::Ended(run) => run.name.clone(),
        });
    let spawner = parent.or_else(|| has_orchestrator.then(|| short_name(&root.name).to_string()));
    let order = root
        .number(child)
        .filter(|_| has_orchestrator)
        .map(|number| Field::Order(format!("{number} of {}", root.spawns.count)));
    spawner.map(Field::SpawnedBy).into_iter().chain(order)
}

fn members(app: &App, root: &Root, selected: Option<usize>, now: u64) -> Vec<Member> {
    let mut order: Vec<usize> = (0..root.child_count()).collect();
    order.sort_by_key(|index| {
        let number = root.number(*index);
        (number.is_none(), number, *index)
    });
    order
        .into_iter()
        .map(|index| {
            let number = root.number(index);
            let is_selected = selected == Some(index);
            match root.child(index) {
                Child::Running(named) => {
                    let state = agent_state(app, &named.agent, now);
                    Member {
                        number,
                        name: named.name.clone(),
                        mark: state.mark,
                        style: Style::default().fg(state.color),
                        start: app.run_started.get(&named.agent.pane_id).copied(),
                        end: None,
                        words: state.words,
                        is_selected,
                    }
                }
                Child::Ended(run) => Member {
                    number,
                    name: run.name.clone(),
                    mark: Shape::Ended.mark(),
                    style: ended_style(app, run.last_status.as_deref() == Some("done")),
                    start: Some(run.started_at).filter(|at| *at > 0),
                    end: Some(run.ended_at),
                    words: format!(
                        "ran {}",
                        format_elapsed_secs(run.ended_at.saturating_sub(run.started_at))
                    ),
                    is_selected,
                },
            }
        })
        .collect()
}

fn life(app: &App, root: &Root, child: usize, now: u64) -> Option<Field> {
    if root.kind == RootKind::NoOrchestrator {
        return None;
    }
    let hub = root
        .agent
        .as_ref()
        .and_then(|agent| app.run_started.get(&agent.pane_id).copied());
    let from = hub.into_iter().chain(root.spawns.first).min()?;
    Some(Field::Life(Team {
        from,
        to: root.ended_at,
        members: members(app, root, Some(child), now),
    }))
}

/// What one line can say of a dialog: the file of a file tool, or else the command,
/// which comes after the lines that name the tool.
fn command_line(detail: &[String]) -> Option<String> {
    match detail {
        [tool, file, ..] if tool.ends_with(" file") => Some(format!("{tool} · {file}")),
        _ => detail.last().cloned(),
    }
}

struct Paint<'a> {
    app: &'a App,
    width: usize,
    now: u64,
}

impl Paint<'_> {
    fn text(&self) -> Style {
        Style::default().fg(self.app.palette.text)
    }

    fn dimmed(&self) -> Style {
        Style::default().fg(self.app.palette.dimmed)
    }

    fn bold(&self, color: Color) -> Style {
        Style::default().fg(color).add_modifier(Modifier::BOLD)
    }

    fn plain(&self, words: &str) -> Line<'static> {
        Line::styled(cut(words, self.width), self.text())
    }

    fn row(&self, label: &str, value: &str, column: usize) -> Line<'static> {
        let value = cut(value, self.width.saturating_sub(column));
        Line::from(vec![
            Span::styled(format!("{label:<column$}"), self.dimmed()),
            Span::styled(value, self.text()),
        ])
    }

    fn wrapped(&self, words: &str, style: Style) -> impl Iterator<Item = Line<'static>> {
        textwrap::wrap(words, self.width.max(1))
            .into_iter()
            .map(move |line| Line::styled(line.into_owned(), style))
    }

    fn option(&self, choice: &Choice) -> [Span<'static>; 2] {
        [
            Span::styled(choice.key.clone(), self.bold(self.app.palette.accent)),
            Span::styled(format!(" {}", choice.label), self.text()),
        ]
    }

    /// Each option in full, its label wrapped beside its key.
    fn listed(&self, choice: &Choice) -> Vec<Line<'static>> {
        let indent = choice.key.width() + 1;
        let room = self.width.saturating_sub(indent).max(1);
        let [key, _] = self.option(choice);
        textwrap::wrap(&choice.label, room)
            .into_iter()
            .enumerate()
            .map(|(row, part)| {
                let first = if row == 0 {
                    key.clone()
                } else {
                    Span::raw(" ".repeat(choice.key.width()))
                };
                Line::from(vec![first, Span::styled(format!(" {part}"), self.text())])
            })
            .collect()
    }

    /// The options on one line when they fit, or else one cut line each.
    fn brief(&self, options: &[Choice]) -> Vec<Line<'static>> {
        let spans = options.iter().enumerate().flat_map(|(index, choice)| {
            let gap = if index > 0 { "   " } else { "" };
            std::iter::once(Span::raw(gap)).chain(self.option(choice))
        });
        let joined = Line::from(spans.collect::<Vec<_>>());
        if joined.width() <= self.width {
            return (!options.is_empty())
                .then_some(joined)
                .into_iter()
                .collect();
        }
        options
            .iter()
            .map(|choice| {
                let room = self.width.saturating_sub(choice.key.width() + 1);
                let short = Choice {
                    key: choice.key.clone(),
                    label: cut(&choice.label, room),
                };
                Line::from(self.option(&short).to_vec())
            })
            .collect()
    }

    fn hint(&self) -> Line<'static> {
        Line::styled("Enter opens the agent to answer.", self.dimmed())
    }

    fn bar(&self, member: &Member, team: &Team, width: u16) -> [Span<'static>; 3] {
        let rest = Style::default().fg(self.app.palette.border);
        let to = team.to.unwrap_or(self.now);
        let alive = match member.start {
            Some(start) if width > 0 => lifeline(start, member.end, team.from, to, width),
            _ => 0..0,
        };
        let after = width.saturating_sub(alive.end);
        [
            Span::styled("─".repeat(alive.start.into()), rest),
            Span::styled("━".repeat(alive.len()), member.style),
            Span::styled("─".repeat(after.into()), rest),
        ]
    }

    fn end_label(&self, team: &Team) -> String {
        team.to.map_or_else(|| "now".to_string(), clock)
    }

    fn team(&self, team: &Team, rows: usize) -> Vec<Line<'static>> {
        let name_column = LIFE_NAME + 1;
        let width = self.width.saturating_sub(name_column);
        let end = self.end_label(team);
        let from = clock(team.from);
        let gap = width.saturating_sub(from.width() + end.width());
        let labels = format!("{:name_column$}{from}{:gap$}{end}", "", "");
        let selected = team.members.iter().position(|member| member.is_selected);
        let skip = selected.map_or(0, |at| (at + 2).saturating_sub(rows));
        let lines = team.members.iter().skip(skip).map(|member| {
            let name = cut(&member.name, LIFE_NAME);
            let pad = " ".repeat(name_column.saturating_sub(name.width()));
            let mut style = self.text();
            let mut line = Style::default();
            if member.is_selected {
                style = style.add_modifier(Modifier::BOLD);
                line = line.bg(self.app.palette.highlight_row_bg);
            }
            let spans = [Span::styled(name, style), Span::raw(pad)]
                .into_iter()
                .chain(self.bar(member, team, width as u16));
            Line::from(spans.collect::<Vec<_>>()).style(line)
        });
        std::iter::once(Line::styled(labels, self.dimmed()))
            .chain(lines)
            .collect()
    }

    fn own_life(&self, team: &Team) -> Option<Line<'static>> {
        let selected = team.members.iter().find(|member| member.is_selected);
        let member = selected.filter(|member| member.start.is_some())?;
        let from = format!("{} ", clock(team.from));
        let end = format!(" {}", self.end_label(team));
        let width = self.width.saturating_sub(from.width() + end.width());
        let spans = std::iter::once(Span::styled(from, self.dimmed()))
            .chain(self.bar(member, team, width as u16))
            .chain([Span::styled(end, self.dimmed())]);
        Some(Line::from(spans.collect::<Vec<_>>()))
    }

    fn agents(&self, members: &[Member]) -> impl Iterator<Item = Line<'static>> {
        members.iter().map(|member| {
            let number = member.number.map(|n| n.to_string()).unwrap_or_default();
            let words = cut(&member.words, 14);
            let room = self.width.saturating_sub(5 + words.width() + 1);
            let name = cut(&member.name, room);
            let pad = " ".repeat((room + 1).saturating_sub(name.width()));
            Line::from(vec![
                Span::styled(format!("{number:>2} "), self.dimmed()),
                Span::styled(
                    format!("{} ", member.mark),
                    member.style.add_modifier(Modifier::BOLD),
                ),
                Span::styled(name, self.text()),
                Span::raw(pad),
                Span::styled(words, self.dimmed()),
            ])
        })
    }

    fn panel(&self, fields: &[Field], height: usize) -> Vec<Line<'static>> {
        let label = |name, value: &str| self.row(name, value, PANEL_LABEL);
        let info = Style::default().fg(self.app.palette.info);
        let mut lines = Vec::new();
        let mut is_in_facts = false;
        fields.iter().for_each(|field| {
            let is_fact = !matches!(
                field,
                Field::State { .. } | Field::Task(_) | Field::Ask { .. }
            );
            if is_fact && !is_in_facts && !lines.is_empty() {
                lines.push(Line::default());
                is_in_facts = true;
            }
            match field {
                Field::State { mark, color, words } => {
                    let words = format!("{mark} {words}");
                    lines.push(Line::styled(words.trim().to_string(), self.bold(*color)));
                }
                Field::Task(task) => lines.push(self.plain(task)),
                Field::Note(note) => lines.push(self.plain(note)),
                Field::Ask {
                    question,
                    detail,
                    options,
                    is_waiting,
                } => {
                    lines.push(Line::default());
                    let bold = self.text().add_modifier(Modifier::BOLD);
                    lines.extend(self.wrapped(question, bold));
                    let answers: Vec<_> = options
                        .iter()
                        .flat_map(|choice| self.listed(choice))
                        .chain(is_waiting.then(|| self.hint()))
                        .collect();
                    let room = height.saturating_sub(lines.len() + answers.len());
                    let mut shown: Vec<_> = detail
                        .iter()
                        .flat_map(|line| self.wrapped(line, info))
                        .collect();
                    if shown.len() > room {
                        shown.truncate(room.saturating_sub(1));
                        shown.extend((room > 0).then(|| Line::styled("…", self.dimmed())));
                    }
                    lines.extend(shown);
                    lines.extend(answers);
                }
                Field::Pr(value) => lines.push(label("Pull request", value)),
                Field::Branch(value) => lines.push(label("Branch", value)),
                Field::Agent(value) => lines.push(label("Agent", value)),
                Field::Project(value) => lines.push(label("Project", value)),
                Field::SpawnedBy(value) => lines.push(label("Spawned by", value)),
                Field::Order(value) => lines.push(label("Order", value)),
                Field::Started(value) => lines.push(label("Started", value)),
                Field::Ended { at, ran } => {
                    let value = format!("{}, ran {}", clock(*at), format_elapsed_secs(*ran));
                    lines.push(label("Ended", &value));
                }
                Field::Life(team) => {
                    lines.push(Line::default());
                    let rows = height.saturating_sub(lines.len());
                    lines.extend(self.team(team, rows));
                }
                Field::Agents(members) => {
                    lines.push(Line::default());
                    lines.push(Line::styled("Agents in spawn order", self.dimmed()));
                    lines.extend(self.agents(members));
                }
            }
        });
        lines
    }

    fn sheet(&self, fields: &[Field], height: usize) -> Vec<Line<'static>> {
        let label = |name, value: &str| self.row(name, value, SHEET_LABEL);
        let info = Style::default().fg(self.app.palette.info);
        let find = |pick: fn(&Field) -> Option<&String>| fields.iter().find_map(pick);
        let task = find(|field| match field {
            Field::Task(task) => Some(task),
            _ => None,
        });
        let project = find(|field| match field {
            Field::Project(project) => Some(project),
            _ => None,
        });
        let order = find(|field| match field {
            Field::Order(order) => Some(order),
            _ => None,
        });
        let started = find(|field| match field {
            Field::Started(started) => Some(started),
            _ => None,
        });
        let has = |wanted: fn(&Field) -> bool| fields.iter().any(wanted);
        let has_agent = has(|field| matches!(field, Field::Agent(_)));
        let has_spawner = has(|field| matches!(field, Field::SpawnedBy(_)));
        let mut lines = Vec::new();
        fields.iter().for_each(|field| match field {
            Field::State { mark, color, words } => {
                let words = format!("{mark} {words}").trim().to_string();
                let room = self.width.saturating_sub(words.width() + 3);
                let task = task.map(|task| format!(" · {}", cut(task, room)));
                lines.push(Line::from(vec![
                    Span::styled(words, self.bold(*color)),
                    Span::styled(task.unwrap_or_default(), self.text()),
                ]));
            }
            Field::Task(_) | Field::Order(_) => {}
            Field::Note(note) => lines.push(self.plain(note)),
            Field::Ask {
                question,
                detail,
                options,
                is_waiting,
            } => {
                let bold = self.text().add_modifier(Modifier::BOLD);
                lines.push(Line::styled(cut(question, self.width), bold));
                let answers = self.brief(options);
                if lines.len() + answers.len() < height {
                    lines.extend(
                        command_line(detail).map(|line| Line::styled(cut(&line, self.width), info)),
                    );
                }
                lines.extend(answers);
                if *is_waiting {
                    lines.push(self.hint());
                }
            }
            Field::Pr(value) if value == "none yet" => {}
            Field::Pr(value) => lines.push(label("Pull request", value)),
            Field::Branch(value) => lines.push(label("Branch", value)),
            Field::Agent(value) => {
                let value = joined([Some(value.clone()), project.cloned()]);
                lines.push(label("Agent", &value.unwrap_or_default()));
            }
            Field::Project(_) if has_agent => {}
            Field::Project(value) => lines.push(label("Project", value)),
            Field::SpawnedBy(value) => {
                let started = started.map(|started| format!("started {started}"));
                let value = joined([Some(value.clone()), order.cloned(), started]);
                lines.push(label("Spawned by", &value.unwrap_or_default()));
            }
            Field::Started(_) if has_spawner => {}
            Field::Started(value) => lines.push(label("Started", value)),
            Field::Ended { at, ran } => {
                let value = format!("{}, until {}", format_elapsed_secs(*ran), clock(*at));
                lines.push(label("Ran", &value));
            }
            Field::Life(team) => lines.extend(self.own_life(team)),
            Field::Agents(members) => lines.extend(self.agents(members)),
        });
        lines
    }
}

pub fn render(f: &mut Frame, app: &App, area: Rect, is_sheet: bool) {
    let (Some(tree), Some(row), Some(index)) = (
        &app.graph.tree,
        app.graph.selected_row(),
        app.graph.selected_index(),
    ) else {
        return;
    };
    let root = &tree.roots[row.root];
    let name = match row.node {
        RowNode::Child(child) => match root.child(child) {
            Child::Running(child) => child.name.as_str(),
            Child::Ended(run) => run.name.as_str(),
        },
        RowNode::Root | RowNode::Ended => short_name(&root.name),
    };
    let palette = &app.palette;
    let title = Style::default()
        .fg(palette.header)
        .add_modifier(Modifier::BOLD);
    let dimmed = Style::default().fg(palette.dimmed);
    let position = format!(" {}/{} ", index + 1, app.graph.rows().len());
    let title_room = usize::from(area.width).saturating_sub(position.width() + 6);
    let closes = Line::from(vec![
        Span::styled(" Esc", dimmed),
        Span::styled(" closes ", Style::default().fg(palette.text)),
        Span::styled("─", Style::default().fg(palette.help_border)),
    ]);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(palette.help_border))
        .title(Span::styled(format!(" {} ", cut(name, title_room)), title))
        .title_top(Line::styled(position, dimmed).right_aligned())
        .title_bottom(closes.right_aligned());
    let inner = block.inner(area);
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    let paint = Paint {
        app,
        width: inner.width.into(),
        now: now_secs(),
    };
    let fields = fields(app, row);
    let lines = match is_sheet {
        true => paint.sheet(&fields, inner.height.into()),
        false => paint.panel(&fields, inner.height.into()),
    };
    f.render_widget(block, area);
    f.render_widget(Paragraph::new(lines), inner);
}
