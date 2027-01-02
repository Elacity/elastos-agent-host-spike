//! What of the engine is used.

use crate::numbers::{ANSWERS, CALLBACKS, WINDOW_PAGES};

pub struct Plan {
    /// Functions of the engine that Rust calls.
    pub calls: &'static [&'static str],
    /// Outside calls of the engine that Rust answers.
    pub answers: [&'static str; ANSWERS],
    /// Outside calls that answer 0 and do nothing.
    pub quiet: &'static [&'static str],
    /// The first and the last function of the window and sound library that
    /// the page needed. Nothing in the engine itself calls it.
    pub left_out: (&'static str, &'static str),
    /// The loops that run the instructions of a game. Each round is counted.
    pub counted: &'static [&'static str],
    /// The engine's own memory, in pages of 64 KiB.
    pub window_pages: u32,
    /// Places in the function table for callbacks from Rust.
    pub callbacks: u32,
}

pub const PLAN: Plan = Plan {
    calls: &[
        "__wasm_call_ctors",
        "emscripten_builtin_malloc",
        "emscripten_builtin_memalign",
        "emscripten_builtin_free",
        "GBAIsROM",
        "GBIsROM",
        "GBACoreCreate",
        "GBCoreCreate",
        "ConfigurationInit",
        "mCoreConfigDeinit",
        "VFileFromConstMemory",
        "VFileMemChunk",
        "mAudioBufferRead",
        "mCoreSaveState",
        "mCoreLoadStateNamed",
    ],
    answers: [
        "_emscripten_memcpy_js",
        "emscripten_date_now",
        "emscripten_get_now",
        "_localtime_js",
        "_emscripten_get_now_is_monotonic",
        "emscripten_resize_heap",
    ],
    quiet: &[
        "environ_sizes_get",
        "environ_get",
        "emscripten_asm_const_int",
        "_tzset_js",
        "fd_write",
        "fd_close",
        "fd_sync",
    ],
    left_out: ("SDL_ExitProcess", "eglGetProcAddress"),
    counted: &["ARMRunLoop", "SM83Run"],
    window_pages: WINDOW_PAGES,
    callbacks: CALLBACKS,
};
