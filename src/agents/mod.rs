//! `sirens agents`: a map of the tuios agents, one node per agent pane. It updates itself from
//! the daemon's event stream, and jumping to a pane is the only thing it does besides reading.

pub mod app;
pub mod events;
pub mod inspect;
pub mod interactions;
pub mod layout;
pub mod model;
pub mod render;
pub mod route;
pub mod stream;
pub mod tuios;

use crate::term::MouseCapture;
use anyhow::{Context, Result};
use app::{Action, App, Dir};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use model::Agent;
use render::Tab;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::path::PathBuf;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::thread;
use std::time::Duration;
use stream::{Link, Msg, Timing};
use tuios::Tuios;

/// Where the agent list comes from.
#[derive(Clone)]
pub enum Source {
    Tuios(Tuios),
    File(PathBuf),
}

impl Source {
    pub fn new(file: Option<PathBuf>) -> Source {
        match file {
            Some(p) => Source::File(p),
            None => Source::Tuios(Tuios::from_env()),
        }
    }

    pub fn load(&self) -> Result<Vec<Agent>> {
        let json = match self {
            Source::Tuios(t) => t.list_agents()?,
            Source::File(p) => std::fs::read_to_string(p).with_context(|| format!("cannot read {}", p.display()))?,
        };
        model::parse(&json)
    }
}

impl Source {
    /// One session's recent messages. A saved file has no mail ring.
    pub fn read_ring(&self, session: &str, limit: usize) -> Result<Vec<interactions::Interaction>> {
        match self {
            Source::Tuios(t) => interactions::parse_ring(&t.read_ring(session, limit)?),
            Source::File(_) => Ok(Vec::new()),
        }
    }
}

/// Print one frame as plain text and exit. No terminal needed. With a mail file the feed is
/// drawn too, as it would look a second after the newest message in it.
pub fn once(source: &Source, width: u16, mail: Option<&std::path::Path>) -> Result<()> {
    let agents = source.load()?;
    let mut app = App::new(agents, false, None);
    let l = app.layout(width);
    if let Some(path) = mail {
        let json = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        app.add_interactions(interactions::parse_ring(&json)?);
        app.now_ns = app.interactions().last().map_or(0, |i| i.sent_at) + 1_000_000_000;
    }
    let feed = mail.map(|_| app.feed());
    let (wires, cross) = app.wires(&l);
    let area = Rect::new(0, 0, width, l.height + render::chrome(feed.is_some()));
    let mut buf = Buffer::empty(area);
    let view = render::View { feed: feed.as_deref(), wires: &wires, cross: &cross, ..render::View::plain("") };
    render::draw(&mut buf, area, &l, &view);
    print!("{}", render::to_text(&buf));
    Ok(())
}

const WHEEL: u16 = 3;
/// Wake up this often with nothing to do, so a message or a flash can expire on screen and the
/// working spinner turns.
const IDLE_REDRAW: Duration = Duration::from_millis(250);

