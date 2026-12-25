//! The terminal drawer's height (`useTerminalDrawer.ts`): resizable between `MIN` and `MAX`,
//! lowered to leave the page above it usable, and stored per device as the sidebar's width is.

use super::{AppState, sidebar_width};

pub const DEFAULT: f32 = 280.0;
pub const MIN: f32 = 160.0;
pub const MAX: f32 = 640.0;
/// One arrow-key step.
pub const STEP: f32 = 20.0;
/// The page keeps this much above the drawer.
const PAGE_MIN: f32 = 200.0;
/// Seconds between the sizes sent to the terminal while its drawer is dragged.
const REFIT_EVERY: f64 = 0.1;

const WEB_KEY: &str = "patterm.terminalDrawer.height";
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
const FILE: &str = "terminal-drawer-height";

/// The tallest drawer a workspace card of this height docks, but never below the minimum.
pub fn fit(card_h: f32) -> f32 {
    (card_h - PAGE_MIN).clamp(MIN, MAX)
}

fn clamp(height: f32) -> f32 {
    height.clamp(MIN, MAX).round()
}

/// The stored preference, or the default when there is none or it is unreadable.
pub fn stored() -> f32 {
    sidebar_width::load(WEB_KEY).map_or(DEFAULT, clamp)
}

impl AppState {
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    pub(crate) fn load_drawer_height(&mut self) {
        if let Some(height) = sidebar_width::read_file(FILE) {
            self.shell.drawer_height = clamp(height);
        }
    }

    /// The height drawn: the stored preference, lowered to what the card fits.
    pub fn shown_drawer_height(&self, card_h: f32) -> f32 {
        self.shell.drawer_height.min(fit(card_h))
    }

    /// Set and store the preferred height, bounded as the card shows it.
    pub fn set_drawer_height(&mut self, height: f32, card_h: f32) {
        let height = clamp(height).min(fit(card_h));
        if height != self.shell.drawer_height {
            self.shell.drawer_height = height;
            sidebar_width::save(WEB_KEY, height);
            self.remember_drawer_height();
        }
    }

    /// Avoid disk writes on every drag frame, as for the sidebar.
    fn remember_drawer_height(&self) {
        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        if self.shell.drawer_refit_at.is_none() {
            self.write_size(FILE, self.shell.drawer_height);
        }
    }

    pub(crate) fn begin_drawer_resize(&mut self, now: f64) {
        self.shell.drawer_refit_at = Some(now + REFIT_EVERY);
    }

    /// Follows a drag, sizing the terminal's grid only every so often so its program isn't
    /// sent a resize for every row the edge crosses.
    pub(crate) fn drag_drawer_height(&mut self, height: f32, card_h: f32, now: f64) {
        self.set_drawer_height(height, card_h);
        if self.shell.drawer_refit_at.is_some_and(|at| now >= at) {
            self.begin_drawer_resize(now);
            self.refit_terminal();
        }
    }

    pub(crate) fn end_drawer_resize(&mut self) {
        self.shell.drawer_refit_at = None;
        self.remember_drawer_height();
    }
}
