//! The linker writes the addresses of the engine as short as they are.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-link-arg-cdylib=--compress-relocations");
}
