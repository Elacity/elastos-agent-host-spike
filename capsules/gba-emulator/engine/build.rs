//! Makes the finished mGBA program a part that the Rust linker takes in.
//!
//! The program is the same file that Home's page used (see `UPSTREAM.md`). It
//! is a whole WebAssembly module with a memory, a stack and outside calls of
//! its own. `build/object.rs` turns it into an object file: every address in
//! it stands in one window of the app's memory, so the engine reaches nothing
//! else, and its outside calls end in this crate or stop the app. No C
//! compiler and no download is needed.

#[path = "src/numbers.rs"]
mod numbers;
#[path = "build/object.rs"]
mod object;
#[path = "build/plan.rs"]
mod plan;

use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/object.rs");
    println!("cargo:rerun-if-changed=build/plan.rs");
    println!("cargo:rerun-if-changed=src/numbers.rs");
    let engine = engine_file();
    println!("cargo:rerun-if-changed={}", engine.display());
    // On a computer's own target there is no engine: the crate has only its
    // interface there, for the tests of the app.
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("wasm32") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let program = fs::read(&engine).expect("the engine file");
    let made = object::convert(&program, &plan::PLAN).expect("the engine as an object file");
    let archive = object::archive("mgba.o", &made.object);
    fs::write(out.join("libmgba_engine.a"), archive).expect("write the object file");
    fs::write(out.join("mgba.image"), &made.image).expect("write the engine's first memory");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=mgba_engine");
}

/// Beside this file, or still in the folder of Home's page.
fn engine_file() -> PathBuf {
    let here = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let places = ["mgba.wasm"];
    let found = places.iter().map(|place| here.join(Path::new(place)));
    found
        .into_iter()
        .find(|path| path.is_file())
        .expect("mgba.wasm of the GBA engine")
}
