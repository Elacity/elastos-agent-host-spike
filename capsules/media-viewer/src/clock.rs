//! How long the app has been running. Every app has this interface.

#[link(wasm_import_module = "elastos:core/clock@0.1.0")]
extern "C" {
    #[link_name = "now-ms"]
    fn now_ms() -> i64;
}

/// In milliseconds.
pub fn now() -> i64 {
    // SAFETY: reads a number.
    unsafe { now_ms() }
}
