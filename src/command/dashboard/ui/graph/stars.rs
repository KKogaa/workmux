//! The Constellation view: one star per orchestrator, its agents on a ring in
//! the order they started, clockwise from the lower left.

mod ring;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use ratatui::{
    Frame,
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use unicode_width::UnicodeWidthStr;

use crate::multiplexer::{AgentPane, AgentStatus};

use super::super::super::app::App;
use super::super::super::graph::{Child, NodeId, Root, RootKind, Row, Tree};
use super::{DETAILS_HEIGHT, cut};
use ring::Place;

const MIN_COLUMNS: u16 = 60;
const MIN_ROWS: u16 = 10;
/// A cut name keeps at least this many cells before its last word.
const MIN_HEAD: usize = 7;
const CHIP_GAP: usize = 3;
/// Room kept at the right of the chips and the strip for `+N`.
const MORE_WIDTH: usize = 5;
const SPAWN_ORDER: (&str, &str) = ("1 2 3", "spawn order");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Working,
    Waiting,
    Check,
    Done,
    Idle,
    Ended,
}

impl Shape {
    pub const ALL: [Shape; 6] = [
        Shape::Working,
        Shape::Waiting,
        Shape::Check,
        Shape::Done,
        Shape::Idle,
        Shape::Ended,
    ];

    pub fn mark(self) -> &'static str {
        match self {
            Shape::Working => "●",
            Shape::Waiting => "◆",
            Shape::Check => "▲",
            Shape::Done => "✓",
            Shape::Idle => "◌",
            Shape::Ended => "○",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Shape::Working => "working",
            Shape::Waiting => "waiting",
            Shape::Check => "check",
            Shape::Done => "done",
            Shape::Idle => "idle",
            Shape::Ended => "ended",
        }
    }

    pub fn color(self, app: &App) -> Color {
        match self {
            Shape::Working => app.palette.info,
            Shape::Waiting => app.palette.accent,
            Shape::Check => app.palette.warning,
            Shape::Done => app.palette.success,
            Shape::Idle | Shape::Ended => app.palette.dimmed,
        }
    }

    fn name_style(self, app: &App) -> Style {
        match self {
            Shape::Waiting | Shape::Check => Style::default()
                .fg(self.color(app))
                .add_modifier(Modifier::BOLD),
            Shape::Idle | Shape::Ended => Style::default()
                .fg(app.palette.text)
                .add_modifier(Modifier::DIM),
            Shape::Working | Shape::Done => Style::default().fg(app.palette.text),
        }
    }
}

/// The color of an ended agent's mark: green only when it was done at the end.
fn ended_style(app: &App, done: bool) -> Style {
    if done {
        return Style::default().fg(app.palette.success);
    }
    Style::default()
        .fg(app.palette.text)
        .add_modifier(Modifier::DIM)
}

/// The entries of the shape legend, in order.
pub fn legend(app: &App) -> impl Iterator<Item = (&'static str, &'static str, Style)> {
    let live = Shape::ALL
        .into_iter()
        .filter(|shape| *shape != Shape::Ended)
        .map(|shape| {
            let style = Style::default().fg(shape.color(app));
            (shape.mark(), shape.word(), style)
        });
    let mark = Shape::Ended.mark();
    live.chain([
        (mark, "ended, done", ended_style(app, true)),
        (mark, Shape::Ended.word(), ended_style(app, false)),
    ])
}

/// A live agent's shape and color. One that stopped reporting is dimmed.
fn live(app: &App, agent: &AgentPane) -> (Shape, Color) {
    let idle = crate::command::orchestrator_lifecycle::is_idle(
        agent,
        app.config.orchestrator.window_name(),
    );
    let shape = match agent.status {
        _ if idle => Shape::Idle,
        Some(AgentStatus::Working) => Shape::Working,
        Some(AgentStatus::Waiting) => Shape::Waiting,
        Some(AgentStatus::Check) => Shape::Check,
        Some(AgentStatus::Done) => Shape::Done,
        None => Shape::Idle,
    };
    let disconnected = agent
        .remote
        .as_ref()
        .is_some_and(|remote| !remote.connected);
    let color = if disconnected || app.is_stale(agent) {
        app.palette.dimmed
    } else {
        shape.color(app)
    };
    (shape, color)
}

fn hub_state(app: &App, root: &Root) -> (Option<Shape>, Color) {
    match (&root.agent, root.kind) {
        (_, RootKind::Ended) => (Some(Shape::Ended), app.palette.dimmed),
        (Some(agent), _) => {
            let (shape, color) = live(app, agent);
            (Some(shape), color)
        }
        (None, _) => (None, app.palette.dimmed),
    }
}

/// Where the parts of the tab go.
pub struct Layout {
    header: Rect,
    stars: Rect,
    error: Option<Rect>,
    strip: Option<Rect>,
    pub details: Rect,
}

fn orchestrators<'a>(app: &App, tree: &'a Tree) -> Vec<(usize, &'a Root)> {
    tree.roots
        .iter()
        .enumerate()
        .filter(|(_, root)| root.kind != RootKind::NoOrchestrator)
        .filter(|(_, root)| app.graph.only.as_ref().is_none_or(|only| &root.id == only))
        .collect()
}

fn loose(tree: &Tree) -> Option<(usize, &Root)> {
    tree.roots
        .iter()
        .enumerate()
        .find(|(_, root)| root.kind == RootKind::NoOrchestrator)
}

