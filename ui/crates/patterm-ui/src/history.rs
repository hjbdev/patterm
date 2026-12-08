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

    pub fn install(on_popstate: impl Fn() + 'static) {
        let Some(win) = web_sys::window() else {
            return;
        };
        if let Ok(hist) = win.history() {
            let _ = hist.replace_state_with_url(&JsValue::from_str("home"), "", None);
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
            let _ = hist.push_state_with_url(&JsValue::from_str("detail"), "", None);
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
