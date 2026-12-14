//! The docked desktop sidebar's width (`sidebarLayout.ts`): resizable between
//! `SIDEBAR_MIN_W` and `SIDEBAR_MAX_W`, narrowed to keep the workspace usable, and stored
//! per device. The browser shares the Vue client's `localStorage` key; the native app keeps
//! the width for the session.

use super::AppState;
use crate::ds::sz;

/// Dragging this far past the minimum folds the sidebar to the rail, as in editors.
pub const SNAP_TO_RAIL: f32 = 56.0;
/// One arrow-key step.
pub const STEP: f32 = 20.0;

/// The widest sidebar this window docks: it narrows to keep 720 pt of workspace (480 pt
/// on a touch tablet), but never below the minimum.
pub fn fit_width(window_w: f32) -> f32 {
    let workspace = if cfg!(target_os = "android") { 480.0 } else { 720.0 };
    (window_w - workspace).max(sz::SIDEBAR_MIN_W)
}

pub fn clamp(width: f32) -> f32 {
    width.clamp(sz::SIDEBAR_MIN_W, sz::SIDEBAR_MAX_W).round()
}

/// The stored preference, or the default when there is none or it is unreadable.
pub fn stored() -> f32 {
    load().filter(|w| w.is_finite() && *w > 0.0).map(clamp).unwrap_or(sz::SIDEBAR_W)
}

impl AppState {
    /// The width drawn: the stored preference, narrowed to what the window fits.
    pub fn shown_sidebar_width(&self, window_w: f32) -> f32 {
        self.shell.sidebar_width.min(fit_width(window_w))
    }

    /// Set and store the preferred width, bounded as the window shows it.
    pub fn set_sidebar_width(&mut self, width: f32, window_w: f32) {
        if !width.is_finite() {
            return;
        }
        let width = clamp(width).min(fit_width(window_w));
        if width != self.shell.sidebar_width {
            self.shell.sidebar_width = width;
            save(width);
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod storage {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(inline_js = r#"
const key = 'patterm.sidebar.width';
export function loadWidth() {
  try { return Number(localStorage.getItem(key)); } catch { return NaN; }
}
export function saveWidth(width) {
  try { localStorage.setItem(key, String(width)); } catch {}
}
"#)]
    extern "C" {
        #[wasm_bindgen(js_name = loadWidth)]
        pub fn load_width() -> f64;
        #[wasm_bindgen(js_name = saveWidth)]
        pub fn save_width(width: f64);
    }
}

#[cfg(target_arch = "wasm32")]
fn load() -> Option<f32> {
    Some(storage::load_width() as f32)
}

#[cfg(target_arch = "wasm32")]
fn save(width: f32) {
    storage::save_width(f64::from(width));
}

#[cfg(not(target_arch = "wasm32"))]
fn load() -> Option<f32> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn save(_: f32) {}
