//! For the author of a connection module: is this the Home that the module was
//! made for?
//!
//! Home checks a module before it loads it. This is the other direction. The
//! module gives 32 fresh bytes, and Home answers with its signed release and a
//! statement over these bytes, signed with its own key. [`Door`] checks all of
//! it and lets one start through. The form is in `docs/CONNECTION_MODULE.md`.
//!
//! What it is worth: it stops a changed or a home-made program that does not set
//! out to cheat. Every release of the right key is right, also an older one; its
//! version stands in it. A Home that sets out to cheat can change the memory of a module it
//! loads, so nothing in that memory can hold it off. Keep no secret in a module.

use std::fmt;
use std::sync::{Mutex, MutexGuard};

use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

mod program;

pub const VERSION: u32 = 1;
const DOMAIN: &str = "elastos.connection-module.home.v1";
const SCHEMA: &str = "elastos.connection-module.home/v1";
/// Longer than any of the three texts. Home itself takes no longer release.
const LONGEST: usize = 1024 * 1024;

/// What Home gives to `check`. It is valid during that call.
#[repr(C)]
pub struct Home {
    pub size: u32,
    pub version: u32,
    pub own_key: *const u8,
    pub head: *const u8,
    pub head_length: usize,
    pub release: *const u8,
    pub release_length: usize,
    pub statement: *const u8,
    pub statement_length: usize,
    pub signature: *const u8,
}

/// What a module's `elastos_carrier_home_v1` returns.
#[repr(C)]
pub struct Check {
    pub size: u32,
    pub version: u32,
    pub challenge: unsafe extern "C" fn(*mut u8) -> i32,
    pub check: unsafe extern "C" fn(*const Home) -> i32,
}

/// The same as [`Home`], as Rust sees it.
#[derive(Clone, Copy)]
pub struct Said<'a> {
    pub own_key: &'a [u8; 32],
    pub head: &'a [u8],
    pub release: &'a [u8],
    pub statement: &'a [u8],
    pub signature: &'a [u8; 64],
}

impl Said<'_> {
    /// # Safety
    /// `home` is what Home gave to `check`, as the contract says, and is used only
    /// during that call.
    pub unsafe fn read<'a>(home: *const Home) -> Option<Said<'a>> {
        // SAFETY: the contract gives a readable table. Its first two numbers say
        // whether the rest has this form.
        let home = unsafe {
            let head = home.cast::<[u32; 2]>().read();
            if head != [size_of::<Home>() as u32, VERSION] {
                return None;
            }
            &*home
        };
        let text = |start: *const u8, length: usize| match length {
            0 => Some(&[][..]),
            1..=LONGEST if !start.is_null() => {
                // SAFETY: the contract gives `length` readable bytes.
                Some(unsafe { std::slice::from_raw_parts(start, length) })
            }
            _ => None,
        };
        if home.own_key.is_null() || home.signature.is_null() {
            return None;
        }
        Some(Said {
            // SAFETY: the contract gives 32 and 64 readable bytes.
            own_key: unsafe { &*home.own_key.cast() },
            head: text(home.head, home.head_length)?,
            release: text(home.release, home.release_length)?,
            statement: text(home.statement, home.statement_length)?,
            // SAFETY: as above.
            signature: unsafe { &*home.signature.cast() },
        })
    }
}

/// Why a module does not accept a Home, as the number that `check` returns. Home
/// has a sentence for each of the first four.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Refusal {
    /// This Home was built from its source and has no signed release.
    NoRelease = 1,
    /// Another key signed the release, or its two files do not belong together.
    OtherRelease = 2,
    /// The statement is not for this start, this module and this Home.
    NotFresh = 3,
    /// The program that runs is not one that the release names.
    OtherProgram = 4,
    /// The program that runs could not be read. It may be the right one.
    ProgramUnread = 5,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoRelease => "this Home has no signed release",
            Self::OtherRelease => "this release is not signed by the key it should be",
            Self::NotFresh => "this Home did not answer the question of this module",
            Self::OtherProgram => "the program that runs is not the one of its release",
            Self::ProgramUnread => "the program that runs could not be read",
        })
    }
}

impl std::error::Error for Refusal {}

/// The Home that a module was made for.
#[derive(Debug, Clone, Copy)]
pub struct Expected {
    /// The public names (`did:key:…`) of the keys that sign its releases. The
    /// name of the present key is in `docs/INSTALL.md`.
    pub release_keys: &'static [&'static str],
    /// The public name of the key that signs this module.
    pub publisher: &'static str,
    /// `name` in this module's `capsule.json`.
    pub module: &'static str,
}

#[derive(Default)]
struct State {
    asked: Option<[u8; 32]>,
    /// The Home that answered. It may start this module once.
    accepted: Option<[u8; 32]>,
}

/// Lets the right Home start this module, once for each question.
pub struct Door {
    expected: Expected,
    state: Mutex<State>,
}

