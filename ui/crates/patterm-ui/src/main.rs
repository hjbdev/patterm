#[cfg(not(target_arch = "wasm32"))]
fn main() {
    patterm_ui::run_native();
}

#[cfg(target_arch = "wasm32")]
fn main() {}
