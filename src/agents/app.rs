//! State and decisions for the live map: what is selected, where a click lands, what a
//! jump runs. No terminal I/O here, so all of it is tested without a TTY.

use super::interactions::{Interaction, MailKind};
use super::layout::{layout_ranked, Kind, Layout, Node, Ranks};
use super::model::{Agent, Key, State};
use super::inspect::{Inspect, Peek, Recap};
use super::render::{
    self, button_at, Body, Detail, FeedRow, Panel, RecapView, SideRow, Sidebar, Tab, Wire, FEED_ENTRIES, FEED_MIN_HEIGHT,
    FEED_ROWS,
};
use super::route::{route, Grid, Path};
use super::stream::Link;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Interactions kept. The mail ring holds 256 per session; the map needs far fewer.
const KEEP: usize = 200;
const SECOND: u64 = 1_000_000_000;
/// A message line is drawn this long, fading, and then it is gone. Its feed row stays.
pub const LINE_LIFE: u64 = 60 * SECOND;
/// A line fades from full to its dimmest over this long.
const FADE: u64 = 30 * SECOND;

/// Brightness of a line this old: 1.0 when sent, 0.2 from 30 s on.
pub fn fade(age_ns: u64) -> f32 {
    (1.0 - 0.85 * (age_ns as f32 / FADE as f32).min(1.0)).max(0.2)
}

/// Routes already found. They are kept while the layout stays the same, so a line does not
/// move when another is added or one fades out.
#[derive(Default)]
struct Routes {
    fingerprint: u64,
    grid: Option<Grid>,
    messages: HashMap<(String, String), Option<Rc<Path>>>,
    spawns: HashMap<(String, String), Option<Rc<Path>>>,
}

/// Changes whenever a card or session box moves or resizes.
fn fingerprint(l: &Layout) -> u64 {
    let mut h = DefaultHasher::new();
    (l.width, l.height).hash(&mut h);
    for n in &l.nodes {
        (n.rect.x, n.rect.y, n.rect.w, n.rect.h, &n.key.window, &n.sub).hash(&mut h);
    }
    for s in &l.sessions {
        (s.rect.x, s.rect.y, s.rect.w, s.rect.h).hash(&mut h);
    }
    h.finish()
}

/// How long a changed card stays highlighted.
const FLASH: Duration = Duration::from_millis(1500);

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
    pub link: Link,
    /// First-seen order of agents and sessions. The layout places by it, so a new agent goes
    /// after the ones already on screen.
    ranks: Ranks,
    next_rank: usize,
    /// False until the first list arrives. The first list is not a change, so nothing flashes.
    loaded: bool,
    flash: HashMap<NodeId, Instant>,
    /// Messages and asks, oldest first, deduplicated by id.
    interactions: Vec<Interaction>,
    seen: HashSet<String>,
    /// The clock for fades and ages, unix nanoseconds. The event loop sets it; tests set it.
    pub now_ns: u64,
    /// `i`: draw message lines.
    pub show_lines: bool,
    /// `f`: show the feed (it also hides itself on a short terminal).
    pub show_feed: bool,
    /// `s`: show the attention sidebar (it also hides itself on a narrow terminal).
    pub show_sidebar: bool,
    /// The map reads a live daemon, so Peek and Recap can ask it about a pane.
    pub inspect_live: bool,
    /// A tab chosen with `f`, `p`, `l` or a click, for the selection it was chosen on. Another
    /// selection goes back to the automatic tab.
    pin: Option<(Tab, Option<NodeId>)>,
    /// Peek and Recap answers by pane, each with the stamp of the agent it was read for. A new
    /// stamp (the agent changed state, say) reads it again.
    peeks: HashMap<Key, (String, Result<Peek, String>)>,
    recaps: HashMap<Key, (String, Result<Recap, String>)>,
    in_flight: HashSet<(Key, Tab)>,
    routes: Routes,
}

impl App {
    pub fn new(agents: Vec<Agent>, debug_clicks: bool, current_session: Option<String>) -> App {
        App {
            agents,
            sel: None,
            scroll: 0,
            status: None,
            debug_clicks,
            current_session,
            link: Link::Live,
            ranks: Ranks::default(),
            next_rank: 0,
            loaded: false,
            flash: HashMap::new(),
            interactions: Vec::new(),
            seen: HashSet::new(),
            now_ns: 0,
            show_lines: true,
            // Off here so a bare `App` is the plain map. The live loop turns them on.
            show_feed: false,
            show_sidebar: false,
            inspect_live: false,
            pin: None,
            peeks: HashMap::new(),
            recaps: HashMap::new(),
            in_flight: HashSet::new(),
            routes: Routes::default(),
        }
    }

    /// The lines to draw: message lines (empty when `i` turned them off) and spawn lines
    /// between sessions. Routes are found once per layout and kept.
    pub fn wires(&mut self, l: &Layout) -> (Vec<Wire>, Vec<Rc<Path>>) {
        let fp = fingerprint(l);
        if self.routes.fingerprint != fp || self.routes.grid.is_none() {
            self.routes = Routes { fingerprint: fp, grid: Some(Grid::from_layout(l)), ..Routes::default() };
        }
        let card = |window: &str| l.nodes.iter().position(|n| n.kind == Kind::Agent && n.key.window == window);

        // Spawn lines: a child whose parent is in another session.
        let mut cross = Vec::new();
        for a in &self.agents {
            let Some(p) = a.parent.as_ref().filter(|p| p.session != a.key.session) else { continue };
            let (Some(from), Some(to)) = (card(&p.window), card(&a.key.window)) else { continue };
            let key = (p.window.clone(), a.key.window.clone());
            let grid = self.routes.grid.as_ref().expect("grid set above");
            let found = self
                .routes
                .spawns
                .entry(key)
                .or_insert_with(|| route(grid, l.nodes[from].rect, l.nodes[to].rect, &HashSet::new()).map(Rc::new));
            cross.extend(found.clone());
        }

        if !self.show_lines {
            return (Vec::new(), cross);
        }

        // The newest message of each (sender, recipient) pair that is still young enough.
        let mut order: Vec<(String, String)> = Vec::new();
        let mut newest: HashMap<(String, String), &Interaction> = HashMap::new();
        for i in &self.interactions {
            if self.now_ns.saturating_sub(i.sent_at) >= LINE_LIFE || i.to_human() || i.from == i.to {
                continue;
            }
            let pair = (i.from.clone(), i.to.clone());
            if newest.insert(pair.clone(), i).is_none() {
                order.push(pair);
            }
        }
        let sel = self.index(l);
        let mut wires = Vec::new();
        for pair in order {
            let i = newest[&pair];
            let (Some(from), Some(to)) = (card(&i.from), card(&i.to)) else { continue };
            if !self.routes.messages.contains_key(&pair) {
                let used: HashSet<(u16, u16)> = newest
                    .keys()
                    .filter_map(|k| self.routes.messages.get(k))
                    .flatten()
                    .flat_map(|p| p.cells.iter().copied())
                    .collect();
                let grid = self.routes.grid.as_ref().expect("grid set above");
                let found = route(grid, l.nodes[from].rect, l.nodes[to].rect, &used).map(Rc::new);
                self.routes.messages.insert(pair.clone(), found);
            }
            let Some(Some(path)) = self.routes.messages.get(&pair) else { continue };
            let mut alpha = fade(self.now_ns.saturating_sub(i.sent_at));
            match sel {
                Some(s) if s == from || s == to => alpha = alpha.max(0.65),
                Some(_) => alpha *= 0.5,
                None => {}
            }
            wires.push(Wire { path: path.clone(), alpha, dashed: !i.proven, ask: i.kind == MailKind::Ask });
        }
        (wires, cross)
    }

