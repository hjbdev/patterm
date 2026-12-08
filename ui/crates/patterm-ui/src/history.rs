//! Browser History API integration (`pushState` / `popstate`) for mobile back navigation.

#[cfg(target_arch = "wasm32")]
mod imp {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::JsValue;
    use wasm_bindgen::closure::Closure;

    fn history_state() -> Option<String> {
        let win = web_sys::window()?;
        let hist = win.history().ok()?;
        hist.state().ok()?.as_string()
    }

    /// The page's exact current URL, including its base path.
    ///
    /// The app can be served from `/` or from a prefix such as
    /// `/experimental/`. History entries copy this URL so a push or replace
    /// keeps the prefix instead of resetting to `/`.
    fn current_url() -> Option<String> {
        let win = web_sys::window()?;
        let loc = win.location();
        let path = loc.pathname().ok()?;
        let search = loc.search().ok().unwrap_or_default();
        let hash = loc.hash().ok().unwrap_or_default();
        Some(format!("{path}{search}{hash}"))
    }

    pub fn install(on_popstate: impl Fn() + 'static) {
        let Some(win) = web_sys::window() else {
            return;
        };
        if let Ok(hist) = win.history() {
            let url = current_url();
            let _ = hist.replace_state_with_url(&JsValue::from_str("home"), "", url.as_deref());
        }
        let cb = Closure::<dyn FnMut(web_sys::PopStateEvent)>::new(move |_| {
            on_popstate();
        });
        let _ = win.add_event_listener_with_callback("popstate", cb.as_ref().unchecked_ref());
        cb.forget();
    }

    pub fn push_detail() {
        let Some(win) = web_sys::window() else {
            return;
        };
        let is_mobile = win
            .inner_width()
            .ok()
            .and_then(|v| v.as_f64())
            .is_some_and(|w| w < 640.0);
        if !is_mobile || history_state().as_deref() == Some("detail") {
            return;
        }
        if let Ok(hist) = win.history() {
            let url = current_url();
            let _ = hist.push_state_with_url(&JsValue::from_str("detail"), "", url.as_deref());
        }
    }

    pub fn sync_home() {
        if history_state().as_deref() != Some("detail") {
            return;
        }
        let Some(win) = web_sys::window() else {
            return;
        };
        if let Ok(hist) = win.history() {
            // Returns to the "home" entry, whose URL keeps the same base path.
            let _ = hist.back();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    pub fn install(_on_popstate: impl Fn() + 'static) {}
    pub fn push_detail() {}
    pub fn sync_home() {}
}

pub use imp::{install, push_detail, sync_home};
