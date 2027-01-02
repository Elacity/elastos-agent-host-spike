//! The view as a program that a test can talk to: one message of Home in every
//! line that it reads, one scene in every line that it writes.
//! `scripts/home-desk-browser-smoke.mjs` runs the page against it.
use std::io::{BufRead, Write};

fn main() -> std::io::Result<()> {
    let mut view = home_desk::View::default();
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        match view.answer(line?.as_bytes()) {
            Some(Ok(scene)) => out.write_all(&scene)?,
            Some(Err(why)) => write!(out, "{{\"refused\":{why:?}}}")?,
            None => write!(out, "{{\"refused\":\"no turn\"}}")?,
        }
        out.write_all(b"\n")?;
        out.flush()?;
    }
    Ok(())
}