    /// Add messages from a ring read. Ones already known are skipped. Returns how many were new.
    pub fn add_interactions(&mut self, incoming: Vec<Interaction>) -> usize {
        let mut added = 0;
        for i in incoming {
            if self.seen.insert(i.id.clone()) {
                self.interactions.push(i);
                added += 1;
            }
        }
        if added > 0 {
            self.interactions.sort_by_key(|i| i.sent_at);
            let extra = self.interactions.len().saturating_sub(KEEP);
            self.interactions.drain(..extra);
        }
        added
    }

    pub fn interactions(&self) -> &[Interaction] {
        &self.interactions
    }

    /// Whether the feed is on screen at this terminal height.
    pub fn feed_visible(&self, height: u16) -> bool {
        self.show_feed && height >= FEED_MIN_HEIGHT
    }

    /// Rows the screen gives to things other than the map.
    pub fn chrome(&self, height: u16) -> u16 {
        render::chrome(self.feed_visible(height))
    }

    fn agent_by_window(&self, window: &str) -> Option<&Agent> {
        // Window ids are unique across sessions, so a sender in another session still resolves.
        self.agents.iter().find(|a| a.key.window == window)
    }

    /// The feed, newest first. Ages are measured against `now_ns`.
    pub fn feed(&self) -> Vec<FeedRow> {
        let selected = self.sel.as_ref().map(|(k, _)| k);
        self.interactions
            .iter()
            .rev()
            .take(FEED_ENTRIES)
            .map(|i| {
                let from = self.agent_by_window(&i.from);
                let to = if i.to_human() { None } else { self.agent_by_window(&i.to) };
                let name = |a: Option<&Agent>, label: &str, id: &str| match a {
                    Some(a) => a.name.clone(),
                    None if !label.is_empty() => label.to_string(),
                    None => id.chars().take(8).collect(),
                };
                let age = self.now_ns.saturating_sub(i.sent_at);
                FeedRow {
                    age: age_text(age),
                    from: name(from, &i.from_label, &i.from),
                    to: if i.to_human() { "you".into() } else { name(to, &i.to_label, &i.to) },
                    kind: i.kind,
                    proven: i.proven,
                    from_gone: from.is_none(),
                    to_gone: !i.to_human() && to.is_none(),
                    on_map: age < LINE_LIFE && from.is_some() && to.is_some(),
                    hot: selected.is_some_and(|k| Some(k) == from.map(|a| &a.key) || Some(k) == to.map(|a| &a.key)),
                }
            })
            .collect()
    }

    /// Whether the sidebar is on screen at this terminal width.
    pub fn sidebar_visible(&self, width: u16) -> bool {
        self.show_sidebar && width >= render::SIDEBAR_MIN_WIDTH
    }

    /// The map's first column and width on a screen `width` columns wide.
    pub fn map_cols(&self, width: u16) -> (u16, u16) {
        render::map_cols(width, self.sidebar_visible(width))
    }

    /// The map laid out for a screen `width` columns wide: beside the sidebar when it shows.
    pub fn layout(&self, width: u16) -> Layout {
        layout_ranked(&self.agents, self.map_cols(width).1, &self.ranks)
    }

    /// The sidebar for a screen `height` rows tall: every agent grouped by urgency (needs you,
    /// working, idle, done, then anything else), in map order within a group. When the rows do
    /// not fit, the window slides so the selected agent stays in it.
    pub fn sidebar(&self, l: &Layout, height: u16) -> Sidebar {
        let urgency = |s: &State| match s {
            State::NeedsInput => 0,
            State::Working => 1,
            State::Idle => 2,
            State::Done => 3,
            State::Other(_) => 4,
        };
        let mut agents: Vec<usize> = (0..l.nodes.len()).filter(|&i| l.nodes[i].kind == Kind::Agent).collect();
        agents.sort_by_key(|&i| urgency(&l.nodes[i].state));
        let mut rows = Vec::new();
        for group in agents.chunk_by(|&a, &b| urgency(&l.nodes[a].state) == urgency(&l.nodes[b].state)) {
            if !rows.is_empty() {
                rows.push(SideRow::Gap);
            }
            rows.push(SideRow::Head(l.nodes[group[0]].state.clone(), group.len()));
            rows.extend(group.iter().map(|&i| SideRow::Agent(i)));
        }
        // The heading takes the first row and the scroll note the last.
        let room = self.page(height).saturating_sub(2) as usize;
        if rows.len() > room {
            let sel = self.index(l).and_then(|s| rows.iter().position(|r| *r == SideRow::Agent(s)));
            let skip = sel.map_or(0, |at| (at + 1).saturating_sub(room));
            rows = rows.into_iter().skip(skip).take(room).collect();
        }
        let (top, bottom) = (self.scroll, self.scroll + self.page(height));
        let waits = rows
            .iter()
            .filter_map(|r| if let SideRow::Agent(i) = r { Some(*i) } else { None })
            .filter_map(|i| Some((i, wait_text(self.waited(&l.nodes[i])?, false))))
            .collect();
        Sidebar {
            rows,
            above: l.sessions.iter().filter(|s| s.rect.y + s.rect.h <= top).count(),
            below: l.sessions.iter().filter(|s| s.rect.y >= bottom).count(),
            waits,
        }
    }

    /// How long an agent that needs you has waited, measured from when its state began.
    fn waited(&self, n: &Node) -> Option<u64> {
        if n.kind != Kind::Agent || n.state != State::NeedsInput {
            return None;
        }
        let since = self.agents.iter().find(|a| a.key == n.key)?.state_since?;
        Some(self.now_ns.saturating_sub(since))
    }

    /// The bottom panel's tab: the one chosen for this selection, else by the selection. A
    /// card that needs you shows its prompt, any other card its recap, no card the feed.
    pub fn panel_tab(&self, l: &Layout) -> Tab {
        if let Some((t, on)) = &self.pin
            && *on == self.sel
        {
            return *t;
        }
        match self.index(l).map(|i| &l.nodes[i]) {
            None => Tab::Feed,
            Some(n) if n.kind == Kind::Agent && n.state == State::NeedsInput => Tab::Peek,
            Some(_) => Tab::Recap,
        }
    }

    /// `f`, `p` or `l`: show that tab. Pressed again on the tab already showing, the key hides
    /// the panel (as `f` always has). A click on a tab only shows it (`toggle` false).
    pub fn choose_tab(&mut self, l: &Layout, t: Tab, height: u16, toggle: bool) {
        if height < FEED_MIN_HEIGHT {
            self.say(format!("the panel needs {FEED_MIN_HEIGHT} rows"), Some(Duration::from_secs(3)));
            return;
        }
        if toggle && self.show_feed && self.panel_tab(l) == t {
            self.show_feed = false;
            return;
        }
        self.show_feed = true;
        self.pin = Some((t, self.sel.clone()));
    }

