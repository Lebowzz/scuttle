//! Terminal emulation shared by the daemon and the window, plus the window-side `Pane`.
//!
//! The daemon owns the PTY and a full emulator per pane (so it can answer terminal queries while no window
//! is attached and can snapshot the screen for a newly attached window). The window keeps its own emulator,
//! fed by the daemon's byte stream, purely for rendering and selection.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::{Config, Term};

use crate::claude::ClaudeState;
use crate::client::{Client, PaneHandle};
use crate::proto;

pub struct Size {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub type PtyWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// Receives events from the emulator. In the daemon `writer` is set and terminal queries (cursor position,
/// device attributes…) are answered into the PTY; in the window it is `None`, because the daemon already
/// answered and a second reply would reach the shell twice.
#[derive(Clone)]
pub struct Listener {
    pub writer: Option<PtyWriter>,
    pub title: Arc<Mutex<String>>,
    pub ctx: Option<egui::Context>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(s) => {
                if let Some(w) = &self.writer {
                    if let Ok(mut w) = w.lock() {
                        let _ = w.write_all(s.as_bytes());
                        let _ = w.flush();
                    }
                }
            }
            Event::Title(t) => *self.title.lock().unwrap() = t,
            Event::ResetTitle => self.title.lock().unwrap().clear(),
            Event::Wakeup => {
                if let Some(c) = &self.ctx {
                    c.request_repaint();
                }
            }
            _ => {}
        }
    }
}

pub fn new_term(cols: usize, rows: usize, listener: Listener) -> Term<Listener> {
    let config = Config { scrolling_history: 5_000, ..Config::default() };
    Term::new(config, &Size { cols, rows }, listener)
}

pub struct Pane {
    pub id: u64,
    pub term: Arc<Mutex<Term<Listener>>>,
    client: Arc<Client>,
    title: Arc<Mutex<String>>,
    exited: Arc<AtomicBool>,
    pub cols: usize,
    pub rows: usize,
    /// Pane was launched as a Claude session (`claude` command).
    pub launched_claude: bool,
    pub label: String,
    pub claude: ClaudeState,
    pub state_since: Instant,
    /// Runs a command of its own (`scut ctl run`): ending by itself is normal, it is not brought back.
    pub one_off: bool,
    born: Instant,
    /// When Enter or Ctrl+D was last sent: a shell ending right after was told to.
    last_enter: std::cell::Cell<Option<Instant>>,
}

impl Pane {
    pub fn new(id: u64, h: PaneHandle, client: Arc<Client>, launched_claude: bool, label: String) -> Self {
        let (cols, rows) = {
            let t = h.term.lock().unwrap();
            (t.columns(), t.screen_lines())
        };
        Self {
            id,
            term: h.term,
            client,
            title: h.title,
            exited: h.exited,
            cols,
            rows,
            launched_claude,
            label,
            claude: ClaudeState::None,
            state_since: Instant::now(),
            one_off: false,
            born: Instant::now(),
            last_enter: std::cell::Cell::new(None),
        }
    }

    pub fn write(&self, bytes: &[u8]) {
        if bytes.iter().any(|b| matches!(b, b'\r' | b'\n' | 4)) {
            self.last_enter.set(Some(Instant::now()));
        }
        // Typing while scrolled back in history jumps to the live screen, like every terminal.
        if let Ok(mut t) = self.term.lock() {
            if t.grid().display_offset() > 0 {
                t.scroll_display(alacritty_terminal::grid::Scroll::Bottom);
            }
        }
        self.client.send(proto::pane_frame(proto::C_INPUT, self.id, bytes));
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        if cols == self.cols && rows == self.rows || cols < 2 || rows < 1 {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        self.client.send(proto::json_frame(
            proto::C_RESIZE,
            &serde_json::json!({ "pane": self.id, "cols": cols, "rows": rows }),
        ));
        self.term.lock().unwrap().resize(Size { cols, rows });
    }

    /// Ask the daemon to kill this pane's shell. Dropping a `Pane` does NOT do this: closing the window
    /// must leave the sessions running.
    pub fn kill(&self) {
        self.client.send(proto::json_frame(proto::C_KILL, &serde_json::json!({ "pane": self.id })));
    }

    pub fn title(&self) -> String {
        self.title.lock().unwrap().clone()
    }

    /// The shell ended without the user asking for it (Windows closes every pwsh when the Store updates PowerShell).
    /// `in_claude`: a Claude session is running in it.
    pub fn was_killed(&self, in_claude: bool) -> bool {
        killed(self.one_off, in_claude, self.last_enter.get().map(|t| t.elapsed()))
    }

    /// How long to wait before replacing a killed shell: whatever killed it may still be busy, and one that dies
    /// at once is not retried in a tight loop.
    pub fn revive_delay(&self) -> Duration {
        Duration::from_secs(if self.born.elapsed() < Duration::from_secs(10) { 30 } else { 3 })
    }

    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::Relaxed)
    }

    /// Plain text of the visible screen, one String per row.
    pub fn visible_lines(&self) -> Vec<String> {
        let term = self.term.lock().unwrap();
        let grid = term.grid();
        let mut out = Vec::with_capacity(self.rows);
        for row in 0..self.rows as i32 {
            let mut s = String::with_capacity(self.cols);
            for col in 0..self.cols {
                let c = grid[Point::new(Line(row), Column(col))].c;
                s.push(if c == '\0' { ' ' } else { c });
            }
            out.push(s.trim_end().to_string());
        }
        out
    }
}

/// With Claude running Enter goes to Claude, so it says nothing about the shell.
fn killed(one_off: bool, claude: bool, since_enter: Option<Duration>) -> bool {
    claude || (!one_off && since_enter.map_or(true, |d| d > Duration::from_secs(5)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_exits_are_not_kills() {
        let s = Duration::from_secs;
        assert!(!killed(false, false, Some(s(1))), "exit + Enter");
        assert!(killed(false, false, Some(s(60))));
        assert!(killed(false, false, None));
        assert!(killed(false, true, Some(s(1))), "a prompt was just sent to Claude");
        assert!(!killed(true, false, None), "scut ctl run ended");
    }
}
