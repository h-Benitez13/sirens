//! Terminal pieces shared by the boards.

use anyhow::Result;
use crossterm::event;
use std::io::{stdout, Write};

/// Turns mouse reporting on for as long as it lives, and off again on drop.
pub(crate) struct MouseCapture;

impl MouseCapture {
    pub(crate) fn new() -> Result<Self> {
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