/// The star layout of `area`, or nothing when the tab has to be a tree: the body
/// is too small, or there is no orchestrator to draw.
pub fn layout(app: &App, area: Rect) -> Option<Layout> {
    let tree = app.graph.tree.as_ref()?;
    if area.width < MIN_COLUMNS || orchestrators(app, tree).is_empty() {
        return None;
    }
    let strip = if app.graph.only.is_none() && loose(tree).is_some() {
        2
    } else {
        0
    };
    let error = u16::from(app.ledger_error().is_some());
    let without = area.height.checked_sub(1 + strip + error)?;
    if without < MIN_ROWS {
        return None;
    }
    let details = if without >= MIN_ROWS + DETAILS_HEIGHT {
        DETAILS_HEIGHT
    } else {
        0
    };
    let row = |y, height| Rect { y, height, ..area };
    let stars = row(area.y + 1, without - details);
    let below = stars.bottom() + error;
    Some(Layout {
        header: row(area.y, 1),
        stars,
        error: (error > 0).then(|| row(stars.bottom(), 1)),
        strip: (strip > 0).then(|| row(below + 1, 1)),
        details: row(below + strip, details),
    })
}

/// The slot of each star that fits, out of all that are not folded away.
fn grid(app: &mut App, area: Rect) -> Vec<(usize, Rect)> {
    let selected = app.graph.selected_row().map(|row| row.root);
    let Some(tree) = &app.graph.tree else {
        return Vec::new();
    };
    let open: Vec<ring::Team> = orchestrators(app, tree)
        .into_iter()
        .filter(|(_, root)| {
            app.graph.only.is_some()
                || app.graph.matched.is_some()
                || !app.graph.folded.contains(&root.id)
        })
        .map(|(root, node)| ring::Team {
            root,
            agents: node.child_count(),
        })
        .collect();
    if app.graph.only.is_some() {
        return open.iter().map(|team| (team.root, area)).collect();
    }
    let mut first = app.graph.star_row;
    let slots = ring::slots(area, &open, selected, &mut first);
    app.graph.star_row = first;
    slots
}

pub fn render(f: &mut Frame, app: &mut App, layout: &Layout) {
    let grid = grid(app, layout.stars);
    app.graph.page = usize::from(layout.stars.height).max(1);
    let app = &*app;
    let Some(tree) = &app.graph.tree else {
        return;
    };
    let selected = app.graph.selected_row();
    let buf = f.buffer_mut();

    let mut braille = Braille::new(layout.stars);
    let stars: Vec<Star> = grid
        .iter()
        .map(|&(root, slot)| Star::new(app, tree, root, slot, selected))
        .collect();
    stars.iter().for_each(|star| star.lines(app, &mut braille));
    braille.draw(buf);
    stars.iter().for_each(|star| star.text(app, buf));

    let every = tree
        .roots
        .iter()
        .filter(|root| root.kind != RootKind::NoOrchestrator)
        .count();
    if grid.len() == every {
        info_row(app, tree, buf, layout.header);
    } else {
        let drawn: HashSet<usize> = grid.iter().map(|(root, _)| *root).collect();
        chips(app, tree, buf, layout.header, &drawn);
    }
    if let (Some(area), Some(reason)) = (layout.error, app.ledger_error()) {
        let line = format!("Ended agents not shown: cannot read runs.jsonl ({reason}). r retries");
        put(
            buf,
            area,
            area.x,
            area.y,
            &line,
            Style::default().fg(app.palette.danger),
        );
    }
    if let Some(area) = layout.strip {
        strip(app, tree, buf, area);
    }
}

/// Writes `text` from `x`, cut at the right edge of `area`, and returns where it ended.
fn put(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &str, style: Style) -> u16 {
    if y < area.y || y >= area.bottom() || x < area.x || x >= area.right() {
        return x;
    }
    // Text takes a cell from an edge, so it must not inherit that edge's dimness.
    let style = match style.add_modifier.contains(Modifier::DIM) {
        true => style,
        false => style.remove_modifier(Modifier::DIM),
    };
    buf.set_stringn(x, y, text, usize::from(area.right() - x), style)
        .0
}

fn matched(app: &App, id: &NodeId) -> bool {
    app.graph
        .matched
        .as_ref()
        .is_none_or(|set| set.contains(id))
}

/// Whether the filter leaves the orchestrator or any of its agents.
fn any_match(app: &App, tree: &Tree, root: usize) -> bool {
    std::iter::once(None)
        .chain((0..tree.roots[root].child_count()).map(Some))
        .any(|child| matched(app, &tree.id(Row { root, child })))
}

// --- the info row, the chips and the strip ----------------------------------

