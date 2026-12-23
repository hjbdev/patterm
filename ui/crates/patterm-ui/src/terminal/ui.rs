//! What the person does with a terminal's screen: cell selection, in-view search, and the
//! revision used to invalidate the GPU compositor when either changes.
//!
//! The v3 binary protocol only carries the viewport the host is showing, so both features
//! are viewport-scoped. Scrolling (`patterm:terminal:wheel`) makes earlier lines part of
//! that viewport; searching there works exactly as it does on the visible screen.

use rune::TextEdit;

use super::Terminal;
use super::protocol::{
    FLAG_HIDDEN, FLAG_LEADING_WIDE_SPACER, FLAG_WIDE, FLAG_WIDE_SPACER, TerminalGrid,
};

/// A cell in the current grid viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct CellPoint {
    pub row: u16,
    pub col: u16,
}

impl CellPoint {
    pub fn new(row: u16, col: u16) -> Self {
        Self { row, col }
    }
}

/// A mouse selection from `anchor` to `cursor`, inclusive of both cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermSelection {
    pub anchor: CellPoint,
    pub cursor: CellPoint,
}

impl TermSelection {
    pub fn normalized(self) -> (CellPoint, CellPoint) {
        if (self.anchor.row, self.anchor.col) <= (self.cursor.row, self.cursor.col) {
            (self.anchor, self.cursor)
        } else {
            (self.cursor, self.anchor)
        }
    }

    /// Whether the cell is inside the selection. A selection that has not left its anchor
    /// cell counts as empty, matching a click without a drag.
    pub fn is_empty(self) -> bool {
        self.anchor == self.cursor
    }

    pub fn contains(self, row: u16, col: u16) -> bool {
        let (start, end) = self.normalized();
        if (row, col) < (start.row, start.col) || (row, col) > (end.row, end.col) {
            return false;
        }
        row > start.row || col >= start.col
    }
}

/// One hit of the in-view search, in grid cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermMatch {
    pub row: u16,
    pub col: u16,
    /// Number of cells the match covers.
    pub len: u16,
}

impl TermMatch {
    pub fn contains(&self, row: u16, col: u16) -> bool {
        row == self.row && col >= self.col && col < self.col.saturating_add(self.len)
    }
}

/// Search bar state (`FindBar`).
#[derive(Clone, Debug)]
pub struct TerminalSearch {
    pub open: bool,
    pub edit: TextEdit,
    pub case_sensitive: bool,
    pub matches: Vec<TermMatch>,
    /// Index into `matches` of the match the next/previous buttons landed on.
    pub current: usize,
}

impl Default for TerminalSearch {
    fn default() -> Self {
        Self {
            open: false,
            edit: TextEdit::new(""),
            case_sensitive: false,
            matches: Vec::new(),
            current: 0,
        }
    }
}

impl TerminalSearch {
    pub fn query(&self) -> &str {
        &self.edit.text
    }

    pub fn active(&self) -> Option<usize> {
        (!self.matches.is_empty()).then(|| self.current.min(self.matches.len() - 1))
    }
}

/// Interaction state, invalidated through `revision`.
#[derive(Clone, Debug)]
pub struct TerminalUiState {
    pub selection: Option<TermSelection>,
    pub search: TerminalSearch,
    #[cfg(target_os = "android")]
    pub line: TextEdit,
    #[cfg(target_os = "android")]
    pub mask_line: bool,
    revision: u64,
}

impl Default for TerminalUiState {
    fn default() -> Self {
        Self {
            selection: None,
            search: TerminalSearch::default(),
            #[cfg(target_os = "android")]
            line: TextEdit::new(""),
            #[cfg(target_os = "android")]
            mask_line: false,
            revision: 1,
        }
    }
}

impl TerminalUiState {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn touch(&mut self) {
        self.revision = self.revision.wrapping_add(1).max(1);
    }

    /// Whether the cell is inside a search hit, and whether it is the active hit.
    pub fn search_hit(&self, row: u16, col: u16) -> Option<bool> {
        if !self.search.open || self.search.matches.is_empty() {
            return None;
        }
        // Compositing calls this for every cell. Hits are ordered and disjoint.
        let hits = &self.search.matches;
        let index = hits.partition_point(|hit| (hit.row, hit.col) <= (row, col)).checked_sub(1)?;
        hits[index].contains(row, col).then_some(index == self.search.current)
    }
}

fn is_spacer(flags: u16) -> bool {
    flags & (FLAG_WIDE_SPACER | FLAG_LEADING_WIDE_SPACER) != 0
}

