//! Routes lines across the map without crossing a card.
//!
//! A* on the character grid. A line turns at a cost, may cross a session's border cheaply, and
//! pays extra to share a cell with another line, so two lines between the same cards lie side
//! by side. Ties are broken by position, so the same map always gives the same route.

use super::layout::{Layout, Rect};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

const TURN: u32 = 3;
const BORDER: u32 = 2;
const SHARED: u32 = 4;
/// No direction yet: the first cell of a route.
const NONE: usize = 4;
/// (f, g, y, x, direction): the order the search takes cells in.
type Open = (u32, u32, i32, i32, usize);
const DIRS: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];

/// A routed line: its cells from sender to recipient, and the arrow that ends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    pub cells: Vec<(u16, u16)>,
    /// `▼ ▲ ▶ ◀`: pointing into the recipient card.
    pub arrow: char,
}

/// What a line may and may not cross.
pub struct Grid {
    w: i32,
    h: i32,
    /// Cards and session title rows: never entered.
    solid: Vec<bool>,
    /// Session borders: allowed, at a small cost.
    border: Vec<bool>,
}

impl Grid {
    pub fn open(w: u16, h: u16) -> Grid {
        let n = w as usize * h as usize;
        Grid { w: w as i32, h: h as i32, solid: vec![false; n], border: vec![false; n] }
    }

    pub fn from_layout(l: &Layout) -> Grid {
        let mut g = Grid::open(l.width + 1, l.height + 1);
        for n in &l.nodes {
            g.block(n.rect);
        }
        for s in &l.sessions {
            let r = s.rect;
            for x in r.x..r.x + r.w {
                g.set(x as i32, r.y as i32, true, false); // the title row
            }
            g.outline(r);
        }
        g
    }

    pub fn block(&mut self, r: Rect) {
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                self.set(x as i32, y as i32, true, false);
            }
        }
    }

    fn outline(&mut self, r: Rect) {
        for x in r.x..r.x + r.w {
            self.border_at(x as i32, r.y as i32);
            self.border_at(x as i32, (r.y + r.h - 1) as i32);
        }
        for y in r.y..r.y + r.h {
            self.border_at(r.x as i32, y as i32);
            self.border_at((r.x + r.w - 1) as i32, y as i32);
        }
    }

    fn idx(&self, x: i32, y: i32) -> Option<usize> {
        (x >= 0 && y >= 0 && x < self.w && y < self.h).then(|| (y * self.w + x) as usize)
    }

    fn set(&mut self, x: i32, y: i32, solid: bool, border: bool) {
        if let Some(i) = self.idx(x, y) {
            self.solid[i] |= solid;
            self.border[i] |= border;
        }
    }

    fn border_at(&mut self, x: i32, y: i32) {
        self.set(x, y, false, true);
    }

    fn free(&self, x: i32, y: i32) -> bool {
        self.idx(x, y).is_some_and(|i| !self.solid[i])
    }

    fn is_border(&self, x: i32, y: i32) -> bool {
        self.idx(x, y).is_some_and(|i| self.border[i])
    }
}

/// The four cells touching a card, one per side, at the middle of the side.
fn ports(r: Rect) -> [(i32, i32); 4] {
    let (x, y, w, h) = (r.x as i32, r.y as i32, r.w as i32, r.h as i32);
    [(x + w / 2, y - 1), (x + w / 2, y + h), (x - 1, y + h / 2), (x + w, y + h / 2)]
}

fn arrow_into(end: (i32, i32), to: Rect) -> char {
    let (x, y, w, h) = (to.x as i32, to.y as i32, to.w as i32, to.h as i32);
    if end.1 < y {
        '▼'
    } else if end.1 >= y + h {
        '▲'
    } else if end.0 < x {
        '▶'
    } else {
        debug_assert!(end.0 >= x + w);
        '◀'
    }
}

