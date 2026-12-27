use super::{Line, NodeId, Row, Tree};

pub const BOX_WIDTH: u16 = 20;
const BOX_HEIGHT: u16 = 4;
const CARD_HEIGHT: u16 = 3;
const RAIL_WIDTH: u16 = 4;
pub const TREE_WIDTH: u16 = 78;
const INDENT: u16 = 3;
const NARROW_INDENT: u16 = 5;
const MARGIN: u16 = 1;
const ONE_COLUMN: u16 = MARGIN + TREE_WIDTH + 1;
const TWO_COLUMNS: u16 = 2 * ONE_COLUMN;
const SHORT_TREE: u16 = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Density {
    #[default]
    Cards,
    Rows,
}

#[derive(Debug, Clone, Copy)]
pub enum Split<'a> {
    Choose,
    Keep(&'a Layout),
}

#[derive(Debug, Clone, Copy)]
pub struct Options<'a> {
    pub width: u16,
    pub density: Density,
    pub split: Split<'a>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub id: NodeId,
    pub row: Row,
    pub level: u8,
    pub hidden: usize,
    pub parent: Option<usize>,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Place {
    pub fn link(&self) -> u16 {
        self.y + u16::from(self.height > 1)
    }

    pub fn bottom(&self) -> u16 {
        self.y + self.height
    }

    fn contains(&self, x: u16, y: u16) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.bottom()).contains(&y)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout {
    pub places: Vec<Place>,
    pub height: u16,
}

impl Layout {
    pub fn of(&self, id: &NodeId) -> Option<&Place> {
        self.places.iter().find(|place| &place.id == id)
    }

    pub fn at(&self, x: u16, y: u16) -> Option<&Place> {
        self.places.iter().find(|place| place.contains(x, y))
    }
}

struct Block {
    places: Vec<Place>,
    height: u16,
    is_folded: bool,
}

pub fn layout(tree: &Tree, lines: &[Line], options: Options) -> Layout {
    let blocks: Vec<Block> = lines
        .chunk_by(|a, b| a.row.root == b.row.root)
        .map(|lines| block(tree, lines, options))
        .collect();
    let (left, right) = columns(blocks, options);
    let height = stacked(&left).max(stacked(&right));

    let placed = place(&left, MARGIN).chain(place(&right, ONE_COLUMN + MARGIN));
    let places = placed.fold(Vec::new(), |mut places: Vec<Place>, block| {
        let first = places.len();
        places.extend(block.into_iter().map(|place| Place {
            parent: place.parent.map(|parent| parent + first),
            ..place
        }));
        places
    });
    Layout { places, height }
}

fn columns(mut blocks: Vec<Block>, options: Options) -> (Vec<Block>, Vec<Block>) {
    if options.width < TWO_COLUMNS {
        return (blocks, Vec::new());
    }
    match options.split {
        Split::Choose => {
            let split = (1..=blocks.len())
                .min_by_key(|index| stacked(&blocks[..*index]).max(stacked(&blocks[*index..])))
                .unwrap_or(0);
            let right = blocks.split_off(split);
            (blocks, right)
        }
        Split::Keep(before) => {
            let mut is_right = false;
            blocks.into_iter().partition(|block| {
                let place = before.of(&block.places[0].id);
                is_right = place.map_or(is_right, |place| place.x > ONE_COLUMN);
                !is_right
            })
        }
    }
}

fn gap(above: &Block, below: &Block) -> u16 {
    u16::from(!(above.is_folded && below.is_folded))
}

fn stacked(blocks: &[Block]) -> u16 {
    let gaps: u16 = blocks.windows(2).map(|pair| gap(&pair[0], &pair[1])).sum();
    blocks.iter().map(|block| block.height).sum::<u16>() + gaps
}

fn place(blocks: &[Block], x: u16) -> impl Iterator<Item = Vec<Place>> {
    blocks.iter().enumerate().map(move |(index, block)| {
        let y = match index.checked_sub(1) {
            Some(above) => stacked(&blocks[..index]) + gap(&blocks[above], block),
            None => 0,
        };
        let moved = |place: &Place| Place {
            x: place.x + x,
            y: place.y + y,
            ..place.clone()
        };
        block.places.iter().map(moved).collect()
    })
}