impl TerminalGrid {
    /// The web address a program linked a cell to. Other kinds of link, such as files, aren't
    /// opened, and hidden text doesn't count.
    pub fn link_at(&self, at: CellPoint) -> Option<&str> {
        let cell = self.cell(at.col, at.row).filter(|cell| cell.flags & FLAG_HIDDEN == 0)?;
        let link = cell.hyperlink.as_deref()?;
        let (scheme, _) = link.split_once("://")?;
        (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            .then_some(link)
    }
}

impl Terminal {
    /// Starts a new selection at the pressed cell, replacing any earlier one.
    pub fn begin_selection(&mut self, row: u16, col: u16) {
        let (cols, rows) = self.screen.size();
        if row >= rows || col >= cols {
            return;
        }
        let point = CellPoint::new(row, col);
        self.ui.selection = Some(TermSelection {
            anchor: point,
            cursor: point,
        });
        self.ui.touch();
    }

    /// Extends the active selection to the cell under the pointer.
    pub fn extend_selection(&mut self, row: u16, col: u16) {
        let (cols, rows) = self.screen.size();
        let row = row.min(rows.saturating_sub(1));
        let col = col.min(cols.saturating_sub(1));
        let Some(selection) = self.ui.selection.as_mut() else {
            return;
        };
        let next = CellPoint::new(row, col);
        if selection.cursor != next {
            selection.cursor = next;
            self.ui.touch();
        }
    }

    /// The selected text, rows joined with newlines and each row's trailing blanks trimmed,
    /// as the host's own `selection_text` returns it. `None` for a click with no drag.
    pub fn selection_text(&self) -> Option<String> {
        let selection = self.ui.selection?;
        if selection.is_empty() {
            return None;
        }
        let (start, end) = selection.normalized();
        self.screen.with(|grid| {
            let mut lines = Vec::with_capacity(usize::from(end.row - start.row) + 1);
            for row in start.row..=end.row {
                let from = if row == start.row { start.col } else { 0 };
                let to = if row == end.row {
                    end.col
                } else {
                    grid.cols.saturating_sub(1)
                };
                let mut line = String::new();
                for col in from..=to {
                    let Some(cell) = grid.cell(col.min(grid.cols.saturating_sub(1)), row) else {
                        continue;
                    };
                    if is_spacer(cell.flags) {
                        continue;
                    }
                    line.push(cell.ch);
                }
                let trimmed = line.trim_end_matches(' ');
                lines.push(trimmed.to_owned());
            }
            Some(lines.join("\n"))
        })
    }

    pub fn clear_selection(&mut self) {
        if self.ui.selection.take().is_some() {
            self.ui.touch();
        }
    }

    /// Drops a selection that never left its first cell (a plain click).
    pub fn collapse_empty_selection(&mut self) {
        if self.ui.selection.is_some_and(TermSelection::is_empty) {
            self.ui.selection = None;
            self.ui.touch();
        }
    }

    /// Recomputes the search hits from the current viewport. [`Terminal::follow_output`] calls it
    /// after new output.
    pub fn refresh_search(&mut self) {
        let query = self.ui.search.query().to_owned();
        let case_sensitive = self.ui.search.case_sensitive;
        if query.is_empty() {
            if !self.ui.search.matches.is_empty() {
                self.ui.search.matches.clear();
                self.ui.search.current = 0;
                self.ui.touch();
            }
            return;
        }
        let needle: Vec<char> = if case_sensitive {
            query.chars().collect()
        } else {
            query.chars().flat_map(char::to_lowercase).collect()
        };
        let matches = self.screen.with(|grid| {
            let mut matches = Vec::new();
            // Keep the source cell for every folded character. A single cell can
            // expand to multiple characters or occupy two columns.
            let mut chars = Vec::with_capacity(usize::from(grid.cols));
            let mut columns = Vec::with_capacity(usize::from(grid.cols));
            for row in 0..grid.rows {
                chars.clear();
                columns.clear();
                for col in 0..grid.cols {
                    let Some(cell) = grid.cell(col, row) else {
                        continue;
                    };
                    if is_spacer(cell.flags) {
                        continue;
                    }
                    if case_sensitive {
                        chars.push(cell.ch);
                    } else {
                        chars.extend(cell.ch.to_lowercase());
                    }
                    columns.resize(chars.len(), col);
                }
                let mut at = 0;
                while at + needle.len() <= chars.len() {
                    if chars[at..at + needle.len()] == needle[..] {
                        let col = columns[at];
                        let last = columns[at + needle.len() - 1];
                        let wide =
                            grid.cell(last, row).is_some_and(|cell| cell.flags & FLAG_WIDE != 0);
                        let end = last.saturating_add(if wide { 2 } else { 1 }).min(grid.cols);
                        matches.push(TermMatch {
                            row,
                            col,
                            len: end - col,
                        });
                        at += needle.len();
                    } else {
                        at += 1;
                    }
                }
            }
            matches
        });
        if self.ui.search.matches == matches {
            return;
        }
        self.ui.search.matches = matches;
        if self.ui.search.current >= self.ui.search.matches.len() {
            self.ui.search.current = self.ui.search.matches.len().saturating_sub(1);
        }
        self.ui.touch();
    }

