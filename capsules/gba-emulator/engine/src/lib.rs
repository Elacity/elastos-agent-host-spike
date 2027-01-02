//! One hand-held console: the mGBA engine that Home's page used, driven frame
//! by frame from Rust.
//!
//! The engine has no window, no sound device, no files and no clock of its
//! own here. A frame starts when the app asks for it. The app gives it the
//! keys and takes the picture, the sound and the saved game.
//!
//! On a computer's own target there is no engine and no [`Console`]: the app
//! is tested there with a stand-in.

#[cfg(any(target_arch = "wasm32", test))]
mod calendar;
#[cfg(target_arch = "wasm32")]
mod console;
#[cfg(target_arch = "wasm32")]
mod numbers;
mod state;

#[cfg(target_arch = "wasm32")]
pub use console::Console;
pub use state::state_is_whole;

/// The largest file that is taken for a game.
pub const MOST_CARTRIDGE: usize = 64 * 1024 * 1024;

/// A point in time for a game that has a clock, and how far the person's
/// clock is ahead of the one in Greenwich.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Moment {
    pub unix_ms: f64,
    pub minutes_east: i32,
}

/// Why a file does not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It is no game for this console.
    NotAGame,
    /// It does not fit.
    TooLarge,
}

/// What the screen of the console shows: red, green, blue and an unused byte
/// for each point, `stride` points from one line to the next.
pub struct Picture<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub points: &'a [u32],
}
