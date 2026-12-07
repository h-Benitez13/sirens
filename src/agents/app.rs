//! State and decisions for the live map: what is selected, where a click lands, what a
//! jump runs. No terminal I/O here, so all of it is tested without a TTY.

use super::layout::{layout, Kind, Layout, Node};
use super::model::{Agent, Key, State};
use super::render::{button_at, CHROME};
use std::time::{Duration, Instant};

pub type NodeId = (Key, Option<String>);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Action {
    None,
    /// Focus the pane of the selected node.
    Jump(Key),
}

pub struct Status {
    pub text: String,
    /// `None` keeps it until replaced. Messages from actions expire.
    until: Option<Instant>,
}

pub struct App {
    pub agents: Vec<Agent>,
    pub sel: Option<NodeId>,
    pub scroll: u16,
    pub status: Option<Status>,
    /// Show where each click landed in the hint bar (`--debug-clicks`).
    pub debug_clicks: bool,
    /// The tuios session this process runs in, from `TUIOS_SESSION`. Decides whether a jump
    /// also has to switch the person's screen to another session.
    pub current_session: Option<String>,
}

impl App {
    pub fn new(agents: Vec<Agent>, debug_clicks: bool, current_session: Option<String>) -> App {
        App { agents, sel: None, scroll: 0, status: None, debug_clicks, current_session }
    }

    pub fn layout(&self, width: u16) -> Layout {
        layout(&self.agents, width)
    }

    pub fn say(&mut self, text: impl Into<String>, lasts: Option<Duration>) {
        // One line: tuios errors run to several, and the bar has room for one.
        let text = text.into().split_whitespace().collect::<Vec<_>>().join(" ");
        self.status = Some(Status { text, until: lasts.map(|d| Instant::now() + d) });
    }

    /// The message to show, dropping it once it has expired.
    pub fn message(&mut self) -> Option<&str> {
        if self.status.as_ref().is_some_and(|s| s.until.is_some_and(|u| Instant::now() >= u)) {
            self.status = None;
        }
        self.status.as_ref().map(|s| s.text.as_str())
    }

    /// Replace the agent list. The selection stays on the same node if it still exists.
    pub fn set_agents(&mut self, agents: Vec<Agent>, width: u16) {
        self.agents = agents;
        let l = self.layout(width);
        if self.index(&l).is_none() {
            self.sel = None;
        }
    }

    pub fn index(&self, l: &Layout) -> Option<usize> {
        let id = self.sel.as_ref()?;
        l.nodes.iter().position(|n| &n.id() == id)
    }

    fn select(&mut self, l: &Layout, i: usize) {
        self.sel = Some(l.nodes[i].id());
    }

    pub fn page(height: u16) -> u16 {
        height.saturating_sub(CHROME)
    }

    pub fn max_scroll(l: &Layout, height: u16) -> u16 {
        l.height.saturating_sub(Self::page(height))
    }

    /// Scroll just enough to show the selected node.
    pub fn follow(&mut self, l: &Layout, height: u16) {
        let Some(i) = self.index(l) else { return };
        let (r, page) = (l.nodes[i].rect, Self::page(height));
        if r.y < self.scroll {
            self.scroll = r.y;
        } else if r.y + r.h > self.scroll + page {
            self.scroll = r.y + r.h - page;
        }
        self.scroll = self.scroll.min(Self::max_scroll(l, height));
    }

    pub fn move_dir(&mut self, l: &Layout, d: Dir) {
        match self.index(l) {
            None if !l.nodes.is_empty() => self.select(l, 0),
            None => {}
            Some(from) => {
                if let Some(to) = nearest(l, from, d) {
                    self.select(l, to);
                }
            }
        }
    }

    pub fn tab(&mut self, l: &Layout, back: bool) {
        let n = l.nodes.len();
        if n == 0 {
            return;
        }
        let to = match (self.index(l), back) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        self.select(l, to);
    }

    /// Select the next agent that needs input, wrapping around.
    pub fn next_needs(&mut self, l: &Layout) {
        let n = l.nodes.len();
        let start = self.index(l).map_or(0, |i| i + 1);
        let hit = (0..n)
            .map(|k| (start + k) % n.max(1))
            .find(|&i| l.nodes[i].kind == Kind::Agent && l.nodes[i].state == State::NeedsInput);
        match hit {
            Some(i) => self.select(l, i),
            None => self.say("nothing needs you", Some(Duration::from_secs(3))),
        }
    }