fn block(tree: &Tree, lines: &[Line], options: Options) -> Block {
    let is_narrow = options.width < ONE_COLUMN;
    let is_folded = lines[0].hidden > 0;
    let width = match is_narrow {
        true => options.width.saturating_sub(2 * MARGIN),
        false => TREE_WIDTH,
    };
    let (box_width, box_height) = match is_narrow || is_folded {
        true => (width, 1),
        false => (BOX_WIDTH, BOX_HEIGHT),
    };
    let height_of = |line: &Line| {
        let is_card = options.density == Density::Cards && tree.agent(line.row).is_some();
        if is_card { CARD_HEIGHT } else { 1 }
    };
    let rows: u16 = lines[1..].iter().map(height_of).sum();
    let starts_with_a_line = lines.get(1).is_some_and(|line| height_of(line) == 1);
    let (indent, top) = match is_narrow {
        true => (NARROW_INDENT, 1),
        false => (
            BOX_WIDTH + RAIL_WIDTH,
            u16::from(rows <= SHORT_TREE && starts_with_a_line),
        ),
    };
    let tops = lines[1..].iter().scan(top, |next, line| {
        let y = *next;
        *next += height_of(line);
        Some(y)
    });
    let parent = |index: usize| {
        let above = lines[index].level.checked_sub(1)?;
        lines[..index].iter().rposition(|line| line.level == above)
    };

    let root = (0, 0, box_width, box_height);
    let rows_at = lines[1..].iter().zip(tops).map(|(line, y)| {
        let x = indent + INDENT * u16::from(line.level - 1);
        (x, y, width.saturating_sub(x), height_of(line))
    });
    let places: Vec<Place> = std::iter::once(root)
        .chain(rows_at)
        .zip(lines)
        .enumerate()
        .map(|(index, ((x, y, width, height), line))| Place {
            id: tree.id(line.row),
            row: line.row,
            level: line.level,
            hidden: line.hidden,
            parent: parent(index),
            x,
            y,
            width,
            height,
        })
        .collect();
    Block {
        height: places.iter().map(Place::bottom).max().unwrap_or(0),
        places,
        is_folded,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::tests::{agent, ended_run, tree, window};
    use super::super::{RunHistory, View};
    use super::*;

    fn trees(agents: &[usize]) -> Tree {
        let ids = |index: usize| (format!("o{}", index + 1), format!("%{}", index + 1));
        let windows: Vec<_> = (0..agents.len())
            .map(|index| {
                let (id, pane) = ids(index);
                window(&id, &id, &pane, true)
            })
            .collect();
        let panes = agents.iter().enumerate().flat_map(|(index, count)| {
            let (id, pane) = ids(index);
            let hub = agent(&pane, &id, None);
            let children = (0..*count).map(move |child| {
                let name = format!("{id}-{child}");
                agent(&format!("{pane}{child:02}"), &name, Some((&id, &id)))
            });
            std::iter::once(hub).chain(children)
        });
        tree(panes.collect(), &windows)
    }

    fn root(name: &str) -> NodeId {
        NodeId::Orchestrator(name.to_string())
    }

    fn laid_out(tree: &Tree, folded: &[&str], options: Options) -> Layout {
        let folded: HashSet<NodeId> = folded.iter().map(|name| root(name)).collect();
        let lines = tree.lines(&View {
            folded: &folded,
            open: &HashSet::new(),
            only: None,
            matched: None,
        });
        let layout = layout(tree, &lines, options);
        assert_apart(&layout, options.width);
        layout
    }

    fn options(width: u16, density: Density) -> Options<'static> {
        Options {
            width,
            density,
            split: Split::Choose,
        }
    }

    fn assert_apart(layout: &Layout, width: u16) {
        let places = &layout.places;
        places.iter().enumerate().for_each(|(index, a)| {
            assert!(a.x + a.width <= width, "{a:?}");
            let is_over = |b: &&Place| {
                a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.bottom() && b.y < a.bottom()
            };
            assert_eq!(places[index + 1..].iter().find(is_over), None, "{a:?}");
        });
    }

    fn tops(layout: &Layout) -> Vec<(u16, u16)> {
        let roots = layout.places.iter().filter(|place| place.level == 0);
        roots.map(|place| (place.x, place.y)).collect()
    }

    fn columns(layout: &Layout) -> Vec<u16> {
        tops(layout).into_iter().map(|(x, _)| x).collect()
    }

    #[test]
    fn trees_fill_one_column_at_80_and_two_at_160() {
        let tree = trees(&[2, 2, 2, 2]);

        let one = laid_out(&tree, &[], options(80, Density::Cards));
        let two = laid_out(&tree, &[], options(160, Density::Cards));

        assert_eq!(tops(&one), [(1, 0), (1, 7), (1, 14), (1, 21)]);
        assert_eq!(one.height, 27);
        assert_eq!(tops(&two), [(1, 0), (1, 7), (81, 0), (81, 7)]);
        assert_eq!(two.height, 13);
    }

    #[test]
    fn the_columns_break_where_the_taller_one_is_shortest() {
        let tree = trees(&[1, 1, 1, 6]);
        let two = laid_out(&tree, &[], options(160, Density::Cards));
        assert_eq!(columns(&two), [1, 1, 1, 81]);
    }

    #[test]
    fn kept_columns_stay_though_others_would_be_shorter_and_new_trees_follow_the_one_above() {
        let before = laid_out(&trees(&[1, 1, 1, 6]), &[], options(160, Density::Cards));
        let kept = Options {
            split: Split::Keep(&before),
            ..options(160, Density::Cards)
        };
        let after = laid_out(&trees(&[9, 9, 1, 1, 1]), &[], kept);
        assert_eq!(columns(&after), [1, 1, 1, 81, 81]);
    }

    #[test]
    fn a_tree_is_as_tall_as_its_box_or_its_agents() {
        let heights =
            |agents: usize, density| laid_out(&trees(&[agents]), &[], options(80, density)).height;
        assert_eq!(heights(0, Density::Rows), 4);
        assert_eq!(heights(2, Density::Rows), 4);
        assert_eq!(heights(9, Density::Rows), 9);
        assert_eq!(heights(1, Density::Cards), 4);
        assert_eq!(heights(3, Density::Cards), 9);
    }

    #[test]
    fn a_folded_tree_is_one_line_and_two_of_them_touch() {
        let tree = trees(&[2, 2, 2]);
        let layout = laid_out(&tree, &["o1", "o2"], options(80, Density::Cards));
        assert_eq!(tops(&layout), [(1, 0), (1, 1), (1, 3)]);
        assert_eq!(layout.places[0].hidden, 2);
        assert_eq!((layout.places[0].width, layout.places[0].height), (78, 1));
    }

    #[test]
    fn under_80_columns_the_box_is_one_line_above_its_agents() {
        let tree = trees(&[2]);
        let layout = laid_out(&tree, &[], options(60, Density::Cards));
        let places: Vec<_> = layout
            .places
            .iter()
            .map(|place| (place.x, place.y, place.width, place.height))
            .collect();
        assert_eq!(places, [(1, 0, 58, 1), (6, 1, 53, 3), (6, 4, 53, 3)]);
    }

    #[test]
    fn ended_agents_stay_one_line_each_among_cards() {
        let mut tree = trees(&[1]);
        let history = RunHistory {
            ended: vec![ended_run("old", Some(("o1", "o1")), 5)],
            ..RunHistory::default()
        };
        tree.add_ended(&history, &[window("o1", "o1", "%1", true)], 10);
        let layout = laid_out(&tree, &[], options(80, Density::Cards));
        let heights: Vec<u16> = layout.places.iter().map(|place| place.height).collect();
        assert_eq!(heights, [4, 1, 3]);
    }

    #[test]
    fn a_cell_finds_the_place_drawn_on_it() {
        let layout = laid_out(&trees(&[2]), &[], options(80, Density::Cards));
        let at = |x, y| layout.at(x, y).map(|place| place.id.clone());
        assert_eq!(at(1, 3), Some(root("o1")));
        assert_eq!(at(25, 0), Some(NodeId::Agent("%100".to_string())));
        assert_eq!(at(78, 5), Some(NodeId::Agent("%101".to_string())));
        assert_eq!(at(22, 2), None);
    }
}
