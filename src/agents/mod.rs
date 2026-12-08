//! `sirens agents`: a read-only map of the tuios agents, one node per agent pane.

pub mod app;
pub mod layout;
pub mod model;
pub mod render;
pub mod tuios;

use anyhow::{Context, Result};
use crate::term::MouseCapture;
use app::{Action, App, Dir};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use model::Agent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::path::PathBuf;
use std::time::Duration;

/// Where the agent list comes from.
pub enum Source {
    Tuios,
    File(PathBuf),
}

impl Source {
    fn load(&self) -> Result<Vec<Agent>> {
        let json = match self {
            Source::Tuios => tuios::list_agents()?,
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
    render::draw(&mut buf, area, &l, &render::View { scroll: 0, sel: None, detail: None, hint: "" });
    print!("{}", render::to_text(&buf));
    Ok(())
}

const HINT: &str = "↑↓←→ move   Tab next   n needs you   Enter or click selected: jump to pane   PgUp PgDn scroll   r refresh   q quit";
const WHEEL: u16 = 3;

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
    let mut app = App::new(Vec::new(), debug_clicks, std::env::var("TUIOS_SESSION").ok().filter(|s| !s.is_empty()));
    match source.load() {
        Ok(a) => app.agents = a,
        Err(e) => app.say(format!("{e:#}"), None),
    }
    loop {
        let size = terminal.size()?;
        let l = app.layout(size.width);
        app.scroll = app.scroll.min(App::max_scroll(&l, size.height));
        let (sel, detail) = (app.index(&l), app.detail(&l));
        let scroll = app.scroll;
        let hint = app.message().unwrap_or(HINT).to_string();
        terminal.draw(|f| {
            let area = f.area();
            render::draw(f.buffer_mut(), area, &l, &render::View { scroll, sel, detail, hint: &hint });
        })?;

        // Wake up now and then so a message can expire without a key press.
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        let page = App::page(size.height);
        let mut action = Action::None;
        match event::read()? {
            Event::Key(k) if k.kind == KeyEventKind::Press => match k.code {
                KeyCode::Char('q') => break,
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                KeyCode::Esc => app.sel = None,
                KeyCode::Char('r') => match source.load() {
                    Ok(a) => {
                        app.set_agents(a, size.width);
                        app.say("refreshed", Some(Duration::from_secs(2)));
                    }
                    // Keep the last good map on screen and say what failed.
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
            Event::Mouse(m) => match m.kind {
                MouseEventKind::Down(MouseButton::Left) => action = app.click(&l, m.column, m.row, (size.width, size.height)),
                MouseEventKind::ScrollDown => app.scroll = app.scroll.saturating_add(WHEEL),
                MouseEventKind::ScrollUp => app.scroll = app.scroll.saturating_sub(WHEEL),
                _ => {}
            },
            _ => {} // resize and everything else just redraws
        }

        if let Action::Jump(key) = action {
            match run_jump(&app, &key) {
                Ok(()) => app.say(format!("jumped to {}", key.short()), Some(Duration::from_secs(3))),
                Err(e) => app.say(format!("jump failed: {e:#}"), Some(Duration::from_secs(8))),
            }
        }
    }
    Ok(())
}

fn run_jump(app: &App, key: &model::Key) -> Result<()> {
    for cmd in app::jump_commands(app.current_session.as_deref(), key) {
        tuios::exec(&cmd)?;
    }
    Ok(())
}
