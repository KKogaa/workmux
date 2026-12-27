//! `graph-layout.js` in terminal cells.
use crate::data::{Status, Team};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Orchestrator,
    Agent(usize),
    Stack(usize),
    Heading,
}

#[derive(Clone, Debug)]
pub struct Card {
    pub id: String,
    pub team: usize,
    pub kind: Kind,
    pub x: i32,
    pub y: i32,
    pub w: u16,
    pub h: u16,
}

pub struct Layout {
    pub cards: Vec<Card>,
    /// (orchestrator card, child card) indexes into `cards`.
    pub links: Vec<(usize, usize)>,
    pub w: i32,
    pub h: i32,
    pub compact: bool,
    pub stacked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Density {
    Fit,
    Full,
    Compact,
}

pub struct Options<'a> {
    pub width: i32,
    pub height: i32,
    pub density: Density,
    pub show_ended: bool,
    pub open: &'a HashSet<usize>,
}

const ORCH_W: i32 = 24;
const AGENT_W: i32 = 36;
const EDGE_GAP: i32 = 7;
const TEAM_GAP: i32 = 1;
const COLUMN_GAP: i32 = 4;
const TEAM_W: i32 = ORCH_W + EDGE_GAP + AGENT_W;
const INDENT: i32 = 5;

struct Row {
    kind: Kind,
    w: i32,
    h: i32,
}

struct Block {
    team: usize,
    head: (Kind, i32, i32),
    rows: Vec<Row>,
    height: i32,
    is_stacked: bool,
}

fn block(index: usize, team: &Team, compact: bool, stacked: bool, o: &Options) -> Option<Block> {
    let ended = |i: &usize| team.agents[*i].status == Status::Ended;
    let ended_count = (0..team.agents.len()).filter(ended).count();
    let has_stack = o.show_ended && ended_count > 0;
    let is_open = has_stack && o.open.contains(&index);
    let agent_w = if stacked {
        (o.width - INDENT).clamp(16, 48)
    } else {
        AGENT_W
    };
    let agent_h = if compact { 1 } else { 4 };
    let mut rows = Vec::new();
    if has_stack {
        let w = if is_open { 18 } else { 14 };
        rows.push(Row {
            kind: Kind::Stack(ended_count),
            w,
            h: 1,
        });
    }
    rows.extend(
        (0..team.agents.len())
            .filter(|i| !ended(i) || is_open)
            .map(|i| Row {
                kind: Kind::Agent(i),
                w: agent_w,
                h: if ended(&i) { 1 } else { agent_h },
            }),
    );
    if rows.is_empty()
        && !team
            .orchestrator
            .as_ref()
            .is_some_and(|r| o.show_ended || r.status != Status::Ended)
    {
        return None;
    }
    let head = match team.orchestrator {
        Some(_) => {
            let w = if stacked {
                o.width.clamp(20, 48)
            } else {
                ORCH_W
            };
            (Kind::Orchestrator, w, if compact { 3 } else { 5 })
        }
        None => (Kind::Heading, ORCH_W, 1),
    };
    let rows_h: i32 = rows.iter().map(|r| r.h).sum();
    let is_stacked = stacked || team.orchestrator.is_none();
    let height = if is_stacked {
        head.2 + rows_h
    } else {
        head.2.max(rows_h)
    };
    Some(Block {
        team: index,
        head,
        rows,
        height,
        is_stacked,
    })
}

fn pack(blocks: &[Block], count: usize) -> (Vec<(i32, i32)>, i32) {
    let mut bottoms = vec![0; count];
    let places = blocks
        .iter()
        .map(|b| {
            let slack = if matches!(b.head.0, Kind::Heading) {
                4
            } else {
                0
            };
            let lowest = *bottoms.iter().min().unwrap_or(&0);
            let column = bottoms
                .iter()
                .position(|y| *y <= lowest + slack)
                .unwrap_or(0);
            let place = (column as i32 * (TEAM_W + COLUMN_GAP), bottoms[column]);
            bottoms[column] += b.height + TEAM_GAP;
            place
        })
        .collect();
    let height = bottoms.iter().max().map_or(0, |y| (y - TEAM_GAP).max(0));
    (places, height)
}

/// The most teams-across that fits the width and makes the shortest graph.
fn best(blocks: &[Block], stacked: bool, width: i32) -> (Vec<(i32, i32)>, i32, i32) {
    let fit = ((width + COLUMN_GAP) / (TEAM_W + COLUMN_GAP)).clamp(1, 4) as usize;
    let count = if stacked {
        1
    } else {
        fit.min(blocks.len().max(1))
    };
    let (count, (places, height)) = (1..=count)
        .map(|n| (n, pack(blocks, n)))
        .min_by_key(|(n, (_, h))| (*h, *n))
        .expect("at least one column");
    let team_w = if stacked {
        width.min(48 + INDENT)
    } else {
        TEAM_W
    };
    let w = count as i32 * (team_w + COLUMN_GAP) - COLUMN_GAP;
    (places, w, height)
}

pub fn layout(teams: &[Team], o: &Options) -> Layout {
    let stacked = o.width < TEAM_W;
    let build = |compact: bool| {
        let blocks: Vec<Block> = teams
            .iter()
            .enumerate()
            .filter_map(|(i, t)| block(i, t, compact, stacked, o))
            .collect();
        let packed = best(&blocks, stacked, o.width);
        (blocks, packed)
    };
    let compact = match o.density {
        Density::Full => false,
        Density::Compact => true,
        Density::Fit => build(false).1.2 > o.height,
    };
    let (blocks, (places, w, h)) = build(compact);
    let mut cards = Vec::new();
    let mut links = Vec::new();
    for (b, (x, y)) in blocks.iter().zip(places) {
        let team = &teams[b.team];
        let rows_h: i32 = b.rows.iter().map(|r| r.h).sum();
        let (kind, head_w, head_h) = b.head;
        let rows_x = x + if stacked { INDENT } else { ORCH_W + EDGE_GAP };
        let head_x = if stacked || team.orchestrator.is_some() {
            x
        } else {
            rows_x
        };
        let mut top = if b.is_stacked {
            y + head_h
        } else {
            y + (b.height - rows_h) / 2
        };
        let head_y = if b.is_stacked {
            y
        } else {
            y + (b.height - head_h) / 2
        };
        let head_at = cards.len();
        cards.push(Card {
            id: format!("{}:head", b.team),
            team: b.team,
            kind,
            x: head_x,
            y: head_y,
            w: head_w as u16,
            h: head_h as u16,
        });
        for row in &b.rows {
            let id = match row.kind {
                Kind::Agent(i) => format!("{}:{i}", b.team),
                _ => format!("{}:stack", b.team),
            };
            if team.orchestrator.is_some() {
                links.push((head_at, cards.len()));
            }
            cards.push(Card {
                id,
                team: b.team,
                kind: row.kind,
                x: rows_x,
                y: top,
                w: row.w as u16,
                h: row.h as u16,
            });
            top += row.h;
        }
    }
    Layout {
        cards,
        links,
        w,
        h,
        compact,
        stacked,
    }
}
