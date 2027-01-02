//! The first program of the image that runs only ElastOS.
//!
//! Linux starts it as process 1. It opens the read-only system and people's
//! part of the disk, starts Home without its own rights, and stays: it
//! updates the system as a whole, goes back to the earlier one, and switches
//! the computer off. Home cannot do any of that. There is no other program, no
//! shell and no way to sign in to the system.
//!
//! No release ships it. `scripts/build/build-only-elastos-image.py` puts it into
//! an image.

#[cfg(any(target_os = "linux", test))]
mod lease;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "linux", test))]
mod record;
#[cfg(any(target_os = "linux", test))]
mod state;
mod statement;
#[cfg(any(target_os = "linux", test))]
mod table;

use std::process::ExitCode;

const USAGE: &str = "usage: elastos-fixed-host-init check SYSTEM TRUST
  SYSTEM  a system or an update as one file
  TRUST   the makers: {\"<name>\": \"<key as 64 hex digits>\"}";

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if std::process::id() == 1 {
        linux::first_program();
    }
    let words: Vec<String> = std::env::args().skip(1).collect();
    let done = match &words[..] {
        [word, system, trust] if word == "check" => check(system, trust),
        _ => Err(USAGE.into()),
    };
    match done {
        Ok(said) => {
            println!("{said}");
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("{why}");
            ExitCode::from(2)
        }
    }
}

/// What the image's computer would say about this file.
fn check(system: &str, trust: &str) -> Result<String, String> {
    let read = |path: &str| std::fs::File::open(path).map_err(|error| format!("{path}: {error}"));
    let trust = serde_json::from_reader(read(trust)?).map_err(|error| error.to_string())?;
    let trust = statement::Trust::read(&trust)?;
    let mut from = std::io::BufReader::new(read(system)?);
    let found = statement::read_system(&mut from, &trust, u64::MAX, |_| Ok(()))
        .map_err(|why| format!("refused: {why}"))?;
    Ok(format!(
        "version {} for {}, way back to {}, {} bytes",
        found.version, found.machine, found.back_to, found.size
    ))
}
