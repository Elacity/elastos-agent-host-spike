//! What Home hands to its connection is already sealed.
//!
//! The connection is the built-in one or a module that the owner chose. With
//! the switch on, Home seals before it hands over, so either one gets bytes
//! that only the other end can open. Two layers, each with its own reader:
//!
//! - [`stream`]: everything one Home says to another Home, for exactly that
//!   Home. What is asked, for whom, and every file name are inside.
//! - [`letter`]: what one person says to another, for exactly that person. A
//!   Home with several people opens it only with the key of the one it is for,
//!   and a Home that merely keeps it for them cannot open it at all.
//!
//! What cannot be sealed for a named reader is not handed over: a broadcast
//! that carries a person's words or name waits. Two kinds stay readable,
//! because their readers are everybody: signed downloads (ElastOS itself and
//! published apps) and the notices about them.
//!
//! The switch is `seal_before_connection` in `config.toml` and is off. With it
//! off, no byte on the connection differs from a Home without this module.
//! Both Homes need it. A Home with the switch never falls back to readable
//! bytes for one without it.
//!
//! The one step that needs the key of a Home or a person is [`keys_of`]. Where
//! another process keeps the keys, it is done there. The page is
//! `docs/SEALED_CONNECTION.md`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use aes_gcm::{Aes256Gcm, KeyInit};
use ed25519_dalek::{SigningKey, VerifyingKey};
use elastos_identity::{DidSigner, Person, Sealing};
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

pub(crate) mod call;
pub mod letter;
pub(crate) mod letterbox;
pub(crate) mod received;
pub mod stream;
#[cfg(all(test, unix))]
pub(crate) mod tests;

/// The one switch, in `config.toml`.
pub const SWITCH: &str = "seal_before_connection";

/// What each Home of this process last read about its switch.
static LAST_READ: LazyLock<Mutex<BTreeMap<PathBuf, bool>>> = LazyLock::new(Mutex::default);

/// Whether this Home seals. It is read for every hand-over, so a change counts
/// at once. Anything but `false` in its place is a yes. A `config.toml` with a
/// broken line is a yes when it names the switch: an owner who turned it on is
/// not left without it by a fault somewhere else. While the file gives no bytes
/// at all, what was read last still counts. A Home reads it at its start. Where
/// nothing was read yet the answer is yes: a hand-over can wait for the file,
/// and readable bytes cannot be taken back.
pub fn is_on(data_dir: &Path) -> bool {
    let read = match crate::config_file::read(data_dir) {
        Ok(table) => Some(
            table
                .get(SWITCH)
                .is_some_and(|value| value.as_bool() != Some(false)),
        ),
        Err(_) => std::fs::read(data_dir.join("config.toml"))
            .ok()
            .map(|text| memchr::memmem::find(&text, SWITCH.as_bytes()).is_some()),
    };
    let mut last = LAST_READ.lock().unwrap_or_else(|error| error.into_inner());
    match read {
        Some(on) => {
            last.insert(data_dir.to_path_buf(), on);
            on
        }
        None => last.get(data_dir).copied().unwrap_or(true),
    }
}

/// A seal that does not open: another key, or changed bytes. It says no more,
/// so nobody can learn from it which of the two it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotForThisKey;

impl std::fmt::Display for NotForThisKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("this was not sealed for this key, or it was changed on the way")
    }
}

impl std::error::Error for NotForThisKey {}

/// The key a person or a Home signs with, used to agree on a key for sealing.
/// Its public half is what a contact already has, so nothing else has to be
/// exchanged first.
fn secret_half(key: &SigningKey) -> StaticSecret {
    StaticSecret::from(*Zeroizing::new(key.to_scalar_bytes()))
}

fn public_half(key: &VerifyingKey) -> PublicKey {
    PublicKey::from(key.to_montgomery().to_bytes())
}

/// A key for one use only.
fn fresh_secret() -> std::io::Result<StaticSecret> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut *bytes)
        .map_err(|_| std::io::Error::other("this computer gave no random bytes"))?;
    Ok(StaticSecret::from(*bytes))
}

/// What two keys share. A public key that shares the same secret with everybody
/// is refused.
fn agree(secret: &StaticSecret, public: &PublicKey) -> Result<Zeroizing<[u8; 32]>, NotForThisKey> {
    let shared = secret.diffie_hellman(public);
    if !shared.was_contributory() {
        return Err(NotForThisKey);
    }
    Ok(Zeroizing::new(*shared.as_bytes()))
}

