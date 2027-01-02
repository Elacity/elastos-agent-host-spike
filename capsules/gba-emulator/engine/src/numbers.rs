// Numbers that the object file and the Rust side share.

/// The engine's memory: a cartridge of 64 MiB, the 32 MiB that the engine
/// keeps beside one of an odd size, and 4 MiB for the console itself.
pub const WINDOW_PAGES: u32 = 100 * 16;
/// Functions in the engine's own table, with the empty first place.
pub const OWN_FUNCTIONS: u32 = 2884;
pub const ANSWERS: usize = 6;
pub const CALLBACKS: u32 = 4;
