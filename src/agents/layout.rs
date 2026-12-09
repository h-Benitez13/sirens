//! Deterministic layout of the agent map on a character grid.
//!
//! Sessions are bordered boxes packed left to right and wrapped to the canvas width.
//! Inside a session, agents sit in levels: in-session roots on level 0, their children
//! on level 1, and so on. Running subagents are child nodes one level below their agent.
//! A level wraps into rows of `PER_ROW`, so a session with many agents grows downward
//! and never hides one. Order depends only on window ids, never on the order of the
//! `list-agents` output, so positions do not move when rows reorder.

use super::model::{Agent, Key, State};
use std::collections::{HashMap, HashSet};

pub const NODE_W: u16 = 24;
pub const H_LEAF: u16 = 3;
pub const H_PARENT: u16 = 5;
const GAP_X: u16 = 2;
/// Blank rows between two node rows. Edges use them as lanes.
const GAP_Y: u16 = 2;
const PAD: u16 = 2;
/// How far a parent's children are indented. The spine runs in the gap this leaves.
const INDENT: u16 = 4;
const PER_ROW: usize = 3;
const BOX_GAP: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Node {
    /// What identifies this node across a refresh: its pane, plus the subagent id if it is one.
    pub fn id(&self) -> (Key, Option<String>) {
        (self.key.clone(), self.sub.clone())
    }
}

