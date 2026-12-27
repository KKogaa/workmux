//! No library: the web layout in cells, a camera, and a buffer copy.
use crate::card;
use crate::data::{Status, Team};
use crate::layout::{Card, Density, Kind, Layout, Options, layout};
use crate::panel;
use crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use std::collections::{HashMap, HashSet};

const PANEL_WIDTH: u16 = 44;

pub struct App {
    pub teams: Vec<Team>,
    selected: String,
    open: HashSet<usize>,
    show_ended: bool,
    density: Density,
    details: bool,
    filter: String,
    filtering: bool,
    camera: (i32, i32),
    reveal: bool,
    drag: Option<(u16, u16)>,
    canvas: Rect,
    last: Option<Layout>,
}

impl App {
    pub fn new(teams: Vec<Team>) -> Self {
        App {
            teams,
            selected: "0:head".to_string(),
            open: HashSet::new(),
            show_ended: true,
            density: Density::Fit,
            details: false,
            filter: String::new(),
            filtering: false,
            camera: (0, 0),
            reveal: true,
            drag: None,
            canvas: Rect::default(),
            last: None,
        }
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        let body = Rect {
            y: area.y + 1,
            height: area.height.saturating_sub(2),
            ..area
        };
        let beside = self.details && body.width >= 110;
        let canvas = Rect {
            width: body.width - if beside { PANEL_WIDTH } else { 0 },
            ..body
        };
        self.canvas = canvas;
        let graph = layout(
            &self.teams,
            &Options {
                width: i32::from(body.width),
                height: i32::from(canvas.height),
                density: self.density,
                show_ended: self.show_ended,
                open: &self.open,
            },
        );
        if std::mem::take(&mut self.reveal) {
            self.reveal_selected(&graph);
        }
        self.paint(&graph, canvas, buf);
        self.header(area, &graph, buf);
        if self.details {
            let panel_area = if beside {
                Rect {
                    x: canvas.right(),
                    width: PANEL_WIDTH,
                    ..body
                }
            } else {
                let height = body.height.min(14);
                Rect {
                    y: body.bottom() - height,
                    height,
                    ..body
                }
            };
            if let Some(card) = graph.cards.iter().find(|c| c.id == self.selected) {
                panel::draw(&self.teams, card, panel_area, buf);
            }
        }
        self.last = Some(graph);
    }

    fn header(&self, area: Rect, graph: &Layout, buf: &mut Buffer) {
        let waiting = self.waiting().len();
        let mut top = format!(" Graph   ◆ {waiting} need you (n)");
        if !self.filter.is_empty() || self.filtering {
            top.push_str(&format!("   /{}", self.filter));
        }
        if graph.w > i32::from(self.canvas.width) || graph.h > i32::from(self.canvas.height) {
            top.push_str(&format!(
                "   view {},{} of {}×{}",
                self.camera.0, self.camera.1, graph.w, graph.h
            ));
        }
        let style = Style::default().add_modifier(Modifier::BOLD);
        buf.set_stringn(area.x, area.y, top, usize::from(area.width), style);
        let keys = " j/k move  h/l team  ↵ details  n need  / filter  e ended  +/- size  0 fit  q";
        let dim = Style::default().fg(Color::DarkGray);
        buf.set_stringn(
            area.x,
            area.bottom() - 1,
            keys,
            usize::from(area.width),
            dim,
        );
    }

