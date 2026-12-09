//! Draws a `Layout` straight into a ratatui `Buffer`, one character cell at a time.
//!
//! Lines are drawn from a direction mask per cell (N=1, E=2, S=4, W=8), so two edges that
//! meet or cross merge into the right box-drawing glyph instead of overdrawing each other.
//!
//! Fills (card tints, the filled chrome rows) are mixed toward `BG`, the palette's own
//! background. On a terminal with another dark background they still read as faint tints.

use super::inspect::Peek;
use super::interactions::MailKind;
use super::layout::{Kind, Layout, Node, Rect as LRect, SessionBox};
use super::model::State;
use super::route::Path;
use super::stream::Link;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::collections::HashMap;
use std::rc::Rc;

const TEXT: Color = Color::Rgb(192, 202, 245);
const DIM: Color = Color::Rgb(120, 124, 153);
const FAINT: Color = Color::Rgb(86, 95, 137);
const WORKING: Color = Color::Rgb(224, 175, 104);
const IDLE: Color = Color::Rgb(122, 162, 247);
const DONE: Color = Color::Rgb(158, 206, 106);
const NEEDS: Color = Color::Rgb(247, 118, 142);
const HI: Color = Color::Rgb(169, 177, 214);
const FLASH: Color = Color::Rgb(187, 154, 247);
const MSG: Color = Color::Rgb(125, 207, 255);
/// The background fills are mixed toward, and the text colour on a solid pill.
const BG: Color = Color::Rgb(26, 27, 38);
/// The filled chrome rows: top bar, detail panel, hint bar.
const PANEL: Color = Color::Rgb(22, 22, 30);
/// A key-cap in the hint bar.
const CAP: Color = Color::Rgb(41, 46, 66);

/// Frames of the working spinner. The live loop advances one per idle redraw.
pub const SPIN: [char; 4] = ['◐', '◓', '◑', '◒'];

pub fn state_color(s: &State) -> Color {
    match s {
        State::Working => WORKING,
        State::Idle => IDLE,
        State::Done => DONE,
        State::NeedsInput => NEEDS,
        State::Other(_) => DIM,
    }
}

pub fn glyph(s: &State) -> char {
    match s {
        State::Working => '●',
        State::Idle => '○',
        State::Done => '✓',
        State::NeedsInput => '▲',
        State::Other(_) => '?',
    }
}

/// What the top bar reports. Counts agents only, not subagent nodes.
pub struct Summary {
    pub agents: usize,
    pub sessions: usize,
    pub needs: usize,
    pub working: usize,
    pub idle: usize,
    pub done: usize,
}

pub fn summary(l: &Layout) -> Summary {
    let agents: Vec<&Node> = l.nodes.iter().filter(|n| n.kind == Kind::Agent).collect();
    let count = |s: State| agents.iter().filter(|n| n.state == s).count();
    Summary {
        agents: agents.len(),
        sessions: l.sessions.len(),
        needs: count(State::NeedsInput),
        working: count(State::Working),
        idle: count(State::Idle),
        done: count(State::Done),
    }
}

/// Rows used by chrome: top bar, three detail rows, hint bar. The map gets the rest.
pub const CHROME: u16 = 5;

/// Rows the interaction feed adds above the hint bar: a header and seven entries.
pub const FEED_ROWS: u16 = 8;
/// Entries the feed shows.
pub const FEED_ENTRIES: usize = (FEED_ROWS - 1) as usize;
/// Below this many terminal rows the feed hides itself so the map keeps room.
pub const FEED_MIN_HEIGHT: u16 = 36;

/// Chrome rows with or without the feed.
pub fn chrome(feed: bool) -> u16 {
    CHROME + if feed { FEED_ROWS } else { 0 }
}

/// One line of the feed. Built from metadata only: no message text exists to put in here.
pub struct FeedRow {
    pub age: String,
    pub from: String,
    pub to: String,
    pub kind: MailKind,
    pub proven: bool,
    pub from_gone: bool,
    pub to_gone: bool,
    /// The line for it is still drawn on the map.
    pub on_map: bool,
    /// An end of it is the selected card.
    pub hot: bool,
}

pub const BUTTON: &str = "  ↵  jump to pane  ";

/// The hint bar's keys, drawn as key-caps when no message is showing.
pub const KEYS: &[(&str, &str)] = &[
    ("↑↓←→", "move"),
    ("Tab", "next"),
    ("n", "needs you"),
    ("↵", "jump"),
    ("i", "lines"),
    ("f", "feed"),
    ("s", "sidebar"),
    ("PgUp/Dn", "scroll"),
    ("r", "refresh"),
    ("q", "quit"),
];

/// Width of the attention sidebar.
pub const SIDE_W: u16 = 30;
/// Where the map starts when the sidebar is on: the sidebar plus a one-column gap.
pub const MAP_X: u16 = SIDE_W + 1;
/// Below this many columns the sidebar hides itself so the map keeps room.
pub const SIDEBAR_MIN_WIDTH: u16 = 100;

/// One row of the attention sidebar.
#[derive(Debug, Clone, PartialEq)]
pub enum SideRow {
    /// A group heading: the state its agents are in, and how many there are.
    Head(State, usize),
    /// An agent, by index into `Layout::nodes`.
    Agent(usize),
    Gap,
}

/// The sidebar as it fits on screen now: the rows that fit, and the sessions the map has
/// scrolled out of sight.
#[derive(Debug, Clone, Default)]
pub struct Sidebar {
    pub rows: Vec<SideRow>,
    pub above: usize,
    pub below: usize,
    /// How long each needs-you agent has waited, by node index ("4m").
    pub waits: HashMap<usize, String>,
}

/// The Peek body's jump, on its last row against the right edge. Its width in columns is
/// `PEEK_JUMP_W` (checked by a test), which is where a click on it lands.
pub const PEEK_JUMP: &str = " ↵ jump to answer it in the pane ";
pub const PEEK_JUMP_W: u16 = 33;

/// The bottom panel's tabs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Tab {
    Feed,
    Peek,
    Recap,
}

/// Each tab with its key and its label in the strip.
pub const TABS: [(Tab, &str, &str); 3] = [(Tab::Feed, "f", "FEED"), (Tab::Peek, "p", "PEEK"), (Tab::Recap, "l", "RECAP")];

/// Where each tab sits in the strip: (tab, first column, one past its last column).
pub fn tab_spans() -> Vec<(Tab, u16, u16)> {
    let mut x = 1;
    TABS.iter()
        .map(|(t, k, name)| {
            let w = (k.chars().count() + name.chars().count() + 3) as u16;
            let span = (*t, x, x + w);
            x += w + 1;
            span
        })
        .collect()
}

/// The tab under a column of the strip's row.
pub fn tab_at(col: u16) -> Option<Tab> {
    tab_spans().into_iter().find(|&(_, a, b)| col >= a && col < b).map(|(t, _, _)| t)
}

/// What the bottom panel shows: which tab, about which card, and the tab's body.
#[derive(Debug, Clone)]
pub struct Panel {
    pub tab: Tab,
    pub title: String,
    pub state: State,
    /// How long it has waited on you, when it needs you ("4m 12s").
    pub wait: Option<String>,
    pub body: Body,
}

