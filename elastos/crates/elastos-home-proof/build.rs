//! The example takes the way of `same_computer.rs`, which leaves its own exported function out
//! when it is told so.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(knows_its_home)");
    println!("cargo::rustc-cfg=knows_its_home");
    println!("cargo::rerun-if-changed=build.rs");
}