    /// The Peek or Recap the panel shows and does not yet have for the agent as it is now.
    /// Marks it in flight, so it is asked for once; `got` takes the answer.
    pub fn wanted(&mut self, l: &Layout, height: u16) -> Option<(Tab, Key, String)> {
        if !self.inspect_live || !self.feed_visible(height) {
            return None;
        }
        let tab = self.panel_tab(l);
        let n = &l.nodes[self.index(l)?];
        if n.kind != Kind::Agent || tab == Tab::Feed || (tab == Tab::Peek && n.state != State::NeedsInput) {
            return None;
        }
        let st = stamp(self.agents.iter().find(|a| a.key == n.key)?);
        let have = match tab {
            Tab::Peek => self.peeks.get(&n.key).map(|e| &e.0),
            _ => self.recaps.get(&n.key).map(|e| &e.0),
        };
        let job = (n.key.clone(), tab);
        if have == Some(&st) || self.in_flight.contains(&job) {
            return None;
        }
        self.in_flight.insert(job);
        Some((tab, n.key.clone(), st))
    }

    /// An answer from the worker. A failure is kept too, so it is not asked again until the
    /// agent changes.
    pub fn got(&mut self, tab: Tab, key: Key, stamp: String, r: Result<Inspect, String>) {
        self.in_flight.remove(&(key.clone(), tab));
        match (tab, r) {
            (Tab::Peek, Ok(Inspect::Peek(p))) => {
                self.peeks.insert(key, (stamp, Ok(p)));
            }
            (Tab::Recap, Ok(Inspect::Recap(r))) => {
                self.recaps.insert(key, (stamp, Ok(r)));
            }
            (Tab::Peek, Err(e)) => {
                self.peeks.insert(key, (stamp, Err(e)));
            }
            (Tab::Recap, Err(e)) => {
                self.recaps.insert(key, (stamp, Err(e)));
            }
            _ => {}
        }
    }

    /// `r`: read Peek and Recap again too.
    pub fn forget_inspect(&mut self) {
        self.peeks.clear();
        self.recaps.clear();
    }

    /// What the bottom panel shows now. A stale answer stays on screen while the fresh one is
    /// read, so the panel does not blink on every state change.
    pub fn panel(&self, l: &Layout) -> Panel {
        let tab = self.panel_tab(l);
        let Some(i) = self.index(l) else {
            let body = if tab == Tab::Feed { Body::Feed } else { Body::Nothing };
            return Panel { tab, title: String::new(), state: State::Idle, wait: None, body };
        };
        let n = &l.nodes[i];
        let agent = self.agents.iter().find(|a| a.key == n.key);
        let body = match tab {
            Tab::Feed => Body::Feed,
            _ if n.kind == Kind::Subagent => Body::Subagent { parent: agent.map_or(String::new(), |a| a.name.clone()) },
            _ if !self.inspect_live => Body::NoDaemon,
            Tab::Peek if n.state != State::NeedsInput => Body::NotWaiting,
            Tab::Peek => match self.peeks.get(&n.key) {
                None => Body::Loading,
                Some((_, Ok(p))) => Body::Peek(p.clone()),
                Some((_, Err(e))) => Body::Failed(e.clone()),
            },
            Tab::Recap => match self.recaps.get(&n.key) {
                None => Body::Loading,
                Some((_, Ok(r))) => Body::Recap(self.recap_view(r)),
                Some((_, Err(e))) => Body::Failed(e.clone()),
            },
        };
        Panel { tab, title: n.title.clone(), state: n.state.clone(), wait: self.waited(n).map(|w| wait_text(w, true)), body }
    }

