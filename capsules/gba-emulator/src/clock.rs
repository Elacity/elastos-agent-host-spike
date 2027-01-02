//! The clock of games that have one. An app does not know the time; Home says
//! it once in the start value, and from there the app counts on.

use crate::start::Now;
use gba_engine::Moment;
use std::cell::Cell;

#[link(wasm_import_module = "elastos:core/clock@0.1.0")]
extern "C" {
    /// Milliseconds since the app started, of the interface that every app has.
    #[link_name = "now-ms"]
    fn now_ms() -> i64;
}

thread_local! {
    /// What Home said, and when that was on the app's own clock.
    static SAID: Cell<(f64, i32, i64)> = const { Cell::new((0.0, 0, 0)) };
}

pub fn set(now: Now) {
    // SAFETY: reads a number.
    SAID.set((now.unix_ms, now.minutes_east, unsafe { now_ms() }));
}

pub fn moment() -> Moment {
    let (unix_ms, minutes_east, at) = SAID.get();
    // SAFETY: as above.
    let since = unsafe { now_ms() }.saturating_sub(at);
    Moment {
        unix_ms: unix_ms + since as f64,
        minutes_east,
    }
}
