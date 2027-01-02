//! Several people on one computer, each with a Home of their own, and nobody
//! above them.
//!
//! Three kinds of program take part, and each has less power than the one that
//! started it:
//!
//! - The **start** (`start`) prepares the places. If it has the rights of the
//!   system, it gives them up before the first person can reach it.
//! - The **door** (`door`) knows who lives here and which places are free. It
//!   never sees a passphrase and holds no key.
//! - A **keeper** (`place`) looks after one place. The person types their
//!   passphrase there. It starts and stops that person's own Home.
//!
//! `docs/NO_SUPER_USER.md` says what this is for and what it does not do.
#![cfg(unix)]

pub mod account;
pub mod ask;
pub mod card;
pub mod closed;
pub mod code;
pub mod door;
pub mod folder;
pub mod home;
/// The rule of Home itself. Home's server takes it from here.
#[path = "../../elastos-server/src/letter_forms.rs"]
pub mod letter_forms;
pub mod place;
pub mod record;
pub mod space_file;
pub mod start;
pub mod web;

use std::fmt;

/// A sentence for the person who asked. Every other error stays in the log.
#[derive(Debug)]
pub struct Said(pub String);

impl fmt::Display for Said {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Said {}

/// Refuses, with a sentence that the person reads.
pub fn say<T>(sentence: impl Into<String>) -> anyhow::Result<T> {
    Err(Said(sentence.into()).into())
}

/// `say` when the condition does not hold.
pub fn need(holds: bool, sentence: impl Into<String>) -> anyhow::Result<()> {
    if holds {
        Ok(())
    } else {
        say(sentence)
    }
}

/// Seconds since 1970.
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
