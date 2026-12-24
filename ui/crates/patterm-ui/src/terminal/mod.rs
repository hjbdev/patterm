//! Binary v2/v3 terminal grid decoder and cross-backend `wgpu` cell/glyph compositor.

pub mod compositor;
pub mod protocol;
mod screen;
pub mod ui;

pub use compositor::{PAD_X, PAD_Y, TERM_SLOT, TerminalCompositor, cell_metrics_pt};
pub use protocol::{TermCell, TermCursor, TermCursorShape, TerminalGrid};
pub use screen::{Terminal, TerminalFeeds, TerminalScreen};
pub use ui::{CellPoint, TermMatch, TermSelection, TerminalSearch, TerminalUiState};

/// Supplies the terminals on show for the GPU compositor without coupling `terminal` to `state`.
pub trait TerminalProvider {
    fn terminal_font_pt(&self, mobile: bool) -> f32;
    /// The terminal a [`TERM_SLOT`] shows, by the tag its element put in its effect data.
    fn terminal_tagged(&self, tag: f32) -> Option<&Terminal>;
}
