use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=llama_bridge.c");
    println!("cargo:rerun-if-changed=.headers");
    println!("cargo:rerun-if-env-changed=LLAMA_LIB_DIR");
    let libs = env::var("LLAMA_LIB_DIR").expect("set LLAMA_LIB_DIR to the Node CPU build");
    let object = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("llama_bridge.o");
    assert!(
        Command::new("clang")
            .args([
                "-std=c11",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-I.headers/include",
                "-I.headers/ggml/include",
                "-c",
                "llama_bridge.c",
                "-o"
            ])
            .arg(&object)
            .status()
            .expect("run clang")
            .success()
    );
    println!("cargo:rustc-link-arg={}", object.display());
    println!("cargo:rustc-link-arg={libs}/libllama.v0.7.0.so");
    println!("cargo:rustc-link-arg={libs}/libggml.v0.7.0.so");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{libs}");
}
