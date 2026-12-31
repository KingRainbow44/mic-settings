//! Gives only the DLL a static C runtime, the audio engine may not find the shared one.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let is_msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    if !is_msvc {
        return;
    }

    for argument in [
        "/NODEFAULTLIB:msvcrt.lib",
        "/NODEFAULTLIB:vcruntime.lib",
        "/NODEFAULTLIB:libucrt.lib",
        "/DEFAULTLIB:libcmt.lib",
        "/DEFAULTLIB:libvcruntime.lib",
        "/DEFAULTLIB:ucrt.lib",
        // It asks for PRIVATE exports, and rustc can't mark them.
        "/IGNORE:4104",
    ] {
        println!("cargo::rustc-link-arg-cdylib={argument}");
    }
}
