//! Binary v2/v3 terminal grid decoder and cross-backend `wgpu` cell/glyph compositor.

pub mod compositor;
pub mod protocol;
pub mod ui;

pub use compositor::{TERM_SLOT, TerminalCompositor, cell_metrics_pt};
pub use protocol::{TermCell, TermCursor, TermCursorShape, TerminalGrid};
pub use ui::{CellPoint, TermMatch, TermSelection, TerminalSearch, TerminalUiState};

/// Supplies the active terminal grid for the GPU compositor without coupling `terminal` to `state`.
pub trait TerminalProvider {
    fn terminal_font_pt(&self, mobile: bool) -> f32;
    fn terminal_grid_for_compositor(&self) -> Option<&TerminalGrid>;
}