    fn recap_view(&self, r: &Recap) -> RecapView {
        let base = |p: &String| p.rsplit('/').next().unwrap_or(p).to_string();
        let mut files = r.files.iter().map(base).collect::<Vec<_>>().join(", ");
        let more = r.files_total.saturating_sub(r.files.len() as u64);
        if files.is_empty() {
            files = "none".into();
        } else if more > 0 {
            files.push_str(&format!(" +{more} more"));
        }
        let home = std::env::var("HOME").unwrap_or_default();
        let folder = match r.folder.strip_prefix(&home) {
            Some(rest) if !home.is_empty() => format!("~{rest}"),
            _ => r.folder.clone(),
        };
        RecapView {
            turns: r.turns,
            commands: r.commands,
            files,
            folder,
            last_said: r.last_said.clone(),
            test: r.test.as_ref().map(|t| (t.cmdline.clone(), t.ok, age_text(self.now_ns.saturating_sub(t.at)))),
            empty: r.is_empty(),
        }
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

    /// Replace the agent list. The selection stays on the same node if it still exists. Agents
    /// and sessions seen for the first time are ranked after the ones already known, and cards
    /// that are new or changed flash.
    pub fn set_agents(&mut self, agents: Vec<Agent>, width: u16) {
        let now = Instant::now();
        let old: HashMap<&Key, &Agent> = self.agents.iter().map(|a| (&a.key, a)).collect();

        if self.loaded {
            for a in &agents {
                match old.get(&a.key) {
                    None => {
                        self.flash.insert((a.key.clone(), None), now + FLASH);
                    }
                    Some(was) => {
                        if signature(was) != signature(a) {
                            self.flash.insert((a.key.clone(), None), now + FLASH);
                        }
                        let known: Vec<&str> = was.running_subagents().map(|s| s.id.as_str()).collect();
                        for s in a.running_subagents().filter(|s| !known.contains(&s.id.as_str())) {
                            self.flash.insert((a.key.clone(), Some(s.id.clone())), now + FLASH);
                        }
                    }
                }
            }
        }

        // Rank newcomers in window-id order within this list, after everything already ranked.
        let mut fresh: Vec<&Agent> = agents.iter().filter(|a| !self.ranks.agents.contains_key(&a.key)).collect();
        fresh.sort_by(|a, b| (&a.key.session, &a.key.window).cmp(&(&b.key.session, &b.key.window)));
        for a in fresh {
            self.ranks.sessions.entry(a.key.session.clone()).or_insert_with(|| {
                self.next_rank += 1;
                self.next_rank
            });
            self.next_rank += 1;
            self.ranks.agents.insert(a.key.clone(), self.next_rank);
        }

        self.agents = agents;
        self.loaded = true;
        let live: HashSet<&Key> = self.agents.iter().map(|a| &a.key).collect();
        self.peeks.retain(|k, _| live.contains(k));
        self.recaps.retain(|k, _| live.contains(k));
        let l = self.layout(width);
        if self.index(&l).is_none() {
            self.sel = None;
        }
    }

    /// Indexes of the nodes that are flashing. Drops the ones that have run out.
    pub fn flashing(&mut self, l: &Layout) -> Vec<usize> {
        let now = Instant::now();
        self.flash.retain(|_, until| *until > now);
        l.nodes.iter().enumerate().filter(|(_, n)| self.flash.contains_key(&n.id())).map(|(i, _)| i).collect()
    }

    pub fn index(&self, l: &Layout) -> Option<usize> {
        let id = self.sel.as_ref()?;
        l.nodes.iter().position(|n| &n.id() == id)
    }

    fn select(&mut self, l: &Layout, i: usize) {
        self.sel = Some(l.nodes[i].id());
    }

    /// Rows of the map on screen.
    pub fn page(&self, height: u16) -> u16 {
        height.saturating_sub(self.chrome(height))
    }

    pub fn max_scroll(&self, l: &Layout, height: u16) -> u16 {
        l.height.saturating_sub(self.page(height))
    }

    /// Scroll just enough to show the selected node.
    pub fn follow(&mut self, l: &Layout, height: u16) {
        let Some(i) = self.index(l) else { return };
        let (r, page) = (l.nodes[i].rect, self.page(height));
        if r.y < self.scroll {
            self.scroll = r.y;
        } else if r.y + r.h > self.scroll + page {
            self.scroll = r.y + r.h - page;
        }
        self.scroll = self.scroll.min(self.max_scroll(l, height));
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
    fn to_layout(&self, col: u16, row: u16, size: (u16, u16)) -> Option<(u16, u16)> {
        let (mx, mw) = self.map_cols(size.0);
        let x = col.checked_sub(mx).filter(|&x| x < mw)?;
        let ry = row.checked_sub(1)?;
        (ry < self.page(size.1)).then_some((x, ry + self.scroll))
    }

    /// The node a click on the sidebar lands on, if any.
    fn sidebar_hit(&self, l: &Layout, col: u16, row: u16, size: (u16, u16)) -> Option<usize> {
        if !self.sidebar_visible(size.0) || col >= render::SIDE_W {
            return None;
        }
        // Row 1 is the sidebar's heading; its rows start under it.
        let at = row.checked_sub(2)? as usize;
        match self.sidebar(l, size.1).rows.get(at)? {
            SideRow::Agent(i) => Some(*i),
            _ => None,
        }
    }

    /// A left click at a screen cell. First click selects; a click on the selected node, or
    /// on the jump button, asks for a jump.
    pub fn click(&mut self, l: &Layout, col: u16, row: u16, size: (u16, u16)) -> Action {
        let (w, h) = size;
        let (bx, by, bw) = button_at(w, h, self.chrome(h));
        if self.sel.is_some() && row == by && col >= bx && col < bx + bw {
            return self.jump(l);
        }
        if self.feed_visible(h) {
            let top = render::feed_top(h);
            if row == top {
                if let Some(t) = render::tab_at(col) {
                    self.choose_tab(l, t, h, false);
                }
                return Action::None;
            }
            if row > top && row < top + FEED_ROWS {
                return match self.panel_tab(l) {
                    Tab::Feed => self.click_feed(l, (row - top - 1) as usize, h),
                    // The Peek body's last row holds a jump to answer in the pane.
                    Tab::Peek if row == top + FEED_ROWS - 1 && col >= w.saturating_sub(render::PEEK_JUMP_W + 2) => self.jump(l),
                    _ => Action::None,
                };
            }
        }
        // A sidebar row and its card are the same node: one click selects, a second jumps.
        let hit = self.sidebar_hit(l, col, row, size).or_else(|| {
            self.to_layout(col, row, size).and_then(|(x, y)| l.nodes.iter().position(|n| n.rect.contains(x, y)))
        });
        if self.debug_clicks {
            let at = self.to_layout(col, row, size);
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

    /// A click on a feed row selects the card that sent it.
    fn click_feed(&mut self, l: &Layout, row: usize, height: u16) -> Action {
        let Some(i) = self.interactions.iter().rev().take(FEED_ENTRIES).nth(row) else { return Action::None };
        let from = i.from.clone();
        match self.agent_by_window(&from).map(|a| a.key.clone()) {
            Some(key) => {
                self.sel = Some((key, None));
                self.follow(l, height);
            }
            None => self.say("that sender's pane is gone", Some(Duration::from_secs(3))),
        }
        Action::None
    }

    /// Enter: jump to the selected node's pane.
    pub fn jump(&self, l: &Layout) -> Action {
        match self.index(l) {
            Some(i) => Action::Jump(l.nodes[i].key.clone()),
            None => Action::None,
        }
    }

    /// The detail panel for the selected node: its state, title and labelled fields.
    pub fn detail(&self, l: &Layout) -> Option<Detail> {
        let n = &l.nodes[self.index(l)?];
        let agent = self.agents.iter().find(|a| a.key == n.key)?;
        let fields = match n.kind {
            Kind::Subagent => {
                let sub = agent.subagents.iter().find(|s| Some(&s.id) == n.sub.as_ref());
                vec![
                    ("session", n.key.session.clone()),
                    ("subagent of", agent.name.clone()),
                    ("task", sub.map_or(String::new(), |s| s.description.clone())),
                ]
            }
            Kind::Agent => {
                let parent = agent
                    .parent
                    .as_ref()
                    .map(|p| self.agents.iter().find(|a| &a.key == p).map_or(p.short().to_string(), |a| a.name.clone()))
                    .unwrap_or_else(|| "none".into());
                let kids = self.agents.iter().filter(|a| a.parent.as_ref() == Some(&agent.key)).count();
                let subs = agent.running_subagents().count();
                vec![
                    ("session", n.key.session.clone()),
                    ("pane", n.key.short().to_string()),
                    ("parent", parent),
                    ("children", kids.to_string()),
                    ("subagents", format!("{subs} running · {} done", agent.finished_subagents())),
                ]
            }
        };
        Some(Detail { state: n.state.clone(), subagent: n.kind == Kind::Subagent, title: n.title.clone(), fields })
    }
}

/// "34s ago". A message dated after `now` (clocks differ) reads as "now".
fn age_text(ns: u64) -> String {
    let s = ns / SECOND;
    match s {
        0 => "now".into(),
        1..=59 => format!("{s}s ago"),
        60..=3599 => format!("{}m ago", s / 60),
        _ => format!("{}h ago", s / 3600),
    }
}

/// What a card shows about an agent. A different signature means the card changed.
fn signature(a: &Agent) -> String {
    let running: Vec<&str> = a.running_subagents().map(|s| s.id.as_str()).collect();
    format!("{}|{}|{}|{}", a.name, a.state.label(), running.join(","), a.finished_subagents())
}

/// What a Peek or Recap was read for: the card, and when its state began. Either changing
/// means the pane has moved on, so it is read again.
fn stamp(a: &Agent) -> String {
    format!("{}|{}", signature(a), a.state_since.unwrap_or(0))
}

/// "4m" (short, for the sidebar) or "4m 12s" (long, for the panel).
fn wait_text(ns: u64, long: bool) -> String {
    let s = ns / SECOND;
    match (s, long) {
        (0..=59, _) => format!("{s}s"),
        (60..=3599, false) => format!("{}m", s / 60),
        (60..=3599, true) => format!("{}m {}s", s / 60, s % 60),
        (_, false) => format!("{}h", s / 3600),
        (_, true) => format!("{}h {}m", s / 3600, s / 60 % 60),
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

    fn side_app(width: u16) -> (App, Layout) {
        let mut a = App::new(parse(FIXTURE).unwrap(), false, Some("alpha".into()));
        a.show_sidebar = true;
        let l = a.layout(width);
        (a, l)
    }

    fn side_agents(sb: &Sidebar) -> Vec<usize> {
        sb.rows.iter().filter_map(|r| if let SideRow::Agent(i) = r { Some(*i) } else { None }).collect()
    }

    #[test]
    fn the_sidebar_groups_every_agent_by_urgency_in_map_order() {
        let (a, l) = side_app(118);
        let sb = a.sidebar(&l, 200);
        let heads: Vec<(&str, usize)> =
            sb.rows.iter().filter_map(|r| if let SideRow::Head(s, n) = r { Some((render::group_label(s), *n)) } else { None }).collect();
        assert_eq!(heads.iter().map(|h| h.0).collect::<Vec<_>>(), ["NEEDS YOU", "WORKING", "IDLE", "DONE"]);
        let agents = side_agents(&sb);
        assert_eq!(agents.len(), 17, "every agent, no subagents");
        assert_eq!(heads.iter().map(|h| h.1).sum::<usize>(), 17);
        assert!(agents.iter().all(|&i| l.nodes[i].kind == Kind::Agent));
        for s in [State::NeedsInput, State::Working, State::Idle, State::Done] {
            let group: Vec<usize> = agents.iter().copied().filter(|&i| l.nodes[i].state == s).collect();
            assert!(group.windows(2).all(|w| w[0] < w[1]), "{s:?} keeps map order");
        }
    }

    #[test]
    fn a_sidebar_row_and_its_card_select_the_same_node() {
        let (mut a, l) = side_app(118);
        let size = (118, 80);
        let lint = at(&l, "Lint cleanup");
        let row = a.sidebar(&l, size.1).rows.iter().position(|r| *r == SideRow::Agent(lint)).unwrap() as u16 + 2;
        assert_eq!(a.click(&l, 5, row, size), Action::None);
        assert_eq!(a.index(&l), Some(lint));
        assert!(matches!(a.click(&l, 5, row, size), Action::Jump(_)), "a second click jumps, as on a card");

        a.sel = None;
        let r = l.nodes[lint].rect;
        let (mx, _) = a.map_cols(size.0);
        assert_eq!(a.click(&l, mx + r.x + 1, r.y - a.scroll + 2, size), Action::None);
        assert_eq!(a.index(&l), Some(lint));
    }

    #[test]
    fn with_the_sidebar_the_map_starts_after_it_and_ends_before_the_scrollbar() {
        let (a, _) = side_app(118);
        let size = (118, 80);
        assert_eq!(a.to_layout(render::MAP_X + 3, 5, size), Some((3, 4)));
        assert_eq!(a.to_layout(3, 5, size), None, "that column is the sidebar");
        assert_eq!(a.to_layout(117, 5, size), None, "the last column is the scrollbar");
    }

    #[test]
    fn the_sidebar_hides_under_100_columns_and_the_map_gets_the_width_back() {
        let (a, _) = side_app(99);
        assert!(!a.sidebar_visible(99));
        assert_eq!(a.map_cols(99), (0, 99));
        assert!(a.sidebar_visible(100));
        assert_eq!(a.map_cols(100), (render::MAP_X, 100 - render::MAP_X - 1));
        assert!(a.layout(118).width <= 118 - render::MAP_X - 1);
    }

    #[test]
    fn a_short_sidebar_slides_to_keep_the_selection_in_it() {
        let (mut a, l) = side_app(118);
        let last = *side_agents(&a.sidebar(&l, 200)).last().unwrap();
        a.select(&l, last);
        let height = render::CHROME + 8; // 8 map rows: a heading, 6 rows, the scroll note
        let sb = a.sidebar(&l, height);
        assert_eq!(sb.rows.len(), 6);
        assert!(sb.rows.contains(&SideRow::Agent(last)));
    }

    #[test]
    fn the_sidebar_counts_sessions_scrolled_out_of_sight() {
        let (mut a, l) = side_app(118);
        let height = render::CHROME + 20;
        let sb = a.sidebar(&l, height);
        assert_eq!(sb.above, 0);
        assert_eq!(sb.below, l.sessions.iter().filter(|s| s.rect.y >= 20).count());
        assert!(sb.below > 0, "the fixture is taller than 20 rows beside the sidebar");
        a.scroll = a.max_scroll(&l, height);
        let sb = a.sidebar(&l, height);
        assert_eq!(sb.below, 0);
    }

    #[test]
    fn a_key_that_selects_an_off_screen_card_can_be_followed_into_view() {
        let (mut a, l) = side_app(118);
        let height = render::CHROME + 20;
        a.next_needs(&l);
        a.next_needs(&l);
        let r = l.nodes[a.index(&l).unwrap()].rect;
        a.follow(&l, height);
        assert!(r.y >= a.scroll && r.y + r.h <= a.scroll + 20, "card {r:?} on screen at scroll {}", a.scroll);
    }

    /// A live-looking app with the panel on and room for it.
    fn inspecting() -> (App, Layout, u16) {
        let (mut a, l) = app();
        a.inspect_live = true;
        a.show_feed = true;
        (a, l, 60)
    }

    #[test]
    fn the_panel_tab_follows_the_selection_until_one_is_chosen() {
        let (mut a, l, h) = inspecting();
        assert_eq!(a.panel_tab(&l), Tab::Feed, "nothing selected shows the feed");
        a.select(&l, at(&l, "Lint cleanup"));
        assert_eq!(a.panel_tab(&l), Tab::Peek, "a card that needs you shows its prompt");
        a.select(&l, at(&l, "Orchestrator"));
        assert_eq!(a.panel_tab(&l), Tab::Recap, "any other card shows its recap");

        a.choose_tab(&l, Tab::Feed, h, true);
        assert_eq!(a.panel_tab(&l), Tab::Feed, "a chosen tab holds");
        a.select(&l, at(&l, "Lint cleanup"));
        assert_eq!(a.panel_tab(&l), Tab::Peek, "a new selection goes back to auto");
    }

    #[test]
    fn the_key_of_the_tab_showing_hides_the_panel_and_a_click_does_not() {
        let (mut a, l, h) = inspecting();
        a.choose_tab(&l, Tab::Feed, h, false);
        assert!(a.show_feed, "a click only shows");
        a.choose_tab(&l, Tab::Feed, h, true);
        assert!(!a.show_feed, "f on the feed hides the panel, as it always did");
        a.choose_tab(&l, Tab::Recap, h, true);
        assert!(a.show_feed && a.panel_tab(&l) == Tab::Recap, "another tab's key brings it back on that tab");
        a.choose_tab(&l, Tab::Peek, 20, true);
        assert!(a.message().is_some_and(|m| m.contains("rows")), "too short says why");
    }

    #[test]
    fn a_peek_is_asked_for_once_per_agent_state_and_only_for_a_card_that_needs_you() {
        let (mut a, l, h) = inspecting();
        a.select(&l, at(&l, "Lint cleanup"));
        let (tab, key, stamp) = a.wanted(&l, h).expect("asks for the prompt");
        assert_eq!(tab, Tab::Peek);
        assert_eq!(a.wanted(&l, h), None, "not twice while in flight");
        a.got(tab, key.clone(), stamp.clone(), Ok(Inspect::Peek(Peek { found: true, ..Peek::default() })));
        assert_eq!(a.wanted(&l, h), None, "not again for the same state");
        assert!(matches!(a.panel(&l).body, Body::Peek(ref p) if p.found));

        // The agent moves on: same pane, new state stamp.
        let mut agents = a.agents.clone();
        agents.iter_mut().find(|x| x.key == key).unwrap().state_since = Some(42);
        a.set_agents(agents, 118);
        assert!(a.wanted(&l, h).is_some(), "a new state reads it again");
        assert!(matches!(a.panel(&l).body, Body::Peek(_)), "the old answer stays up meanwhile");

        a.choose_tab(&l, Tab::Peek, h, false);
        a.select(&l, at(&l, "Orchestrator"));
        a.choose_tab(&l, Tab::Peek, h, false);
        assert_eq!(a.wanted(&l, h), None, "a working card has no prompt to read");
        assert!(matches!(a.panel(&l).body, Body::NotWaiting));
    }

    #[test]
    fn nothing_is_asked_without_a_daemon_or_for_a_subagent() {
        let (mut a, l, h) = inspecting();
        let sub = l.nodes.iter().position(|n| n.kind == Kind::Subagent).unwrap();
        a.select(&l, sub);
        assert_eq!(a.wanted(&l, h), None);
        assert!(matches!(a.panel(&l).body, Body::Subagent { ref parent } if !parent.is_empty()));
        a.inspect_live = false;
        a.select(&l, at(&l, "Orchestrator"));
        assert_eq!(a.wanted(&l, h), None);
        assert!(matches!(a.panel(&l).body, Body::NoDaemon));
    }

    #[test]
    fn a_failed_read_shows_and_is_not_retried_until_the_agent_changes() {
        let (mut a, l, h) = inspecting();
        a.select(&l, at(&l, "Orchestrator"));
        let (tab, key, stamp) = a.wanted(&l, h).unwrap();
        a.got(tab, key, stamp, Err("tuios agent-log failed: no such window".into()));
        assert!(matches!(a.panel(&l).body, Body::Failed(ref e) if e.contains("no such window")));
        assert_eq!(a.wanted(&l, h), None);
        a.forget_inspect();
        assert!(a.wanted(&l, h).is_some(), "r reads it again");
    }

    #[test]
    fn a_recap_is_shortened_for_the_panel() {
        let (mut a, l, h) = inspecting();
        a.now_ns = 10 * 60 * SECOND;
        a.select(&l, at(&l, "Orchestrator"));
        let (tab, key, stamp) = a.wanted(&l, h).unwrap();
        let r = Recap {
            turns: 3,
            commands: 9,
            files: vec!["/w/app/src/a.ts".into(), "/w/app/src/b.ts".into()],
            files_total: 5,
            folder: "/w/app".into(),
            last_said: None,
            test: Some(crate::agents::inspect::TestRun { cmdline: "npm test".into(), ok: false, at: 8 * 60 * SECOND }),
        };
        a.got(tab, key, stamp, Ok(Inspect::Recap(r)));
        let Body::Recap(v) = a.panel(&l).body else { panic!("no recap") };
        assert_eq!(v.files, "a.ts, b.ts +3 more");
        assert_eq!(v.test, Some(("npm test".into(), false, "2m ago".into())));
        assert!(v.last_said.is_none() && !v.empty);
    }

    #[test]
    fn waits_are_measured_from_when_the_state_began() {
        let (mut a, _, _) = inspecting();
        let mut agents = a.agents.clone();
        let lint = agents.iter_mut().find(|x| x.name == "Lint cleanup").unwrap();
        lint.state_since = Some(100 * SECOND);
        a.set_agents(agents, 118);
        a.now_ns = 100 * SECOND + 252 * SECOND;
        a.show_sidebar = true;
        let l = a.layout(118);
        let lint = at(&l, "Lint cleanup");
        assert_eq!(a.sidebar(&l, 200).waits.get(&lint).map(String::as_str), Some("4m"));
        a.select(&l, lint);
        assert_eq!(a.panel(&l).wait.as_deref(), Some("4m 12s"));
        assert_eq!(wait_text(2 * 3600 * SECOND + 5 * 60 * SECOND, true), "2h 5m");
        assert_eq!(wait_text(42 * SECOND, false), "42s");
    }

    #[test]
    fn clicks_on_the_strip_pick_a_tab_and_the_peek_jump_jumps() {
        let (mut a, l, h) = inspecting();
        let size = (118, h);
        let top = render::feed_top(h);
        let (_, x0, _) = render::tab_spans()[2];
        a.click(&l, x0 + 1, top, size);
        assert_eq!(a.panel_tab(&l), Tab::Recap);
        a.select(&l, at(&l, "Lint cleanup"));
        assert_eq!(a.panel_tab(&l), Tab::Peek);
        let jump = a.click(&l, 118 - 4, top + FEED_ROWS - 1, size);
        assert!(matches!(jump, Action::Jump(ref k) if *k == l.nodes[at(&l, "Lint cleanup")].key));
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
        let size = (118, l.height + render::CHROME);
        let (c, r) = cell(&a, &l, "Docs sweep");
        assert_eq!(a.click(&l, c, r, size), Action::None);
        assert_eq!(title(&a, &l), "Docs sweep");
        let want = l.nodes[at(&l, "Docs sweep")].key.clone();
        assert_eq!(a.click(&l, c, r, size), Action::Jump(want));
    }

    #[test]
    fn a_click_on_empty_map_changes_nothing() {
        let (mut a, l) = app();
        let size = (118, l.height + render::CHROME);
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
        let (bx, by, _) = button_at(size.0, size.1, render::CHROME);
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
        assert!(r.y >= a.scroll && r.y + r.h <= a.scroll + a.page(h));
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

    fn loaded() -> App {
        let mut a = App::new(Vec::new(), false, Some("alpha".into()));
        a.set_agents(parse(FIXTURE).unwrap(), 118);
        a
    }

    fn flashing_titles(a: &mut App) -> Vec<String> {
        let l = a.layout(118);
        a.flashing(&l).into_iter().map(|i| l.nodes[i].title.clone()).collect()
    }

    #[test]
    fn the_first_list_flashes_nothing() {
        let mut a = loaded();
        assert!(flashing_titles(&mut a).is_empty());
    }

    #[test]
    fn a_state_change_flashes_that_card_only() {
        let mut a = loaded();
        let mut rows = parse(FIXTURE).unwrap();
        rows.iter_mut().find(|x| x.name == "Docs sweep").unwrap().state = State::Working;
        a.set_agents(rows, 118);
        assert_eq!(flashing_titles(&mut a), vec!["Docs sweep"]);
    }

    #[test]
    fn a_new_agent_flashes() {
        let mut a = loaded();
        let mut rows = parse(FIXTURE).unwrap();
        let mut fresh = rows[1].clone();
        fresh.key = Key { session: "alpha".into(), window: "ffffffff-0000-4000-8000-000000000001".into() };
        fresh.name = "Just arrived".into();
        fresh.subagents.clear();
        rows.push(fresh);
        a.set_agents(rows, 118);
        assert_eq!(flashing_titles(&mut a), vec!["Just arrived"]);
    }

    #[test]
    fn a_subagent_starting_flashes_its_node_and_a_refresh_with_no_change_flashes_nothing() {
        let mut a = loaded();
        a.set_agents(parse(FIXTURE).unwrap(), 118);
        assert!(flashing_titles(&mut a).is_empty());
        let mut rows = parse(FIXTURE).unwrap();
        let agent = rows.iter_mut().find(|x| x.name == "Spare").unwrap();
        agent.subagents.push(crate::agents::model::Subagent { id: "new1".into(), kind: "Explore".into(), description: "d".into(), running: true });
        a.set_agents(rows, 118);
        let t = flashing_titles(&mut a);
        assert!(t.contains(&"Explore".to_string()) && t.contains(&"Spare".to_string()), "{t:?}");
    }

    #[test]
    fn a_new_agent_goes_after_the_cards_already_on_screen() {
        let mut a = loaded();
        let before = a.layout(118);
        let mut rows = parse(FIXTURE).unwrap();
        let mut fresh = rows.iter().find(|x| x.name == "Spare").unwrap().clone();
        // A window id that sorts before every other: under slice 1's order it would take the first slot.
        fresh.key = Key { session: "zeta".into(), window: "00000000-0000-0000-0000-000000000000".into() };
        fresh.name = "Newcomer".into();
        rows.push(fresh);
        a.set_agents(rows, 118);
        let after = a.layout(118);
        let spare_before = before.nodes.iter().find(|n| n.title == "Spare").unwrap().rect;
        let spare_after = after.nodes.iter().find(|n| n.title == "Spare").unwrap().rect;
        let new = after.nodes.iter().find(|n| n.title == "Newcomer").unwrap().rect;
        assert_eq!((spare_before.x, spare_before.y), (spare_after.x, spare_after.y), "Spare moved");
        assert!(new.x > spare_after.x || new.y > spare_after.y, "newcomer should come after Spare");
    }

    #[test]
    fn a_session_first_seen_later_is_placed_after_the_earlier_ones() {
        let mut a = App::new(Vec::new(), false, None);
        let rows = parse(FIXTURE).unwrap();
        let (first, later): (Vec<_>, Vec<_>) = rows.into_iter().partition(|x| x.key.session != "alpha");
        a.set_agents(first, 118);
        a.set_agents([later, parse(FIXTURE).unwrap().into_iter().filter(|x| x.key.session != "alpha").collect()].concat(), 118);
        let l = a.layout(118);
        let y = |s: &str| l.sessions.iter().find(|b| b.name == s).unwrap().rect;
        // alpha was seen last, so its box comes after beta in reading order even though "alpha" sorts first.
        let (al, be) = (y("alpha"), y("beta"));
        assert!((al.y, al.x) > (be.y, be.x), "alpha {al:?} should follow beta {be:?}");
    }

    #[test]
    fn the_link_starts_live_and_a_message_changes_it() {
        let mut a = loaded();
        assert_eq!(a.link, Link::Live);
        a.link = Link::Reconnecting;
        assert_eq!(a.link, Link::Reconnecting);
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
        let d = a.detail(&l).unwrap();
        assert!(d.title == "Migration review" && d.state.label() == "idle" && !d.subagent);
        let field = |k: &str| d.fields.iter().find(|(l, _)| *l == k).map(|(_, v)| v.as_str());
        assert_eq!(field("parent"), Some("Schema migration"));
        assert_eq!(field("session"), Some("alpha"));
        assert_eq!(field("children"), Some("0"));
    }

    const RING: &str = include_str!("../../tests/ring_fixture.json");
    /// The newest fixture message is 6 s after this.
    const T0: u64 = 1_796_000_000_000_000_000;

    fn mailed() -> (App, Layout) {
        let (mut a, l) = app();
        a.add_interactions(crate::agents::interactions::parse_ring(RING).unwrap());
        a.now_ns = T0 + 10 * SECOND;
        a.show_feed = true;
        (a, l)
    }

    #[test]
    fn the_same_message_read_twice_is_kept_once() {
        let (mut a, _) = mailed();
        let again = crate::agents::interactions::parse_ring(RING).unwrap();
        assert_eq!(a.add_interactions(again), 0);
        assert_eq!(a.interactions().len(), 8);
    }

    #[test]
    fn only_the_newest_two_hundred_are_kept() {
        let (mut a, _) = app();
        let many = (0..250)
            .map(|n| {
                let mut i = crate::agents::interactions::parse_ring(RING).unwrap().remove(0);
                i.id = format!("alpha:{n}");
                i.sent_at = T0 + n;
                i
            })
            .collect();
        a.add_interactions(many);
        assert_eq!(a.interactions().len(), 200);
        assert_eq!(a.interactions()[0].sent_at, T0 + 50, "the oldest fifty went");
    }

    #[test]
    fn the_feed_is_newest_first_and_seven_long() {
        let (a, _) = mailed();
        let f = a.feed();
        assert_eq!(f.len(), 7);
        assert_eq!(f[0].age, "4s ago");
        assert_eq!((f[0].from.as_str(), f[0].to.as_str()), ("Closed pane", "Orchestrator"));
    }

    #[test]
    fn a_closed_sender_is_a_gone_row_not_a_crash() {
        let (a, _) = mailed();
        let r = &a.feed()[0];
        assert!(r.from_gone && !r.to_gone && !r.on_map);
    }

    #[test]
    fn mail_to_the_person_reads_you_and_draws_no_line() {
        let (a, _) = mailed();
        let r = a.feed().into_iter().find(|r| r.to == "you").expect("the row to the person");
        assert!(!r.to_gone && !r.on_map);
        assert_eq!(r.from, "Research");
    }

    #[test]
    fn a_message_between_two_live_panes_is_on_the_map_until_it_is_sixty_seconds_old() {
        let (mut a, _) = mailed();
        let find = |a: &App| a.feed().into_iter().find(|r| r.from == "Orchestrator" && r.to == "Login redirect fix").unwrap();
        assert!(find(&a).on_map && !find(&a).from_gone);
        a.now_ns = T0 + 61 * SECOND;
        assert!(!find(&a).on_map, "faded out");
    }

    #[test]
    fn an_unproven_sender_is_flagged() {
        let (a, _) = mailed();
        assert!(a.feed().iter().any(|r| r.from == "Scratch analysis" && !r.proven));
        assert!(a.feed().iter().any(|r| r.from == "Orchestrator" && r.proven));
    }

    #[test]
    fn ages_read_as_seconds_minutes_hours() {
        assert_eq!(age_text(0), "now");
        assert_eq!(age_text(34 * SECOND), "34s ago");
        assert_eq!(age_text(125 * SECOND), "2m ago");
        assert_eq!(age_text(7300 * SECOND), "2h ago");
    }

    #[test]
    fn the_feed_hides_on_a_short_terminal_and_gives_the_rows_back() {
        let (mut a, l) = mailed();
        assert_eq!((a.chrome(40), a.chrome(30)), (render::CHROME + FEED_ROWS, render::CHROME));
        a.show_feed = false;
        assert_eq!(a.chrome(40), render::CHROME);
        assert!(a.page(40) > 0 && l.height > 0);
    }

    #[test]
    fn clicking_a_feed_row_selects_its_sender() {
        let (mut a, l) = mailed();
        let h = 50;
        let top = render::feed_top(h);
        // Row 0 is the newest (sender gone, says so); row 1 is Research -> you.
        assert_eq!(a.click(&l, 20, top + 1, (118, h)), Action::None);
        assert!(a.sel.is_none());
        assert_eq!(a.message(), Some("that sender's pane is gone"));
        a.click(&l, 20, top + 2, (118, h));
        assert_eq!(title(&a, &l), "Research");
    }

    #[test]
    fn the_selected_card_lights_up_its_feed_rows() {
        let (mut a, l) = mailed();
        a.select(&l, at(&l, "Orchestrator"));
        let f = a.feed();
        assert!(f.iter().filter(|r| r.hot).count() >= 3);
        assert!(!f.iter().find(|r| r.from == "Research").unwrap().hot);
    }

    #[test]
    fn the_drawn_feed_shows_names_and_never_a_message_body() {
        let (a, l) = mailed();
        let h = l.height + render::CHROME + FEED_ROWS;
        let area = ratatui::layout::Rect::new(0, 0, 118, h);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        let feed = a.feed();
        let view = render::View { feed: Some(&feed), ..render::View::plain("hint") };
        render::draw(&mut buf, area, &l, &view);
        let t = render::to_text(&buf);
        assert!(t.contains(" f FEED ") && t.contains("Orchestrator → Login redirect fix"), "{t}");
        assert!(t.contains("claimed") && t.contains("(gone)") && t.contains("→ you"), "{t}");
        assert!(!t.contains("SECRET"), "a message body reached the screen");
        assert!(!format!("{:?}", a.interactions()).contains("SECRET"));
    }

    fn lit(a: &mut App, l: &Layout) -> (Vec<Wire>, Vec<Rc<Path>>) {
        a.wires(l)
    }

    #[test]
    fn a_line_fades_from_full_to_a_fifth_over_thirty_seconds() {
        assert_eq!(fade(0), 1.0);
        assert!((fade(15 * SECOND) - 0.575).abs() < 1e-3);
        assert!((fade(30 * SECOND) - 0.2).abs() < 1e-6);
        assert!((fade(50 * SECOND) - 0.2).abs() < 1e-6, "holds at the floor until it is gone");
    }

    #[test]
    fn live_pairs_get_a_line_and_the_rest_do_not() {
        let (mut a, l) = mailed();
        let (wires, _) = lit(&mut a, &l);
        // 1->2, 2->1, 11->1, 13->1, ask 1->12. Not: the 110 s old one, mail to the person, the closed sender.
        assert_eq!(wires.len(), 5);
        assert_eq!(wires.iter().filter(|w| w.dashed).count(), 1, "only the unproven sender is dashed");
        assert_eq!(wires.iter().filter(|w| w.ask).count(), 1);
    }

    #[test]
    fn every_message_line_stays_out_of_every_card() {
        let (mut a, l) = mailed();
        let (wires, cross) = lit(&mut a, &l);
        for p in wires.iter().map(|w| &w.path).chain(cross.iter()) {
            for c in &p.cells {
                assert!(l.nodes.iter().all(|n| !n.rect.contains(c.0, c.1)), "{c:?} is inside a card");
            }
        }
    }

    #[test]
    fn a_line_is_gone_after_sixty_seconds() {
        let (mut a, l) = mailed();
        // The newest message with two panes on the map is the ask at +4 s.
        a.now_ns = T0 + 4 * SECOND + 59 * SECOND;
        assert!(!lit(&mut a, &l).0.is_empty(), "the newest is 59 s old");
        a.now_ns = T0 + 4 * SECOND + 61 * SECOND;
        assert!(lit(&mut a, &l).0.is_empty());
    }

    #[test]
    fn the_cross_session_child_gets_a_spawn_line_from_its_parent() {
        let (mut a, l) = mailed();
        let (_, cross) = lit(&mut a, &l);
        assert_eq!(cross.len(), 1, "13 is the only child outside its parent's session");
        let (from, to) = (l.nodes[at(&l, "Orchestrator")].rect, l.nodes[at(&l, "Carryover from alpha")].rect);
        let (first, last) = (cross[0].cells[0], *cross[0].cells.last().unwrap());
        let near = |r: crate::agents::layout::Rect, c: (u16, u16)| {
            c.0 + 1 >= r.x && c.0 <= r.x + r.w && c.1 + 1 >= r.y && c.1 <= r.y + r.h
        };
        assert!(near(from, first) && near(to, last), "{first:?} {last:?}");
    }

    #[test]
    fn turning_lines_off_keeps_the_spawn_line_and_drops_the_messages() {
        let (mut a, l) = mailed();
        a.show_lines = false;
        let (wires, cross) = lit(&mut a, &l);
        assert!(wires.is_empty());
        assert_eq!(cross.len(), 1);
    }

    #[test]
    fn selecting_a_card_holds_its_lines_up_and_dims_the_others() {
        let (mut a, l) = mailed();
        let plain: Vec<f32> = lit(&mut a, &l).0.iter().map(|w| w.alpha).collect();
        a.select(&l, at(&l, "Spare")); // involved in nothing
        let dimmed: Vec<f32> = lit(&mut a, &l).0.iter().map(|w| w.alpha).collect();
        assert!(plain.iter().zip(&dimmed).all(|(p, d)| (d - p * 0.5).abs() < 1e-6));
        a.now_ns = T0 + 4 * SECOND + 40 * SECOND; // every line at the floor, none gone yet
        a.select(&l, at(&l, "Orchestrator"));
        let held = lit(&mut a, &l).0;
        assert!(held.iter().all(|w| w.alpha >= 0.65), "every line here touches the Orchestrator");
    }

    #[test]
    fn a_new_message_does_not_move_lines_already_drawn() {
        let (mut a, l) = mailed();
        let before: Vec<_> = lit(&mut a, &l).0.iter().map(|w| w.path.cells.clone()).collect();
        let mut extra = crate::agents::interactions::parse_ring(RING).unwrap().remove(1);
        extra.id = "alpha:99".into();
        extra.sent_at = T0 + 8 * SECOND;
        extra.from = l.nodes[at(&l, "Docs sweep")].key.window.clone();
        extra.to = l.nodes[at(&l, "Lint cleanup")].key.window.clone();
        a.add_interactions(vec![extra]);
        let after: Vec<_> = lit(&mut a, &l).0.iter().map(|w| w.path.cells.clone()).collect();
        assert_eq!(after.len(), before.len() + 1);
        for b in &before {
            assert!(after.contains(b), "an existing line moved");
        }
    }

    #[test]
    fn the_drawn_map_has_heavy_lines_dashed_for_unproven_and_arrows_and_no_body() {
        let (mut a, l) = mailed();
        let (wires, cross) = lit(&mut a, &l);
        let h = l.height + render::CHROME + FEED_ROWS;
        let area = ratatui::layout::Rect::new(0, 0, 118, h);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        let feed = a.feed();
        let view = render::View { feed: Some(&feed), wires: &wires, cross: &cross, ..render::View::plain("hint") };
        render::draw(&mut buf, area, &l, &view);
        let t = render::to_text(&buf);
        assert!(t.contains('━') && t.contains('┃'), "heavy lines");
        assert!(t.contains('╏') || t.contains('╍'), "the unproven line is dashed");
        assert!(['▼', '▲', '▶', '◀'].iter().any(|c| t.contains(*c)), "arrows");
        assert!(!t.contains("SECRET"));
    }
}