fn info_row(app: &App, tree: &Tree, buf: &mut Buffer, area: Rect) {
    let text = Style::default().fg(app.palette.text);
    let dimmed = Style::default().fg(app.palette.dimmed);
    let agents: usize = tree.roots.iter().map(Root::child_count).sum();
    let mut x = area.x + 1;
    if let Some(set) = &app.graph.matched {
        let found = tree
            .roots
            .iter()
            .enumerate()
            .flat_map(|(root, node)| {
                (0..node.child_count()).map(move |child| Row {
                    root,
                    child: Some(child),
                })
            })
            .filter(|row| set.contains(&tree.id(*row)))
            .count();
        let left = format!("{found} of {agents} agents match");
        x = put(buf, area, x, area.y, &left, text);
    } else {
        let orchestrators = tree
            .roots
            .iter()
            .filter(|root| root.kind != RootKind::NoOrchestrator)
            .count();
        let left = format!(
            "{} · {}",
            super::count(orchestrators, "orchestrator"),
            super::count(agents, "agent")
        );
        x = put(buf, area, x, area.y, &left, text);
        let statuses: Vec<AgentStatus> = tree
            .roots
            .iter()
            .flat_map(|root| {
                let own = root.agent.iter();
                own.chain(root.children.iter().map(|child| &child.agent))
            })
            .filter_map(|agent| agent.status)
            .collect();
        x = [
            (AgentStatus::Waiting, "waiting", app.palette.accent),
            (AgentStatus::Check, "check", app.palette.warning),
        ]
        .into_iter()
        .fold(x, |x, (status, word, color)| {
            let number = statuses.iter().filter(|other| **other == status).count();
            if number == 0 {
                return x;
            }
            let x = put(buf, area, x, area.y, " · ", text);
            let part = format!("{number} {word}");
            put(buf, area, x, area.y, &part, Style::default().fg(color))
        });
    }

    let last = if app.graph.matched.is_some() {
        ("·", "no match")
    } else {
        SPAWN_ORDER
    };
    let entries: Vec<(&str, &str, Style)> = legend(app).chain([(last.0, last.1, dimmed)]).collect();
    let widths: Vec<usize> = entries
        .iter()
        .map(|(mark, word, _)| mark.width() + 1 + word.width())
        .collect();
    let gap = |index: usize| {
        if index == 0 {
            0
        } else if index == entries.len() - 1 {
            3
        } else {
            2
        }
    };
    let room = usize::from(area.right().saturating_sub(x + 3 + 1));
    let kept: Vec<usize> = widths
        .iter()
        .enumerate()
        .scan(0, |used, (index, width)| {
            *used += gap(index) + width;
            Some((index, *used))
        })
        .take_while(|(_, used)| *used <= room)
        .map(|(_, used)| used)
        .collect();
    let Some(&total) = kept.last() else {
        return;
    };
    let start = area.right() - 1 - total as u16;
    entries
        .iter()
        .take(kept.len())
        .zip(&kept)
        .zip(&widths)
        .for_each(|(((mark, word, style), end), width)| {
            let at = start + (end - width) as u16;
            let at = put(buf, area, at, area.y, mark, *style);
            put(buf, area, at + 1, area.y, word, dimmed);
        });
}

/// The run of items that fits `budget`, moved along far enough to hold `keep`.
fn visible(widths: &[usize], gap: usize, budget: usize, keep: Option<usize>) -> Range<usize> {
    let fitting = |indices: &mut dyn Iterator<Item = usize>| {
        indices
            .scan(0, |used, index| {
                *used += widths[index] + gap;
                Some((index, *used))
            })
            .take_while(|(_, used)| *used <= budget + gap)
            .map(|(index, _)| index)
            .last()
    };
    let head = fitting(&mut (0..widths.len())).map_or(0, |last| last + 1);
    match keep {
        Some(keep) if keep >= head => {
            let first = fitting(&mut (0..=keep).rev()).unwrap_or(keep);
            first..keep + 1
        }
        _ => 0..head.max(1).min(widths.len()),
    }
}

/// Draws a row of items that each take `widths[i]` columns, keeping `keep` on
/// screen and counting the rest as `+N`.
fn row_of(
    app: &App,
    buf: &mut Buffer,
    area: Rect,
    from: u16,
    widths: &[usize],
    keep: Option<usize>,
    mut draw: impl FnMut(&mut Buffer, usize, u16),
) {
    let budget = usize::from(area.right().saturating_sub(from));
    let all: usize = widths.iter().map(|width| width + CHIP_GAP).sum();
    let budget = if all > budget + CHIP_GAP {
        budget.saturating_sub(MORE_WIDTH)
    } else {
        budget
    };
    let shown = visible(widths, CHIP_GAP, budget, keep);
    let hidden = widths.len() - shown.len();
    let end = shown.fold(from, |x, index| {
        draw(buf, index, x);
        x + (widths[index] + CHIP_GAP) as u16
    });
    if hidden > 0 {
        let dimmed = Style::default().fg(app.palette.dimmed);
        put(buf, area, end, area.y, &format!("+{hidden}"), dimmed);
    }
}

