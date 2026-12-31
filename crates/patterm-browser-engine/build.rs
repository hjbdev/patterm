fn main() {
    #[cfg(target_os = "linux")]
    {
        // On Linux, `libcef.so` intercepts `close` via `dlsym(RTLD_NEXT, "close")`,
        // so `libcef.so` must appear BEFORE `libc.so.6` in `DT_NEEDED`, and
        // `$ORIGIN` RPATH lets the bundled sidecar find its sibling `libcef.so`.
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        println!("cargo:rustc-link-arg=-Wl,--no-as-needed");
        println!("cargo:rustc-link-arg=-lcef");
    }
}
