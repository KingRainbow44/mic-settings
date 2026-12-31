//! Links the C runtime in, and puts what the GPU helper loads beside the program.

use std::path::Path;
use std::{env, fs, io};

const LIBRARIES: &str = "../../tools";
const FILES: [&str; 3] = [
    "../../crates/gpu/net/gpu_net.onnx",
    "../../tools/onnxruntime/onnxruntime.dll",
    "../../tools/onnxruntime/DirectML.dll",
];

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return Ok(());
    }

    if env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        link_the_c_runtime_in();
    }

    println!("cargo::rerun-if-changed={}", FILES[0]);
    // A path that isn't there yet would run us on every build, and this folder always is.
    println!("cargo::rerun-if-changed={LIBRARIES}");
    let own_folder = env::var_os("OUT_DIR").expect("cargo sets it");
    let mut folders = Path::new(&own_folder).ancestors();
    let build = folders.find(|folder| folder.ends_with("build"));
    let beside_program = build
        .and_then(Path::parent)
        .expect("cargo keeps our folder in 'build'");
    for file in FILES.map(Path::new) {
        // The libraries are only there after 'tools/fetch-onnxruntime.ps1'.
        if file.exists() {
            let name = file.file_name().expect("each path ends in a name");
            fs::copy(file, beside_program.join(name))?;
        }
    }

    Ok(())
}

/// A fresh Windows has no VCRUNTIME140.dll, and without it the program doesn't start.
fn link_the_c_runtime_in() {
    // Keep in sync with the build script of 'crates/apo'.
    for argument in [
        "/NODEFAULTLIB:msvcrt.lib",
        "/NODEFAULTLIB:vcruntime.lib",
        "/NODEFAULTLIB:libucrt.lib",
        "/DEFAULTLIB:libcmt.lib",
        "/DEFAULTLIB:libvcruntime.lib",
        "/DEFAULTLIB:ucrt.lib",
    ] {
        println!("cargo::rustc-link-arg-bins={argument}");
    }
}
