//! Terminal output, kept out of UI state. The network thread writes a frame straight to its
//! terminal's [`TerminalScreen`] and wakes the window, and the compositor draws from there, so
//! output never commits a view. `AppState` holds only handles.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::protocol::{TerminalGrid, frame_process};
use super::ui::TerminalUiState;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A shared handle to one terminal's cells.
#[derive(Clone)]
pub struct TerminalScreen(Arc<Mutex<TerminalGrid>>);

impl TerminalScreen {
    /// Runs `f` on the cells. It holds the lock, so it must not reach for the same screen.
    pub fn with<R>(&self, f: impl FnOnce(&mut TerminalGrid) -> R) -> R {
        f(&mut lock(&self.0))
    }

    /// Holds the cells for drawing.
    pub(super) fn lock(&self) -> MutexGuard<'_, TerminalGrid> {
        lock(&self.0)
    }

    /// Columns and rows.
    pub fn size(&self) -> (u16, u16) {
        self.with(|grid| (grid.cols, grid.rows))
    }

    pub fn generation(&self) -> u64 {
        self.with(|grid| grid.generation)
    }

    pub fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// The screens of the terminals subscribed to, which the network thread writes to.
#[derive(Clone, Default)]
pub struct TerminalFeeds(Arc<Mutex<HashMap<String, TerminalScreen>>>);

impl TerminalFeeds {
    pub fn open(&self, process_id: &str, screen: &TerminalScreen) {
        lock(&self.0).insert(process_id.to_owned(), screen.clone());
    }

    pub fn close(&self, process_id: &str) {
        lock(&self.0).remove(process_id);
    }

    pub fn close_all(&self) {
        lock(&self.0).clear();
    }

    /// Applies a frame to its terminal's screen. Returns whether the screen changed.
    pub fn apply(&self, frame: &[u8]) -> bool {
        let Some(process_id) = frame_process(frame) else {
            return false;
        };
        let screen = lock(&self.0).get(process_id).cloned();
        screen.is_some_and(|screen| screen.with(|grid| grid.apply_bytes(frame)) == Ok(true))
    }
}

/// A terminal as the UI holds it: its screen, and what the person selected or searched for.
pub struct Terminal {
    pub screen: TerminalScreen,
    pub ui: TerminalUiState,
    /// The size and output [`Terminal::follow_output`] last saw.
    seen: ((u16, u16), u64),
}

impl From<TerminalGrid> for Terminal {
    fn from(grid: TerminalGrid) -> Self {
        Self {
            seen: ((grid.cols, grid.rows), grid.generation),
            screen: TerminalScreen(Arc::new(Mutex::new(grid))),
            ui: TerminalUiState::default(),
        }
    }
}

impl Terminal {
    /// A blank terminal for a process.
    pub fn new(process_id: &str, (cols, rows): (u16, u16)) -> Self {
        let mut grid = TerminalGrid::empty(cols, rows);
        process_id.clone_into(&mut grid.process_id);
        grid.into()
    }

    /// Brings the selection and search up to date with the output since the last call. Returns
    /// whether that changed anything a view shows.
    pub fn follow_output(&mut self) -> bool {
        let now = self.screen.with(|grid| ((grid.cols, grid.rows), grid.generation));
        if now == self.seen {
            return false;
        }
        let resized = now.0 != self.seen.0;
        self.seen = now;
        if resized {
            self.clear_selection();
        }
        let before = self.ui.revision();
        if self.ui.search.open {
            self.refresh_search();
        }
        resized || self.ui.revision() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::protocol::tests::snapshot;

    #[test]
    fn output_reaches_only_open_feeds_and_views_hear_of_it_only_when_they_show_it() {
        let feeds = TerminalFeeds::default();
        let mut terminal = Terminal::new("pty", (4, 2));
        assert!(!feeds.apply(&snapshot("pty", 1, 'a')));
        feeds.open("pty", &terminal.screen);
        assert!(!feeds.apply(&snapshot("other", 1, 'a')));
        assert!(feeds.apply(&snapshot("pty", 1, 'a')));
        assert!(!feeds.apply(&snapshot("pty", 1, 'a')), "a repeat changes nothing");
        assert_eq!(terminal.screen.with(|grid| grid.cells[0].ch), 'a');
        assert!(!terminal.follow_output(), "plain output is the compositor's alone");

        terminal.toggle_search(true);
        terminal.ui.search.edit.text = "b".into();
        terminal.refresh_search();
        feeds.apply(&snapshot("pty", 2, 'c'));
        assert!(!terminal.follow_output(), "no new hits");
        feeds.apply(&snapshot("pty", 3, 'b'));
        assert!(terminal.follow_output());
        assert_eq!(terminal.ui.search.matches.len(), 1);

        terminal.begin_selection(0, 0);
        terminal.screen.with(|grid| *grid = TerminalGrid::empty(6, 2));
        assert!(terminal.follow_output() && terminal.ui.selection.is_none());
        feeds.close("pty");
        assert!(!feeds.apply(&snapshot("pty", 4, 'd')));
    }
}