    /// Where on the map a screen cell falls, as layout coordinates. `None` outside the map.
    fn to_layout(&self, col: u16, row: u16, height: u16) -> Option<(u16, u16)> {
        let ry = row.checked_sub(1)?;
        (ry < Self::page(height)).then_some((col, ry + self.scroll))
    }

    /// A left click at a screen cell. First click selects; a click on the selected node, or
    /// on the jump button, asks for a jump.
    pub fn click(&mut self, l: &Layout, col: u16, row: u16, size: (u16, u16)) -> Action {
        let (w, h) = size;
        let (bx, by, bw) = button_at(w, h);
        if self.sel.is_some() && row == by && col >= bx && col < bx + bw {
            return self.jump(l);
        }
        let hit = self
            .to_layout(col, row, h)
            .and_then(|(x, y)| l.nodes.iter().position(|n| n.rect.contains(x, y)));
        if self.debug_clicks {
            let at = self.to_layout(col, row, h);
            let what = hit.map_or("nothing".to_string(), |i| l.nodes[i].title.clone());
            self.say(format!("click col {col} row {row} → layout {at:?} → {what}"), None);
        }
        match hit {
            Some(i) if self.index(l) == Some(i) => self.jump(l),
            Some(i) => {
                self.select(l, i);
                self.follow(l, h);
                Action::None
            }
            None => Action::None,
        }
    }

    /// Enter: jump to the selected node's pane.
    pub fn jump(&self, l: &Layout) -> Action {
        match self.index(l) {
            Some(i) => Action::Jump(l.nodes[i].key.clone()),
            None => Action::None,
        }
    }

    /// The two lines of the detail panel for the selected node.
    pub fn detail(&self, l: &Layout) -> Option<(String, String)> {
        let n = &l.nodes[self.index(l)?];
        let agent = self.agents.iter().find(|a| a.key == n.key)?;
        Some(match n.kind {
            Kind::Subagent => {
                let sub = agent.subagents.iter().find(|s| Some(&s.id) == n.sub.as_ref());
                (
                    format!("{} {}   subagent", super::render::glyph(&n.state), n.title),
                    format!(
                        "{} · subagent of {} · {}",
                        n.key.session,
                        agent.name,
                        sub.map_or("", |s| s.description.as_str())
                    ),
                )
            }
            Kind::Agent => {
                let parent = agent
                    .parent
                    .as_ref()
                    .map(|p| self.agents.iter().find(|a| &a.key == p).map_or(p.short().to_string(), |a| a.name.clone()))
                    .unwrap_or_else(|| "none".into());
                let kids = self.agents.iter().filter(|a| a.parent.as_ref() == Some(&agent.key)).count();
                let subs = agent.running_subagents().count();
                (
                    format!("{} {}   {}", super::render::glyph(&n.state), n.title, n.state.label()),
                    format!(
                        "{} · {} · parent {} · {} children · {} sub +{} done",
                        n.key.session,
                        n.key.short(),
                        parent,
                        kids,
                        subs,
                        agent.finished_subagents()
                    ),
                )
            }
        })
    }
}

/// The nearest node in a direction. A row of text is about twice as tall as a column is wide,
/// so vertical distance counts double, and sideways drift counts against a candidate.
pub fn nearest(l: &Layout, from: usize, d: Dir) -> Option<usize> {
    let c = |n: &Node| (n.rect.x as i32 + n.rect.w as i32 / 2, (n.rect.y as i32 + n.rect.h as i32 / 2) * 2);
    let (fx, fy) = c(&l.nodes[from]);
    l.nodes
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != from)
        .filter_map(|(i, n)| {
            let (x, y) = c(n);
            let (along, across) = match d {
                Dir::Down => (y - fy, x - fx),
                Dir::Up => (fy - y, x - fx),
                Dir::Right => (x - fx, y - fy),
                Dir::Left => (fx - x, y - fy),
            };
            (along > 0).then_some((along + 2 * across.abs(), i))
        })
        .min()
        .map(|(_, i)| i)
}