#[derive(Debug, Clone)]
pub enum Body {
    Feed,
    /// No card selected.
    Nothing,
    /// The map reads a saved file: there is no daemon to ask.
    NoDaemon,
    Loading,
    Failed(String),
    /// Peek on a card that is not waiting on you.
    NotWaiting,
    /// Peek and Recap are per pane; a subagent runs inside its parent's.
    Subagent { parent: String },
    Peek(Peek),
    Recap(RecapView),
}

/// A recap ready to draw: ages worked out, paths shortened.
#[derive(Debug, Clone)]
pub struct RecapView {
    pub turns: u64,
    pub commands: u64,
    pub files: String,
    pub folder: String,
    pub last_said: Option<String>,
    /// Command, passed, age.
    pub test: Option<(String, bool, String)>,
    pub empty: bool,
}

/// A sidebar group's heading.
pub fn group_label(s: &State) -> &'static str {
    match s {
        State::NeedsInput => "NEEDS YOU",
        State::Working => "WORKING",
        State::Idle => "IDLE",
        State::Done => "DONE",
        State::Other(_) => "OTHER",
    }
}

/// What the detail panel shows for the selected node.
#[derive(Debug, Clone)]
pub struct Detail {
    pub state: State,
    pub subagent: bool,
    pub title: String,
    /// Label and value pairs, drawn in order on the panel's second line.
    pub fields: Vec<(&'static str, String)>,
}

/// One message line to draw: a routed path, how bright it is now, and how it is drawn.
pub struct Wire {
    pub path: Rc<Path>,
    /// 0.2 (nearly gone) to 1.0 (just sent).
    pub alpha: f32,
    /// The sender is only a claim: draw it dashed.
    pub dashed: bool,
    pub ask: bool,
}

/// Everything that changes between frames, besides the layout.
pub struct View<'a> {
    pub scroll: u16,
    /// Index into `Layout::nodes`.
    pub sel: Option<usize>,
    /// The detail panel for the selected node.
    pub detail: Option<Detail>,
    /// Indexes into `Layout::nodes` of cards that changed a moment ago.
    pub flash: &'a [usize],
    pub link: Link,
    /// A message for the hint bar. Empty shows the keys.
    pub hint: &'a str,
    /// The feed, newest first. `None` hides the panel (and its rows go back to the map).
    pub feed: Option<&'a [FeedRow]>,
    /// Message lines, oldest first so the newest is on top.
    pub wires: &'a [Wire],
    /// Spawn lines between sessions, which `Layout::edges` cannot hold.
    pub cross: &'a [Rc<Path>],
    /// The spinner's frame. `None` draws working agents with a still `●`.
    pub spin: Option<usize>,
    /// The attention sidebar. `None` gives the map the whole width.
    pub sidebar: Option<&'a Sidebar>,
    /// The bottom panel's tab and body. `None` with a feed shows the feed tab.
    pub panel: Option<&'a Panel>,
}

