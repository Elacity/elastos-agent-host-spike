/// A library on a Mac carries a name for itself. By default that is the folder
/// it was built in, which would differ from build to build.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-cdylib-link-arg=-Wl,-install_name,direct-line");
    }
}