/// Open the live map in this terminal.
pub fn live(source: &Source, debug_clicks: bool) -> Result<()> {
    let mut terminal = ratatui::try_init().context("cannot open the map in this terminal")?;
    let result = (|| {
        let _mouse = MouseCapture::new()?;
        event_loop(&mut terminal, source, debug_clicks)
    })();
    ratatui::restore();
    result
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, source: &Source, debug_clicks: bool) -> Result<()> {
    let (tx, rx) = channel::<Msg>();

    // Keyboard, mouse and resize events arrive on the same channel as tuios's.
    {
        let tx = tx.clone();
        thread::spawn(move || {
            while let Ok(e) = event::read() {
                if tx.send(Msg::Input(e)).is_err() {
                    break;
                }
            }
        });
    }

    let mut app = App::new(Vec::new(), debug_clicks, std::env::var("TUIOS_SESSION").ok().filter(|s| !s.is_empty()));
    app.show_feed = true;
    app.show_sidebar = true;
    app.inspect_live = matches!(source, Source::Tuios(_));
    app.now_ns = unix_ns();
    let width = terminal.size()?.width;
    match source.load() {
        Ok(a) => app.set_agents(a, width),
        Err(e) => app.say(format!("{e:#}"), None),
    }
    // Only a live daemon has events to listen to. A saved file stays as it is.
    // Dropped when this function returns, which stops the threads and kills `tuios subscribe`.
    let _stream = match source {
        Source::Tuios(t) => Some(stream::start(t.clone(), source.clone(), tx.clone(), Timing::LIVE)),
        Source::File(_) => None,
    };
    if _stream.is_none() {
        app.link = Link::Static;
    }
    let jumper = Tuios::from_env();

    let mut redraw = true;
    loop {
        let size = terminal.size()?;
        app.now_ns = unix_ns();
        let l = app.layout(size.width);
        app.scroll = app.scroll.min(app.max_scroll(&l, size.height));
        // Peek and Recap are read off the UI thread; the answer comes back as a message.
        if let (Some((tab, key, stamp)), Source::Tuios(t)) = (app.wanted(&l, size.height), source) {
            inspect_in_background(t.clone(), tab, key, stamp, tx.clone());
        }
        if redraw {
            let (sel, detail, flash) = (app.index(&l), app.detail(&l), app.flashing(&l));
            let (scroll, link) = (app.scroll, app.link);
            // Empty shows the keys.
            let hint = app.message().unwrap_or("").to_string();
            // Wall-clock based, so it turns at the same pace however often events redraw.
            let spin = (app.now_ns / IDLE_REDRAW.as_nanos() as u64) as usize;
            let feed = app.feed_visible(size.height).then(|| app.feed());
            let side = app.sidebar_visible(size.width).then(|| app.sidebar(&l, size.height));
            let panel = app.feed_visible(size.height).then(|| app.panel(&l));
            let (wires, cross) = app.wires(&l);
            terminal.draw(|f| {
                let area = f.area();
                let view = render::View {
                    scroll,
                    sel,
                    detail,
                    flash: &flash,
                    link,
                    hint: &hint,
                    feed: feed.as_deref(),
                    wires: &wires,
                    cross: &cross,
                    spin: Some(spin),
                    sidebar: side.as_ref(),
                    panel: panel.as_ref(),
                };
                render::draw(f.buffer_mut(), area, &l, &view);
            })?;
        }

        redraw = true;
        let msg = match rx.recv_timeout(IDLE_REDRAW) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let page = app.page(size.height);
        let mut action = Action::None;
        let was = app.sel.clone();
        match msg {
            Msg::Link(link) => app.link = link,
            Msg::Agents(Ok(agents)) => app.set_agents(agents, size.width),
            // Keep the last good map on screen and say what failed.
            Msg::Agents(Err(e)) => app.say(format!("refresh failed: {e}"), Some(Duration::from_secs(8))),
            Msg::Mail(Ok(v)) => {
                app.add_interactions(v);
            }
            Msg::Mail(Err(e)) => app.say(format!("mail read failed: {e}"), Some(Duration::from_secs(8))),
            Msg::Inspect(tab, key, stamp, r) => app.got(tab, key, stamp, r),
            Msg::Input(Event::Key(k)) if k.kind == KeyEventKind::Press => match k.code {
                KeyCode::Char('q') => break,
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                KeyCode::Esc => app.sel = None,
                KeyCode::Char('r') => match source.load() {
                    Ok(a) => {
                        app.forget_inspect();
                        app.set_agents(a, size.width);
                        app.say("refreshed", Some(Duration::from_secs(2)));
                    }
                    Err(e) => app.say(format!("refresh failed: {e:#}"), Some(Duration::from_secs(8))),
                },
                KeyCode::Up => app.move_dir(&l, Dir::Up),
                KeyCode::Down => app.move_dir(&l, Dir::Down),
                KeyCode::Left => app.move_dir(&l, Dir::Left),
                KeyCode::Right => app.move_dir(&l, Dir::Right),
                KeyCode::Tab => app.tab(&l, false),
                KeyCode::BackTab => app.tab(&l, true),
                KeyCode::Char('n') => app.next_needs(&l),
                KeyCode::Char('i') => app.show_lines = !app.show_lines,
                KeyCode::Char('f') => app.choose_tab(&l, Tab::Feed, size.height, true),
                KeyCode::Char('p') => app.choose_tab(&l, Tab::Peek, size.height, true),
                KeyCode::Char('l') => app.choose_tab(&l, Tab::Recap, size.height, true),
                KeyCode::Char('s') if size.width < render::SIDEBAR_MIN_WIDTH => {
                    app.say(format!("the sidebar needs {} columns", render::SIDEBAR_MIN_WIDTH), Some(Duration::from_secs(3)))
                }
                KeyCode::Char('s') => app.show_sidebar = !app.show_sidebar,
                KeyCode::Enter => action = app.jump(&l),
                KeyCode::PageDown => app.scroll = app.scroll.saturating_add(page),
                KeyCode::PageUp => app.scroll = app.scroll.saturating_sub(page),
                KeyCode::Home => app.scroll = 0,
                KeyCode::End => app.scroll = u16::MAX,
                _ => {}
            },
            Msg::Input(Event::Mouse(m)) => match m.kind {
                MouseEventKind::Down(MouseButton::Left) => action = app.click(&l, m.column, m.row, (size.width, size.height)),
                MouseEventKind::ScrollDown => app.scroll = app.scroll.saturating_add(WHEEL),
                MouseEventKind::ScrollUp => app.scroll = app.scroll.saturating_sub(WHEEL),
                // Pointer movement is reported all the time with mouse capture on. It changes nothing.
                _ => redraw = false,
            },
            Msg::Input(_) => {} // resize and everything else just redraws
        }
        // Arrows, Tab and `n` can pick a card the map has scrolled away from: bring it into view.
        // Clicks already do this, so for them it changes nothing.
        if app.sel != was && app.sel.is_some() {
            app.follow(&app.layout(size.width), size.height);
        }

        if let Action::Jump(key) = action {
            match run_jump(&jumper, &app, &key) {
                Ok(()) => app.say(format!("jumped to {}", key.short()), Some(Duration::from_secs(3))),
                Err(e) => app.say(format!("jump failed: {e:#}"), Some(Duration::from_secs(8))),
            }
        }
    }
    Ok(())
}

/// Read one pane's Peek or Recap on a thread of its own and send the answer back. A slow or
/// stuck `tuios` call only leaves that panel on "reading…"; the map keeps drawing.
fn inspect_in_background(t: Tuios, tab: Tab, key: model::Key, stamp: String, tx: std::sync::mpsc::Sender<Msg>) {
    thread::spawn(move || {
        let r = match tab {
            Tab::Peek => t.peek_prompt(&key.session, &key.window).and_then(|j| inspect::parse_peek(&j)).map(inspect::Inspect::Peek),
            _ => t.recap(&key.session, &key.window).and_then(|j| inspect::parse_recap(&j)).map(inspect::Inspect::Recap),
        };
        let _ = tx.send(Msg::Inspect(tab, key, stamp, r.map_err(|e| format!("{e:#}"))));
    });
}

/// Unix time in nanoseconds, the unit tuios stamps mail with.
fn unix_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

fn run_jump(tuios: &Tuios, app: &App, key: &model::Key) -> Result<()> {
    for cmd in app::jump_commands(app.current_session.as_deref(), key) {
        tuios.exec(&cmd)?;
    }
    Ok(())
}