impl<'a> View<'a> {
    /// A still frame: nothing selected, nothing flashing, a saved snapshot.
    pub fn plain(hint: &'a str) -> View<'a> {
        View {
            scroll: 0,
            sel: None,
            detail: None,
            flash: &[],
            link: Link::Static,
            hint,
            feed: None,
            wires: &[],
            cross: &[],
            spin: None,
            sidebar: None,
            panel: None,
        }
    }
}

/// Where the map sits on screen: its first column and its width. With the sidebar the map
/// starts after it and gives its last column to the scrollbar.
pub fn map_cols(width: u16, sidebar: bool) -> (u16, u16) {
    if sidebar { (MAP_X, width.saturating_sub(MAP_X + 1)) } else { (0, width) }
}

/// Where the jump button sits on screen (column, row, width) for a given screen size.
pub fn button_at(width: u16, height: u16, chrome: u16) -> (u16, u16, u16) {
    let w = BUTTON.chars().count() as u16;
    (width.saturating_sub(w + 2), height.saturating_sub(chrome) + 2, w)
}

/// The screen row of the feed's header, for a screen `height` rows tall.
pub fn feed_top(height: u16) -> u16 {
    height.saturating_sub(1 + FEED_ROWS)
}

/// Draw the whole screen: a top bar, the map scrolled by `view.scroll`, a detail panel
/// and a hint bar.
pub fn draw(buf: &mut Buffer, area: Rect, l: &Layout, view: &View) {
    let chrome = chrome(view.feed.is_some());
    if area.height <= chrome || area.width < 10 {
        return;
    }
    let (mx, mw) = map_cols(area.width, view.sidebar.is_some());
    let map = Rect { x: area.x + mx, y: area.y + 1, width: mw, height: area.height - chrome };
    if let Some(sb) = view.sidebar {
        sidebar(buf, area, map.height, l, sb, view);
        scrollbar(buf, Rect { x: area.x + area.width - 1, width: 1, ..map }, view.scroll, l.height);
    }
    let mut c = Canvas { buf, map, scroll: view.scroll };

    for s in &l.sessions {
        c.frame(s.rect, Edges::Round, FAINT, None);
        c.session_title(l, s);
    }
    c.edges(l, view.sel);
    c.wires(l, view.cross, view.wires);
    for (i, n) in l.nodes.iter().enumerate() {
        let spin = view.spin.map(|t| SPIN[(t + i) % SPIN.len()]);
        c.node(n, view.sel == Some(i), view.flash.contains(&i), spin);
    }

    top_bar(c.buf, area, l, view.link);
    detail(c.buf, area, view, chrome);
    if let Some(rows) = view.feed {
        panel(c.buf, area, rows, view.panel);
    }
    hint_bar(c.buf, area, view.hint);
}

/// The attention sidebar on the left of the map: a heading row, the groups, and a last row
/// that says which sessions the map has scrolled out of sight.
fn sidebar(buf: &mut Buffer, area: Rect, height: u16, l: &Layout, sb: &Sidebar, view: &View) {
    let row = |y: u16| Rect { x: area.x, y: area.y + 1 + y, width: SIDE_W, height: 1 };
    for y in 0..height {
        fill_row(buf, row(y), PANEL);
    }
    put(buf, row(0), 1, "ATTENTION", FAINT, true, None);
    let x = put(buf, row(0), SIDE_W - 8, " s ", TEXT, true, Some(CAP)) + 1;
    put(buf, row(0), x, "hide", FAINT, false, None);
    if sb.rows.is_empty() {
        put(buf, row(2), 2, "no agents", FAINT, false, None);
    }
    // The heading takes the first row and the scroll note the last.
    for (i, r) in sb.rows.iter().take(height.saturating_sub(2) as usize).enumerate() {
        let y = row(1 + i as u16);
        match r {
            SideRow::Head(s, count) => {
                let label = group_label(s);
                let c = if *s == State::NeedsInput { NEEDS } else { mix(state_color(s), BG, 0.8) };
                let x = put(buf, y, 1, label, c, true, None);
                put(buf, y, x + 1, &count.to_string(), FAINT, false, None);
            }
            SideRow::Agent(node) => {
                let node = *node;
                let n = &l.nodes[node];
                let color = state_color(&n.state);
                let on = view.sel == Some(node);
                if on {
                    fill_row(buf, y, mix(color, BG, 0.2));
                    put(buf, y, 0, "▌", TEXT, false, None);
                }
                let g = match view.spin {
                    // The same frame as its card, so the two spin together.
                    Some(t) if n.state == State::Working => SPIN[(t + node) % SPIN.len()],
                    _ => glyph(&n.state),
                };
                put(buf, y, 2, &g.to_string(), color, true, None);
                let loud = on || matches!(n.state, State::NeedsInput | State::Working);
                let wait = sb.waits.get(&node);
                // A wait takes the right edge; the title and session give it room.
                put(buf, y, 4, &clip(&n.title, if wait.is_some() { 15 } else { 17 }), if loud { TEXT } else { DIM }, on, None);
                match wait {
                    Some(w) => {
                        put(buf, y, 20, &clip(&n.key.session, 5), FAINT, false, None);
                        put(buf, y, SIDE_W - 1 - w.chars().count().min(4) as u16, &clip(w, 4), NEEDS, false, None);
                    }
                    None => {
                        put(buf, y, 22, &clip(&n.key.session, 7), FAINT, false, None);
                    }
                }
            }
            SideRow::Gap => {}
        }
    }
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let note = if sb.below > 0 {
        format!("▾ {} session{} below · PgDn", sb.below, plural(sb.below))
    } else if sb.above > 0 {
        format!("▴ {} session{} above · PgUp", sb.above, plural(sb.above))
    } else {
        String::new()
    };
    put(buf, row(height.saturating_sub(1)), 1, &clip(&note, SIDE_W as usize - 2), FAINT, false, None);
}

/// A scrollbar in `col` when the map is taller than its window: a faint track and a thumb sized
/// and placed by how much of the map shows.
fn scrollbar(buf: &mut Buffer, col: Rect, scroll: u16, content: u16) {
    let page = col.height;
    if content <= page || page == 0 {
        return;
    }
    let thumb = ((page as u32 * page as u32) / content as u32).max(1) as u16;
    let room = page - thumb;
    let max = content - page;
    let start = ((scroll.min(max) as u32 * room as u32 + max as u32 / 2) / max as u32) as u16;
    for y in 0..page {
        let on = y >= start && y < start + thumb;
        let r = Rect { y: col.y + y, height: 1, ..col };
        put(buf, r, 0, if on { "┃" } else { "│" }, if on { DIM } else { mix(FAINT, BG, 0.5) }, false, None);
    }
}

fn detail(buf: &mut Buffer, area: Rect, view: &View, chrome: u16) {
    let top = area.y + area.height - chrome + 1;
    let row = |y| Rect { y: top + y, height: 1, ..area };
    for y in 0..3 {
        fill_row(buf, row(y), PANEL);
    }
    put(buf, row(0), 1, "SELECTED", FAINT, true, None);
    let (Some(_), Some(d)) = (view.sel, view.detail.as_ref()) else {
        put(buf, row(1), 3, "nothing selected  ·  arrows or click to pick a card", FAINT, false, None);
        return;
    };
    let color = state_color(&d.state);
    let label = if d.subagent { "SUBAGENT".to_string() } else { d.state.label().to_uppercase() };
    let x = put(buf, row(1), 2, &format!(" {} {} ", glyph(&d.state), label), BG, true, Some(color));
    let (bx, _, _) = button_at(area.width, area.height, chrome);
    let room = bx.saturating_sub(x + 4) as usize;
    put(buf, row(1), x + 2, &clip(&d.title, room), TEXT, true, None);
    put(buf, row(1), bx, BUTTON, BG, true, Some(WORKING));
    let mut fx = 3;
    for (k, v) in &d.fields {
        fx = put(buf, row(2), fx, k, FAINT, false, None) + 1;
        fx = put(buf, row(2), fx, v, TEXT, false, None) + 3;
    }
}

/// The bottom panel: a strip of tabs with what the tab is about, then seven rows of the feed,
/// a peek or a recap.
fn panel(buf: &mut Buffer, area: Rect, rows: &[FeedRow], panel: Option<&Panel>) {
    let top = area.y + feed_top(area.height);
    let row = |y| Rect { y: top + y, height: 1, ..area };
    let feed_only = Panel { tab: Tab::Feed, title: String::new(), state: State::Idle, wait: None, body: Body::Feed };
    let p = panel.unwrap_or(&feed_only);

    for ((t, k, name), (_, a, _)) in TABS.iter().zip(tab_spans()) {
        let on = p.tab == *t;
        put(buf, row(0), a, &format!(" {k} {name} "), if on { TEXT } else { FAINT }, on, on.then_some(CAP));
    }
    let x = tab_spans().last().map_or(1, |s| s.2) + 2;
    let (end, note) = match &p.body {
        Body::Feed => {
            let note = "metadata only · bodies never read · delegate, fan and send-keys leave no trace";
            (put(buf, row(0), x, &clip(note, area.width.saturating_sub(x + 4) as usize), FAINT, false, None), "")
        }
        Body::Nothing => (put(buf, row(0), x, "nothing selected", FAINT, false, None), ""),
        body => {
            let mut e = put(buf, row(0), x, &clip(&p.title, 28), TEXT, true, None);
            if p.tab == Tab::Peek {
                if let Some(w) = &p.wait {
                    e = put(buf, row(0), e + 2, &format!("· waiting {w}"), NEEDS, false, None);
                }
                if let Body::Peek(pk) = body
                    && !pk.kind.is_empty()
                {
                    let c = if pk.kind == "approval" { NEEDS } else { WORKING };
                    e = put(buf, row(0), e + 2, &format!(" {} ", pk.kind.to_uppercase()), BG, true, Some(c));
                }
            } else {
                e = put(buf, row(0), e + 2, &format!("· {}", p.state.label()), state_color(&p.state), false, None);
            }
            let note = match body {
                Body::Peek(_) => "pane text, shown as data",
                Body::Recap(r) if !r.empty => "from harness hooks · the agent's own words",
                _ => "",
            };
            (e, note)
        }
    };
    // A rule from the header text to the note on the right.
    let w = area.width;
    let note_x = w.saturating_sub(note.chars().count() as u16 + 2);
    if end + 3 < note_x {
        put(buf, row(0), end + 2, &"─".repeat((note_x - end - 3) as usize), mix(FAINT, BG, 0.5), false, None);
    }
    put(buf, row(0), note_x, note, FAINT, false, None);

    let say = |buf: &mut Buffer, y: u16, s: &str, c: Color| {
        put(buf, row(y), 3, &clip(s, w as usize - 4), c, false, None);
    };
    let jump = |buf: &mut Buffer| {
        put(buf, row(FEED_ROWS - 1), w.saturating_sub(PEEK_JUMP_W + 2), PEEK_JUMP, WORKING, true, Some(mix(WORKING, BG, 0.16)));
    };
    match &p.body {
        Body::Feed => feed_rows(buf, area, top, rows),
        Body::Nothing => say(buf, 2, "Pick a card or a sidebar row to see it here.", FAINT),
        Body::NoDaemon => say(buf, 2, "Peek and Recap read live panes. This map was read from a file.", DIM),
        Body::Loading => say(buf, 2, "reading…", FAINT),
        Body::Failed(e) => {
            let x = put(buf, row(2), 3, "could not read it: ", NEEDS, false, None);
            put(buf, row(2), x, &clip(e, (w - x - 1) as usize), DIM, false, None);
        }
        Body::NotWaiting => {
            say(buf, 2, &format!("Peek reads the prompt an agent is blocked on. {} is {}: nothing to read.", p.title, p.state.label()), DIM);
            say(buf, 3, "l shows its recap.", FAINT);
        }
        Body::Subagent { parent } => {
            say(buf, 2, &format!("Peek and Recap read a pane. This subagent runs inside {parent}: select it to see them."), DIM)
        }
        Body::Peek(pk) if !pk.found => {
            let x = put(buf, row(2), 3, "tuios can't read this prompt: ", DIM, false, None);
            put(buf, row(2), x, &clip(&pk.reason, (w - x - 1) as usize), HI, false, None);
            say(buf, 3, "Jump to the pane to see it and answer it.", FAINT);
            jump(buf);
        }
        Body::Peek(pk) => {
            // Six rows of prompt: its options, and as many of its last lines as fit above them.
            let room = (FEED_ROWS - 2) as usize;
            let opts: Vec<&String> = pk.options.iter().take(room).collect();
            let mut lines: Vec<&String> = pk.lines.iter().collect();
            while lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.pop();
            }
            let lines = &lines[lines.len().saturating_sub(room - opts.len())..];
            let fence = mix(FAINT, BG, 0.8);
            for (i, (s, c)) in lines.iter().map(|l| (l, HI)).chain(opts.iter().map(|o| (o, TEXT))).enumerate() {
                let y = 1 + i as u16;
                put(buf, row(y), 2, "┊", fence, false, None);
                put(buf, row(y), 4, &clip(s, w as usize - 6), c, false, None);
            }
            if !pk.actions.is_empty() {
                let x = put(buf, row(FEED_ROWS - 1), 2, "takes", FAINT, false, None);
                put(buf, row(FEED_ROWS - 1), x + 1, &pk.actions.join(" · "), DIM, false, None);
            }
            jump(buf);
        }
        Body::Recap(r) if r.empty => {
            say(buf, 2, "No activity recorded for this pane.", DIM);
            let x = put(buf, row(3), 3, "Its harness may have no tuios hooks. To add them: ", FAINT, false, None);
            put(buf, row(3), x, "tuios integration install claude-code", HI, false, None);
        }
        Body::Recap(r) => {
            let mut y = 1;
            let label = |buf: &mut Buffer, y: u16, k: &str| put(buf, row(y), 3, k, FAINT, false, None);
            label(buf, y, "turns");
            put(buf, row(y), 14, &format!("{} finished", r.turns), TEXT, false, None);
            put(buf, row(y), 40, "commands", FAINT, false, None);
            put(buf, row(y), 50, &format!("{} run", r.commands), TEXT, false, None);
            y += 1;
            label(buf, y, "files");
            put(buf, row(y), 14, &clip(&r.files, w as usize - 16), TEXT, false, None);
            y += 1;
            if let Some((cmd, ok, age)) = &r.test {
                label(buf, y, "last test");
                let x = put(buf, row(y), 14, &clip(cmd, 50), DIM, false, None) + 2;
                let (t, c) = if *ok { ("✓ passed", DONE) } else { ("✗ failed", NEEDS) };
                let x = put(buf, row(y), x, t, c, true, None) + 2;
                put(buf, row(y), x, age, FAINT, false, None);
                y += 1;
            }
            if let Some(said) = &r.last_said {
                label(buf, y, "last said");
                put(buf, row(y), 14, &clip(&format!("“{said}”"), w as usize - 16), HI, false, None);
                y += 1;
            }
            label(buf, y, "folder");
            put(buf, row(y), 14, &clip(&r.folder, w as usize - 16), DIM, false, None);
            say(buf, FEED_ROWS - 1, "refreshes when the agent's state changes", FAINT);
        }
    }
}

