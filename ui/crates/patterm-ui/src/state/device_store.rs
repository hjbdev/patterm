//! Small choices kept on this device: the browser's `localStorage`, or a file beside the
//! desktop app's other preferences. Android has no preferences folder, so they last until the
//! app closes. Only a live app reads or writes them, never demos, snapshots or tests.

use super::AppState;

impl AppState {
    fn stores_choices(&self) -> bool {
        self.net.is_some() && !cfg!(test)
    }

    pub(super) fn stored_choice(&self, key: &str) -> Option<String> {
        self.stores_choices().then(|| storage::load(key)).flatten()
    }

    pub(super) fn store_choice(&self, key: &str, value: &str) {
        if self.stores_choices() {
            storage::save(key, value);
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod storage {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(inline_js = r#"
export function loadChoice(key) {
  try { return localStorage.getItem(key) ?? undefined; } catch { return undefined; }
}
export function saveChoice(key, value) {
  try { localStorage.setItem(key, value); } catch {}
}
"#)]
    extern "C" {
        #[wasm_bindgen(js_name = loadChoice)]
        pub fn load(key: &str) -> Option<String>;
        #[wasm_bindgen(js_name = saveChoice)]
        pub fn save(key: &str, value: &str);
    }
}

#[cfg(target_os = "android")]
mod storage {
    pub fn load(_: &str) -> Option<String> {
        None
    }

    pub fn save(_: &str, _: &str) {}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "android")))]
mod storage {
    pub fn load(key: &str) -> Option<String> {
        std::fs::read_to_string(super::super::preference_path(key)?).ok()
    }

    pub fn save(key: &str, value: &str) {
        if let Some(path) = super::super::preference_path(key)
            && let Some(parent) = path.parent()
            && std::fs::create_dir_all(parent).is_ok()
        {
            let _ = std::fs::write(path, value);
        }
    }
}