fn chips(app: &App, tree: &Tree, buf: &mut Buffer, area: Rect, drawn: &HashSet<usize>) {
    let holder = app.graph.selected_row().map(|row| row.root);
    let chips: Vec<(usize, &Root)> = tree
        .roots
        .iter()
        .enumerate()
        .filter(|(_, root)| root.kind != RootKind::NoOrchestrator)
        .collect();
    let extras = |index: usize, root: &Root| {
        if drawn.contains(&index) {
            return Vec::new();
        }
        let needs = root.needs();
        [
            (Some(format!("+{}", root.child_count())), app.palette.dimmed),
            (
                (needs.waiting > 0).then(|| format!("◆{}", needs.waiting)),
                app.palette.accent,
            ),
            (
                (needs.check > 0).then(|| format!("▲{}", needs.check)),
                app.palette.warning,
            ),
        ]
        .into_iter()
        .filter_map(|(text, color)| Some((text?, color)))
        .collect::<Vec<_>>()
    };
    let widths: Vec<usize> = chips
        .iter()
        .map(|(index, root)| {
            let extra: usize = extras(*index, root)
                .iter()
                .map(|(text, _)| text.width() + 1)
                .sum();
            2 + root.name.width() + extra
        })
        .collect();
    let keep = chips.iter().position(|(index, _)| Some(*index) == holder);
    row_of(
        app,
        buf,
        area,
        area.x + 1,
        &widths,
        keep,
        |buf, place, x| {
            let (index, root) = chips[place];
            let current = Some(index) == holder;
            let faded = !any_match(app, tree, index);
            let paint = |color: Color| {
                let style = Style::default().fg(if faded { app.palette.dimmed } else { color });
                if current {
                    style.bg(app.palette.highlight_row_bg)
                } else {
                    style
                }
            };
            if current {
                let fill = " ".repeat(widths[place] + 2);
                put(buf, area, x - 1, area.y, &fill, paint(app.palette.text));
            }
            let (shape, color) = hub_state(app, root);
            let mark = if shape == Some(Shape::Ended) {
                "○"
            } else {
                "◉"
            };
            put(buf, area, x, area.y, mark, paint(color));
            let mut name = paint(app.palette.text);
            if root.kind == RootKind::Ended && !faded {
                name = name.add_modifier(Modifier::DIM);
            }
            if current {
                name = name.add_modifier(Modifier::BOLD);
            }
            let at = put(buf, area, x + 2, area.y, &root.name, name);
            extras(index, root)
                .into_iter()
                .fold(at, |at, (text, color)| {
                    put(buf, area, at + 1, area.y, &text, paint(color))
                });
        },
    );
}

fn strip(app: &App, tree: &Tree, buf: &mut Buffer, area: Rect) {
    let Some((index, root)) = loose(tree) else {
        return;
    };
    let title = Style::default()
        .fg(app.palette.dimmed)
        .add_modifier(Modifier::BOLD);
    let selected = app.graph.selected_row().filter(|row| row.root == index);
    let title_style = if selected.is_some_and(|row| row.child.is_none()) {
        title.bg(app.palette.highlight_row_bg)
    } else {
        title
    };
    let from = put(buf, area, area.x + 1, area.y, &root.name, title_style) + CHIP_GAP as u16;
    let agents: Vec<RingAgent> = (0..root.child_count())
        .map(|child| {
            RingAgent::new(
                app,
                tree,
                Row {
                    root: index,
                    child: Some(child),
                },
                selected,
            )
        })
        .collect();
    let widths: Vec<usize> = agents
        .iter()
        .map(|agent| {
            if agent.matched {
                2 + agent.name.width()
            } else {
                1
            }
        })
        .collect();
    let keep = selected.and_then(|row| row.child);
    row_of(app, buf, area, from, &widths, keep, |buf, place, x| {
        let agent = &agents[place];
        if !agent.matched {
            put(
                buf,
                area,
                x,
                area.y,
                "·",
                Style::default().fg(app.palette.dimmed),
            );
            return;
        }
        put(buf, area, x, area.y, agent.shape.mark(), agent.mark_style());
        let name = agent.name_style(app);
        put(buf, area, x + 2, area.y, &agent.name, name);
    });
}

// --- one star ---------------------------------------------------------------

struct RingAgent {
    number: Option<usize>,
    name: String,
    shape: Shape,
    color: Color,
    /// Ended without having reported done.
    grey: bool,
    matched: bool,
    filtered: bool,
    selected: bool,
}

impl RingAgent {
    fn new(app: &App, tree: &Tree, row: Row, selected: Option<Row>) -> Self {
        let root = &tree.roots[row.root];
        let child = row.child.unwrap_or_default();
        let (name, shape, style) = match root.child(child) {
            Child::Running(agent) => {
                let (shape, color) = live(app, &agent.agent);
                (agent.name.clone(), shape, Style::default().fg(color))
            }
            Child::Ended(run) => {
                let done = run.last_status.as_deref() == Some("done");
                (run.name.clone(), Shape::Ended, ended_style(app, done))
            }
        };
        Self {
            number: root.number(child),
            name,
            shape,
            color: style.fg.unwrap_or(app.palette.dimmed),
            grey: style.add_modifier.contains(Modifier::DIM),
            matched: matched(app, &tree.id(row)),
            filtered: app.graph.matched.is_some(),
            selected: selected == Some(row),
        }
    }

    fn mark_style(&self) -> Style {
        let style = Style::default().fg(self.color);
        // Bold would cancel the dimness in a terminal.
        match self.grey {
            true => style.add_modifier(Modifier::DIM),
            false => style.add_modifier(Modifier::BOLD),
        }
    }

    fn needs_attention(&self) -> bool {
        matches!(self.shape, Shape::Waiting | Shape::Check)
    }