/// The interaction feed's entries, newest first, under the panel's strip.
fn feed_rows(buf: &mut Buffer, area: Rect, top: u16, rows: &[FeedRow]) {
    let row = |y| Rect { y: top + y, height: 1, ..area };
    let w = area.width;
    if rows.is_empty() {
        put(buf, row(1), 2, "no messages yet", FAINT, false, None);
    }
    // Fixed columns on the right keep the names the only part that gets clipped.
    let right = 20u16;
    for (i, r) in rows.iter().take(FEED_ENTRIES).enumerate() {
        let y = 1 + i as u16;
        put(buf, row(y), 1, &format!("{:>8}", r.age), if r.hot { HI } else { FAINT }, false, None);
        let kc = match r.kind {
            MailKind::Ask => WORKING,
            MailKind::Message => MSG,
        };
        match r.kind {
            MailKind::Ask => put(buf, row(y), 11, " ask ", kc, true, Some(mix(kc, BG, 0.18))),
            MailKind::Message => put(buf, row(y), 11, " msg ", kc, false, Some(mix(kc, BG, 0.12))),
        };
        let name = |n: &str, gone: bool| if gone { format!("{n} (gone)") } else { n.to_string() };
        let color = |gone: bool| if gone { FAINT } else if r.hot { TEXT } else { HI };
        let limit = w.saturating_sub(right + 1);
        let mut x = put(buf, row(y), 18, &clip(&name(&r.from, r.from_gone), limit.saturating_sub(18) as usize), color(r.from_gone), r.hot, None);
        if x + 4 < limit {
            x = put(buf, row(y), x + 1, "→", kc, true, None);
            put(buf, row(y), x + 1, &clip(&name(&r.to, r.to_gone), (limit - x - 1) as usize), color(r.to_gone), r.hot, None);
        }
        let rx = w.saturating_sub(right);
        let (proof, pc) = if r.proven { ("✓ proven", DIM) } else { ("? claimed", WORKING) };
        put(buf, row(y), rx, proof, pc, false, None);
        let (map, mc) = if r.on_map { ("● on map", DONE) } else { ("○ faded", FAINT) };
        put(buf, row(y), rx + 11, map, mc, false, None);
    }
}

fn top_bar(buf: &mut Buffer, area: Rect, l: &Layout, link: Link) {
    let s = summary(l);
    let bar = Rect { height: 1, ..area };
    fill_row(buf, bar, PANEL);
    let mut x = put(buf, bar, 1, "◆ sirens", FLASH, true, None) + 2;
    let (label, color) = match link {
        Link::Static => ("snapshot", DIM),
        Link::Live => ("● live", DONE),
        Link::Reconnecting => ("○ reconnecting", NEEDS),
    };
    x = put(buf, bar, x, label, color, false, None) + 3;
    // Most urgent first: on a narrow screen the row is clipped from the right.
    let needs = format!(" ▲ {} need{} you ", s.needs, if s.needs == 1 { "s" } else { "" });
    x = if s.needs > 0 {
        put(buf, bar, x, &needs, BG, true, Some(NEEDS))
    } else {
        put(buf, bar, x, &needs, DIM, false, None)
    } + 3;
    for (text, color) in [
        (format!("● {} working", s.working), WORKING),
        (format!("○ {} idle", s.idle), IDLE),
        (format!("✓ {} done", s.done), DONE),
    ] {
        x = put(buf, bar, x, &text, color, false, None) + 3;
    }
    let totals = format!("{} agents · {} sessions", s.agents, s.sessions);
    let tx = area.width.saturating_sub(totals.chars().count() as u16 + 1);
    if tx > x + 1 {
        put(buf, bar, tx, &totals, DIM, false, None);
    }
}

