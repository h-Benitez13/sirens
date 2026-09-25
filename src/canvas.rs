//! The rataflow board. `render` stays a text frame. This is the canvas.

use crate::{Drawing, Style};
use anyhow::{bail, Context, Result};
use crossterm::event::{self, Event, KeyCode};
use rataflow::{Background, Controls, Edge, Flow, MiniMap, Node, StepEdge, Sugiyama, TextContent};
use std::io::{stdout, Write};
use std::time::Duration;

pub fn open(drawing: &Drawing) -> Result<()> {
    if drawing.nodes.is_empty() {
        bail!("drawing has no nodes; add a node before opening the canvas");
    }

    let mut flow = flow(drawing)?;
    let mut terminal = ratatui::try_init().context("cannot open the canvas in this terminal")?;
    let _mouse = MouseCapture::new()?;
    flow.request_fit_view();

    let result = (|| -> Result<()> {
        loop {
            terminal.draw(|frame| {
                let area = frame.area();
                frame.render_widget(Background::new(&flow), area);
                frame.render_widget(&mut flow, area);
                frame.render_widget(Controls::new(&flow), area);
                frame.render_widget(MiniMap::new(&flow), area);
            })?;

            if !event::poll(Duration::from_millis(50))? {
                continue;
            }
            match event::read()? {
                Event::Key(key) if key.code == KeyCode::Char('q') => break,
                Event::Key(key) => {
                    flow.handle_key_event(key);
                }
                Event::Mouse(mouse) => {
                    flow.handle_mouse_event(mouse);
                }
                _ => {}
            }
        }
        Ok(())
    })();

    ratatui::restore();
    result
}

fn flow(drawing: &Drawing) -> Result<Flow<TextContent, StepEdge>> {
    let nodes: Vec<Node<TextContent>> = drawing
        .nodes
        .iter()
        .map(|node| {
            let text = match (&node.file, node.line) {
                (Some(file), Some(line)) => format!("{}\n{}:{}", node.label, file, line),
                (Some(file), None) => format!("{}\n{}", node.label, file),
                _ => node.label.clone(),
            };
            Node::from_text(node.id.clone(), (0.0, 0.0), text)
        })
        .collect();

    let edges: Vec<Edge<StepEdge>> = drawing
        .edges
        .iter()
        .enumerate()
        .map(|(index, edge)| {
            let mut built = Edge::new(format!("e{index}"), edge.from.clone(), edge.to.clone())
                .with_label(edge_label(edge));
            if edge.style == Style::Return {
                built.animated = true;
            }
            built
        })
        .collect();

    let mut flow = Flow::with_graph(nodes, edges).context("cannot lay out this drawing")?;
    flow.apply_layout(Sugiyama::horizontal());
    Ok(flow)
}

fn edge_label(edge: &crate::Edge) -> String {
    match edge.style {
        Style::Call => edge.label.clone(),
        Style::Return => format!("return {}", edge.label),
    }
}

struct MouseCapture;

impl MouseCapture {
    fn new() -> Result<Self> {
        crossterm::execute!(stdout(), event::EnableMouseCapture)?;
        Ok(Self)
    }
}

impl Drop for MouseCapture {
    fn drop(&mut self) {
        let _ = crossterm::execute!(stdout(), event::DisableMouseCapture);
        let _ = stdout().flush();
    }
}
