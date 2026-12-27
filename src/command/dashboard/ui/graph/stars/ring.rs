//! How much room each star gets, how big its ring is and which agents are on it.

use std::collections::BTreeSet;
use std::ops::Range;

use ratatui::layout::Rect;

const SLOT_COLUMNS: u16 = 64;
const SLOT_ROWS: u16 = 12;
/// A star with more agents than this takes two columns.
const BIG_TEAM: usize = 8;
/// A small ring draws this many agents at most.
const RING_PLACES: usize = 10;
/// A slot this wide has room for long names and a bigger ring.
const WIDE_SLOT: u16 = 100;
/// The cells of a name a ring makes room for, in a narrow and in a wide slot.
const NARROW_NAME: usize = 18;
const WIDE_NAME: usize = 40;
/// How much larger the ring of the only orchestrator on screen is.
const FOCUS: f64 = 1.75;

/// One orchestrator to place, and how many agents it has.
pub(super) struct Team {
    pub root: usize,
    pub agents: usize,
}

struct Line {
    teams: Vec<(usize, u16)>,
    height: u16,
}

/// Teams in order, each row holding as many as the columns allow.
fn lines(area: Rect, teams: &[Team]) -> Vec<Line> {
    let columns = (area.width / SLOT_COLUMNS).max(1);
    let weight = |team: &Team| 1 + u16::from(columns >= 2 && team.agents > BIG_TEAM);
    let rows = teams
        .iter()
        .fold(Vec::new(), |mut rows: Vec<(u16, Vec<&Team>)>, team| {
            match rows.last_mut() {
                Some((sum, row)) if *sum + weight(team) <= columns => {
                    *sum += weight(team);
                    row.push(team);
                }
                _ => rows.push((weight(team), vec![team])),
            }
            rows
        });
    rows.into_iter()
        .map(|(sum, row)| {
            let width = |team: &Team| {
                let share = u32::from(area.width) * u32::from(weight(team)) / u32::from(sum);
                share as u16
            };
            let height = row
                .iter()
                .map(|team| wanted(team.agents, width(team)))
                .max()
                .unwrap_or_default();
            let teams = row.iter().map(|team| (team.root, width(team))).collect();
            Line { teams, height }
        })
        .collect()
}

/// The slot of each team on screen. `first` is the row at the top, moved as far
/// as it takes to show the selected team.
pub(super) fn slots(
    area: Rect,
    teams: &[Team],
    selected: Option<usize>,
    first: &mut usize,
) -> Vec<(usize, Rect)> {
    let rows = lines(area, teams);
    if rows.is_empty() {
        return Vec::new();
    }
    let least = usize::from((area.height / SLOT_ROWS).max(1));
    let shown = |from: usize| {
        rows[from..]
            .iter()
            .scan(0u32, |used, row| {
                *used += u32::from(row.height);
                Some(*used)
            })
            .enumerate()
            .take_while(|&(count, used)| count < least || used <= u32::from(area.height))
            .count()
    };
    let held = selected.and_then(|root| {
        rows.iter()
            .position(|row| row.teams.iter().any(|team| team.0 == root))
    });
    let mut top = (*first).min(rows.len() - 1);
    if let Some(held) = held {
        top = top.min(held);
        top = (top..held)
            .find(|&from| from + shown(from) > held)
            .unwrap_or(held);
    }
    top = (0..top)
        .find(|&from| from + shown(from) >= rows.len())
        .unwrap_or(top);
    *first = top;

    let rows = &rows[top..top + shown(top)];
    let heights = fit_heights(rows.iter().map(|row| row.height).collect(), area.height);
    rows.iter()
        .zip(&heights)
        .scan(area.y, |y, (row, &height)| {
            let at = *y;
            *y += height;
            Some((at, height, row))
        })
        .flat_map(|(y, height, row)| {
            row.teams.iter().scan(area.x, move |x, &(root, width)| {
                let slot = Rect {
                    x: *x,
                    y,
                    width,
                    height,
                };
                *x += width;
                Some((root, slot))
            })
        })
        .collect()
}