/// Keys as key-caps, or a message in their place.
fn hint_bar(buf: &mut Buffer, area: Rect, hint: &str) {
    let bar = Rect { y: area.y + area.height - 1, height: 1, ..area };
    fill_row(buf, bar, PANEL);
    if !hint.is_empty() {
        put(buf, bar, 1, &clip(hint, area.width as usize - 2), DIM, false, None);
        return;
    }
    // One column between entries: the key-cap's fill already sets them apart, and every key
    // fits in 118 columns.
    let mut x = 1;
    for (k, label) in KEYS {
        x = put(buf, bar, x, &format!(" {k} "), TEXT, true, Some(CAP)) + 1;
        x = put(buf, bar, x, label, DIM, false, None) + 1;
    }
}

/// The map area plus its scroll. Coordinates in are layout coordinates.
struct Canvas<'a> {
    buf: &'a mut Buffer,
    map: Rect,
    scroll: u16,
}

#[derive(Clone, Copy)]
enum Edges {
    Round,
    Square,
    Double,
    Heavy,
}

impl Canvas<'_> {
    fn cell(&mut self, x: u16, y: u16) -> Option<&mut ratatui::buffer::Cell> {
        let sy = y.checked_sub(self.scroll)?;
        if x >= self.map.width || sy >= self.map.height {
            return None;
        }
        Some(&mut self.buf[(self.map.x + x, self.map.y + sy)])
    }

    fn put_on(&mut self, x: u16, y: u16, ch: char, color: Color, bold: bool, bg: Option<Color>) {
        let ch = printable(ch);
        if let Some(cell) = self.cell(x, y) {
            let mut st = Style::default().fg(color);
            if bold {
                st = st.add_modifier(Modifier::BOLD);
            }
            if let Some(bg) = bg {
                st = st.bg(bg);
            }
            cell.set_char(ch).set_style(st);
        }
    }

    fn put(&mut self, x: u16, y: u16, ch: char, color: Color, bold: bool) {
        self.put_on(x, y, ch, color, bold, None);
    }

    /// Write `s` from `x`; returns the column after it.
    fn text(&mut self, x: u16, y: u16, s: &str, color: Color, bold: bool) -> u16 {
        let mut i = 0;
        for ch in s.chars() {
            self.put(x + i, y, ch, color, bold);
            i += 1;
        }
        x + i
    }

    /// The session name in bold, then its agent count and a red `▲n` when someone in it needs
    /// you. The box is only as wide as `session_title` asks for, so the count goes first when
    /// the room runs out and the `▲n` last.
    fn session_title(&mut self, l: &Layout, s: &SessionBox) {
        let agents: Vec<&Node> = l.nodes.iter().filter(|n| n.kind == Kind::Agent && n.key.session == s.name).collect();
        let needs = agents.iter().filter(|n| n.state == State::NeedsInput).count();
        let name = format!(" {}", s.name);
        let count = format!(" · {} agent{}", agents.len(), if agents.len() == 1 { "" } else { "s" });
        let alert = if needs > 0 { format!("  ▲{needs}") } else { String::new() };
        let len = |t: &str| t.chars().count();
        let room = s.rect.w.saturating_sub(4) as usize;
        let show_count = len(&name) + len(&count) + len(&alert) < room;
        let show_alert = len(&name) + len(&alert) < room;
        let (x, y) = (s.rect.x + 2, s.rect.y);
        let mut x = self.text(x, y, &name, TEXT, true);
        if show_count {
            x = self.text(x, y, &count, DIM, false);
        }
        if show_alert {
            x = self.text(x, y, &alert, NEEDS, true);
        }
        self.text(x, y, " ", DIM, false);
    }

    fn frame(&mut self, r: LRect, edges: Edges, color: Color, bg: Option<Color>) {
        let (tl, tr, bl, br, h, v) = match edges {
            Edges::Round => ('╭', '╮', '╰', '╯', '─', '│'),
            Edges::Square => ('┌', '┐', '└', '┘', '─', '│'),
            Edges::Double => ('╔', '╗', '╚', '╝', '═', '║'),
            Edges::Heavy => ('┏', '┓', '┗', '┛', '━', '┃'),
        };
        for x in r.x + 1..r.x + r.w - 1 {
            self.put_on(x, r.y, h, color, false, bg);
            self.put_on(x, r.y + r.h - 1, h, color, false, bg);
        }
        for y in r.y + 1..r.y + r.h - 1 {
            self.put_on(r.x, y, v, color, false, bg);
            self.put_on(r.x + r.w - 1, y, v, color, false, bg);
        }
        self.put_on(r.x, r.y, tl, color, false, bg);
        self.put_on(r.x + r.w - 1, r.y, tr, color, false, bg);
        self.put_on(r.x, r.y + r.h - 1, bl, color, false, bg);
        self.put_on(r.x + r.w - 1, r.y + r.h - 1, br, color, false, bg);
    }

    /// Spawn edges. Those touching the selected node are drawn brighter.
    fn edges(&mut self, l: &Layout, sel: Option<usize>) {
        let (w, h) = (l.width as usize + 1, l.height as usize + 1);
        let (mut all, mut hot) = (vec![0u8; w * h], vec![0u8; w * h]);
        for e in &l.edges {
            let lit = sel.is_some_and(|s| e.from == s || e.to == s);
            for seg in e.pts.windows(2) {
                mark(&mut all, w, seg[0], seg[1]);
                if lit {
                    mark(&mut hot, w, seg[0], seg[1]);
                }
            }
        }
        for y in 0..l.height {
            for x in 0..l.width {
                let at = y as usize * w + x as usize;
                if all[at] != 0 {
                    self.put(x, y, LINE[all[at] as usize], if hot[at] != 0 { HI } else { FAINT }, false);
                }
            }
        }
        for e in &l.edges {
            let (x, y) = *e.pts.last().unwrap();
            let lit = sel.is_some_and(|s| e.from == s || e.to == s);
            let sub = l.nodes[e.to].kind == Kind::Subagent;
            self.put(x, y, '▾', if lit { HI } else if sub { DIM } else { TEXT }, false);
        }
    }

    /// Spawn lines between sessions (light), then message lines (heavy, faded by age).
    fn wires(&mut self, l: &Layout, cross: &[Rc<Path>], wires: &[Wire]) {
        let w = l.width as usize + 1;
        let size = w * (l.height as usize + 1);
        let in_map = |c: &(u16, u16)| c.0 < l.width && c.1 < l.height;

        let mut light = vec![0u8; size];
        for p in cross {
            for seg in p.cells.windows(2) {
                mark(&mut light, w, seg[0], seg[1]);
            }
        }
        for (at, &m) in light.iter().enumerate() {
            if m != 0 {
                self.put((at % w) as u16, (at / w) as u16, LINE[m as usize], FAINT, false);
            }
        }
        for p in cross {
            if let Some(&(x, y)) = p.cells.last() {
                self.put(x, y, '▾', DIM, false);
            }
        }

        let mut mask = vec![0u8; size];
        let mut alpha = vec![0f32; size];
        let (mut proven, mut ask) = (vec![false; size], vec![false; size]);
        for wire in wires {
            for seg in wire.path.cells.windows(2) {
                mark(&mut mask, w, seg[0], seg[1]);
            }
            for c in wire.path.cells.iter().filter(|c| in_map(c)) {
                let at = c.1 as usize * w + c.0 as usize;
                if wire.alpha >= alpha[at] {
                    alpha[at] = wire.alpha;
                    ask[at] = wire.ask;
                }
                proven[at] |= !wire.dashed;
            }
        }
        for (at, &m) in mask.iter().enumerate() {
            if m == 0 {
                continue;
            }
            let ch = match m {
                5 if !proven[at] => '╏',
                10 if !proven[at] => '╍',
                _ => HEAVY[m as usize],
            };
            let base = if ask[at] { WORKING } else { MSG };
            self.put((at % w) as u16, (at / w) as u16, ch, fade_to(base, alpha[at]), false);
        }
        for wire in wires {
            if let Some(&(x, y)) = wire.path.cells.last() {
                let base = if wire.ask { WORKING } else { MSG };
                self.put(x, y, wire.path.arrow, fade_to(base, wire.alpha), true);
            }
        }
    }

    /// A card: a fill tinted by its state, a frame, a bold title and its lines. `spin` replaces
    /// the still `●` of a working node.
    fn node(&mut self, n: &Node, selected: bool, flashing: bool, spin: Option<char>) {
        let r = n.rect;
        let color = state_color(&n.state);
        let needs = n.state == State::NeedsInput;
        let bg = Some(card_bg(&n.state, selected));
        let border = if selected {
            TEXT
        } else if flashing {
            FLASH
        } else if needs {
            color
        } else {
            mix(color, BG, 0.55)
        };
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                self.put_on(x, y, ' ', TEXT, false, bg);
            }
        }
        let edges = if selected {
            Edges::Double
        } else if needs {
            Edges::Heavy
        } else if n.kind == Kind::Subagent {
            Edges::Round
        } else {
            Edges::Square
        };
        self.frame(r, edges, border, bg);
        let g = match spin {
            Some(c) if n.state == State::Working => c,
            _ => glyph(&n.state),
        };
        let title = format!(" {} {} ", g, clip(&n.title, r.w as usize - 6));
        for (i, ch) in title.chars().enumerate() {
            self.put_on(r.x + 1 + i as u16, r.y, ch, if flashing && !selected { FLASH } else { TEXT }, true, bg);
        }
        self.put_on(r.x + 2, r.y, g, color, true, bg);
        for (i, line) in n.lines.iter().enumerate() {
            // The state word takes the state's colour; a line that says something else does not.
            let c = if i == 0 && n.kind == Kind::Agent && line == n.state.label() { color } else { DIM };
            for (j, ch) in clip(line, r.w as usize - 4).chars().enumerate() {
                self.put_on(r.x + 2 + j as u16, r.y + 1 + i as u16, ch, c, false, bg);
            }
        }
    }
}