/// The tuios calls that take the person to a pane, in order. Focusing works from anywhere. The
/// screen only follows if the pane is in another session than the one this process runs in,
/// and only when that session is known.
pub fn jump_commands(current: Option<&str>, key: &Key) -> Vec<Vec<String>> {
    let mut cmds = vec![vec!["focus-window".into(), "--session".into(), key.session.clone(), key.window.clone()]];
    if current.is_some_and(|c| c != key.session) {
        cmds.push(vec!["switch-session".into(), key.session.clone()]);
    }
    cmds
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::model::parse;

    const FIXTURE: &str = include_str!("../../tests/agents_fixture.json");

    fn app() -> (App, Layout) {
        let a = App::new(parse(FIXTURE).unwrap(), false, Some("alpha".into()));
        let l = a.layout(118);
        (a, l)
    }

    fn at(l: &Layout, title: &str) -> usize {
        l.nodes.iter().position(|n| n.title == title).unwrap_or_else(|| panic!("no node {title}"))
    }

    fn title(a: &App, l: &Layout) -> String {
        l.nodes[a.index(l).unwrap()].title.clone()
    }

    #[test]
    fn arrows_move_to_the_nearest_node_in_that_direction() {
        let (mut a, l) = app();
        a.select(&l, at(&l, "Orchestrator"));
        a.move_dir(&l, Dir::Down);
        assert_eq!(title(&a, &l), "Login redirect fix");
        a.move_dir(&l, Dir::Right);
        assert_eq!(title(&a, &l), "Billing page tests");
        a.move_dir(&l, Dir::Left);
        a.move_dir(&l, Dir::Up);
        assert_eq!(title(&a, &l), "Orchestrator");
    }

    #[test]
    fn an_arrow_with_nothing_beyond_keeps_the_selection() {
        let (mut a, l) = app();
        a.select(&l, at(&l, "Orchestrator"));
        a.move_dir(&l, Dir::Up);
        a.move_dir(&l, Dir::Left);
        assert_eq!(title(&a, &l), "Orchestrator");
    }

    #[test]
    fn first_arrow_with_nothing_selected_picks_the_first_node() {
        let (mut a, l) = app();
        a.move_dir(&l, Dir::Right);
        assert_eq!(a.index(&l), Some(0));
    }

    #[test]
    fn tab_walks_every_node_and_wraps() {
        let (mut a, l) = app();
        let mut seen = Vec::new();
        for _ in 0..l.nodes.len() {
            a.tab(&l, false);
            seen.push(a.index(&l).unwrap());
        }
        assert_eq!(seen, (0..l.nodes.len()).collect::<Vec<_>>());
        a.tab(&l, false);
        assert_eq!(a.index(&l), Some(0));
        a.tab(&l, true);
        assert_eq!(a.index(&l), Some(l.nodes.len() - 1));
    }

    #[test]
    fn n_cycles_through_agents_that_need_input() {
        let (mut a, l) = app();
        a.next_needs(&l);
        let first = title(&a, &l);
        a.next_needs(&l);
        let second = title(&a, &l);
        a.next_needs(&l);
        assert_eq!([first.as_str(), second.as_str()], ["Lint cleanup", "Needs a decision"]);
        assert_eq!(title(&a, &l), "Lint cleanup");
    }

    #[test]
    fn n_says_so_when_nothing_needs_you() {
        let (mut a, _) = app();
        let quiet: Vec<_> = parse(FIXTURE).unwrap().into_iter().filter(|x| x.state != State::NeedsInput).collect();
        a.set_agents(quiet, 118);
        let l = a.layout(118);
        a.next_needs(&l);
        assert_eq!(a.message(), Some("nothing needs you"));
        assert!(a.sel.is_none());
    }

    /// Screen cell of a node's top-left corner, given the scroll.
    fn cell(a: &App, l: &Layout, title_: &str) -> (u16, u16) {
        let r = l.nodes[at(l, title_)].rect;
        (r.x + 2, r.y + 1 - a.scroll + 1)
    }

    #[test]
    fn first_click_selects_second_click_jumps() {
        let (mut a, l) = app();
        let size = (118, l.height + CHROME);
        let (c, r) = cell(&a, &l, "Docs sweep");
        assert_eq!(a.click(&l, c, r, size), Action::None);
        assert_eq!(title(&a, &l), "Docs sweep");
        let want = l.nodes[at(&l, "Docs sweep")].key.clone();
        assert_eq!(a.click(&l, c, r, size), Action::Jump(want));
    }

    #[test]
    fn a_click_on_empty_map_changes_nothing() {
        let (mut a, l) = app();
        let size = (118, l.height + CHROME);
        a.select(&l, 0);
        assert_eq!(a.click(&l, 100, 5, size), Action::None);
        assert_eq!(a.index(&l), Some(0));
    }

    #[test]
    fn clicks_map_through_the_scroll_offset() {
        let (mut a, l) = app();
        let size = (118, 20);
        a.scroll = 30;
        let target = l.nodes.iter().position(|n| n.rect.y >= 32 && n.rect.y < 40).expect("a node in view");
        let r = l.nodes[target].rect;
        a.click(&l, r.x + 2, r.y + 1 - 30 + 1, size);
        assert_eq!(a.index(&l), Some(target));
    }

    #[test]
    fn a_click_on_the_top_bar_or_below_the_map_selects_nothing() {
        let (mut a, l) = app();
        let size = (118, 20);
        a.click(&l, 3, 0, size);
        a.click(&l, 3, 19, size);
        assert!(a.sel.is_none());
    }

    #[test]
    fn the_jump_button_jumps_only_with_a_selection() {
        let (mut a, l) = app();
        let size = (118, 20);
        let (bx, by, _) = button_at(size.0, size.1);
        assert_eq!(a.click(&l, bx + 1, by, size), Action::None);
        a.select(&l, 0);
        assert!(matches!(a.click(&l, bx + 1, by, size), Action::Jump(_)));
    }

    #[test]
    fn debug_clicks_reports_the_raw_and_layout_coordinates() {
        let (mut a, l) = app();
        a.debug_clicks = true;
        a.click(&l, 0, 1, (118, 20));
        assert!(a.message().unwrap().contains("click col 0 row 1 → layout Some((0, 0))"));
    }

    #[test]
    fn selection_follows_into_view() {
        let (mut a, l) = app();
        let h = 20;
        let i = l.nodes.iter().position(|n| n.lines.first().is_some_and(|t| t == "Source A")).unwrap();
        a.select(&l, i);
        a.follow(&l, h);
        let r = l.nodes[i].rect;
        assert!(r.y >= a.scroll && r.y + r.h <= a.scroll + App::page(h));
    }

    #[test]
    fn selection_survives_a_refresh_that_reorders_the_list() {
        let (mut a, l) = app();
        a.select(&l, at(&l, "Release notes"));
        let mut rows = parse(FIXTURE).unwrap();
        rows.reverse();
        a.set_agents(rows, 118);
        let l2 = a.layout(118);
        assert_eq!(title(&a, &l2), "Release notes");
    }

    #[test]
    fn selection_clears_when_its_agent_disappears() {
        let (mut a, l) = app();
        a.select(&l, at(&l, "Release notes"));
        let rows: Vec<_> = parse(FIXTURE).unwrap().into_iter().filter(|x| x.name != "Release notes").collect();
        a.set_agents(rows, 118);
        assert!(a.sel.is_none());
    }

    #[test]
    fn a_subagent_node_jumps_to_its_agents_pane() {
        let (mut a, l) = app();
        let i = at(&l, "general-purpose");
        a.select(&l, i);
        let parent = l.nodes.iter().find(|n| n.title == "Scratch analysis").unwrap().key.clone();
        assert_eq!(a.jump(&l), Action::Jump(parent));
    }

    #[test]
    fn the_two_gamma_subagents_are_told_apart() {
        let (_, l) = app();
        let subs: Vec<_> = l.nodes.iter().filter(|n| n.key.session == "gamma" && n.kind == Kind::Subagent).collect();
        assert_eq!(subs.len(), 2);
        assert_ne!(subs[0].id(), subs[1].id());
    }

    #[test]
    fn a_multi_line_error_becomes_one_line() {
        let (mut a, _) = app();
        a.say("jump failed: focus-window failed: session alpha not found.\n  Fix: run 'tuios list-sessions'.\n", None);
        assert_eq!(a.message(), Some("jump failed: focus-window failed: session alpha not found. Fix: run 'tuios list-sessions'."));
    }

    #[test]
    fn same_session_jump_only_focuses() {
        let k = Key { session: "alpha".into(), window: "w1".into() };
        assert_eq!(jump_commands(Some("alpha"), &k), vec![vec!["focus-window", "--session", "alpha", "w1"]]);
    }

    #[test]
    fn other_session_jump_focuses_then_switches_the_screen() {
        let k = Key { session: "beta".into(), window: "w1".into() };
        let cmds = jump_commands(Some("alpha"), &k);
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[1], vec!["switch-session", "beta"]);
    }

    #[test]
    fn unknown_current_session_only_focuses() {
        let k = Key { session: "beta".into(), window: "w1".into() };
        assert_eq!(jump_commands(None, &k).len(), 1);
    }

    #[test]
    fn detail_names_the_parent_and_counts() {
        let (mut a, l) = app();
        a.select(&l, at(&l, "Migration review"));
        let (head, info) = a.detail(&l).unwrap();
        assert!(head.contains("Migration review") && head.contains("idle"));
        assert!(info.contains("parent Schema migration") && info.contains("alpha"));
    }
}
