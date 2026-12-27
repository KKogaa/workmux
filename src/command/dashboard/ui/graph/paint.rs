use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use unicode_width::UnicodeWidthStr;

use crate::multiplexer::AgentPane;

use super::super::super::app::App;
use super::super::super::graph::layout::{BOX_WIDTH, Density, Layout, Place, TREE_WIDTH};
use super::super::super::graph::{Child, Root, RootKind, RowNode, Tree};
use super::shape::{Shape, ended_style, live, put};
use super::text::{
    State, agent_state, edge, lifeline, name_with_hidden, needs, pr_or_role, ran, root_state,
    short_name,
};
use super::{cut, now_secs};

const TRUNK: u16 = BOX_WIDTH + 1;
const NUMBER_WIDTH: u16 = 2;
const PR_WIDTH: u16 = 10;
const STATE_WIDTH: u16 = 11;
const ROW_WITH_PR: u16 = 44;
// lint-allow(hardcoded-limit): the approved design draws at most this many marks on a folded tree
const FOLDED_MARKS: usize = 12;
const FOLDED_MARKS_ROOM: u16 = 7;

pub fn shift(app: &App, view_width: u16) -> u16 {
    let Some(place) = app.graph.selected_place() else {
        return 0;
    };
    let root = app
        .graph
        .layout
        .places
        .iter()
        .find(|other| other.level == 0 && other.row.root == place.row.root);
    let (start, end) = match root {
        Some(root) if root.x > TREE_WIDTH => (root.x, root.x + TREE_WIDTH),
        _ => (place.x, place.x + place.width),
    };
    end.saturating_sub(view_width).min(start)
}

pub fn paint(app: &App, layout: &Layout, view: Rect, width: u16, buf: &mut Buffer) {
    let Some(tree) = &app.graph.tree else {
        return;
    };
    let shift = shift(app, view.width);
    let area = Rect::new(0, 0, width.max(view.width + shift), view.height);
    let mut whole = Buffer::empty(area);
    let cells = move || (0..view.height).flat_map(move |y| (0..view.width).map(move |x| (x, y)));
    cells().for_each(|(x, y)| whole[(x + shift, y)] = buf[(view.x + x, view.y + y)].clone());
    let mut canvas = Canvas {
        app,
        tree,
        layout,
        area,
        buf: &mut whole,
        now: now_secs(),
    };
    canvas.rails();
    let on_screen = app.graph.offset..app.graph.offset + area.height as isize;
    layout
        .places
        .iter()
        .filter(|place| (place.y as isize) < on_screen.end)
        .filter(|place| place.bottom() as isize > on_screen.start)
        .for_each(|place| canvas.node(place));
    cells().for_each(|(x, y)| buf[(view.x + x, view.y + y)] = whole[(x + shift, y)].clone());
    let mut canvas = Canvas {
        app,
        tree,
        layout,
        area: view,
        buf,
        now: now_secs(),
    };
    canvas.edges();
}

struct Canvas<'a> {
    app: &'a App,
    tree: &'a Tree,
    layout: &'a Layout,
    area: Rect,
    buf: &'a mut Buffer,
    now: u64,
}