    fn matches(&self, card: &Card) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        let needle = self.filter.to_lowercase();
        let team = &self.teams[card.team];
        let run = match card.kind {
            Kind::Agent(i) => Some(&team.agents[i]),
            Kind::Orchestrator => team.orchestrator.as_ref(),
            _ => None,
        };
        run.is_some_and(|r| {
            [
                r.name.as_str(),
                r.project,
                r.role,
                r.status.word(),
                r.pr,
                r.task,
            ]
            .iter()
            .any(|field| field.to_lowercase().contains(&needle))
        })
    }

    /// Draws the whole world once, then copies the part the camera sees.
    fn paint(&mut self, graph: &Layout, canvas: Rect, buf: &mut Buffer) {
        let world = Rect::new(0, 0, graph.w.max(1) as u16, graph.h.max(1) as u16);
        let mut sheet = Buffer::empty(world);
        links(graph, &mut sheet);
        for c in &graph.cards {
            let area = Rect::new(c.x as u16, c.y as u16, c.w, c.h).intersection(world);
            let open = self.open.contains(&c.team);
            card::draw(
                &self.teams,
                c.team,
                c.kind,
                area,
                &mut sheet,
                c.id == self.selected,
                open,
            );
            if !self.matches(c) {
                sheet.set_style(
                    area,
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::DIM),
                );
            }
        }
        let max_x = (graph.w - i32::from(canvas.width)).max(0);
        let max_y = (graph.h - i32::from(canvas.height)).max(0);
        self.camera = (self.camera.0.clamp(0, max_x), self.camera.1.clamp(0, max_y));
        let (cx, cy) = (self.camera.0 as u16, self.camera.1 as u16);
        for y in 0..canvas.height.min(world.height.saturating_sub(cy)) {
            for x in 0..canvas.width.min(world.width.saturating_sub(cx)) {
                buf[(canvas.x + x, canvas.y + y)] = sheet[(x + cx, y + cy)].clone();
            }
        }
    }

    fn reveal_selected(&mut self, graph: &Layout) {
        let Some(c) = graph.cards.iter().find(|c| c.id == self.selected) else {
            return;
        };
        let (w, h) = (i32::from(self.canvas.width), i32::from(self.canvas.height));
        let (cw, ch) = (i32::from(c.w), i32::from(c.h));
        self.camera.0 = self.camera.0.min(c.x).max(c.x + cw - w).max(0);
        self.camera.1 = self.camera.1.min(c.y).max(c.y + ch - h).max(0);
    }

    fn waiting(&self) -> Vec<(u32, String)> {
        let mut found: Vec<(u32, String)> = self
            .teams
            .iter()
            .enumerate()
            .flat_map(|(t, team)| {
                team.agents
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.status == Status::Waiting)
                    .map(move |(i, r)| (r.minutes, format!("{t}:{i}")))
            })
            .collect();
        found.sort_by_key(|a| std::cmp::Reverse(a.0));
        found
    }

    fn select(&mut self, id: String) {
        self.selected = id;
        self.reveal = true;
    }

    fn step(&mut self, by: isize) {
        let Some(graph) = &self.last else { return };
        let ids: Vec<&String> = graph
            .cards
            .iter()
            .filter(|c| c.kind != Kind::Heading)
            .map(|c| &c.id)
            .collect();
        let at = ids.iter().position(|id| **id == self.selected).unwrap_or(0) as isize;
        if let Some(id) = ids.get((at + by).rem_euclid(ids.len().max(1) as isize) as usize) {
            self.select((*id).clone());
        }
    }

    fn toggle_stack(&mut self) {
        let team: Option<usize> = self.selected.split(':').next().and_then(|t| t.parse().ok());
        if let Some(team) = team
            && !self.open.remove(&team)
        {
            self.open.insert(team);
        }
    }

    pub fn key(&mut self, code: KeyCode) -> bool {
        if self.filtering {
            match code {
                KeyCode::Char(c) => self.filter.push(c),
                KeyCode::Backspace => drop(self.filter.pop()),
                KeyCode::Enter => self.filtering = false,
                KeyCode::Esc => {
                    self.filtering = false;
                    self.filter.clear();
                }
                _ => {}
            }
            return true;
        }
        match code {
            KeyCode::Char('q') => return false,
            KeyCode::Char('j') | KeyCode::Down => self.step(1),
            KeyCode::Char('k') | KeyCode::Up => self.step(-1),
            KeyCode::Char('h') | KeyCode::Left => {
                let team = self.selected.split(':').next().unwrap_or("0").to_string();
                self.select(format!("{team}:head"));
            }
            KeyCode::Char('l') | KeyCode::Right => self.step(1),
            KeyCode::Char('n') => {
                let waiting = self.waiting();
                let at = waiting.iter().position(|(_, id)| *id == self.selected);
                let next = at.map_or(0, |i| (i + 1) % waiting.len());
                if let Some((_, id)) = waiting.get(next) {
                    self.select(id.clone());
                }
            }
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Char('e') => self.show_ended = !self.show_ended,
            KeyCode::Char(' ') => self.toggle_stack(),
            KeyCode::Enter => {
                if self.selected.ends_with(":stack") {
                    self.toggle_stack();
                } else {
                    self.details = true;
                }
                self.reveal = true;
            }
            KeyCode::Esc => self.details = false,
            KeyCode::Char('+') => self.density = Density::Full,
            KeyCode::Char('-') => self.density = Density::Compact,
            KeyCode::Char('0') => {
                self.density = Density::Fit;
                self.camera = (0, 0);
            }
            KeyCode::Char('H') => self.camera.0 -= 8,
            KeyCode::Char('L') => self.camera.0 += 8,
            KeyCode::PageUp => self.camera.1 -= 8,
            KeyCode::PageDown => self.camera.1 += 8,
            _ => {}
        }
        true
    }

    pub fn mouse(&mut self, mouse: MouseEvent) {
        let at = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::ScrollUp => self.camera.1 -= 3,
            MouseEventKind::ScrollDown => self.camera.1 += 3,
            MouseEventKind::ScrollLeft => self.camera.0 -= 6,
            MouseEventKind::ScrollRight => self.camera.0 += 6,
            MouseEventKind::Down(MouseButton::Left) if self.canvas.contains(at.into()) => {
                self.drag = Some(at);
                let x = i32::from(at.0 - self.canvas.x) + self.camera.0;
                let y = i32::from(at.1 - self.canvas.y) + self.camera.1;
                let hit = self.last.as_ref().and_then(|g| {
                    g.cards.iter().find(|c| {
                        c.kind != Kind::Heading
                            && (c.x..c.x + i32::from(c.w)).contains(&x)
                            && (c.y..c.y + i32::from(c.h)).contains(&y)
                    })
                });
                if let Some(id) = hit.map(|c| c.id.clone()) {
                    self.selected = id;
                    if self.selected.ends_with(":stack") {
                        self.toggle_stack();
                    } else {
                        self.details = true;
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(from) = self.drag.replace(at) {
                    self.camera.0 += i32::from(from.0) - i32::from(at.0);
                    self.camera.1 += i32::from(from.1) - i32::from(at.1);
                }
            }
            MouseEventKind::Up(_) => self.drag = None,
            _ => {}
        }
    }
}

