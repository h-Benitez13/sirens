//! Draws a `Layout` straight into a ratatui `Buffer`, one character cell at a time.
//!
//! Lines are drawn from a direction mask per cell (N=1, E=2, S=4, W=8), so two edges that
//! meet or cross merge into the right box-drawing glyph instead of overdrawing each other.

use super::interactions::MailKind;
use super::layout::{session_title, Kind, Layout, Node, Rect as LRect};
use super::model::State;
use super::route::Path;
use super::stream::Link;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::rc::Rc;

const TEXT: Color = Color::Rgb(192, 202, 245);
const DIM: Color = Color::Rgb(120, 124, 153);
const FAINT: Color = Color::Rgb(86, 95, 137);
const WORKING: Color = Color::Rgb(224, 175, 104);
const IDLE: Color = Color::Rgb(122, 162, 247);
const DONE: Color = Color::Rgb(158, 206, 106);
const NEEDS: Color = Color::Rgb(247, 118, 142);
const HI: Color = Color::Rgb(169, 177, 214);
const SEL_BG: Color = Color::Rgb(41, 46, 66);
const FLASH: Color = Color::Rgb(187, 154, 247);
const MSG: Color = Color::Rgb(125, 207, 255);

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
}

pub fn summary(l: &Layout) -> Summary {
    let agents = l.nodes.iter().filter(|n| n.kind == Kind::Agent);
    Summary {
        agents: agents.clone().count(),
        sessions: l.sessions.len(),
        needs: agents.filter(|n| n.state == State::NeedsInput).count(),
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

pub const BUTTON: &str = "[ ↵ jump to pane ]";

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
    /// The detail panel's two lines for the selected node.
    pub detail: Option<(String, String)>,
    /// Indexes into `Layout::nodes` of cards that changed a moment ago.
    pub flash: &'a [usize],
    pub link: Link,
    pub hint: &'a str,
    /// The feed, newest first. `None` hides the panel (and its rows go back to the map).
    pub feed: Option<&'a [FeedRow]>,
    /// Message lines, oldest first so the newest is on top.
    pub wires: &'a [Wire],
    /// Spawn lines between sessions, which `Layout::edges` cannot hold.
    pub cross: &'a [Rc<Path>],
}

impl<'a> View<'a> {
    /// A still frame: nothing selected, nothing flashing, a saved snapshot.
    pub fn plain(hint: &'a str) -> View<'a> {
        View { scroll: 0, sel: None, detail: None, flash: &[], link: Link::Static, hint, feed: None, wires: &[], cross: &[] }
    }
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
    let map = Rect { x: area.x, y: area.y + 1, width: area.width, height: area.height - chrome };
    let mut c = Canvas { buf, map, scroll: view.scroll };

    for s in &l.sessions {
        c.frame(s.rect, Edges::Round, FAINT, None);
        c.text(s.rect.x + 2, s.rect.y, &session_title(&s.name), DIM, false);
    }
    c.edges(l, view.sel);
    c.wires(l, view.cross, view.wires);
    for (i, n) in l.nodes.iter().enumerate() {
        c.node(n, view.sel == Some(i), view.flash.contains(&i));
    }

    top_bar(c.buf, area, l, view.link);
    detail(c.buf, area, l, view, chrome);
    if let Some(rows) = view.feed {
        feed(c.buf, area, rows);
    }
    let bar = Rect { y: area.y + area.height - 1, height: 1, ..area };
    put_str(c.buf, bar, 1, 0, &clip(view.hint, area.width as usize - 2), DIM, false);
}

fn detail(buf: &mut Buffer, area: Rect, l: &Layout, view: &View, chrome: u16) {
    let top = area.y + area.height - chrome + 1;
    let row = |y| Rect { y: top + y, height: 1, ..area };
    put_str(buf, row(0), 0, 0, &"─".repeat(area.width as usize), FAINT, false);
    let (Some(i), Some((head, info))) = (view.sel, view.detail.as_ref()) else {
        put_str(buf, row(1), 2, 0, "nothing selected", FAINT, false);
        return;
    };
    let color = state_color(&l.nodes[i].state);
    put_str(buf, row(1), 1, 0, "▌", color, false);
    put_str(buf, row(1), 3, 0, &clip(head, area.width as usize - BUTTON.chars().count() - 8), TEXT, false);
    let (bx, _, _) = button_at(area.width, area.height, chrome);
    put_str(buf, row(1), bx, 0, BUTTON, WORKING, false);
    put_str(buf, row(2), 3, 0, &clip(info, area.width as usize - 4), DIM, false);
}

/// The interaction feed: a header, then up to seven entries, newest first.
fn feed(buf: &mut Buffer, area: Rect, rows: &[FeedRow]) {
    let top = area.y + feed_top(area.height);
    let row = |y| Rect { y: top + y, height: 1, ..area };
    let w = area.width as usize;
    let head = "RECENT INTERACTION";
    put_str(buf, row(0), 1, 0, head, HI, true);
    let note = "metadata only, message bodies are never read · delegate, fan and send-keys leave no trace";
    put_str(buf, row(0), 2 + head.len() as u16, 0, &clip(note, w.saturating_sub(head.len() + 4)), FAINT, false);
    if rows.is_empty() {
        put_str(buf, row(1), 2, 0, "no messages yet", FAINT, false);
    }
    // Fixed columns on the right keep the names the only part that gets clipped.
    let right = 17usize;
    for (i, r) in rows.iter().take(FEED_ENTRIES).enumerate() {
        let y = 1 + i as u16;
        let base = if r.hot { TEXT } else { DIM };
        put_str(buf, row(y), 1, 0, &format!("{:>8}", r.age), if r.hot { HI } else { FAINT }, false);
        let (tag, tag_color) = match r.kind {
            MailKind::Ask => ("ask", WORKING),
            MailKind::Message => ("msg", base),
        };
        put_str(buf, row(y), 11, 0, tag, tag_color, r.kind == MailKind::Ask);
        let name = |n: &str, gone: bool| if gone { format!("{n} (gone)") } else { n.to_string() };
        let who = format!("{} → {}", name(&r.from, r.from_gone), name(&r.to, r.to_gone));
        let room = w.saturating_sub(16 + right);
        let color = if r.from_gone || r.to_gone { FAINT } else { base };
        put_str(buf, row(y), 15, 0, &clip(&who, room), color, r.hot);
        let x = (w.saturating_sub(right)) as u16;
        put_str(buf, row(y), x, 0, if r.proven { "proven" } else { "claimed" }, if r.proven { DIM } else { WORKING }, false);
        let (map, mc) = if r.on_map { ("● on map", DONE) } else { ("○ faded", FAINT) };
        put_str(buf, row(y), x + 8, 0, map, mc, false);
    }
}

fn top_bar(buf: &mut Buffer, area: Rect, l: &Layout, link: Link) {
    let s = summary(l);
    let bar = Rect { height: 1, ..area };
    let (label, color) = match link {
        Link::Static => ("snapshot", DIM),
        Link::Live => ("● live", DONE),
        Link::Reconnecting => ("○ reconnecting", NEEDS),
    };
    put_str(buf, bar, 1, 0, label, color, false);
    let left = format!(" · {} agents · {} sessions · ", s.agents, s.sessions);
    let label_w = label.chars().count() as u16;
    put_str(buf, bar, 1 + label_w, 0, &left, DIM, false);
    let left = format!("{label}{left}");
    let n = format!("▲ {} need{} you", s.needs, if s.needs == 1 { "s" } else { "" });
    put_str(buf, bar, 1 + left.chars().count() as u16, 0, &n, if s.needs > 0 { NEEDS } else { DIM }, s.needs > 0);
    let title = "agent map";
    put_str(buf, bar, area.width.saturating_sub(title.len() as u16 + 1), 0, title, DIM, false);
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

    fn text(&mut self, x: u16, y: u16, s: &str, color: Color, bold: bool) {
        for (i, ch) in s.chars().enumerate() {
            self.put(x + i as u16, y, ch, color, bold);
        }
    }

    fn frame(&mut self, r: LRect, edges: Edges, color: Color, bg: Option<Color>) {
        let (tl, tr, bl, br, h, v) = match edges {
            Edges::Round => ('╭', '╮', '╰', '╯', '─', '│'),
            Edges::Square => ('┌', '┐', '└', '┘', '─', '│'),
            Edges::Double => ('╔', '╗', '╚', '╝', '═', '║'),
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

    fn node(&mut self, n: &Node, selected: bool, flashing: bool) {
        let r = n.rect;
        let color = state_color(&n.state);
        let bg = selected.then_some(SEL_BG);
        let border = if selected {
            TEXT
        } else if flashing {
            FLASH
        } else if n.state == State::NeedsInput {
            color
        } else {
            dim(color)
        };
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                self.put_on(x, y, ' ', TEXT, false, bg);
            }
        }
        let edges = if selected {
            Edges::Double
        } else if n.kind == Kind::Subagent {
            Edges::Round
        } else {
            Edges::Square
        };
        self.frame(r, edges, border, bg);
        let title = format!(" {} {} ", glyph(&n.state), clip(&n.title, r.w as usize - 6));
        for (i, ch) in title.chars().enumerate() {
            self.put_on(r.x + 1 + i as u16, r.y, ch, if flashing && !selected { FLASH } else { TEXT }, selected || flashing, bg);
        }
        self.put_on(r.x + 2, r.y, glyph(&n.state), color, false, bg);
        for (i, line) in n.lines.iter().enumerate() {
            for (j, ch) in clip(line, r.w as usize - 4).chars().enumerate() {
                self.put_on(r.x + 2 + j as u16, r.y + 1 + i as u16, ch, DIM, false, bg);
            }
        }
    }
}

/// Box-drawing glyph by direction mask (N=1, E=2, S=4, W=8).
const LINE: [char; 16] = [
    ' ', '╵', '╶', '└', '╷', '│', '┌', '├', '╴', '┘', '─', '┴', '┐', '┤', '┬', '┼',
];

/// Heavy box-drawing glyph by direction mask, for message lines.
const HEAVY: [char; 16] = [
    ' ', '╹', '╺', '┗', '╻', '┃', '┏', '┣', '╸', '┛', '━', '┻', '┓', '┫', '┳', '╋',
];

/// `color` at full strength for `alpha` 1.0, fading toward the faint grey as it drops.
pub fn fade_to(color: Color, alpha: f32) -> Color {
    let (Color::Rgb(r, g, b), Color::Rgb(fr, fg, fb)) = (color, FAINT) else { return color };
    let a = alpha.clamp(0.0, 1.0);
    let mix = |hi: u8, lo: u8| (lo as f32 + (hi as f32 - lo as f32) * a).round() as u8;
    Color::Rgb(mix(r, fr), mix(g, fg), mix(b, fb))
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

fn dim(c: Color) -> Color {
    match c {
        Color::Rgb(r, g, b) => Color::Rgb((r as u16 * 7 / 10) as u8, (g as u16 * 7 / 10) as u8, (b as u16 * 7 / 10) as u8),
        other => other,
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn put_str(buf: &mut Buffer, row: Rect, x: u16, y: u16, s: &str, color: Color, bold: bool) {
    let mut st = Style::default().fg(color);
    if bold {
        st = st.add_modifier(Modifier::BOLD);
    }
    for (i, ch) in s.chars().map(printable).enumerate() {
        let (cx, cy) = (row.x + x + i as u16, row.y + y);
        if cx < row.x + row.width && cy < row.y + row.height {
            buf[(cx, cy)].set_char(ch).set_style(st);
        }
    }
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

    pub fn frame(cols: u16) -> String {
        frame_with(cols, None)
    }

    pub fn frame_with(cols: u16, sel: Option<usize>) -> String {
        let l = layout(&parse(FIXTURE).unwrap(), cols);
        let area = Rect::new(0, 0, cols, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        let detail = sel.map(|_| ("● picked".to_string(), "info line".to_string()));
        draw(&mut buf, area, &l, &View { scroll: 0, sel, detail, flash: &[], link: Link::Static, hint: "q quit", feed: None, wires: &[], cross: &[] });
        to_text(&buf)
    }

    #[test]
    fn the_selected_card_gets_a_double_border_and_the_detail_panel() {
        let t = frame_with(118, Some(0));
        assert!(t.contains('╔') && t.contains('╝'));
        assert!(t.contains("● picked") && t.contains("info line") && t.contains(BUTTON));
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
        let t = frame_with(118, Some(0));
        let (bx, by, bw) = button_at(w, h, CHROME);
        let row: Vec<char> = t.lines().nth(by as usize).unwrap().chars().collect();
        let got: String = row[bx as usize..(bx + bw) as usize].iter().collect();
        assert_eq!(got, BUTTON);
    }

    #[test]
    fn control_characters_in_names_and_messages_do_not_panic() {
        let json = "{\"agents\":[{\"session\":\"s\\n1\",\"window_id\":\"w\",\"name\":\"two\\nlines\\u0007\",\"state\":\"idle\"}]}";
        let l = layout(&parse(json).unwrap(), 118);
        let area = Rect::new(0, 0, 118, l.height + CHROME);
        let mut buf = Buffer::empty(area);
        let detail = Some(("a\nb".to_string(), "c\td".to_string()));
        draw(&mut buf, area, &l, &View { scroll: 0, sel: Some(0), detail, flash: &[0], link: Link::Live, hint: "x\ny", feed: None, wires: &[], cross: &[] });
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
        assert!(t.lines().next().unwrap().contains("17 agents · 6 sessions · ▲ 2 need you"), "{}", t.lines().next().unwrap());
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
        draw(&mut buf, area, &l, &View { feed: Some(&feed), wires: &wires, cross: &cross, ..View::plain("q quit") });
        let got = to_text(&buf);
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/agents_frame_mail.txt");
        if std::env::var("UPDATE_GOLDEN").is_ok() {
            std::fs::write(path, &got).unwrap();
            return;
        }
        assert_eq!(got, std::fs::read_to_string(path).unwrap(), "frame changed; review the diff, then rerun with UPDATE_GOLDEN=1");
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