/// Takes a row at a time from the tallest until the heights fit, then hands the
/// spare rows out from the top.
fn fit_heights(mut heights: Vec<u16>, room: u16) -> Vec<u16> {
    let total = |heights: &[u16]| heights.iter().map(|h| u32::from(*h)).sum::<u32>();
    let excess = total(&heights).saturating_sub(u32::from(room));
    (0..excess).for_each(|_| {
        let tallest = heights.iter_mut().rev().max_by_key(|height| **height);
        tallest.into_iter().for_each(|height| *height -= 1);
    });
    let spare = u32::from(room).saturating_sub(total(&heights)) as usize;
    let count = heights.len();
    (0..spare).for_each(|row| heights[row % count] += 1);
    heights
}

/// The rows a star asks for when it has all the height it wants.
fn wanted(agents: usize, width: u16) -> u16 {
    let size = size(agents, width, u16::MAX, false);
    size.ry + size.below + 3
}

/// The ring of one star.
pub(super) struct Size {
    pub rx: u16,
    pub ry: u16,
    /// Rows the ring and its labels take under the hub.
    pub below: u16,
    /// Agents the ring has places for.
    pub places: usize,
    /// The cells of a name to keep clear beside the ring.
    pub name: usize,
}

fn natural(agents: usize, wide: bool) -> (u16, u16) {
    match agents {
        0..=3 => (11, 4),
        4 => (13, 5),
        5 => (14, 6),
        _ if !wide || agents <= 10 => (16, 7),
        11 | 12 => (18, 8),
        _ => (20, 9),
    }
}

fn places_for(ry: u16) -> usize {
    let ry = usize::from(ry);
    if ry <= 7 {
        RING_PLACES.min(2 * ry)
    } else {
        2 * ry - 4
    }
}

fn below(count: usize, ry: u16) -> u16 {
    let least: i32 = if count >= 6 { 4 } else { 3 };
    let lowest = cells(count, 10, ry).into_iter().map(|cell| cell.1).max();
    lowest.map_or(least, |lowest| lowest.max(least)) as u16
}

/// The ring of `agents` in a slot, before its width is cut to the labels.
pub(super) fn size(agents: usize, width: u16, height: u16, focus: bool) -> Size {
    let wide = width >= WIDE_SLOT;
    let grow = |radius: u16| match focus {
        true => (f64::from(radius) * FOCUS).round() as u16,
        false => radius,
    };
    let (rx, ry) = natural(agents, wide);
    let (rx, ry) = (grow(rx), grow(ry));
    let sized = |ry: u16| {
        let places = places_for(ry);
        (ry, places, below(agents.min(places), ry))
    };
    let (fitted, places, below) = (3..=ry)
        .rev()
        .map(sized)
        .find(|&(ry, _, below)| ry + below + 3 <= height)
        .unwrap_or_else(|| sized(3));
    Size {
        rx: (rx * fitted + ry / 2) / ry,
        ry: fitted,
        below,
        places,
        name: if wide { WIDE_NAME } else { NARROW_NAME },
    }
}

/// The degrees a ring of `count` places spans.
pub(super) fn sweep(count: usize) -> f64 {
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
pub(super) fn cells(count: usize, rx: u16, ry: u16) -> Vec<(i32, i32, f64)> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Agent(usize),
    Earlier(usize),
    Later(usize),
}

/// The newest `room` places of `count` agents, unless the selected one is older.
fn window(count: usize, room: usize, selected: Option<usize>) -> Vec<Place> {
    let newest = count + 1 - room;
    let Some(selected) = selected.filter(|selected| *selected < newest) else {
        return std::iter::once(Place::Earlier(newest))
            .chain((newest..count).map(Place::Agent))
            .collect();
    };
    if selected + 1 < room {
        return (0..room - 1)
            .map(Place::Agent)
            .chain([Place::Later(newest)])
            .collect();
    }
    let shown: Range<usize> = selected..selected + room - 2;
    let later = count - shown.end;
    std::iter::once(Place::Earlier(selected))
        .chain(shown.map(Place::Agent))
        .chain([Place::Later(later)])
        .collect()
}

/// A window of `room` places with the `pins` outside it added.
fn pinned(count: usize, room: usize, selected: Option<usize>, pins: &[usize]) -> Vec<Place> {
    let consecutive: BTreeSet<usize> = window(count, room, selected)
        .into_iter()
        .filter_map(|place| match place {
            Place::Agent(agent) => Some(agent),
            _ => None,
        })
        .collect();
    let start = consecutive.first().copied().unwrap_or_default();
    let shown: BTreeSet<usize> = consecutive.iter().chain(pins).copied().collect();
    counted(count, shown, start)
}

