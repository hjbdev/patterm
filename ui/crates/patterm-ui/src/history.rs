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

    #[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
export function pattermInstallApp(open) {
  navigator.serviceWorker?.addEventListener('message', (event) => {
    const data = event.data;
    if (data?.type === 'patterm:navigate' && typeof data.url === 'string') open(data.url);
  });
  // An installed app's shortcuts and links reuse its window; the first launch is this page's.
  let launched = false;
  window.launchQueue?.setConsumer(({ targetURL }) => {
    if (launched && targetURL) {
      const url = new URL(targetURL);
      if (url.origin === location.origin) open(url.pathname + url.search);
    }
    launched = true;
  });
  // The offline page, and push notifications once they are turned on.
  navigator.serviceWorker?.register('/sw.js', { updateViaCache: 'none' })
    .catch((error) => console.warn('Patterm offline support is unavailable', error));
}
// Windows reports AltGr as Ctrl+Alt, which Rune would turn into a shortcut. Left alone, the
// browser types the character instead. `pasting` hears a paste that holds files begin.
export function pattermFollowInput(pasting) {
  window.addEventListener('keydown', (event) => {
    if (event.ctrlKey && event.altKey && event.getModifierState('AltGraph') && [...event.key].length === 1) {
      event.stopImmediatePropagation();
    }
  }, true);
  window.addEventListener('paste', (event) => {
    if (event.clipboardData?.types.includes('Files')) pasting();
  }, true);
}
let shown = null;
export function pattermShowUnread(total) {
  if (shown === total) return;
  shown = total;
  // Chrome puts an installed app's name before its title unless the title starts with it.
  document.title = total ? `Patterm (${total})` : 'Patterm';
  (total ? navigator.setAppBadge?.(total) : navigator.clearAppBadge?.())?.catch(() => {});
}
"#)]
    extern "C" {
        #[wasm_bindgen(js_name = pattermInstallApp)]
        fn install_app(open: &Closure<dyn FnMut(String)>);
        #[wasm_bindgen(js_name = pattermFollowInput)]
        fn follow_input(pasting: &Closure<dyn FnMut()>);
        #[wasm_bindgen(js_name = pattermShowUnread)]
        pub fn show_unread(total: u32);
    }

    /// Calls `open` with the page a push notification or an app shortcut names.
    pub fn on_link(open: impl Fn(String) + 'static) {
        let open = Closure::<dyn FnMut(String)>::new(open);
        install_app(&open);
        open.forget();
    }

    /// Lets AltGr type, and calls `pasting` as each paste that holds files begins.
    pub fn on_paste(pasting: impl Fn() + 'static) {
        let pasting = Closure::<dyn FnMut()>::new(pasting);
        follow_input(&pasting);
        pasting.forget();
    }

    /// The page this one was opened at, once: the address goes back to the app's own, so a
    /// reload restores what is open by then.
    pub fn take_link() -> Option<String> {
        let win = web_sys::window()?;
        let loc = win.location();
        let path = loc.pathname().ok()?;
        let search = loc.search().ok().unwrap_or_default();
        let hash = loc.hash().ok().unwrap_or_default();
        let (base, page) = super::split_base(&path);
        if page.is_empty() {
            return None;
        }
        let history = win.history().ok()?;
        let state = history.state().unwrap_or_default();
        let _ = history.replace_state_with_url(&state, "", Some(&format!("{base}{hash}")));
        Some(format!("/{page}{search}"))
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
            if history_state().is_none() {
                let _ = hist.replace_state_with_url(&JsValue::from_str("home"), "", url.as_deref());
            }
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
        let is_mobile = win.inner_width().ok().and_then(|v| v.as_f64()).is_some_and(|w| w < 640.0);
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
    pub fn take_link() -> Option<String> {
        None
    }
}

pub use imp::{install, push_detail, sync_home, take_link};
#[cfg(target_arch = "wasm32")]
pub use imp::{on_link, on_paste, show_unread};

/// The app's own address and the page after it.
#[cfg(any(test, target_arch = "wasm32"))]
fn split_base(path: &str) -> (&str, &str) {
    const PREFIX: &str = "/experimental/";
    let at = if path.starts_with(PREFIX) {
        PREFIX.len()
    } else {
        1
    };
    path.split_at(at.min(path.len()))
}

/// Keep the server path intact, including deployments under a prefix. Only IDs
/// and navigation state go in the fragment, never drafts or transcript text.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Location {
    pub project: String,
    pub session: Option<String>,
    pub tab: crate::state::Tab,
    pub page: crate::state::context::ProjectPageKind,
    pub screen: crate::state::MobileScreen,
    pub section: crate::state::MobileSection,
    pub all: bool,
    pub bot: Option<String>,
    pub pty: Option<String>,
    pub worktree: Option<String>,
    /// The todo, scratchpad or imported conversation open on the project page.
    #[serde(default)]
    pub record: Option<String>,
    /// `session` is the agent of an automation that belongs to no project.
    #[serde(default)]
    pub workspace_run: bool,
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn read_location() -> Option<Location> {
    let hash = web_sys::window()?.location().hash().ok()?;
    let encoded = hash.strip_prefix("#rune=")?;
    let raw = js_sys::decode_uri_component(encoded).ok()?.as_string()?;
    serde_json::from_str(&raw).ok()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_location() -> Option<Location> {
    None
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn sync_location(s: &crate::state::AppState) {
    if !s.location_ready || s.conn != crate::state::ConnState::Live {
        return;
    }
    let Some(project) = s.selected_project_id.clone() else {
        return;
    };
    let location = Location {
        project,
        session: s.selected_session_id.clone(),
        tab: s.tab,
        page: s.context.page,
        screen: s.mobile_screen,
        section: s.shell.mobile_section,
        all: s.nav.sidebar.all_agents,
        bot: s.bots.selected_bot_id.clone(),
        pty: s.selected_pty_id.clone(),
        worktree: s.selected_worktree_id.clone(),
        record: s.open_record().cloned(),
        workspace_run: s.open_workspace_run().is_some(),
    };
    let Ok(raw) = serde_json::to_string(&location) else {
        return;
    };
    let Some(win) = web_sys::window() else { return };
    let hash = format!("#rune={}", js_sys::encode_uri_component(&raw));
    if win.location().hash().ok().as_ref() == Some(&hash) {
        return;
    }
    if let Ok(history) = win.history() {
        let state = history.state().unwrap_or_default();
        let _ = history.replace_state_with_url(&state, "", Some(&hash));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_link_is_split_from_the_address_the_app_is_served_at() {
        for (path, split) in [
            ("/", ("/", "")),
            ("/projects/p/agents/a", ("/", "projects/p/agents/a")),
            ("/experimental/", ("/experimental/", "")),
            ("/experimental/usage", ("/experimental/", "usage")),
        ] {
            assert_eq!(super::split_base(path), split);
        }
    }
}