    /// The edge to this agent, and how late it is drawn: a later one wins a cell.
    fn edge(&self, app: &App, hub_selected: bool) -> (u8, Edge) {
        if !self.matched {
            let border = Style::default().fg(app.palette.border);
            return (0, Edge::dashed(border, (1.0, 3.0)));
        }
        let mut style = Style::default().fg(self.color);
        if self.selected {
            let dim = if self.grey {
                Modifier::DIM
            } else {
                Modifier::empty()
            };
            return (3, Edge::solid(style.add_modifier(dim), true));
        }
        if self.grey {
            let dimmed = Style::default().fg(app.palette.dimmed);
            return (1, Edge::dashed(dimmed, (3.0, 2.0)));
        }
        if !hub_selected {
            style = style.add_modifier(Modifier::DIM);
        }
        match self.shape {
            Shape::Ended => (1, Edge::dashed(style, (3.0, 2.0))),
            _ => (2, Edge::solid(style, false)),
        }
    }

    fn name_style(&self, app: &App) -> Style {
        let mut style = self.shape.name_style(app);
        if self.filtered {
            style = style.add_modifier(Modifier::BOLD);
        }
        if self.selected {
            if matches!(self.shape, Shape::Idle | Shape::Ended) {
                style = style.remove_modifier(Modifier::DIM);
            }
            style = style
                .bg(app.palette.highlight_row_bg)
                .add_modifier(Modifier::BOLD);
        }
        style
    }
}

struct Node {
    at: (u16, u16),
    side: f64,
    agent: Option<RingAgent>,
    more: Option<More>,
}

/// A place that counts agents left off the ring.
struct More {
    text: String,
    /// The hidden ones that need the person, drawn after the text.
    needs: Vec<(String, Color)>,
}

impl More {
    fn new(app: &App, text: String, hidden: &[&RingAgent]) -> Self {
        let needs = [
            (Shape::Waiting, app.palette.accent),
            (Shape::Check, app.palette.warning),
        ]
        .into_iter()
        .filter_map(|(shape, color)| {
            let number = hidden.iter().filter(|agent| agent.shape == shape).count();
            (number > 0).then(|| (format!("{}{number}", shape.mark()), color))
        })
        .collect();
        Self { text, needs }
    }

    fn label(&self) -> String {
        self.needs
            .iter()
            .fold(self.text.clone(), |label, (need, _)| {
                format!("{label} {need}")
            })
    }
}

struct Star {
    slot: Rect,
    hub: (u16, u16),
    radii: (u16, u16),
    arc: Range<f64>,
    name: String,
    project: String,
    shape: Option<Shape>,
    color: Color,
    ended: bool,
    faded: bool,
    selected: bool,
    /// The only star on screen.
    focus: bool,
    nodes: Vec<Node>,
}

impl Star {
    fn new(app: &App, tree: &Tree, index: usize, slot: Rect, selected: Option<Row>) -> Self {
        let root = &tree.roots[index];
        let agents: Vec<RingAgent> = (0..root.child_count())
            .map(|child| {
                let row = Row {
                    root: index,
                    child: Some(child),
                };
                RingAgent::new(app, tree, row, selected)
            })
            .collect();
        let count = agents.len();
        let focus = app.graph.only.is_some();
        let size = ring::size(count, slot.width, slot.height, focus);
        let label = agents
            .iter()
            .map(|agent| agent.name.width().min(size.name) + 1 + digits(agent.number))
            .max()
            .unwrap_or_default() as u16;
        let rx = size
            .rx
            .min((slot.width / 2).saturating_sub(label + 2))
            .max(8);
        let ry = size.ry;
        let tall = ry + size.below + 2;
        let hub = (
            slot.x + slot.width / 2,
            slot.y + 1 + slot.height.saturating_sub(1 + tall) / 2 + ry + 1,
        );

        let chosen = selected
            .filter(|row| row.root == index)
            .and_then(|row| row.child);
        let pins: Vec<usize> = (0..count)
            .filter(|child| agents[*child].needs_attention())
            .collect();
        let places = ring::places(count, size.places, chosen, &pins);
        let on_ring: Vec<usize> = places
            .iter()
            .filter_map(|place| match place {
                Place::Agent(child) => Some(*child),
                _ => None,
            })
            .collect();
        let start = on_ring.first().copied().unwrap_or_default();
        let off = |earlier: bool| -> Vec<&RingAgent> {
            (0..count)
                .filter(|child| !on_ring.contains(child) && (*child < start) == earlier)
                .map(|child| &agents[child])
                .collect()
        };
        let mores: Vec<Option<More>> = places
            .iter()
            .map(|place| match place {
                Place::Agent(_) => None,
                Place::Earlier(number) => {
                    let text = format!("+{number} earlier");
                    Some(More::new(app, text, &off(true)))
                }
                Place::Later(number) => {
                    let text = format!("+{number} later");
                    Some(More::new(app, text, &off(false)))
                }
            })
            .collect();
        let cells = ring::cells(places.len(), rx, ry);
        let mut agents: Vec<Option<RingAgent>> = agents.into_iter().map(Some).collect();
        let nodes = places
            .into_iter()
            .zip(mores)
            .zip(&cells)
            .map(|((place, more), &(dx, dy, side))| {
                let at = (offset(hub.0, dx), offset(hub.1, dy));
                let agent = match place {
                    Place::Agent(child) => agents[child].take(),
                    _ => None,
                };
                Node {
                    at,
                    side,
                    agent,
                    more,
                }
            })
            .collect();
        let half = ring::sweep(cells.len()) / 2.0;
        let (shape, color) = hub_state(app, root);
        Self {
            slot,
            hub,
            radii: (rx, ry),
            arc: 270.0 - half..270.0 + half,
            name: root.name.clone(),
            // An ended orchestrator has no window to name its project; its runs still do.
            project: Some(&root.project)
                .filter(|project| !project.is_empty())
                .or_else(|| root.ended.first().map(|run| &run.project))
                .cloned()
                .unwrap_or_default(),
            shape,
            color,
            ended: root.kind == RootKind::Ended,
            faded: !any_match(app, tree, index),
            selected: selected
                == Some(Row {
                    root: index,
                    child: None,
                }),
            focus,
            nodes,
        }
    }