impl Canvas<'_> {
    fn put(&mut self, x: u16, y: u16, text: &str, style: Style) {
        let line = y as isize - self.app.graph.offset;
        let Some(line) = u16::try_from(line).ok().filter(|y| *y < self.area.height) else {
            return;
        };
        let (x, y) = (self.area.x + x, self.area.y + line);
        put(self.buf, self.area, x, y, text, style);
    }

    fn put_right(&mut self, end: u16, y: u16, text: &str, style: Style) {
        let x = end.saturating_sub(text.width() as u16);
        self.put(x, y, text, style);
    }

    fn highlight(&mut self, x: u16, y: u16, width: u16) {
        let style = Style::default().bg(self.app.palette.highlight_row_bg);
        self.put(x, y, &" ".repeat(width.into()), style);
    }

    fn is_selected(&self, place: &Place) -> bool {
        self.app.graph.selected.as_ref() == Some(&place.id) && self.is_match(place)
    }

    fn is_match(&self, place: &Place) -> bool {
        match place.row.node {
            RowNode::Ended => self.app.graph.matched.is_none(),
            _ => self.app.graph.is_match(&place.id),
        }
    }

    fn shade(&self, place: &Place, style: Style) -> Style {
        match self.is_match(place) {
            true => style,
            false => style.fg(self.app.palette.border),
        }
    }

    fn frame(&self) -> Style {
        Style::default().fg(self.app.palette.help_border)
    }

    fn text(&self) -> Style {
        Style::default().fg(self.app.palette.text)
    }

    fn dimmed(&self) -> Style {
        Style::default().fg(self.app.palette.dimmed)
    }

    fn outline(&self, place: &Place, state: Option<&State>) -> Style {
        if self.is_selected(place) {
            return self.text().add_modifier(Modifier::BOLD);
        }
        match state.filter(|state| state.needs_you) {
            Some(state) => self.shade(place, Style::default().fg(state.color)),
            None => self.shade(place, self.frame()),
        }
    }

    fn root(&self, place: &Place) -> &Root {
        &self.tree.roots[place.row.root]
    }

    fn rails(&mut self) {
        let layout = self.layout;
        let children = |index: usize| {
            layout
                .places
                .iter()
                .filter(move |place| place.parent == Some(index))
        };
        layout
            .places
            .iter()
            .enumerate()
            .for_each(|(index, parent)| {
                let links: Vec<&Place> = children(index).collect();
                match (links.first(), links.last()) {
                    (Some(_), Some(_)) if parent.height > 1 && parent.level == 0 => {
                        self.trunk(parent, &links);
                    }
                    (Some(first), Some(last)) => {
                        let x = first.x - 3;
                        let frame = self.frame();
                        (parent.bottom()..last.link()).for_each(|y| self.put(x, y, "│", frame));
                        links.iter().for_each(|place| {
                            let is_last = place.y == last.y;
                            let corner = if is_last { "╰" } else { "├" };
                            self.put(x, place.link(), corner, frame);
                            self.stub(place, x + 1);
                        });
                    }
                    _ => {}
                }
            });
    }

    fn trunk(&mut self, root: &Place, children: &[&Place]) {
        let x = root.x + TRUNK;
        let from_box = root.link();
        let links = || children.iter().map(|place| place.link());
        let top = links().chain([from_box]).min().unwrap_or(from_box);
        let bottom = links().chain([from_box]).max().unwrap_or(from_box);
        let frame = self.frame();
        (top..=bottom).for_each(|y| {
            let here = links().any(|link| link == y);
            let glyph = match (y > top, y < bottom, y == from_box, here) {
                (true, true, true, true) => "┼",
                (true, true, true, false) => "┤",
                (true, true, false, true) => "├",
                (true, true, false, false) => "│",
                (false, true, true, true) => "┬",
                (false, true, true, false) => "╮",
                (false, true, false, _) => "╭",
                (true, false, true, true) => "┴",
                (true, false, true, false) => "╯",
                (true, false, false, _) => "╰",
                (false, false, _, _) => "─",
            };
            self.put(x, y, glyph, frame);
        });
        self.put(x - 1, from_box, "─", frame);
        children.iter().for_each(|place| self.stub(place, x + 1));
    }

    fn stub(&mut self, place: &Place, x: u16) {
        let style = match self.is_selected(place) {
            true => self.text().add_modifier(Modifier::BOLD),
            false => self.frame(),
        };
        let is_running = self.tree.agent(place.row).is_some();
        let line = if is_running { "─" } else { "┄" };
        self.put(x, place.link(), line, style);
        if place.height > 1 {
            self.put(x + 1, place.link(), "─", style);
        }
    }

    fn node(&mut self, place: &Place) {
        match place.row.node {
            RowNode::Root if place.height > 1 => self.root_box(place),
            RowNode::Root if place.width == TREE_WIDTH => self.folded_root(place),
            RowNode::Root => self.narrow_root(place),
            RowNode::Ended => self.ended_stack(place),
            RowNode::Child(child) if place.height > 1 => self.card(place, child),
            RowNode::Child(child) => self.row(place, child),
        }
    }

    fn mark(&mut self, place: &Place, x: u16, y: u16, state: &State) {
        let style = Style::default()
            .fg(state.color)
            .add_modifier(Modifier::BOLD);
        self.put(x, y, state.mark, self.shade(place, style));
    }

    fn name_style(&self, place: &Place) -> Style {
        self.shade(place, self.text().add_modifier(Modifier::BOLD))
    }

    fn root_box(&mut self, place: &Place) {
        let root = self.root(place).clone();
        let state = root_state(self.app, &root, self.now);
        let edge = self.outline(place, Some(&state));
        let (across, down) = match root.kind {
            RootKind::Live => ("─", "│"),
            RootKind::Ended | RootKind::NoOrchestrator => ("┄", "┆"),
        };
        let Place { x, y, width, .. } = *place;
        let line = across.repeat(usize::from(width) - 2);
        self.put(x, y, &format!("╭{line}╮"), edge);
        self.put(x, y + 3, &format!("╰{line}╯"), edge);
        [y + 1, y + 2].into_iter().for_each(|y| {
            self.put(x, y, down, edge);
            self.put(x + width - 1, y, down, edge);
        });
        if self.is_selected(place) {
            self.highlight(x + 1, y + 1, width - 2);
            self.highlight(x + 1, y + 2, width - 2);
        }
        if !root.project.is_empty() {
            let project = format!(" {} ", cut(&root.project, usize::from(width) - 5));
            self.put(x + 1, y, &project, self.shade(place, self.text()));
        }
        let name_x = state.name_column(x);
        let room = usize::from(x + width - 2 - name_x);
        self.mark(place, x + 2, y + 1, &state);
        let name = cut(short_name(&root.name), room);
        self.put(name_x, y + 1, &name, self.name_style(place));
        let words = cut(&state.words, room);
        self.put(name_x, y + 2, &words, self.shade(place, state.words_style));
        let has_rows = self
            .layout
            .places
            .iter()
            .any(|child| child.level == 1 && child.row.root == place.row.root);
        if has_rows {
            self.put(x + width - 1, y + 1, "├", edge);
        }
    }

    fn folded_agents(&mut self, x: u16, y: u16, root: &Root) {
        let app = self.app;
        let marks = root.children.iter().map(|child| live(app, &child.agent));
        marks
            .take(FOLDED_MARKS)
            .zip(x..)
            .for_each(|((shape, color), x)| {
                let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
                self.put(x, y, shape.mark(), style);
            });
        let shown = root.children.len().min(FOLDED_MARKS) as u16;
        let text = self.text();
        let mut x = x + 1 + shown.max(FOLDED_MARKS_ROOM);
        let agents = root.children.iter().map(|child| &child.agent);
        needs(app, agents).enumerate().for_each(|(index, need)| {
            if index > 0 {
                self.put(x, y, ", ", text);
                x += 2;
            }
            self.put(x, y, &need.content, need.style);
            x += need.width() as u16;
        });
    }

    fn hidden_words(root: &Root) -> String {
        match root.children.len() {
            0 => format!("{} ended", root.ended.len()),
            running => format!("+{running}"),
        }
    }

    fn folded_root(&mut self, place: &Place) {
        let root = self.root(place).clone();
        let state = root_state(self.app, &root, self.now);
        let Place { x, y, .. } = *place;
        if self.is_selected(place) {
            self.highlight(x, y, place.width);
        }
        self.mark(place, x + 2, y, &state);
        let name = cut(short_name(&root.name), 15);
        self.put(x + 4, y, &name, self.name_style(place));
        let text = self.shade(place, self.text());
        self.put(x + 20, y, &cut(&root.project, 8), text);
        if root.kind != RootKind::NoOrchestrator {
            let words = cut(&state.words, 11);
            self.put(x + 29, y, &words, self.shade(place, state.words_style));
        }
        let hidden = Self::hidden_words(&root);
        let style = match root.children.is_empty() {
            true => text,
            false => text.add_modifier(Modifier::BOLD),
        };
        self.put(x + 41, y, &hidden, style);
        if self.is_match(place) {
            self.folded_agents(x + 45, y, &root);
        }
    }

    fn narrow_root(&mut self, place: &Place) {
        let root = self.root(place).clone();
        let state = root_state(self.app, &root, self.now);
        let Place { x, y, width, .. } = *place;
        if self.is_selected(place) {
            self.highlight(x, y, width);
        }
        let name_x = state.name_column(x);
        self.mark(place, x + 2, y, &state);
        let words = self.shade(place, state.words_style);
        self.put_right(x + width, y, &state.words, words);
        let suffix = match place.hidden {
            0 => String::new(),
            _ => format!(" {}", Self::hidden_words(&root)),
        };
        let taken = name_x + 1 + (state.words.width() + suffix.width()) as u16;
        let room = usize::from((x + width).saturating_sub(taken));
        let name = format!("{}{suffix}", cut(short_name(&root.name), room));
        self.put(name_x, y, &name, self.name_style(place));
        let left = usize::from(width)
            .saturating_sub(usize::from(name_x - x) + name.width() + state.words.width() + 2);
        if left > root.project.width() {
            let project_x = name_x + name.width() as u16 + 1;
            self.put(
                project_x,
                y,
                &root.project,
                self.shade(place, self.dimmed()),
            );
        }
    }

    fn ended_stack(&mut self, place: &Place) {
        let ended = self.root(place).ended.len();
        let Place { x, y, width, .. } = *place;
        let is_selected = self.is_selected(place);
        let done = Style::default().fg(self.app.palette.success);
        let mut words = self.text();
        if is_selected {
            self.highlight(x, y, width);
            words = words.add_modifier(Modifier::BOLD);
            let is_open = self.app.graph.open_stacks.contains(&place.id);
            let hint = if is_open { "h closes" } else { "l opens" };
            self.put(x + 13, y, hint, self.dimmed());
        }
        self.put(x, y, Shape::Ended.mark(), self.shade(place, done));
        let label = format!("{ended} ended");
        self.put(x + 2, y, &label, self.shade(place, words));
    }

    fn number(&self, place: &Place, child: usize) -> String {
        self.root(place)
            .sibling_number(child)
            .map(|number| number.to_string())
            .unwrap_or_default()
    }

    fn row(&mut self, place: &Place, child: usize) {
        let app = self.app;
        let tree = self.tree;
        let node = tree.roots[place.row.root].child(child);
        let Place { x, y, width, .. } = *place;
        if self.is_selected(place) {
            self.highlight(x, y, width);
        }
        let (name, mark, mark_style, words, words_style, pr_width) = match node {
            Child::Running(child) => {
                let state = agent_state(app, &child.agent, self.now);
                let mark = Style::default()
                    .fg(state.color)
                    .add_modifier(Modifier::BOLD);
                let (words, style) = (state.words, state.words_style);
                (&child.name, state.mark, mark, words, style, PR_WIDTH)
            }
            Child::Ended(run) => {
                let mark = ended_style(app, run.last_status.as_deref() == Some("done"));
                let (shape, words) = (Shape::Ended.mark(), ran(run));
                (&run.name, shape, mark, words, self.text(), PR_WIDTH + 1)
            }
        };
        let state_width = PR_WIDTH + STATE_WIDTH - pr_width;
        let state_x = (x + width).saturating_sub(NUMBER_WIDTH + 1 + state_width);
        let has_pr = width >= ROW_WITH_PR;
        let name_end = match has_pr {
            true => state_x - 1 - pr_width - 1,
            false => state_x - 1,
        };
        let name_style = match node {
            Child::Running(_) => self.name_style(place),
            Child::Ended(_) => self.shade(place, self.text()),
        };
        let room = usize::from(name_end.saturating_sub(x + 2));
        self.put(x, y, mark, self.shade(place, mark_style));
        let name = name_with_hidden(name, place.hidden, room);
        self.put(x + 2, y, &name, name_style);
        if has_pr {
            let (pr, style) = pr_or_role(app, node, Density::Rows);
            let pr = cut(&pr, pr_width.into());
            self.put(name_end + 1, y, &pr, self.shade(place, style));
        }
        let words = cut(&words, state_width.into());
        self.put(state_x, y, &words, self.shade(place, words_style));
        let number = self.number(place, child);
        self.put_right(x + width, y, &number, self.shade(place, self.dimmed()));
    }

    fn card(&mut self, place: &Place, child: usize) {
        let app = self.app;
        let tree = self.tree;
        let root = &tree.roots[place.row.root];
        let node = root.child(child);
        let Child::Running(agent) = node else {
            return;
        };
        let state = agent_state(app, &agent.agent, self.now);
        let edge = self.outline(place, Some(&state));
        let Place { x, y, width, .. } = *place;
        let line = "─".repeat(usize::from(width) - 2);
        self.put(x, y, &format!("╭{line}╮"), edge);
        self.put(x, y + 1, "┤", edge);
        self.put(x + width - 1, y + 1, "│", edge);
        self.put(x, y + 2, &format!("╰{line}╯"), edge);
        if self.is_selected(place) {
            self.highlight(x + 1, y + 1, width - 2);
        }

        let room = usize::from(width) - 12;
        let name = name_with_hidden(&agent.name, place.hidden, room);
        self.put(x + 1, y, " ", edge);
        self.mark(place, x + 2, y, &state);
        self.put(x + 3, y, &format!(" {name} "), self.name_style(place));
        let number = self.number(place, child);
        if !number.is_empty() {
            let number = format!(" {number} ");
            self.put_right(x + width - 1, y, &number, self.shade(place, self.dimmed()));
        }

        self.put(
            x + 2,
            y + 1,
            &state.words,
            self.shade(place, state.words_style),
        );
        let (pr, style) = pr_or_role(app, node, Density::Cards);
        let room = usize::from(width).saturating_sub(5 + state.words.width());
        let pr = cut(&pr, room);
        self.put_right(x + width - 2, y + 1, &pr, self.shade(place, style));

        let started = |agent: &AgentPane| app.run_started.get(&agent.pane_id).copied();
        let Some(start) = started(&agent.agent) else {
            return;
        };
        let hub = root.agent.as_ref().and_then(started);
        let from = hub.into_iter().chain(root.spawns.first).min();
        let alive = lifeline(start, None, from.unwrap_or(start), self.now, width - 2);
        let life = Style::default().fg(state.color);
        let line = "━".repeat(alive.len());
        self.put(x + 1 + alive.start, y + 2, &line, self.shade(place, life));
    }

    fn edges(&mut self) {
        let (above, below) = self.app.graph.edges();
        let first = self.app.graph.offset + isize::from(above);
        let last = self.app.graph.offset + self.area.height as isize - 1 - isize::from(below);
        let lines = [
            (above, 0, "above", isize::MIN..first),
            (
                below,
                self.area.height.saturating_sub(1),
                "below",
                last + 1..isize::MAX,
            ),
        ];
        lines
            .into_iter()
            .filter(|(is_shown, ..)| *is_shown)
            .for_each(|(_, line, side, hidden)| {
                let graph = &self.app.graph;
                let agents: Vec<&AgentPane> = graph.agents_in(&hidden).collect();
                let count = agents.len();
                let all: Vec<&AgentPane> = agents
                    .into_iter()
                    .chain(graph.orchestrators_in(&hidden))
                    .collect();
                let area = Rect {
                    y: self.area.y + line,
                    height: 1,
                    ..self.area
                };
                self.buf.set_style(area, Style::reset());
                let blank = " ".repeat(area.width.into());
                self.buf.set_string(area.x, area.y, blank, Style::reset());
                let words = edge(self.app, count, &all, side);
                self.buf.set_line(area.x, area.y, &words, area.width);
            });
    }
}