    /// Moves the active hit forward or backward, wrapping at either end.
    pub fn step_search(&mut self, forward: bool) {
        let total = self.ui.search.matches.len();
        if total == 0 {
            return;
        }
        self.ui.search.current = if forward {
            (self.ui.search.current + 1) % total
        } else {
            (self.ui.search.current + total - 1) % total
        };
        self.ui.touch();
    }

    pub fn toggle_search(&mut self, open: bool) {
        self.ui.search.open = open;
        if !open {
            self.ui.search.matches.clear();
            self.ui.search.current = 0;
        } else if !self.ui.search.query().is_empty() {
            self.refresh_search();
        }
        self.ui.touch();
    }

    pub fn set_search_case_sensitive(&mut self, case_sensitive: bool) {
        self.ui.search.case_sensitive = case_sensitive;
        self.refresh_search();
    }
}

#[cfg(test)]
mod tests {
    use crate::terminal::{Terminal, TerminalGrid};

    fn put(grid: &mut TerminalGrid, row: u16, col: u16, text: &str) {
        let cols = grid.cols;
        for (i, ch) in text.chars().enumerate() {
            let col = col + i as u16;
            if let Some(cell) =
                grid.cells.get_mut(usize::from(row) * usize::from(cols) + usize::from(col))
            {
                cell.ch = ch;
            }
        }
    }

    #[test]
    fn selection_copies_whole_cells_and_trims_row_tails() {
        let mut grid = TerminalGrid::empty(12, 3);
        put(&mut grid, 0, 0, "hello   ");
        put(&mut grid, 1, 0, "world   ");
        let mut terminal = Terminal::from(grid);
        terminal.begin_selection(0, 1);
        assert_eq!(terminal.selection_text(), None, "a click is not a selection");
        terminal.extend_selection(1, 2);
        assert_eq!(terminal.selection_text().as_deref(), Some("ello\nwor"));
    }

    #[test]
    fn selection_orders_backwards_drags() {
        let mut grid = TerminalGrid::empty(8, 2);
        put(&mut grid, 0, 0, "abcdef");
        put(&mut grid, 1, 0, "ghijkl");
        let mut terminal = Terminal::from(grid);
        terminal.begin_selection(1, 2);
        terminal.extend_selection(0, 3);
        assert_eq!(terminal.selection_text().as_deref(), Some("def\nghi"));
    }

    #[test]
    fn search_finds_all_viewport_hits_and_wraps() {
        let mut grid = TerminalGrid::empty(20, 2);
        put(&mut grid, 0, 0, "vite dev vite");
        put(&mut grid, 1, 0, "VITE upper");
        let mut terminal = Terminal::from(grid);
        terminal.ui.search.open = true;
        terminal.ui.search.edit.text = "vite".into();
        terminal.refresh_search();
        let hits: Vec<_> =
            terminal.ui.search.matches.iter().map(|hit| (hit.row, hit.col)).collect();
        assert_eq!(hits, vec![(0, 0), (0, 9), (1, 0)]);
        assert_eq!(terminal.ui.search_hit(0, 0), Some(true));
        terminal.step_search(true);
        assert_eq!(terminal.ui.search_hit(0, 9), Some(true));
        terminal.step_search(true);
        terminal.step_search(true);
        assert_eq!(terminal.ui.search_hit(0, 0), Some(true), "wraps to the first hit");
    }

    #[test]
    fn search_maps_wide_and_case_expanded_characters_to_columns() {
        let mut grid = TerminalGrid::empty(8, 1);
        put(&mut grid, 0, 0, "İ界 x");
        grid.cells[1].flags = super::FLAG_WIDE;
        grid.cells[2].flags = super::FLAG_WIDE_SPACER;
        let mut terminal = Terminal::from(grid);
        assert!(terminal.ui.search.active().is_none());
        terminal.ui.search.open = true;
        terminal.ui.search.edit.text = "界x".into();
        terminal.refresh_search();
        for col in 1..=3 {
            assert_eq!(terminal.ui.search_hit(0, col), Some(true));
        }
        assert_eq!(terminal.ui.search_hit(0, 4), None);
        terminal.ui.search.edit.text = "İ".into();
        terminal.refresh_search();
        assert_eq!(terminal.ui.search_hit(0, 0), Some(true));
        assert_eq!(terminal.ui.search_hit(0, 1), None);
    }

    #[test]
    fn search_honours_match_case() {
        let mut grid = TerminalGrid::empty(20, 1);
        put(&mut grid, 0, 0, "Vite vite");
        let mut terminal = Terminal::from(grid);
        terminal.ui.search.open = true;
        terminal.ui.search.edit.text = "vite".into();
        terminal.set_search_case_sensitive(true);
        assert_eq!(terminal.ui.search.matches.len(), 1);
        terminal.set_search_case_sensitive(false);
        assert_eq!(terminal.ui.search.matches.len(), 2);
    }
}