impl Door {
    pub const fn new(expected: Expected) -> Self {
        Self {
            expected,
            state: Mutex::new(State {
                asked: None,
                accepted: None,
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// New bytes for `challenge`. Everything before them no longer counts.
    /// `None`: this computer gave no random bytes.
    pub fn ask(&self) -> Option<[u8; 32]> {
        let mut state = self.state();
        *state = State::default();
        let mut bytes = [0u8; 32];
        getrandom::getrandom(&mut bytes).ok()?;
        state.asked = Some(bytes);
        Some(bytes)
    }

    /// Checks what Home said. The question is used up only by a right answer.
    pub fn check(&self, said: &Said<'_>) -> Result<(), Refusal> {
        self.check_program(said, program::digest)
    }

    fn check_program(
        &self,
        said: &Said<'_>,
        running: fn() -> std::io::Result<String>,
    ) -> Result<(), Refusal> {
        let mut state = self.state();
        state.accepted = None;
        let asked = state.asked.ok_or(Refusal::NotFresh)?;
        statement(said, &self.expected, &asked)?;
        let release = release(said, self.expected.release_keys)?;
        let running = running().map_err(|_| Refusal::ProgramUnread)?;
        if !names(&release, &running) {
            return Err(Refusal::OtherProgram);
        }
        state.asked = None;
        state.accepted = Some(*said.own_key);
        Ok(())
    }

    /// Whether this Home may start the module now. A Home that never asked for a
    /// question may not, and a second start needs a new question.
    pub fn lets_in(&self, own_key: &[u8; 32]) -> bool {
        let mut state = self.state();
        let right = state.accepted.as_ref() == Some(own_key);
        if right {
            state.accepted = None;
        }
        right
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Statement {
    schema: String,
    challenge: String,
    home: String,
    publisher: String,
    module: String,
    release_head: Option<String>,
    release: Option<String>,
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn signed(key: &VerifyingKey, domain: &str, payload: &[u8], signature: &[u8; 64]) -> bool {
    let mut digest = Sha256::new();
    digest.update(domain);
    digest.update([0]);
    digest.update(payload);
    key.verify_strict(&digest.finalize(), &Signature::from_bytes(signature))
        .is_ok()
}

/// This Home, just now, to this module, about these two files.
fn statement(said: &Said<'_>, expected: &Expected, asked: &[u8; 32]) -> Result<(), Refusal> {
    let key = VerifyingKey::from_bytes(said.own_key).map_err(|_| Refusal::NotFresh)?;
    if !signed(&key, DOMAIN, said.statement, said.signature) {
        return Err(Refusal::NotFresh);
    }
    let statement: Statement =
        serde_json::from_slice(said.statement).map_err(|_| Refusal::NotFresh)?;
    let of = |file: &[u8]| (!file.is_empty()).then(|| sha256(file));
    let right = statement.schema == SCHEMA
        && statement.challenge == hex::encode(asked)
        && statement.home == hex::encode(said.own_key)
        && statement.publisher == expected.publisher
        && statement.module == expected.module
        && statement.release_head == of(said.head)
        && statement.release == of(said.release);
    right.then_some(()).ok_or(Refusal::NotFresh)
}

/// The payload of a release that one of `keys` signed, head and envelope.
fn release(said: &Said<'_>, keys: &[&str]) -> Result<Value, Refusal> {
    if said.head.is_empty() || said.release.is_empty() {
        return Err(Refusal::NoRelease);
    }
    let head = envelope(said.head, "elastos.release.head.v1", keys);
    let release = envelope(said.release, "elastos.release.v1", keys);
    let (Some(head), Some(release)) = (head, release) else {
        return Err(Refusal::OtherRelease);
    };
    let same = |field: &str| head[field].is_string() && head[field] == release[field];
    let right = head["schema"] == "elastos.release.head/v1"
        && release["schema"] == "elastos.release/v1"
        && head["release_sha256"] == sha256(said.release)
        && same("version")
        && same("channel");
    right.then_some(release).ok_or(Refusal::OtherRelease)
}

fn envelope(bytes: &[u8], domain: &str, keys: &[&str]) -> Option<Value> {
    let mut envelope: Value = serde_json::from_slice(bytes).ok()?;
    let signer = envelope["signer_did"].as_str()?;
    let key = keys.iter().find(|known| **known == signer)?;
    let mut signature = [0u8; 64];
    hex::decode_to_slice(envelope["signature"].as_str()?, &mut signature).ok()?;
    let payload = envelope["payload"].take();
    // As Home does it: the keys of the payload in order, without spaces.
    let written = serde_json::to_vec(&payload).ok()?;
    signed(&public_key(key)?, domain, &written, &signature).then_some(payload)
}

fn public_key(did: &str) -> Option<VerifyingKey> {
    let bytes = bs58::decode(did.strip_prefix("did:key:z")?)
        .into_vec()
        .ok()?;
    let key = bytes.strip_prefix(&[0xed, 0x01])?.try_into().ok()?;
    VerifyingKey::from_bytes(key).ok()
}

/// Whether a release has this program, for any kind of computer. A Linux release
/// can have two for one kind.
fn names(release: &Value, program: &str) -> bool {
    release["platforms"].as_object().is_some_and(|platforms| {
        platforms.values().any(|platform| {
            [&platform["binary"], &platform["glibc"]["binary"]]
                .iter()
                .any(|named| named["sha256"] == program)
        })
    })
}

#[cfg(test)]
mod tests;
