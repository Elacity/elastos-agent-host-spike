//! The words on the box's own screen, and the lines that somebody types there.

use std::io::{self, BufRead, Write};

pub fn say(text: &str) {
    super::sys::use_the_screen();
    let mut out = io::stdout().lock();
    // Nobody may be looking; that stops nothing.
    let _ = writeln!(out, "{text}");
    let _ = out.flush();
}

/// One line, or `None` when there is no keyboard.
pub fn line() -> Option<String> {
    let mut text = String::new();
    match io::stdin().lock().read_line(&mut text) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(text.trim().to_lowercase()),
    }
}

pub const HELP: &str = "
update   take a new version from a disk that you connect
back     start the earlier version again
log      what Home said last
restart  close Home and start this computer again
off      close Home and switch this computer off
";
