//! Builds the vendored llama.cpp's CPU backend as static libraries, and the
//! C bridge that keeps its parameter structs out of Rust.

use std::path::Path;

const SOURCE: &str = "vendor/llama.cpp";

fn main() {
    println!("cargo:rerun-if-changed=bridge.c");
    println!("cargo:rerun-if-changed={SOURCE}");

    // Release even in debug builds: unoptimised inference is unusably slow.
    // GGML_NATIVE targets this machine's CPU; the server is built on the host
    // it runs on. Vectors depend on the compiler as well as the source: GCC
    // 11.4, which built node-llama-cpp's binaries, reproduces the stored
    // vectors bit for bit, and GCC 16 differs in ggml-cpu/ops.cpp by a cosine
    // of about 1e-4.
    let out = cmake::Config::new(SOURCE)
        .profile("Release")
        .define("BUILD_SHARED_LIBS", "OFF")
        .define("GGML_NATIVE", "ON")
        .define("GGML_OPENMP", "OFF")
        .define("LLAMA_BUILD_COMMON", "OFF")
        .define("LLAMA_BUILD_TESTS", "OFF")
        .define("LLAMA_BUILD_EXAMPLES", "OFF")
        .define("LLAMA_BUILD_TOOLS", "OFF")
        .define("LLAMA_BUILD_SERVER", "OFF")
        .define("LLAMA_BUILD_APP", "OFF")
        .build_target("llama")
        .build();

    cc::Build::new()
        .file("bridge.c")
        .include(Path::new(SOURCE).join("include"))
        .include(Path::new(SOURCE).join("ggml/include"))
        .flag("-std=c11")
        .warnings_into_errors(true)
        .compile("patterm_llama_bridge");

    let build = out.join("build");
    println!(
        "cargo:rustc-link-search=native={}",
        build.join("src").display()
    );
    println!(
        "cargo:rustc-link-search=native={}",
        build.join("ggml/src").display()
    );
    for library in ["llama", "ggml", "ggml-cpu", "ggml-base"] {
        println!("cargo:rustc-link-lib=static={library}");
    }
    // MSVC links its C++ runtime itself.
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => println!("cargo:rustc-link-lib=dylib=c++"),
        Ok("windows") => {}
        _ => println!("cargo:rustc-link-lib=dylib=stdc++"),
    }
}