/// A card's fill: a faint tint of its state colour, stronger when selected.
fn card_bg(s: &State, selected: bool) -> Color {
    mix(state_color(s), BG, if selected { 0.22 } else { 0.09 })
}

/// Box-drawing glyph by direction mask (N=1, E=2, S=4, W=8).
const LINE: [char; 16] = [
    ' ', '╵', '╶', '└', '╷', '│', '┌', '├', '╴', '┘', '─', '┴', '┐', '┤', '┬', '┼',
];

/// Heavy box-drawing glyph by direction mask, for message lines.
const HEAVY: [char; 16] = [
    ' ', '╹', '╺', '┗', '╻', '┃', '┏', '┣', '╸', '┛', '━', '┻', '┓', '┫', '┳', '╋',
];

/// `a` at `t` = 1.0, `b` at `t` = 0.0, a straight mix between.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let (Color::Rgb(r, g, bl), Color::Rgb(r2, g2, b2)) = (a, b) else { return a };
    let t = t.clamp(0.0, 1.0);
    let m = |hi: u8, lo: u8| (lo as f32 + (hi as f32 - lo as f32) * t).round() as u8;
    Color::Rgb(m(r, r2), m(g, g2), m(bl, b2))
}

/// `color` at full strength for `alpha` 1.0, fading toward the faint grey as it drops.
pub fn fade_to(color: Color, alpha: f32) -> Color {
    mix(color, FAINT, alpha)
}

/// Add the line between two corner points to the mask. The first cell only points toward
/// the second and the last only back toward the first, so corners merge into one glyph.
fn mark(mask: &mut [u8], w: usize, a: (u16, u16), b: (u16, u16)) {
    let cells: Vec<(u16, u16)> = if a.0 == b.0 {
        let (lo, hi) = (a.1.min(b.1), a.1.max(b.1));
        let v: Vec<_> = (lo..=hi).map(|y| (a.0, y)).collect();
        if a.1 <= b.1 { v } else { v.into_iter().rev().collect() }
    } else {
        let (lo, hi) = (a.0.min(b.0), a.0.max(b.0));
        let v: Vec<_> = (lo..=hi).map(|x| (x, a.1)).collect();
        if a.0 <= b.0 { v } else { v.into_iter().rev().collect() }
    };
    for (i, &(x, y)) in cells.iter().enumerate() {
        let at = y as usize * w + x as usize;
        if let Some(&(nx, ny)) = cells.get(i + 1) {
            mask[at] |= toward((x, y), (nx, ny));
        }
        if i > 0 {
            mask[at] |= toward((x, y), cells[i - 1]);
        }
    }
}

fn toward(from: (u16, u16), to: (u16, u16)) -> u8 {
    if to.1 < from.1 {
        1
    } else if to.0 > from.0 {
        2
    } else if to.1 > from.1 {
        4
    } else {
        8
    }
}

