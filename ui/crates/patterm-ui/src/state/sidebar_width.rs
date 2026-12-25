//! The docked desktop sidebar's width (`sidebarLayout.ts`): resizable between
//! `SIDEBAR_MIN_W` and `SIDEBAR_MAX_W`, narrowed to keep the workspace usable, and stored
//! per device. The browser shares the Vue client's `localStorage` key; the desktop app keeps
//! the width alongside its read-ahead preference.

use super::AppState;
use crate::ds::sz;

/// Dragging this far past the minimum folds the sidebar to the rail, as in editors.
pub const SNAP_TO_RAIL: f32 = 56.0;
/// One arrow-key step.
pub const STEP: f32 = 20.0;

const WEB_KEY: &str = "patterm.sidebar.width";
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
const FILE: &str = "sidebar-width";

/// The widest sidebar this window docks: it narrows to keep 720 pt of workspace (480 pt
/// on a touch tablet), but never below the minimum.
pub fn fit_width(window_w: f32) -> f32 {
    let workspace = if cfg!(target_os = "android") {
        480.0
    } else {
        720.0
    };
    (window_w - workspace).max(sz::SIDEBAR_MIN_W)
}

pub fn clamp(width: f32) -> f32 {
    width.clamp(sz::SIDEBAR_MIN_W, sz::SIDEBAR_MAX_W).round()
}

/// The stored preference, or the default when there is none or it is unreadable.
pub fn stored() -> f32 {
    load(WEB_KEY).map_or(sz::SIDEBAR_W, clamp)
}

#[cfg(not(target_os = "android"))]
fn usable(size: &f32) -> bool {
    size.is_finite() && *size > 0.0
}

/// A size the desktop app stored.
#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
pub(super) fn read_file(name: &str) -> Option<f32> {
    let path = super::preference_path(name)?;
    std::fs::read_to_string(path).ok()?.parse().ok().filter(usable)
}

impl AppState {
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    pub(crate) fn load_sidebar_width(&mut self) {
        if let Some(width) = read_file(FILE) {
            self.shell.sidebar_width = clamp(width);
        }
    }

    /// Avoid disk writes on every drag frame.
    pub(crate) fn remember_sidebar_width(&self) {
        #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
        if !self.shell.sidebar_resizing {
            self.write_size(FILE, self.shell.sidebar_width);
        }
    }

    /// Stores a size for the desktop app, except in demos and snapshots.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
    pub(super) fn write_size(&self, name: &str, size: f32) {
        if self.net.is_some()
            && let Some(path) = super::preference_path(name)
            && let Some(parent) = path.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = std::fs::write(path, size.to_string());
        }
    }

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
            save(WEB_KEY, width);
            self.remember_sidebar_width();
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod storage {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(inline_js = r#"
export function loadSize(key) {
  try { return Number(localStorage.getItem(key)); } catch { return NaN; }
}
export function saveSize(key, size) {
  try { localStorage.setItem(key, String(size)); } catch {}
}
"#)]
    extern "C" {
        #[wasm_bindgen(js_name = loadSize)]
        pub fn load_size(key: &str) -> f64;
        #[wasm_bindgen(js_name = saveSize)]
        pub fn save_size(key: &str, size: f64);
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn load(key: &str) -> Option<f32> {
    Some(storage::load_size(key) as f32).filter(usable)
}

#[cfg(target_arch = "wasm32")]
pub(super) fn save(key: &str, size: f32) {
    storage::save_size(key, f64::from(size));
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn load(_: &str) -> Option<f32> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn save(_: &str, _: f32) {}