impl Rect {
    pub fn contains(&self, x: u16, y: u16) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn cx(&self) -> u16 {
        self.x + self.w / 2
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Agent,
    /// A running subagent. It has no pane of its own: jumping goes to `agent`.
    Subagent,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: Kind,
    /// The pane this node belongs to (for a subagent, its agent's pane).
    pub key: Key,
    /// Set on a subagent node: which of the agent's subagents it is.
    pub sub: Option<String>,
    pub rect: Rect,
    pub title: String,
    pub state: State,
    /// Lines under the title. Three lines on a tall card, one on a short one.
    pub lines: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SessionBox {
    pub name: String,
    pub rect: Rect,
}

#[derive(Debug, Clone)]
pub struct Edge {
    /// Indexes into `Layout::nodes`.
    pub from: usize,
    pub to: usize,
    /// Corner points of the elbow route. The last point is where the arrow goes.
    pub pts: Vec<(u16, u16)>,
}

#[derive(Debug, Default)]
pub struct Layout {
    pub width: u16,
    pub height: u16,
    pub sessions: Vec<SessionBox>,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

/// A card and everything drawn under it, before positions are known.
struct Item {
    kind: Kind,
    key: Key,
    sub: Option<String>,
    title: String,
    state: State,
    lines: Vec<String>,
    h: u16,
    children: Vec<Item>,
}

impl Item {
    fn is_leaf(&self) -> bool {
        self.children.is_empty()
    }
}

struct Local {
    name: String,
    w: u16,
    h: u16,
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

/// The title room a session box reserves on its top border. The renderer draws a richer title
/// (name, agent count, needs-you alert) and drops parts of it to fit this room, so changing the
/// drawn title never moves the layout.
pub fn session_title(name: &str) -> String {
    format!(" session · {name} ")
}

/// The order in which agents and sessions were first seen. A lower rank is placed first, so a
/// new agent goes after the ones already on screen instead of shifting them. Anything without a
/// rank ties, and ties fall back to window id and session name, which is slice 1's order.
#[derive(Default, Clone, Debug)]
pub struct Ranks {
    pub agents: HashMap<Key, usize>,
    pub sessions: HashMap<String, usize>,
}

impl Ranks {
    fn agent(&self, k: &Key) -> usize {
        self.agents.get(k).copied().unwrap_or(0)
    }

    fn session(&self, s: &str) -> usize {
        self.sessions.get(s).copied().unwrap_or(0)
    }
}

#[cfg(test)]
pub fn layout(agents: &[Agent], cols: u16) -> Layout {
    layout_ranked(agents, cols, &Ranks::default())
}

pub fn layout_ranked(agents: &[Agent], cols: u16, ranks: &Ranks) -> Layout {
    let mut by_session: HashMap<&str, Vec<&Agent>> = HashMap::new();
    for a in agents {
        by_session.entry(a.key.session.as_str()).or_default().push(a);
    }
    let mut names: Vec<&str> = by_session.keys().copied().collect();
    names.sort_by_key(|n| (ranks.session(n), *n));

    let child_count = |k: &Key| agents.iter().filter(|a| a.parent.as_ref() == Some(k)).count();
    let by_key: HashMap<&Key, &Agent> = agents.iter().map(|a| (&a.key, a)).collect();

    let locals: Vec<Local> = names
        .iter()
        .map(|n| session_local(n, &by_session[n], &child_count, &by_key, ranks))
        .collect();

    // Pack the session boxes into rows.
    let mut out = Layout::default();
    let (mut x, mut y, mut row_h) = (0u16, 0u16, 0u16);
    for l in locals {
        if x > 0 && x + l.w > cols {
            x = 0;
            y += row_h + BOX_GAP;
            row_h = 0;
        }
        let base = out.nodes.len();
        out.sessions.push(SessionBox { name: l.name, rect: Rect { x, y, w: l.w, h: l.h } });
        for mut n in l.nodes {
            n.rect.x += x;
            n.rect.y += y;
            out.nodes.push(n);
        }
        for mut e in l.edges {
            e.from += base;
            e.to += base;
            for p in &mut e.pts {
                p.0 += x;
                p.1 += y;
            }
            out.edges.push(e);
        }
        out.width = out.width.max(x + l.w);
        row_h = row_h.max(l.h);
        x += l.w + BOX_GAP;
    }
    out.height = y + row_h;
    out
}

fn session_local(
    name: &str,
    agents: &[&Agent],
    child_count: &dyn Fn(&Key) -> usize,
    by_key: &HashMap<&Key, &Agent>,
    ranks: &Ranks,
) -> Local {
    // First-seen rank, then window id, so the result does not depend on the list order.
    let mut agents: Vec<&Agent> = agents.to_vec();
    agents.sort_by(|a, b| (ranks.agent(&a.key), &a.key.window).cmp(&(ranks.agent(&b.key), &b.key.window)));
    let in_session: HashMap<&Key, &Agent> = agents.iter().map(|a| (&a.key, *a)).collect();

    let mut seen: HashSet<&Key> = HashSet::new();
    let mut roots: Vec<Item> = Vec::new();
    for a in agents.iter().filter(|a| !a.parent.as_ref().is_some_and(|p| in_session.contains_key(p))) {
        roots.push(build(a, &agents, &mut seen, child_count, by_key));
    }
    // A parent cycle leaves agents with no root above them. Show them as roots rather than drop them.
    for a in &agents {
        if !seen.contains(&a.key) {
            roots.push(build(a, &agents, &mut seen, child_count, by_key));
        }
    }

    let mut p = Placer::default();
    let mut y = 2; // title row, then one blank row
    let mut i = 0;
    while i < roots.len() {
        if roots[i].is_leaf() {
            let end = (i..roots.len()).take_while(|&j| roots[j].is_leaf()).count() + i;
            for chunk in roots[i..end].chunks(PER_ROW) {
                y = p.row(chunk, PAD, y, None) + GAP_Y;
            }
            i = end;
        } else {
            y = p.block(&roots[i], PAD, y).1 + GAP_Y;
            i += 1;
        }
    }
    let right = p.nodes.iter().map(|n| n.rect.x + n.rect.w).max().unwrap_or(PAD + NODE_W);
    // `y` is one gap past the last card: leave one blank row, then the border.
    // The box must be wide enough for its own title, plus a dash and a corner on each side.
    let w = (right + PAD).max(session_title(name).chars().count() as u16 + 4);
    Local { name: name.to_string(), w, h: y - GAP_Y + 2, nodes: p.nodes, edges: p.edges }
}

fn build<'a>(
    a: &'a Agent,
    all: &[&'a Agent],
    seen: &mut HashSet<&'a Key>,
    child_count: &dyn Fn(&Key) -> usize,
    by_key: &HashMap<&Key, &Agent>,
) -> Item {
    seen.insert(&a.key);
    let mut children: Vec<Item> = Vec::new();
    let kin: Vec<&&Agent> = all.iter().filter(|c| c.parent.as_ref() == Some(&a.key)).collect();
    for c in kin {
        if !seen.contains(&c.key) {
            children.push(build(c, all, seen, child_count, by_key));
        }
    }
    for s in a.running_subagents() {
        children.push(Item {
            kind: Kind::Subagent,
            key: a.key.clone(),
            sub: Some(s.id.clone()),
            title: if s.kind.is_empty() { "subagent".into() } else { s.kind.clone() },
            state: State::Working,
            lines: vec![if s.description.is_empty() { "running".into() } else { s.description.clone() }],
            h: H_LEAF,
            children: Vec::new(),
        });
    }

    let kids = child_count(&a.key);
    let subs = a.running_subagents().count();
    let done = a.finished_subagents();
    let tall = kids > 0 || subs > 0 || done > 0;
    let mut lines = vec![a.state.label().to_string()];
    // A parent in another session has no edge in this slice: say where it is instead.
    if let Some(p) = &a.parent
        && p.session != a.key.session
    {
        let who = by_key.get(p).map(|x| x.name.as_str()).unwrap_or(p.short());
        lines[0] = format!("◂ {} ({})", who, p.session);
    }
    if tall {
        lines.push(if kids > 0 { format!("▸ {kids} children") } else { String::new() });
        lines.push(if subs + done > 0 { format!("{subs} sub · +{done} done") } else { String::new() });
    }
    Item {
        kind: Kind::Agent,
        key: a.key.clone(),
        sub: None,
        title: a.name.clone(),
        state: a.state.clone(),
        lines,
        h: if tall { H_PARENT } else { H_LEAF },
        children,
    }
}

#[derive(Default)]
struct Placer {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
}

impl Placer {
    fn push(&mut self, it: &Item, x: u16, y: u16) -> usize {
        self.nodes.push(Node {
            kind: it.kind.clone(),
            key: it.key.clone(),
            sub: it.sub.clone(),
            rect: Rect { x, y, w: NODE_W, h: it.h },
            title: it.title.clone(),
            state: it.state.clone(),
            lines: it.lines.clone(),
        });
        self.nodes.len() - 1
    }

    /// Place a row of leaf cards at `y`. Returns the row's bottom (exclusive).
    /// With a parent, each card gets an edge down its spine and along the lane above the row.
    fn row(&mut self, items: &[Item], x: u16, y: u16, parent: Option<usize>) -> u16 {
        let mut bottom = y;
        for (i, it) in items.iter().enumerate() {
            let at = self.push(it, x + i as u16 * (NODE_W + GAP_X), y);
            bottom = bottom.max(y + it.h);
            if let Some(p) = parent {
                self.edge(p, at);
            }
        }
        bottom
    }

    /// Place a card and its children under it. Returns (node index, bottom exclusive).
    fn block(&mut self, it: &Item, x: u16, y: u16) -> (usize, u16) {
        let me = self.push(it, x, y);
        let mut cy = y + it.h;
        let x0 = x + INDENT;
        let mut i = 0;
        while i < it.children.len() {
            let row_y = cy + GAP_Y;
            if it.children[i].is_leaf() {
                let end = (i..it.children.len()).take_while(|&j| it.children[j].is_leaf()).count() + i;
                let end = end.min(i + PER_ROW);
                cy = self.row(&it.children[i..end], x0, row_y, Some(me));
                i = end;
            } else {
                let (at, bottom) = self.block(&it.children[i], x0, row_y);
                self.edge(me, at);
                cy = bottom;
                i += 1;
            }
        }
        (me, cy)
    }

    /// Elbow from the parent's spine to the child's top, through the lane above the child's row.
    fn edge(&mut self, from: usize, to: usize) {
        let (p, c) = (self.nodes[from].rect, self.nodes[to].rect);
        let spine = p.x + 2;
        let lane = c.y - GAP_Y;
        let pts = vec![(spine, p.y + p.h), (spine, lane), (c.cx(), lane), (c.cx(), c.y - 1)];
        self.edges.push(Edge { from, to, pts });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::model::parse;

    const FIXTURE: &str = include_str!("../../tests/agents_fixture.json");
    const GOLDEN: &str = include_str!("../../tests/golden/agents_layout.txt");

    /// Plain ASCII dump of a layout, for the golden file. Not the real renderer.
    fn dump(l: &Layout) -> String {
        let mut g = vec![vec![' '; l.width as usize]; l.height as usize];
        let mut put = |x: u16, y: u16, c: char| {
            if let Some(cell) = g.get_mut(y as usize).and_then(|r| r.get_mut(x as usize)) {
                *cell = c;
            }
        };
        for s in &l.sessions {
            rect(&mut put, s.rect, '.');
            text(&mut put, s.rect.x + 2, s.rect.y, &format!(" {} ", s.name));
        }
        for e in &l.edges {
            for w in e.pts.windows(2) {
                let ((x1, y1), (x2, y2)) = (w[0], w[1]);
                for x in x1.min(x2)..=x1.max(x2) {
                    for y in y1.min(y2)..=y1.max(y2) {
                        put(x, y, if x1 == x2 { '|' } else { '-' });
                    }
                }
            }
            let (x, y) = *e.pts.last().unwrap();
            put(x, y, 'v');
        }
        for n in &l.nodes {
            rect(&mut put, n.rect, '#');
            let t: String = n.title.chars().take(n.rect.w as usize - 4).collect();
            text(&mut put, n.rect.x + 1, n.rect.y, &format!(" {t} "));
            for (i, line) in n.lines.iter().enumerate() {
                let t: String = line.chars().take(n.rect.w as usize - 4).collect();
                text(&mut put, n.rect.x + 2, n.rect.y + 1 + i as u16, &t);
            }
        }
        g.iter().map(|r| r.iter().collect::<String>().trim_end().to_string()).collect::<Vec<_>>().join("\n") + "\n"
    }

    fn rect(put: &mut impl FnMut(u16, u16, char), r: Rect, c: char) {
        for x in r.x..r.x + r.w {
            put(x, r.y, c);
            put(x, r.y + r.h - 1, c);
        }
        for y in r.y..r.y + r.h {
            put(r.x, y, c);
            put(r.x + r.w - 1, y, c);
        }
    }

    fn text(put: &mut impl FnMut(u16, u16, char), x: u16, y: u16, s: &str) {
        for (i, c) in s.chars().enumerate() {
            put(x + i as u16, y, c);
        }
    }

    fn laid_out(cols: u16) -> Layout {
        layout(&parse(FIXTURE).unwrap(), cols)
    }

    #[test]
    fn a_long_session_name_widens_its_box_to_fit_the_title() {
        let json = r#"{"agents":[{"session":"a-very-long-session-name-indeed","window_id":"w1","name":"x","state":"idle"}]}"#;
        let l = layout(&parse(json).unwrap(), 118);
        let need = session_title("a-very-long-session-name-indeed").chars().count() as u16 + 4;
        assert!(l.sessions[0].rect.w >= need);
    }

    #[test]
    fn every_agent_is_a_node() {
        let l = laid_out(118);
        let agents = l.nodes.iter().filter(|n| n.kind == Kind::Agent).count();
        assert_eq!(agents, 17);
    }

    #[test]
    fn running_subagents_are_child_nodes() {
        let l = laid_out(118);
        // 1 running in alpha's scratch agent, 2 running in gamma.
        assert_eq!(l.nodes.iter().filter(|n| n.kind == Kind::Subagent).count(), 3);
    }

    #[test]
    fn no_two_nodes_overlap() {
        let l = laid_out(118);
        for (i, a) in l.nodes.iter().enumerate() {
            for b in &l.nodes[i + 1..] {
                let (r, s) = (a.rect, b.rect);
                let apart = r.x + r.w <= s.x || s.x + s.w <= r.x || r.y + r.h <= s.y || s.y + s.h <= r.y;
                assert!(apart, "{} overlaps {}", a.title, b.title);
            }
        }
    }

    #[test]
    fn every_node_sits_inside_its_session_box() {
        let l = laid_out(118);
        for n in &l.nodes {
            let s = l.sessions.iter().find(|s| s.name == n.key.session).unwrap();
            let r = n.rect;
            assert!(r.x > s.rect.x && r.x + r.w < s.rect.x + s.rect.w, "{} outside x", n.title);
            assert!(r.y > s.rect.y && r.y + r.h < s.rect.y + s.rect.h, "{} outside y", n.title);
        }
    }

    #[test]
    fn same_session_parents_get_one_edge_and_roots_get_none() {
        let agents = parse(FIXTURE).unwrap();
        let l = layout(&agents, 118);
        let expected = agents
            .iter()
            .filter(|a| a.parent.as_ref().is_some_and(|p| p.session == a.key.session))
            .count()
            + 3; // the running subagents
        assert_eq!(l.edges.len(), expected);
        for e in &l.edges {
            assert_eq!(l.nodes[e.from].key.session, l.nodes[e.to].key.session);
        }
    }

    #[test]
    fn a_new_agent_never_moves_the_cards_already_on_screen() {
        let agents = parse(FIXTURE).unwrap();
        // The app has seen every agent so far, in the fixture's window-id order.
        let mut ranks = Ranks::default();
        let mut sorted: Vec<_> = agents.iter().map(|a| a.key.clone()).collect();
        sorted.sort();
        for (i, k) in sorted.iter().enumerate() {
            ranks.agents.insert(k.clone(), i);
        }
        for (i, s) in ["alpha", "beta", "delta", "epsilon", "gamma", "zeta"].iter().enumerate() {
            ranks.sessions.insert(s.to_string(), i);
        }
        let before = layout_ranked(&agents, 118, &ranks);

        // A new agent whose window id sorts FIRST (it would shift everything under slice 1's order).
        let mut more = agents.clone();
        let mut fresh = agents[1].clone();
        fresh.key = Key { session: "alpha".into(), window: "00000000-0000-4000-8000-000000000000".into() };
        fresh.name = "Brand new".into();
        fresh.parent = Some(agents[0].key.clone());
        fresh.subagents.clear();
        more.push(fresh.clone());
        ranks.agents.insert(fresh.key.clone(), 1000);
        let after = layout_ranked(&more, 118, &ranks);

        // Position inside the card's own session box. A session that grows pushes the boxes below
        // it down, but no card moves within its own box unless it sits below the new card.
        let local = |l: &Layout, n: &Node| {
            let b = l.sessions.iter().find(|s| s.name == n.key.session).unwrap().rect;
            (n.rect.x - b.x, n.rect.y - b.y)
        };
        let new_y = {
            let n = after.nodes.iter().find(|n| n.title == "Brand new").unwrap();
            local(&after, n).1
        };
        for n in &before.nodes {
            let moved = after.nodes.iter().find(|m| m.id() == n.id()).unwrap();
            let (was, now) = (local(&before, n), local(&after, moved));
            if n.key.session != "alpha" || was.1 < new_y {
                assert_eq!(was, now, "{} moved inside its session", n.title);
            }
        }
        // The order of the cards that were already there is unchanged.
        let order = |l: &Layout| {
            let mut v: Vec<_> = l
                .nodes
                .iter()
                .filter(|n| n.title != "Brand new")
                .map(|n| (n.key.session.clone(), local(l, n).1, local(l, n).0, n.title.clone()))
                .collect();
            v.sort();
            v.into_iter().map(|t| t.3).collect::<Vec<_>>()
        };
        assert_eq!(order(&before), order(&after));
    }

    #[test]
    fn without_ranks_the_order_is_slice_ones_window_id_order() {
        let agents = parse(FIXTURE).unwrap();
        assert_eq!(dump(&layout(&agents, 118)), dump(&layout_ranked(&agents, 118, &Ranks::default())));
    }

    #[test]
    fn layout_does_not_depend_on_list_order() {
        let mut agents = parse(FIXTURE).unwrap();
        let a = dump(&layout(&agents, 118));
        agents.reverse();
        assert_eq!(dump(&layout(&agents, 118)), a);
    }

    #[test]
    fn narrow_canvas_wraps_session_boxes_instead_of_overflowing() {
        let wide = laid_out(300);
        let narrow = laid_out(90);
        assert!(narrow.width <= 90.max(wide.sessions.iter().map(|s| s.rect.w).max().unwrap()));
        assert!(narrow.height > wide.height);
    }

    #[test]
    fn golden_layout_at_118_columns() {
        let got = dump(&laid_out(118));
        if std::env::var("UPDATE_GOLDEN").is_ok() {
            std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/agents_layout.txt"), &got).unwrap();
            return;
        }
        assert_eq!(got, GOLDEN, "layout changed; review the diff, then rerun with UPDATE_GOLDEN=1");
    }
}
