//! `sirens agents`: a map of the tuios agents, one node per agent pane. It updates itself from
//! the daemon's event stream, and jumping to a pane is the only thing it does besides reading.

pub mod app;
pub mod events;
pub mod layout;
pub mod model;
pub mod render;
pub mod stream;
pub mod tuios;

use crate::term::MouseCapture;
use anyhow::{Context, Result};
use app::{Action, App, Dir};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use model::Agent;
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

/// Print one frame as plain text and exit. No terminal needed.
pub fn once(source: &Source, width: u16) -> Result<()> {
    let agents = source.load()?;
    let l = layout::layout(&agents, width);
    let area = Rect::new(0, 0, width, l.height + render::CHROME);
    let mut buf = Buffer::empty(area);
    render::draw(&mut buf, area, &l, &render::View::plain(""));
    print!("{}", render::to_text(&buf));
    Ok(())
}

const HINT: &str = "↑↓←→ move   Tab next   n needs you   Enter or click selected: jump to pane   PgUp PgDn scroll   r refresh   q quit";
const WHEEL: u16 = 3;
/// Wake up this often with nothing to do, only so a message or a flash can expire on screen.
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
        let l = app.layout(size.width);
        app.scroll = app.scroll.min(App::max_scroll(&l, size.height));
        if redraw {
            let (sel, detail, flash) = (app.index(&l), app.detail(&l), app.flashing(&l));
            let (scroll, link) = (app.scroll, app.link);
            let hint = app.message().unwrap_or(HINT).to_string();
            terminal.draw(|f| {
                let area = f.area();
                let view = render::View { scroll, sel, detail, flash: &flash, link, hint: &hint };
                render::draw(f.buffer_mut(), area, &l, &view);
            })?;
        }

        redraw = true;
        let msg = match rx.recv_timeout(IDLE_REDRAW) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let page = App::page(size.height);
        let mut action = Action::None;
        match msg {
            Msg::Link(link) => app.link = link,
            Msg::Agents(Ok(agents)) => app.set_agents(agents, size.width),
            // Keep the last good map on screen and say what failed.
            Msg::Agents(Err(e)) => app.say(format!("refresh failed: {e}"), Some(Duration::from_secs(8))),
            Msg::Input(Event::Key(k)) if k.kind == KeyEventKind::Press => match k.code {
                KeyCode::Char('q') => break,
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                KeyCode::Esc => app.sel = None,
                KeyCode::Char('r') => match source.load() {
                    Ok(a) => {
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

        if let Action::Jump(key) = action {
            match run_jump(&jumper, &app, &key) {
                Ok(()) => app.say(format!("jumped to {}", key.short()), Some(Duration::from_secs(3))),
                Err(e) => app.say(format!("jump failed: {e:#}"), Some(Duration::from_secs(8))),
            }
        }
    }
    Ok(())
}

fn run_jump(tuios: &Tuios, app: &App, key: &model::Key) -> Result<()> {
    for cmd in app::jump_commands(app.current_session.as_deref(), key) {
        tuios.exec(&cmd)?;
    }
    Ok(())
}