    fn lines(&self, app: &App, braille: &mut Braille) {
        let border = Style::default().fg(app.palette.border);
        let center = dot(self.hub);
        let count = self.nodes.len();
        let radius = hub_radius(count, self.focus, self.radii.1);
        let color = if self.faded {
            app.palette.border
        } else {
            self.color
        };

        if count > 1 && app.graph.matched.is_none() {
            let (rx, ry) = (f64::from(self.radii.0) * 2.0, f64::from(self.radii.1) * 4.0);
            let sweep = (self.arc.end - self.arc.start).to_radians();
            let steps = (sweep * rx.max(ry)) as usize;
            (0..=steps).step_by(3).for_each(|step| {
                let angle = self.arc.start.to_radians() + sweep * step as f64 / steps as f64;
                braille.set(
                    center.0 + rx * angle.cos(),
                    center.1 + ry * angle.sin(),
                    border,
                );
            });
        }

        // Faded and ended edges go first, so a live one crossing them wins the cell.
        let mut edges: Vec<(u8, &Node, Edge)> = self
            .nodes
            .iter()
            .filter_map(|node| {
                let (rank, edge) = node.agent.as_ref()?.edge(app, self.selected);
                Some((rank, node, edge))
            })
            .collect();
        edges.sort_by_key(|(rank, _, _)| *rank);
        edges.into_iter().for_each(|(_, node, edge)| {
            braille.line(center, dot(node.at), (radius + 2.5, 3.2), edge);
        });

        let mut style = Style::default().fg(color);
        if self.ended && !self.faded {
            style = Style::default()
                .fg(app.palette.text)
                .add_modifier(Modifier::DIM);
        }
        braille.disc(center, radius, self.ended, style);
    }

    /// An ended orchestrator's name is quieter than a live one's.
    fn title_style(&self, app: &App) -> Style {
        if self.faded {
            return Style::default().fg(app.palette.dimmed);
        }
        let style = Style::default().fg(app.palette.text);
        match self.ended {
            true => style.add_modifier(Modifier::DIM),
            false => style.add_modifier(Modifier::BOLD),
        }
    }

    fn text(&self, app: &App, buf: &mut Buffer) {
        let dimmed = Style::default().fg(app.palette.dimmed);
        let (x, y) = self.hub;
        let room = usize::from(self.slot.width.saturating_sub(4));
        let mut taken: HashSet<(u16, u16)> = HashSet::new();

        let name = cut(&self.name, room);
        let mut name_style = self.title_style(app);
        let word = match self.shape {
            Some(shape) => shape.word(),
            None => "not reporting yet",
        };
        let project = cut(&self.project, room.saturating_sub(word.width() + 3));
        let project = if project.is_empty() {
            project
        } else {
            format!("{project} · ")
        };
        let sub_width = project.width() + word.width();
        let name_x = x.saturating_sub(name.width() as u16 / 2);
        let sub_x = x.saturating_sub(sub_width as u16 / 2);
        let widest = name.width().max(sub_width) as u16 + 4;
        let blank = " ".repeat(usize::from(widest));
        let left = x.saturating_sub(widest / 2);
        [y + 2, y + 3].into_iter().for_each(|row| {
            put(buf, self.slot, left, row, &blank, Style::default());
            taken.extend((left..left + widest).map(|column| (column, row)));
        });
        if self.selected {
            name_style = name_style.bg(app.palette.highlight_row_bg);
            let fill = " ".repeat(name.width() + 2);
            put(
                buf,
                self.slot,
                name_x.saturating_sub(1),
                y + 2,
                &fill,
                name_style,
            );
        }
        put(buf, self.slot, name_x, y + 2, &name, name_style);
        let at = put(buf, self.slot, sub_x, y + 3, &project, dimmed);
        put(
            buf,
            self.slot,
            at,
            y + 3,
            word,
            Style::default().fg(self.color),
        );

        taken.extend(self.nodes.iter().map(|node| node.at));
        // The selected label gets its room first.
        let mut order: Vec<&Node> = self.nodes.iter().collect();
        order.sort_by_key(|node| !node.agent.as_ref().is_some_and(|agent| agent.selected));
        order
            .into_iter()
            .for_each(|node| self.label(app, buf, node, &mut taken));
    }