const UP: u8 = 1;
const DOWN: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;

/// Orthogonal rails: every cell remembers which sides it connects, so junctions come out right.
fn links(graph: &Layout, sheet: &mut Buffer) {
    let mut cells: HashMap<(i32, i32), u8> = HashMap::new();
    let mut segment = |from: (i32, i32), to: (i32, i32)| {
        if from.1 == to.1 {
            for x in from.0..to.0 {
                *cells.entry((x, from.1)).or_default() |= RIGHT;
                *cells.entry((x + 1, from.1)).or_default() |= LEFT;
            }
        } else {
            for y in from.1.min(to.1)..from.1.max(to.1) {
                *cells.entry((from.0, y)).or_default() |= DOWN;
                *cells.entry((from.0, y + 1)).or_default() |= UP;
            }
        }
    };
    for &(head, row) in &graph.links {
        let (head, row) = (&graph.cards[head], &graph.cards[row]);
        let end = (row.x - 1, row.y + i32::from(row.h) / 2);
        if graph.stacked {
            let start = (head.x + 2, head.y + i32::from(head.h));
            segment(start, (start.0, end.1));
            segment((start.0, end.1), end);
        } else {
            let start = (head.x + i32::from(head.w), head.y + i32::from(head.h) / 2);
            let trunk = start.0 + 3;
            segment(start, (trunk, start.1));
            segment((trunk, start.1), (trunk, end.1));
            segment((trunk, end.1), end);
        }
    }
    let style = Style::default().fg(Color::DarkGray);
    for ((x, y), sides) in cells {
        let symbol = match sides {
            s if s == UP | DOWN || s == UP || s == DOWN => "│",
            s if s == DOWN | RIGHT => "╭",
            s if s == DOWN | LEFT => "╮",
            s if s == UP | RIGHT => "╰",
            s if s == UP | LEFT => "╯",
            s if s == UP | DOWN | RIGHT => "├",
            s if s == UP | DOWN | LEFT => "┤",
            s if s == LEFT | RIGHT | DOWN => "┬",
            s if s == LEFT | RIGHT | UP => "┴",
            s if s == UP | DOWN | LEFT | RIGHT => "┼",
            _ => "─",
        };
        if x >= 0 && y >= 0 && sheet.area.contains((x as u16, y as u16).into()) {
            sheet[(x as u16, y as u16)]
                .set_symbol(symbol)
                .set_style(style);
        }
    }
}