/// The `shown` agents, with the hidden ones before `start` and after it counted.
fn counted(count: usize, shown: BTreeSet<usize>, start: usize) -> Vec<Place> {
    let hidden = (0..count).filter(|agent| !shown.contains(agent));
    let (earlier, later): (Vec<usize>, Vec<usize>) = hidden.partition(|agent| *agent < start);
    let earlier = (!earlier.is_empty()).then_some(Place::Earlier(earlier.len()));
    let later = (!later.is_empty()).then_some(Place::Later(later.len()));
    earlier
        .into_iter()
        .chain(shown.into_iter().map(Place::Agent))
        .chain(later)
        .collect()
}

/// What a ring of `room` places shows of `count` agents. The `pins` keep a place
/// while there are enough; a window of consecutive agents gets the rest.
pub(super) fn places(
    count: usize,
    room: usize,
    selected: Option<usize>,
    pins: &[usize],
) -> Vec<Place> {
    if count <= room {
        return (0..count).map(Place::Agent).collect();
    }
    (3..=room)
        .rev()
        .map(|size| pinned(count, size, selected, pins))
        .find(|places| places.len() <= room)
        // No space for consecutive ones too: the pins and the selected agent alone.
        .or_else(|| {
            let shown: BTreeSet<usize> = pins.iter().copied().chain(selected).collect();
            let start = shown.first().copied().unwrap_or_default();
            Some(counted(count, shown, start)).filter(|places| places.len() <= room)
        })
        .unwrap_or_else(|| window(count, room, selected))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn teams(agents: &[usize]) -> Vec<Team> {
        agents
            .iter()
            .enumerate()
            .map(|(root, &agents)| Team { root, agents })
            .collect()
    }

    #[test]
    fn a_big_team_takes_two_columns_and_a_lone_star_the_whole_row() {
        let area = Rect::new(0, 3, 206, 43);
        let placed = slots(area, &teams(&[16, 3, 4]), None, &mut 0);
        let widths: Vec<(usize, u16, u16)> = placed
            .iter()
            .map(|(root, slot)| (*root, slot.x, slot.width))
            .collect();
        assert_eq!(widths, [(0, 0, 137), (1, 137, 68), (2, 0, 206)]);
        assert_eq!(placed[0].1.height, placed[1].1.height);
        assert!(placed[0].1.height > placed[2].1.height);
        assert_eq!(placed[2].1.bottom(), area.bottom());
    }

    #[test]
    fn the_row_of_the_selected_star_is_always_shown() {
        let area = Rect::new(0, 0, 80, 14);
        let mut first = 0;
        let placed = slots(area, &teams(&[3, 3, 3]), Some(2), &mut first);
        assert_eq!((first, placed[0].0), (2, 2));
        let placed = slots(area, &teams(&[3, 3, 3]), Some(0), &mut first);
        assert_eq!((first, placed[0].0), (0, 0));
    }

    #[test]
    fn rings_grow_with_the_team_the_slot_and_the_v_view() {
        let radii = |agents, width, height, focus| {
            let size = size(agents, width, height, focus);
            (size.rx, size.ry, size.places)
        };
        assert_eq!(radii(16, 137, 40, false), (20, 9, 14));
        assert_eq!(radii(12, 137, 40, false), (18, 8, 12));
        assert_eq!(radii(16, 80, 40, false), (16, 7, 10));
        assert_eq!(radii(7, 206, 40, true), (28, 12, 20));
        assert_eq!(radii(7, 68, 9, false), (7, 3, 6));
    }

    #[test]
    fn agents_that_need_the_person_keep_a_place() {
        use Place::{Agent, Earlier, Later};
        let newest = places(16, 10, None, &[1, 13]);
        assert_eq!(newest[..3], [Earlier(7), Agent(1), Agent(8)]);
        let older = places(16, 14, Some(3), &[1, 13]);
        assert!(older.contains(&Agent(13)) && older.contains(&Agent(1)));
        assert!(matches!(older.last(), Some(Later(_))));
        // Nearly as many as places: no consecutive agents beside them.
        let eight: Vec<usize> = (0..8).collect();
        let full = places(16, 10, None, &eight);
        assert_eq!(full.len(), 9);
        assert!(eight.iter().all(|agent| full.contains(&Agent(*agent))));
        // More of them than places: the plain window.
        let all: Vec<usize> = (0..16).collect();
        assert_eq!(places(16, 10, None, &all), window(16, 10, None));
    }
}