    fn label(&self, app: &App, buf: &mut Buffer, node: &Node, taken: &mut HashSet<(u16, u16)>) {
        let dimmed = Style::default().fg(app.palette.dimmed);
        let (x, y) = node.at;
        let mark = node.agent.as_ref().filter(|agent| agent.matched);
        match mark {
            Some(agent) => {
                put(buf, self.slot, x, y, agent.shape.mark(), agent.mark_style());
            }
            None => {
                put(buf, self.slot, x, y, "·", dimmed);
                if node.more.is_none() {
                    return;
                }
            }
        }

        let number = mark.and_then(|agent| agent.number);
        let number = number.map(|number| number.to_string()).unwrap_or_default();
        let name = match (mark, &node.more) {
            (Some(agent), _) => agent.name.clone(),
            (None, more) => more.as_ref().map(More::label).unwrap_or_default(),
        };
        let prefix = if number.is_empty() {
            0
        } else {
            number.width() + 1
        };

        let row = if node.side.abs() < TOP_SIDE {
            y.saturating_sub(1)
        } else {
            y
        };
        let start = |width: usize| -> i32 {
            let (x, width) = (i32::from(x), width as i32);
            if node.side.abs() < TOP_SIDE {
                x - width / 2
            } else if node.side < 0.0 {
                x - 1 - width
            } else {
                x + 2
            }
        };
        let free = |width: usize| {
            let from = start(width);
            let end = from + width as i32;
            // A cell stays free at each edge, so two stars' labels never touch.
            from > i32::from(self.slot.x)
                && end < i32::from(self.slot.right())
                && (from - 1..=end)
                    .filter_map(|column| u16::try_from(column).ok())
                    .all(|column| !taken.contains(&(column, row)))
        };
        let Some(room) = (1..=prefix + name.width()).rev().find(|width| free(*width)) else {
            return;
        };
        let (name, number) = if room >= prefix + name.width().min(2) {
            let cut_to = match mark {
                Some(_) => cut_name(&name, room - prefix),
                None => cut(&name, room - prefix),
            };
            (cut_to, number)
        } else if room >= number.width() && !number.is_empty() {
            (String::new(), number)
        } else {
            return;
        };

        let number_first = node.side >= -TOP_SIDE;
        let gap = usize::from(!name.is_empty() && !number.is_empty());
        let width = name.width() + number.width() + gap;
        let from = start(width).max(0) as u16;
        let name_style = mark.map_or(dimmed, |agent| agent.name_style(app));
        let mut number_style = dimmed;
        if mark.is_some_and(|agent| agent.selected) {
            number_style = number_style
                .fg(app.palette.text)
                .bg(app.palette.highlight_row_bg);
            let fill = " ".repeat(width + 2);
            put(
                buf,
                self.slot,
                from.saturating_sub(1),
                row,
                &fill,
                number_style,
            );
        }
        let parts = if number_first {
            [(&number, number_style), (&name, name_style)]
        } else {
            [(&name, name_style), (&number, number_style)]
        };
        parts
            .into_iter()
            .filter(|(text, _)| !text.is_empty())
            .fold(from, |at, (text, style)| {
                put(buf, self.slot, at, row, text, style);
                at + text.width() as u16 + 1
            });
        taken.extend((from..from + width as u16).map(|column| (column, row)));
        // A count of the hidden takes each need's own color.
        let more = node.more.as_ref().filter(|more| name == more.label());
        more.into_iter().for_each(|more| {
            more.needs
                .iter()
                .fold(from + more.text.width() as u16 + 1, |at, (need, color)| {
                    let style = Style::default().fg(*color);
                    put(buf, self.slot, at, row, need, style) + 1
                });
        });
    }
}

/// How far from the top of the ring a node may be and still have its label above it.
const TOP_SIDE: f64 = 0.05;

/// The hub's size in dots, by the nodes on its ring.
fn hub_radius(nodes: usize, focus: bool, ry: u16) -> f64 {
    let radius = match nodes {
        0..4 => 3.2,
        4 | 5 => 3.7,
        6..=10 => 4.2,
        _ => 5.0,
    };
    let grown = if focus && ry >= 8 { 1.2 } else { 0.0 };
    radius + grown
}

/// Cuts a name to `width` cells, keeping its last word when enough is left
/// before it.
fn cut_name(name: &str, width: usize) -> String {
    if name.width() <= width {
        return name.to_string();
    }
    let last = name
        .rfind(['-', '_', '/', '.'])
        .map(|at| &name[at + 1..])
        .filter(|last| !last.is_empty() && width > last.width() + MIN_HEAD);
    match last {
        Some(last) => format!("{}{last}", cut(name, width - last.width())),
        None => cut(name, width),
    }
}

fn digits(number: Option<usize>) -> usize {
    number.map_or(0, |number| number.to_string().len())
}

fn offset(from: u16, by: i32) -> u16 {
    (i32::from(from) + by).clamp(0, i32::from(u16::MAX)) as u16
}

// --- braille ----------------------------------------------------------------

/// The middle of a cell, in braille dots: two across and four down.
fn dot(cell: (u16, u16)) -> (f64, f64) {
    (f64::from(cell.0) * 2.0 + 0.5, f64::from(cell.1) * 4.0 + 1.5)
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    style: Style,
    dash: Option<(f64, f64)>,
    thick: bool,
}

impl Edge {
    fn solid(style: Style, thick: bool) -> Self {
        Self {
            style,
            dash: None,
            thick,
        }
    }

    fn dashed(style: Style, dash: (f64, f64)) -> Self {
        Self {
            style,
            dash: Some(dash),
            thick: false,
        }
    }
}

/// Braille dots gathered per cell. A cell takes the style of the last dot.
struct Braille {
    area: Rect,
    cells: HashMap<(u16, u16), (u8, Style)>,
}

impl Braille {
    fn new(area: Rect) -> Self {
        Self {
            area,
            cells: HashMap::new(),
        }
    }