/// Adds one key for one use, bound to everything both sides must agree on.
fn derive(keys: &mut Zeroizing<Vec<u8>>, purpose: &str, agreed_on: &[&[u8]], shared: &[&[u8; 32]]) {
    let mut salt = Sha256::new();
    for part in agreed_on {
        salt.update((part.len() as u64).to_be_bytes());
        salt.update(part);
    }
    let mut all = Zeroizing::new(Vec::with_capacity(32 * shared.len()));
    for part in shared {
        all.extend_from_slice(*part);
    }
    let mut key = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(Some(&salt.finalize()), &all)
        .expand(purpose.as_bytes(), &mut *key)
        .expect("a key of 32 bytes is a valid length");
    keys.extend_from_slice(&*key);
}

/// The keys of one seal, by the one who has the key `own`: this process, or the
/// one that keeps the keys. What they are made from does not leave this function.
pub(crate) fn keys_of(
    own: &SigningKey,
    what: Sealing<'_>,
) -> Result<Zeroizing<Vec<u8>>, NotForThisKey> {
    // Room for both, so that no key is left behind by a vector that grows.
    let mut keys = Zeroizing::new(Vec::with_capacity(64));
    let secret = secret_half(own);
    let own = own.verifying_key().to_bytes();
    let home = |key: &[u8; 32]| {
        let key = VerifyingKey::from_bytes(key).map_err(|_| NotForThisKey)?;
        agree(&secret, &public_half(&key))
    };
    match what {
        Sealing::Call {
            other,
            once,
            shared,
        } => {
            let agreed_on: [&[u8]; 3] = [&own, other, once];
            let shared = [shared, &*home(other)?];
            derive(&mut keys, stream::TO_ANSWERER, &agreed_on, &shared);
        }
        Sealing::Answered {
            other,
            once,
            shared,
            answer,
            both,
        } => {
            let agreed_on: [&[u8]; 4] = [&own, other, once, answer];
            let shared = [shared, &*home(other)?, both];
            derive(&mut keys, stream::TO_CALLER, &agreed_on, &shared);
        }
        Sealing::Called {
            other,
            once,
            answer,
            both,
        } => {
            let first = agree(&secret, &PublicKey::from(*once))?;
            let second = home(other)?;
            let agreed_on: [&[u8]; 4] = [other, &own, once, answer];
            let shared = [&*first, &*second, both];
            derive(
                &mut keys,
                stream::TO_ANSWERER,
                &agreed_on[..3],
                &shared[..2],
            );
            derive(&mut keys, stream::TO_CALLER, &agreed_on, &shared);
        }
        Sealing::Letter { purpose, once } => {
            let shared = agree(&secret, &PublicKey::from(*once))?;
            letter::derive_both(&mut keys, purpose, &[&own, once], &shared);
        }
    }
    Ok(keys)
}

/// What seals with these keys.
fn ciphers<const N: usize>(keys: &[u8]) -> anyhow::Result<[Aes256Gcm; N]> {
    anyhow::ensure!(keys.len() == 32 * N, "a seal has another number of keys");
    let cipher = |at: usize| {
        Aes256Gcm::new_from_slice(&keys[32 * at..][..32]).expect("32 bytes are a valid length")
    };
    Ok(std::array::from_fn(cipher))
}

/// Asks whoever has the key `own` for the keys of one seal. The outer error says
/// that nobody could be asked now. It says nothing about the seal.
fn ask<const N: usize>(
    own: &DidSigner,
    what: Sealing<'_>,
) -> anyhow::Result<Result<[Aes256Gcm; N], NotForThisKey>> {
    let keys = match (own.key_here(), own.holder()) {
        (Some(key), _) => keys_of(key, what).ok(),
        (None, Some((holder, key))) => {
            let who = match what {
                Sealing::Letter { .. } => Person::Named(own.did().to_string()),
                _ => Person::Home,
            };
            holder.seal_keys(&who, key, what)?
        }
        (None, None) => anyhow::bail!("nobody has the key to seal with"),
    };
    keys.map_or(Ok(Err(NotForThisKey)), |keys| ciphers(&keys).map(Ok))
}