/// The cheapest route from a card to another, or `None` if walls shut it in. `used` holds the
/// cells other lines already take.
pub fn route(grid: &Grid, from: Rect, to: Rect, used: &HashSet<(u16, u16)>) -> Option<Path> {
    let goals: Vec<(i32, i32)> = ports(to).into_iter().filter(|&(x, y)| grid.free(x, y)).collect();
    if goals.is_empty() {
        return None;
    }
    let h = |x: i32, y: i32| goals.iter().map(|&(gx, gy)| (gx - x).abs() + (gy - y).abs()).min().unwrap_or(0) as u32;
    let key = |x: i32, y: i32, d: usize| ((y * grid.w + x) as usize) * 5 + d;

    let mut best: HashMap<usize, u32> = HashMap::new();
    let mut parent: HashMap<usize, usize> = HashMap::new();
    // Ordered by f, then g, then position, so ties always break the same way.
    let mut open: BinaryHeap<Reverse<Open>> = BinaryHeap::new();

    for (x, y) in ports(from) {
        if grid.free(x, y) {
            best.insert(key(x, y, NONE), 0);
            open.push(Reverse((h(x, y), 0, y, x, NONE)));
        }
    }
    while let Some(Reverse((_, g, y, x, d))) = open.pop() {
        if best.get(&key(x, y, d)).is_some_and(|&b| b < g) {
            continue;
        }
        if goals.contains(&(x, y)) {
            let mut cells = Vec::new();
            let mut k = key(x, y, d);
            loop {
                let cell = k / 5;
                cells.push(((cell as i32 % grid.w) as u16, (cell as i32 / grid.w) as u16));
                match parent.get(&k) {
                    Some(&p) => k = p,
                    None => break,
                }
            }
            cells.reverse();
            return Some(Path { cells, arrow: arrow_into((x, y), to) });
        }
        for (nd, (dx, dy)) in DIRS.iter().enumerate() {
            let (nx, ny) = (x + dx, y + dy);
            if !grid.free(nx, ny) {
                continue;
            }
            let mut cost = 1;
            if d != NONE && d != nd {
                cost += TURN;
            }
            if grid.is_border(nx, ny) {
                cost += BORDER;
            }
            if used.contains(&(nx as u16, ny as u16)) {
                cost += SHARED;
            }
            let ng = g + cost;
            let nk = key(nx, ny, nd);
            if best.get(&nk).is_some_and(|&b| b <= ng) {
                continue;
            }
            best.insert(nk, ng);
            parent.insert(nk, key(x, y, d));
            open.push(Reverse((ng + h(nx, ny), ng, ny, nx, nd)));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{layout::layout, model::parse};

    const FIXTURE: &str = include_str!("../../tests/agents_fixture.json");

    fn r(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect { x, y, w, h }
    }

    fn inside(rect: Rect, c: (u16, u16)) -> bool {
        rect.contains(c.0, c.1)
    }

    #[test]
    fn no_route_between_any_two_cards_enters_a_card() {
        let l = layout(&parse(FIXTURE).unwrap(), 118);
        let g = Grid::from_layout(&l);
        let none = HashSet::new();
        let mut routed = 0;
        for (a, from) in l.nodes.iter().enumerate() {
            for (b, to) in l.nodes.iter().enumerate() {
                if a == b {
                    continue;
                }
                let p = route(&g, from.rect, to.rect, &none).unwrap_or_else(|| panic!("no route {} -> {}", from.title, to.title));
                routed += 1;
                for c in &p.cells {
                    assert!(l.nodes.iter().all(|n| !inside(n.rect, *c)), "{} -> {} enters a card at {c:?}", from.title, to.title);
                }
            }
        }
        assert!(routed > 200, "{routed}");
    }

    #[test]
    fn a_route_leaves_the_sender_and_ends_next_to_the_recipient_with_an_arrow_into_it() {
        let g = Grid::open(40, 20);
        let (a, b) = (r(2, 2, 10, 3), r(25, 12, 10, 3));
        let p = route(&g, a, b, &HashSet::new()).unwrap();
        let (first, last) = (p.cells[0], *p.cells.last().unwrap());
        let touches = |rect: Rect, c: (u16, u16)| {
            let (x, y) = (c.0 as i32, c.1 as i32);
            let (rx, ry, rw, rh) = (rect.x as i32, rect.y as i32, rect.w as i32, rect.h as i32);
            (x >= rx && x < rx + rw && (y == ry - 1 || y == ry + rh)) || (y >= ry && y < ry + rh && (x == rx - 1 || x == rx + rw))
        };
        assert!(touches(a, first) && touches(b, last), "{first:?} {last:?}");
        assert!(['▼', '▲', '▶', '◀'].contains(&p.arrow));
        // The arrow points at the card from the side the line arrives on.
        let want = match (last.1 < b.y, last.1 >= b.y + b.h, last.0 < b.x) {
            (true, _, _) => '▼',
            (_, true, _) => '▲',
            (_, _, true) => '▶',
            _ => '◀',
        };
        assert_eq!(p.arrow, want);
    }

    #[test]
    fn the_same_map_always_gives_the_same_route() {
        let l = layout(&parse(FIXTURE).unwrap(), 118);
        let g = Grid::from_layout(&l);
        let (a, b) = (l.nodes[0].rect, l.nodes[9].rect);
        let first = route(&g, a, b, &HashSet::new()).unwrap();
        for _ in 0..5 {
            assert_eq!(route(&g, a, b, &HashSet::new()).unwrap(), first);
        }
    }

    #[test]
    fn a_line_back_the_other_way_takes_its_own_lane() {
        let g = Grid::open(60, 30);
        let (a, b) = (r(3, 3, 12, 3), r(35, 18, 12, 3));
        let there = route(&g, a, b, &HashSet::new()).unwrap();
        let used: HashSet<_> = there.cells.iter().copied().collect();
        let back = route(&g, b, a, &used).unwrap();
        let shared = back.cells.iter().filter(|c| used.contains(c)).count();
        assert!(shared < back.cells.len() / 2, "{shared} of {} cells shared", back.cells.len());
        assert_ne!(there.cells.iter().rev().copied().collect::<Vec<_>>(), back.cells, "same lane both ways");
    }

    #[test]
    fn a_card_walled_in_has_no_route() {
        let mut g = Grid::open(40, 20);
        let (a, b) = (r(2, 2, 10, 3), r(25, 12, 10, 3));
        g.block(r(24, 11, 12, 1)); // wall above b
        g.block(r(24, 15, 12, 1)); // below
        g.block(r(24, 11, 1, 5)); // left
        g.block(r(35, 11, 1, 5)); // right
        assert_eq!(route(&g, a, b, &HashSet::new()), None);
    }

    #[test]
    fn crossing_a_session_border_is_allowed_when_it_is_the_short_way() {
        let mut g = Grid::open(50, 12);
        g.outline(r(20, 0, 12, 12));
        let p = route(&g, r(1, 4, 8, 3), r(40, 4, 8, 3), &HashSet::new()).unwrap();
        assert!(p.cells.iter().any(|&(x, _)| x == 20), "went through the border column");
    }

    #[test]
    fn a_route_never_uses_a_session_title_row() {
        let l = layout(&parse(FIXTURE).unwrap(), 118);
        let g = Grid::from_layout(&l);
        let p = route(&g, l.nodes[0].rect, l.nodes[l.nodes.len() - 1].rect, &HashSet::new()).unwrap();
        for s in &l.sessions {
            assert!(p.cells.iter().all(|c| !(c.1 == s.rect.y && c.0 >= s.rect.x && c.0 < s.rect.x + s.rect.w)), "{:?}", s.name);
        }
    }
}
