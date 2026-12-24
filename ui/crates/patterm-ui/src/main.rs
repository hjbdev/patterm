// No console window beside the app on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    patterm_ui::run_native();
}

#[cfg(target_arch = "wasm32")]
fn main() {}