    fn set(&mut self, x: f64, y: f64, style: Style) {
        const BITS: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
        let (x, y) = (x.round(), y.round());
        if x < 0.0 || y < 0.0 {
            return;
        }
        let (x, y) = (x as u32, y as u32);
        let cell = ((x / 2) as u16, (y / 4) as u16);
        if !self.area.contains(cell.into()) {
            return;
        }
        let entry = self.cells.entry(cell).or_default();
        entry.1 = style;
        entry.0 |= BITS[(y % 4) as usize][(x % 2) as usize];
    }

    /// A line that stops `skip.0` dots after `from` and `skip.1` before `to`.
    fn line(&mut self, from: (f64, f64), to: (f64, f64), skip: (f64, f64), edge: Edge) {
        let from = (from.0.round(), from.1.round());
        let (dx, dy) = (to.0.round() - from.0, to.1.round() - from.1);
        let length = dx.hypot(dy);
        let steps = dx.abs().max(dy.abs()) as usize;
        if steps == 0 {
            return;
        }
        let beside = if dx.abs() > dy.abs() {
            (0.0, 1.0)
        } else {
            (1.0, 0.0)
        };
        (0..=steps)
            .map(|step| step as f64 / steps as f64)
            .filter(|along| {
                let at = along * length;
                at >= skip.0 && at <= length - skip.1
            })
            .filter(|along| {
                edge.dash
                    .is_none_or(|(on, off)| (along * length - skip.0) % (on + off) < on)
            })
            .for_each(|along| {
                let (x, y) = (from.0 + dx * along, from.1 + dy * along);
                let (x, y) = (x.round(), y.round());
                self.set(x, y, edge.style);
                if edge.thick {
                    self.set(x + beside.0, y + beside.1, edge.style);
                }
            });
    }

    /// A filled disc, or a ring two dots thick.
    fn disc(&mut self, center: (f64, f64), radius: f64, hollow: bool, style: Style) {
        let reach = radius.ceil() as i32;
        (-reach..=reach)
            .flat_map(|dy| (-reach..=reach).map(move |dx| (f64::from(dx), f64::from(dy))))
            .filter(|(dx, dy)| {
                let distance = dx.hypot(*dy);
                if hollow {
                    distance <= radius && distance >= radius - 1.7
                } else {
                    distance <= radius
                }
            })
            .for_each(|(dx, dy)| self.set(center.0 + dx, center.1 + dy, style));
    }

    fn draw(&self, buf: &mut Buffer) {
        self.cells.iter().for_each(|(&cell, &(bits, style))| {
            let symbol = char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ');
            if let Some(target) = buf.cell_mut(cell) {
                target.set_char(symbol).set_style(style);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_does_not_fit_keeps_its_last_word() {
        assert_eq!(
            cut_name("feat-204-invoice-pdf-totals", 27),
            "feat-204-invoice-pdf-totals"
        );
        assert_eq!(
            cut_name("feat-204-invoice-pdf-totals", 18),
            "feat-204-in…totals"
        );
        assert_eq!(
            cut_name("feat-204-invoice-pdf-header", 18),
            "feat-204-in…header"
        );
        assert_eq!(
            cut_name("fix/209_proration.second", 17),
            "fix/209_pr…second"
        );
        // Under seven cells of the start, or no separator, the end is cut.
        assert_eq!(cut_name("feat-204-invoice-pdf-totals", 13), "feat-204-inv…");
        assert_eq!(cut_name("averyveryverylongname", 10), "averyvery…");
        assert_eq!(cut_name("a-name-ending-in-dash-", 12), "a-name-endi…");
    }

    #[test]
    fn the_hub_grows_with_its_ring_and_in_the_v_view() {
        let sizes = [3, 4, 5, 6, 10, 11].map(|nodes| hub_radius(nodes, false, 9));
        assert_eq!(sizes, [3.2, 3.7, 3.7, 4.2, 4.2, 5.0]);
        assert_eq!(hub_radius(11, true, 8), 6.2);
        assert_eq!(hub_radius(11, true, 7), 5.0);
    }

    #[test]
    fn a_hollow_disc_is_a_ring_two_dots_thick() {
        let lit = |hollow| {
            let mut braille = Braille::new(Rect::new(0, 0, 20, 10));
            braille.disc((20.0, 20.0), 5.0, hollow, Style::default());
            let cells = braille.cells.values();
            cells.map(|(bits, _)| bits.count_ones()).sum::<u32>()
        };
        // 81 dots lie within 5 of the center, 37 closer than 5 - 1.7.
        assert_eq!((lit(false), lit(true)), (81, 44));
    }

    #[test]
    fn an_edge_sets_one_dot_for_each_step_along_its_longer_axis() {
        let dots = |to: (f64, f64)| {
            let mut braille = Braille::new(Rect::new(0, 0, 20, 10));
            let edge = Edge::solid(Style::default(), false);
            braille.line((0.0, 0.0), to, (0.0, 0.0), edge);
            let cells = braille.cells.values();
            cells.map(|(bits, _)| bits.count_ones()).sum::<u32>()
        };
        assert_eq!(dots((12.0, 12.0)), 13);
        assert_eq!(dots((30.0, 7.0)), 31);
        assert_eq!(dots((5.0, 25.0)), 26);
    }
}
