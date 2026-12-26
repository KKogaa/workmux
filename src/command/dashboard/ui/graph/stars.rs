//! The Constellation view: one star per orchestrator, its agents on a ring in
//! the order they started, clockwise from the lower left.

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

const MIN_COLUMNS: u16 = 60;
const MIN_ROWS: u16 = 10;
const SLOT_COLUMNS: u16 = 64;
const SLOT_ROWS: u16 = 12;
/// A name on a ring is cut past this.
const NAME_WIDTH: usize = 18;
/// A ring draws this many agents at most, and fewer when it is small.
const RING_PLACES: usize = 10;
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
            Shape::Idle | Shape::Ended => Style::default().fg(app.palette.dimmed),
            Shape::Working | Shape::Done => Style::default().fg(app.palette.text),
        }
    }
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

/// The stars that fit, out of all that are not folded away.
struct Grid {
    columns: usize,
    slot: (u16, u16),
    roots: Vec<usize>,
}

fn grid(app: &mut App, area: Rect) -> Grid {
    let (columns, rows) = if app.graph.only.is_some() {
        (1, 1)
    } else {
        (
            (area.width / SLOT_COLUMNS).max(1),
            (area.height / SLOT_ROWS).max(1),
        )
    };
    let slot = (area.width / columns, area.height / rows);
    let (columns, rows) = (usize::from(columns), usize::from(rows));
    let selected = app.graph.selected_row().map(|row| row.root);
    let Some(tree) = &app.graph.tree else {
        return Grid {
            columns,
            slot,
            roots: Vec::new(),
        };
    };
    let open: Vec<usize> = orchestrators(app, tree)
        .into_iter()
        .filter(|(_, root)| app.graph.matched.is_some() || !app.graph.folded.contains(&root.id))
        .map(|(index, _)| index)
        .collect();
    let mut first = app.graph.star_row;
    if let Some(place) = open.iter().position(|index| Some(*index) == selected) {
        let row = place / columns;
        first = first.min(row).max((row + 1).saturating_sub(rows));
    }
    first = first.min(open.len().div_ceil(columns).saturating_sub(rows));
    app.graph.star_row = first;
    let roots = open
        .into_iter()
        .skip(first * columns)
        .take(columns * rows)
        .collect();
    Grid {
        columns,
        slot,
        roots,
    }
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
        .roots
        .iter()
        .zip(0u16..)
        .map(|(&root, place)| {
            let columns = grid.columns as u16;
            let slot = Rect {
                x: layout.stars.x + place % columns * grid.slot.0,
                y: layout.stars.y + place / columns * grid.slot.1,
                width: grid.slot.0,
                height: grid.slot.1,
            };
            Star::new(app, tree, root, slot, selected)
        })
        .collect();
    stars.iter().for_each(|star| star.lines(app, &mut braille));
    braille.draw(buf);
    stars.iter().for_each(|star| star.text(app, buf));

    let every = tree
        .roots
        .iter()
        .filter(|root| root.kind != RootKind::NoOrchestrator)
        .count();
    if grid.roots.len() == every {
        info_row(app, tree, buf, layout.header);
    } else {
        let drawn: HashSet<usize> = grid.roots.iter().copied().collect();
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
    let style = style.remove_modifier(Modifier::DIM);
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
    let entries: Vec<(&str, &str, Color)> = Shape::ALL
        .into_iter()
        .map(|shape| (shape.mark(), shape.word(), shape.color(app)))
        .chain([(last.0, last.1, app.palette.dimmed)])
        .collect();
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
        .for_each(|(((mark, word, color), end), width)| {
            let at = start + (end - width) as u16;
            let at = put(buf, area, at, area.y, mark, Style::default().fg(*color));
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
            let mut name = paint(if root.kind == RootKind::Ended {
                app.palette.dimmed
            } else {
                app.palette.text
            });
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
        let mark = Style::default()
            .fg(agent.color)
            .add_modifier(Modifier::BOLD);
        put(buf, area, x, area.y, agent.shape.mark(), mark);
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
    matched: bool,
    filtered: bool,
    selected: bool,
}

impl RingAgent {
    fn new(app: &App, tree: &Tree, row: Row, selected: Option<Row>) -> Self {
        let root = &tree.roots[row.root];
        let child = row.child.unwrap_or_default();
        let (name, shape, color) = match root.child(child) {
            Child::Running(agent) => {
                let (shape, color) = live(app, &agent.agent);
                (agent.name.clone(), shape, color)
            }
            Child::Ended(run) => (run.name.clone(), Shape::Ended, app.palette.dimmed),
        };
        Self {
            number: root.number(child),
            name,
            shape,
            color,
            matched: matched(app, &tree.id(row)),
            filtered: app.graph.matched.is_some(),
            selected: selected == Some(row),
        }
    }

    fn name_style(&self, app: &App) -> Style {
        let mut style = self.shape.name_style(app);
        if self.filtered {
            style = style.add_modifier(Modifier::BOLD);
        }
        if self.selected {
            if matches!(self.shape, Shape::Idle | Shape::Ended) {
                style = style.fg(app.palette.text);
            }
            style = style
                .bg(app.palette.highlight_row_bg)
                .add_modifier(Modifier::BOLD);
        }
        style
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Agent(usize),
    Earlier(usize),
    Later(usize),
}

/// What a ring of `room` places shows of `count` agents: the newest, unless the
/// selected one is older.
fn ring_places(count: usize, room: usize, selected: Option<usize>) -> Vec<Place> {
    if count <= room {
        return (0..count).map(Place::Agent).collect();
    }
    let newest = count + 1 - room;
    match selected {
        Some(selected) if selected < newest => {
            if selected + 1 < room {
                (0..room - 1)
                    .map(Place::Agent)
                    .chain([Place::Later(count + 1 - room)])
                    .collect()
            } else {
                let shown = selected..selected + room - 2;
                let later = count - shown.end;
                std::iter::once(Place::Earlier(selected))
                    .chain(shown.map(Place::Agent))
                    .chain([Place::Later(later)])
                    .collect()
            }
        }
        _ => std::iter::once(Place::Earlier(newest))
            .chain((newest..count).map(Place::Agent))
            .collect(),
    }
}

/// The degrees a ring of `count` places spans.
fn sweep(count: usize) -> f64 {
    match count {
        0 | 1 => 0.0,
        2 => 80.0,
        3 => 120.0,
        4 => 180.0,
        5 => 220.0,
        _ => 250.0,
    }
}

/// The cell of each of `count` places around a hub, as an offset from it and the
/// cosine of its angle, on an arc centered straight up that opens with the count.
fn ring(count: usize, rx: u16, ry: u16) -> Vec<(i32, i32, f64)> {
    let sweep = sweep(count);
    (0..count)
        .map(|index| {
            let along = if count > 1 {
                index as f64 / (count - 1) as f64
            } else {
                0.0
            };
            let angle = (270.0 - sweep / 2.0 + sweep * along).to_radians();
            // The two rows under the hub are its label.
            let dy = match (f64::from(ry) * angle.sin()).round() as i32 {
                2 => 1,
                3 => 4,
                dy => dy,
            };
            let dx = (f64::from(rx) * angle.cos()).round() as i32;
            (dx, dy, angle.cos())
        })
        .collect()
}

struct Node {
    at: (u16, u16),
    side: f64,
    agent: Option<RingAgent>,
    more: Option<String>,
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
        let (cap_x, cap_y): (u16, u16) = match count {
            6.. => (16, 7),
            5 => (14, 6),
            4 => (13, 5),
            _ => (11, 4),
        };
        let below: u16 = if count >= 6 { 4 } else { 3 };
        let label = agents
            .iter()
            .map(|agent| agent.name.width().min(NAME_WIDTH) + 1 + digits(agent.number))
            .max()
            .unwrap_or_default() as u16;
        let ry = cap_y.min(slot.height.saturating_sub(below + 3)).max(3);
        let rx = cap_x.min((slot.width / 2).saturating_sub(label + 2)).max(8);
        let tall = ry + below + 2;
        let hub = (
            slot.x + slot.width / 2,
            slot.y + 1 + slot.height.saturating_sub(1 + tall) / 2 + ry + 1,
        );

        let room = RING_PLACES.min(usize::from(ry) * 2);
        let chosen = selected
            .filter(|row| row.root == index)
            .and_then(|row| row.child);
        let places = ring_places(count, room, chosen);
        let cells = ring(places.len(), rx, ry);
        let mut agents: Vec<Option<RingAgent>> = agents.into_iter().map(Some).collect();
        let nodes = places
            .into_iter()
            .zip(&cells)
            .map(|(place, &(dx, dy, side))| {
                let at = (offset(hub.0, dx), offset(hub.1, dy));
                let (agent, more) = match place {
                    Place::Agent(child) => (agents[child].take(), None),
                    Place::Earlier(number) => (None, Some(format!("+{number} earlier"))),
                    Place::Later(number) => (None, Some(format!("+{number} later"))),
                };
                Node {
                    at,
                    side,
                    agent,
                    more,
                }
            })
            .collect();
        let half = sweep(cells.len()) / 2.0;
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
            nodes,
        }
    }

    fn lines(&self, app: &App, braille: &mut Braille) {
        let border = Style::default().fg(app.palette.border);
        let center = dot(self.hub);
        let count = self.nodes.len();
        let radius = match count {
            0..4 => 3.2,
            4 | 5 => 3.7,
            _ => 4.2,
        };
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
                let agent = node.agent.as_ref()?;
                let edge = if !agent.matched {
                    (0, Edge::dashed(border, (1.0, 3.0)))
                } else if agent.selected {
                    let style = Style::default().fg(agent.color);
                    (3, Edge::solid(style, true))
                } else if agent.shape == Shape::Ended {
                    (1, Edge::dashed(border, (3.0, 2.0)))
                } else {
                    let mut style = Style::default().fg(agent.color);
                    if !self.selected {
                        style = style.add_modifier(Modifier::DIM);
                    }
                    (2, Edge::solid(style, false))
                };
                Some((edge.0, node, edge.1))
            })
            .collect();
        edges.sort_by_key(|(rank, _, _)| *rank);
        edges.into_iter().for_each(|(_, node, edge)| {
            braille.line(center, dot(node.at), (radius + 2.5, 3.2), edge);
        });

        // An ended orchestrator's color is already `dimmed`; the filter still fades it.
        let style = Style::default().fg(color);
        braille.disc(center, radius, self.ended, style);
    }

    fn text(&self, app: &App, buf: &mut Buffer) {
        let dimmed = Style::default().fg(app.palette.dimmed);
        let (x, y) = self.hub;
        let room = usize::from(self.slot.width.saturating_sub(4));
        let mut taken: HashSet<(u16, u16)> = HashSet::new();

        let name = cut(&self.name, room);
        let mut name_style = if self.ended || self.faded {
            dimmed
        } else {
            Style::default()
                .fg(app.palette.text)
                .add_modifier(Modifier::BOLD)
        };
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
                let style = Style::default()
                    .fg(agent.color)
                    .add_modifier(Modifier::BOLD);
                put(buf, self.slot, x, y, agent.shape.mark(), style);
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
            (Some(agent), _) => cut(&agent.name, NAME_WIDTH),
            (None, more) => more.clone().unwrap_or_default(),
        };
        let prefix = if number.is_empty() {
            0
        } else {
            number.width() + 1
        };

        let row = if node.side.abs() < 0.15 {
            y.saturating_sub(1)
        } else {
            y
        };
        let start = |width: usize| -> i32 {
            let (x, width) = (i32::from(x), width as i32);
            if node.side.abs() < 0.15 {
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
            from >= i32::from(self.slot.x)
                && end <= i32::from(self.slot.right())
                && (from - 1..=end)
                    .filter_map(|column| u16::try_from(column).ok())
                    .all(|column| !taken.contains(&(column, row)))
        };
        let Some(room) = (1..=prefix + name.width()).rev().find(|width| free(*width)) else {
            return;
        };
        let (name, number) = if room >= prefix + name.width().min(2) {
            (cut(&name, room - prefix), number)
        } else if room >= number.width() && !number.is_empty() {
            (String::new(), number)
        } else {
            return;
        };

        let number_first = node.side >= -0.15;
        let gap = usize::from(!name.is_empty() && !number.is_empty());
        let width = name.width() + number.width() + gap;
        let from = start(width).max(0) as u16;
        let name_style = mark.map_or(dimmed, |agent| agent.name_style(app));
        let mut number_style = dimmed;
        if mark.is_some_and(|agent| agent.selected) {
            number_style = number_style.bg(app.palette.highlight_row_bg);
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
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = dx.hypot(dy);
        if length <= 0.0 {
            return;
        }
        let beside = if dx.abs() > dy.abs() {
            (0.0, 1.0)
        } else {
            (1.0, 0.0)
        };
        (0..=(length * 2.0) as usize)
            .map(|step| step as f64 / 2.0)
            .filter(|at| *at >= skip.0 && *at <= length - skip.1)
            .filter(|at| {
                edge.dash
                    .is_none_or(|(on, off)| (at - skip.0) % (on + off) < on)
            })
            .for_each(|at| {
                let (x, y) = (from.0 + dx * at / length, from.1 + dy * at / length);
                self.set(x, y, edge.style);
                if edge.thick {
                    self.set(x + beside.0, y + beside.1, edge.style);
                }
            });
    }

    /// A filled disc, or only its rim.
    fn disc(&mut self, center: (f64, f64), radius: f64, hollow: bool, style: Style) {
        let reach = radius.ceil() as i32;
        (-reach..=reach)
            .flat_map(|dy| (-reach..=reach).map(move |dx| (f64::from(dx), f64::from(dy))))
            .filter(|(dx, dy)| {
                let distance = dx.hypot(*dy);
                if hollow {
                    (distance - radius + 0.4).abs() < 0.6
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