/// Names and messages come from outside. ratatui panics on a control character in a cell, so
/// a newline in a tuios error or an agent name would take the whole map down.
fn printable(ch: char) -> char {
    if ch.is_control() { ' ' } else { ch }
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

/// Paint a whole row's background, keeping what is written in it.
fn fill_row(buf: &mut Buffer, row: Rect, bg: Color) {
    for x in row.x..row.x + row.width {
        buf[(x, row.y)].set_style(Style::default().bg(bg));
    }
}

/// Write `s` into `row` from column `x`, clipped at the row's end; returns the column after it.
/// With no `bg` the cell keeps the background it already has.
fn put(buf: &mut Buffer, row: Rect, x: u16, s: &str, color: Color, bold: bool, bg: Option<Color>) -> u16 {
    let mut st = Style::default().fg(color);
    if bold {
        st = st.add_modifier(Modifier::BOLD);
    }
    if let Some(bg) = bg {
        st = st.bg(bg);
    }
    let mut i = 0;
    for ch in s.chars().map(printable) {
        let cx = row.x + x + i;
        if cx < row.x + row.width {
            buf[(cx, row.y)].set_char(ch).set_style(st);
        }
        i += 1;
    }
    x + i
}

/// The buffer as plain text, one line per row, for `--once` and tests.
pub fn to_text(buf: &Buffer) -> String {
    let a = buf.area;
    let mut out = String::new();
    for y in a.y..a.y + a.height {
        let line: String = (a.x..a.x + a.width).map(|x| buf[(x, y)].symbol().to_string()).collect();
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::{layout::layout, model::parse};

    const FIXTURE: &str = include_str!("../../tests/agents_fixture.json");
    const GOLDEN: &str = include_str!("../../tests/golden/agents_frame.txt");

    fn picked() -> Detail {
        Detail { state: State::Working, subagent: false, title: "picked".into(), fields: vec![("info", "line".into())] }
    }

    fn buffer_with(cols: u16, sel: Option<usize>) -> (Buffer, Layout) {
        let l = layout(&parse(FIXTURE).unwrap(), cols);
        let area = Rect::new(0, 0, cols, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        let detail = sel.map(|_| picked());
        draw(&mut buf, area, &l, &View { sel, detail, ..View::plain("") });
        (buf, l)
    }

    pub fn frame(cols: u16) -> String {
        frame_with(cols, None)
    }

    pub fn frame_with(cols: u16, sel: Option<usize>) -> String {
        to_text(&buffer_with(cols, sel).0)
    }

    #[test]
    fn the_selected_card_gets_a_double_border_and_the_detail_panel() {
        let t = frame_with(118, Some(0));
        assert!(t.contains('╔') && t.contains('╝'));
        assert!(t.contains("● WORKING") && t.contains("picked") && t.contains("info line") && t.contains(BUTTON.trim()));
        assert_eq!(t.matches('╔').count(), 1);
    }

    #[test]
    fn with_nothing_selected_the_panel_says_so_and_no_card_is_double() {
        let t = frame(118);
        assert!(t.contains("nothing selected") && !t.contains('╔'));
    }

    #[test]
    fn the_jump_button_position_matches_where_it_is_drawn() {
        let l = layout(&parse(FIXTURE).unwrap(), 118);
        let (w, h) = (118, l.height + CHROME);
        let (buf, _) = buffer_with(118, Some(0));
        let (bx, by, bw) = button_at(w, h, CHROME);
        let got: String = (bx..bx + bw).map(|x| buf[(x, by)].symbol().to_string()).collect();
        assert_eq!(got, BUTTON);
        assert_eq!(buf[(bx, by)].bg, WORKING, "the button is a filled key-cap");
    }

    #[test]
    fn control_characters_in_names_and_messages_do_not_panic() {
        let json = "{\"agents\":[{\"session\":\"s\\n1\",\"window_id\":\"w\",\"name\":\"two\\nlines\\u0007\",\"state\":\"idle\"}]}";
        let l = layout(&parse(json).unwrap(), 118);
        let area = Rect::new(0, 0, 118, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        let detail = Some(Detail { state: State::Other("a\nb".into()), subagent: false, title: "a\nb".into(), fields: vec![("x", "c\td".into())] });
        draw(&mut buf, area, &l, &View { sel: Some(0), detail, flash: &[0], link: Link::Live, hint: "x\ny", spin: Some(1), ..View::plain("") });
        assert!(to_text(&buf).contains("two lines"));
    }

    #[test]
    fn corners_and_tees_merge() {
        let mut mask = vec![0u8; 5 * 3];
        mark(&mut mask, 5, (1, 0), (1, 2));
        mark(&mut mask, 5, (1, 1), (3, 1));
        assert_eq!(LINE[mask[1] as usize], '╷');
        assert_eq!(LINE[mask[5 + 1] as usize], '├');
        assert_eq!(LINE[mask[2 * 5 + 1] as usize], '╵');
        assert_eq!(LINE[mask[5 + 3] as usize], '╴');
    }

    #[test]
    fn top_bar_counts_agents_not_subagents() {
        let t = frame(118);
        let bar = t.lines().next().unwrap();
        assert!(bar.contains("17 agents · 6 sessions") && bar.contains("▲ 2 need you"), "{bar}");
        let s = summary(&layout(&parse(FIXTURE).unwrap(), 118));
        assert_eq!(s.working + s.idle + s.done + s.needs, s.agents, "every fixture agent has a known state");
        assert!(bar.contains(&format!("● {} working", s.working)) && bar.contains(&format!("✓ {} done", s.done)), "{bar}");
    }

    #[test]
    fn a_narrow_top_bar_drops_the_totals_before_the_needs_pill() {
        let l = layout(&parse(FIXTURE).unwrap(), 70);
        let area = Rect::new(0, 0, 70, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &l, &View::plain(""));
        let bar = to_text(&buf).lines().next().unwrap().to_string();
        assert!(bar.contains("▲ 2 need you") && !bar.contains("sessions"), "{bar}");
    }

    /// Colours are not in the text goldens, so the ones that carry meaning are checked here.
    #[test]
    fn needs_you_is_red_and_the_selection_is_filled() {
        let (buf, l) = buffer_with(118, Some(0));
        let at = |x: u16, y: u16| &buf[(x, y + 1)];
        let needs = l.nodes.iter().find(|n| n.state == State::NeedsInput).unwrap().rect;
        assert_eq!(at(needs.x, needs.y).symbol(), "┏");
        assert_eq!(at(needs.x, needs.y).fg, NEEDS);
        let sel = l.nodes[0].rect;
        assert_eq!(at(sel.x + 1, sel.y + 1).bg, card_bg(&l.nodes[0].state, true));
        let other = l.nodes[1].rect;
        assert_eq!(at(other.x + 1, other.y + 1).bg, card_bg(&l.nodes[1].state, false));
        let bar = &buf.content[..118];
        assert!(bar.iter().any(|c| c.symbol() == "▲" && c.bg == NEEDS), "the top bar's needs pill is solid red");
    }

    #[test]
    fn the_spinner_turns_working_glyphs_and_leaves_the_rest() {
        let l = layout(&parse(FIXTURE).unwrap(), 118);
        let area = Rect::new(0, 0, 118, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &l, &View { spin: Some(0), ..View::plain("") });
        let glyph_at = |n: &Node| buf[(n.rect.x + 2, n.rect.y + 1)].symbol().chars().next().unwrap();
        for (i, n) in l.nodes.iter().enumerate() {
            let want = if n.state == State::Working { SPIN[i % SPIN.len()] } else { glyph(&n.state) };
            assert_eq!(glyph_at(n), want, "{}", n.title);
        }
    }

    #[test]
    fn a_session_title_keeps_the_alert_when_the_count_does_not_fit() {
        let json = r#"{"agents":[{"session":"z","window_id":"w1","name":"x","state":"needs_input"}]}"#;
        let l = layout(&parse(json).unwrap(), 118);
        let area = Rect::new(0, 0, 118, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &l, &View::plain(""));
        let row = to_text(&buf).lines().nth(1).unwrap().to_string();
        assert!(row.contains(" z") && row.contains("▲1"), "{row}");
    }

    #[test]
    fn the_hint_bar_shows_every_key_or_a_message() {
        let t = frame(118);
        let last = t.lines().last().unwrap();
        for (k, label) in KEYS {
            assert!(last.contains(&format!(" {k}  {label}")), "{k} missing from {last}");
        }
        let l = layout(&parse(FIXTURE).unwrap(), 118);
        let area = Rect::new(0, 0, 118, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &l, &View::plain("refreshed"));
        assert!(to_text(&buf).lines().last().unwrap().contains("refreshed"));
    }

    #[test]
    fn golden_mail_frame_at_118_columns() {
        use crate::agents::{app::App, interactions::parse_ring};
        let mut app = App::new(parse(FIXTURE).unwrap(), false, None);
        app.add_interactions(parse_ring(include_str!("../../tests/ring_fixture.json")).unwrap());
        app.now_ns = 1_796_000_000_000_000_000 + 10_000_000_000;
        let l = app.layout(118);
        let (wires, cross) = app.wires(&l);
        let feed = app.feed();
        let area = Rect::new(0, 0, 118, l.height + chrome(true));
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &l, &View { feed: Some(&feed), wires: &wires, cross: &cross, ..View::plain("") });
        let got = to_text(&buf);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/agents_frame_mail.txt");
        if std::env::var("UPDATE_GOLDEN").is_ok() {
            std::fs::write(path, &got).unwrap();
            return;
        }
        assert_eq!(got, std::fs::read_to_string(path).unwrap(), "frame changed; review the diff, then rerun with UPDATE_GOLDEN=1");
    }

    /// The sidebar beside a map scrolled to a needs-you card on a 40-row screen: the sidebar's
    /// groups, the scroll note, the scrollbar and the map's offset all show.
    #[test]
    fn golden_sidebar_frame_at_118_by_40() {
        use crate::agents::app::App;
        let mut app = App::new(parse(FIXTURE).unwrap(), false, None);
        app.show_sidebar = true;
        let (w, h) = (118, 40);
        let l = app.layout(w);
        let lint = l.nodes.iter().position(|n| n.title == "Lint cleanup").unwrap();
        app.sel = Some(l.nodes[lint].id());
        app.follow(&l, h);
        let sb = app.sidebar(&l, h);
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let view = View { scroll: app.scroll, sel: app.index(&l), detail: app.detail(&l), sidebar: Some(&sb), ..View::plain("") };
        draw(&mut buf, area, &l, &view);
        let got = to_text(&buf);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/agents_frame_sidebar.txt");
        if std::env::var("UPDATE_GOLDEN").is_ok() {
            std::fs::write(path, &got).unwrap();
            return;
        }
        assert_eq!(got, std::fs::read_to_string(path).unwrap_or_default(), "frame changed; review the diff, then rerun with UPDATE_GOLDEN=1");
    }

    fn panel_frame(p: &Panel) -> String {
        let l = layout(&parse(FIXTURE).unwrap(), 118);
        let area = Rect::new(0, 0, 118, l.height + chrome(true));
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &l, &View { feed: Some(&[]), panel: Some(p), ..View::plain("") });
        to_text(&buf)
    }

    fn needs(body: Body, tab: Tab) -> Panel {
        Panel { tab, title: "Lint cleanup".into(), state: State::NeedsInput, wait: Some("4m 12s".into()), body }
    }

    #[test]
    fn the_peek_jump_is_as_wide_as_the_clicks_think() {
        assert_eq!(PEEK_JUMP.chars().count() as u16, PEEK_JUMP_W);
    }

    #[test]
    fn a_read_prompt_shows_its_lines_options_answers_and_the_jump() {
        let pk = Peek {
            found: true,
            kind: "approval".into(),
            lines: vec!["Bash command".into(), "  npx eslint --fix src/".into(), "Do you want to proceed?".into(), "".into()],
            options: vec!["1. Yes".into(), "2. No".into()],
            actions: vec!["approve".into(), "deny".into()],
            ..Peek::default()
        };
        let t = panel_frame(&needs(Body::Peek(pk), Tab::Peek));
        for want in [" p PEEK ", "Lint cleanup", "· waiting 4m 12s", " APPROVAL ", "pane text, shown as data", "┊ Bash command", "┊ 2. No", "takes approve · deny", PEEK_JUMP.trim()] {
            assert!(t.contains(want), "{want:?} missing:\n{t}");
        }
    }

    #[test]
    fn a_prompt_too_long_for_the_panel_keeps_its_options_and_last_lines() {
        let pk = Peek {
            found: true,
            lines: (1..=20).map(|i| format!("line {i}")).collect(),
            options: vec!["1. Yes".into(), "2. No".into()],
            ..Peek::default()
        };
        let t = panel_frame(&needs(Body::Peek(pk), Tab::Peek));
        assert!(t.contains("┊ line 20") && t.contains("┊ line 17") && !t.contains("┊ line 16") && t.contains("┊ 2. No"), "{t}");
    }

    #[test]
    fn an_unreadable_prompt_gives_the_reason_and_the_jump() {
        let pk = Peek { found: false, kind: "question".into(), reason: "no rule of claude-code reads a prompt".into(), ..Peek::default() };
        let t = panel_frame(&needs(Body::Peek(pk), Tab::Peek));
        assert!(t.contains("tuios can't read this prompt: no rule") && t.contains(" QUESTION ") && t.contains(PEEK_JUMP.trim()), "{t}");
    }

    #[test]
    fn a_recap_hides_rows_it_has_no_data_for() {
        let r = RecapView {
            turns: 12,
            commands: 92,
            files: "a.ts, b.ts +3 more".into(),
            folder: "~/work/app".into(),
            last_said: None,
            test: None,
            empty: false,
        };
        let p = Panel { tab: Tab::Recap, title: "Orchestrator".into(), state: State::Working, wait: None, body: Body::Recap(r) };
        let t = panel_frame(&p);
        assert!(t.contains("12 finished") && t.contains("92 run") && t.contains("a.ts, b.ts +3 more") && t.contains("~/work/app"), "{t}");
        assert!(!t.contains("last test") && !t.contains("last said") && t.contains("· working"), "{t}");
    }

    #[test]
    fn an_empty_recap_says_how_to_add_hooks() {
        let r = RecapView { turns: 0, commands: 0, files: "none".into(), folder: String::new(), last_said: None, test: None, empty: true };
        let p = Panel { tab: Tab::Recap, title: "Spare".into(), state: State::Idle, wait: None, body: Body::Recap(r) };
        assert!(panel_frame(&p).contains("tuios integration install claude-code"));
    }

    #[test]
    fn pane_text_with_control_characters_cannot_take_the_map_down() {
        let pk = Peek {
            found: true,
            kind: "app\nroval".into(),
            lines: vec!["\x1b[31mred\x1b[0m".into(), "bell\x07 tab\t cr\r".into()],
            options: vec!["1. \nYes".into()],
            actions: vec!["approve\n".into()],
            ..Peek::default()
        };
        let t = panel_frame(&needs(Body::Peek(pk), Tab::Peek));
        assert!(t.contains("[31mred") && !t.contains('\x1b') && !t.contains('\x07'));
        let r = RecapView { turns: 1, commands: 1, files: "a\nb".into(), folder: "x\ty".into(), last_said: Some("hi\r\nthere".into()), test: Some(("t\n".into(), true, "now".into())), empty: false };
        panel_frame(&Panel { tab: Tab::Recap, title: "t\x07".into(), state: State::Idle, wait: None, body: Body::Recap(r) });
    }

    #[test]
    fn a_needs_you_row_in_the_sidebar_shows_its_wait() {
        let l = layout(&parse(FIXTURE).unwrap(), 86);
        let lint = l.nodes.iter().position(|n| n.title == "Lint cleanup").unwrap();
        let sb = Sidebar { rows: vec![SideRow::Head(State::NeedsInput, 1), SideRow::Agent(lint)], waits: HashMap::from([(lint, "4m".into())]), ..Sidebar::default() };
        let area = Rect::new(0, 0, 118, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &l, &View { sidebar: Some(&sb), ..View::plain("") });
        let row = to_text(&buf).lines().nth(3).unwrap().to_string();
        assert!(row.contains("Lint cleanup") && row.contains("4m"), "{row}");
    }

    #[test]
    fn golden_frame_at_118_columns() {
        let got = frame(118);
        if std::env::var("UPDATE_GOLDEN").is_ok() {
            std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/agents_frame.txt"), &got).unwrap();
            return;
        }
        assert_eq!(got, GOLDEN, "frame changed; review the diff, then rerun with UPDATE_GOLDEN=1");
    }
}
