//! What one person says to another, sealed for exactly that person.
//!
//! A person's ID is the public half of the key they sign with. A letter is
//! sealed with that half and opens only with the other one, which stays in the
//! protected folder of its owner and with the process that keeps the keys. So
//! nothing has to be exchanged before the first letter, and nobody else opens
//! it: not the connection, not a Home that keeps it for them, and not another
//! person of the same Home.
//!
//! A letter does not say who wrote it. What is inside must say so and prove
//! it, as every message between people already does.
//!
//! Both keys of a letter are used once. The answer has a random number of its
//! own besides, because one letter can arrive, and be answered, twice.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ed25519_dalek::{SigningKey, VerifyingKey};
use elastos_identity::{DidSigner, Sealing};
use serde::{Deserialize, Serialize};
use x25519_dalek::PublicKey;
use zeroize::Zeroizing;

use super::{agree, ask, ciphers, derive, fresh_secret, public_half, NotForThisKey};

/// The length of short words does not show: every letter is as long as the
/// next step of this many bytes.
const STEP: usize = 256;
const WORDS: &str = "elastos.sealed-letter/v1 words ";
const REPLY: &str = "elastos.sealed-letter/v1 answer ";
const NONCE: usize = 12;

/// A sealed letter. Neither field says for whom it is or what it is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Letter {
    /// The public half of a key made for this letter alone.
    key: String,
    words: String,
}

/// The key of a letter's words, and the one of its answer.
pub(super) fn derive_both(
    keys: &mut Zeroizing<Vec<u8>>,
    purpose: &str,
    agreed_on: &[&[u8]; 2],
    shared: &[u8; 32],
) {
    for name in [WORDS, REPLY] {
        derive(keys, &format!("{name}{purpose}"), agreed_on, &[shared]);
    }
}

/// What the answer to one letter is sealed with. Only the one who wrote the
/// letter and the one it was for have it.
pub struct AnswerKey(Aes256Gcm);

/// Seals `words` for the person whose ID holds the key `to`. `purpose` says
/// what the letter is for, and it opens for no other purpose.
pub fn seal(to: &VerifyingKey, purpose: &str, words: &[u8]) -> anyhow::Result<(Letter, AnswerKey)> {
    let once = fresh_secret()?;
    let once_public = PublicKey::from(&once);
    let shared = agree(&once, &public_half(to))?;
    let agreed_on: [&[u8]; 2] = [to.as_bytes(), once_public.as_bytes()];
    let mut keys = Zeroizing::new(Vec::with_capacity(64));
    derive_both(&mut keys, purpose, &agreed_on, &shared);
    let [seal, answer] = ciphers(&keys)?;
    let length = u32::try_from(words.len())?;
    let mut filled = Zeroizing::new(length.to_be_bytes().to_vec());
    filled.extend_from_slice(words);
    let steps = filled.len().div_ceil(STEP) * STEP;
    filled.resize(steps, 0);
    let sealed = seal
        // This key seals nothing else, so its number may always be the same.
        .encrypt(Nonce::from_slice(&[0; NONCE]), filled.as_slice())
        .map_err(|_| anyhow::anyhow!("the letter could not be sealed"))?;
    let letter = Letter {
        key: STANDARD.encode(once_public.as_bytes()),
        words: STANDARD.encode(sealed),
    };
    Ok((letter, AnswerKey(answer)))
}

/// Opens a letter with the key of the person it is for, when that key is here.
pub fn open(
    own: &SigningKey,
    purpose: &str,
    letter: &Letter,
) -> Result<(Vec<u8>, AnswerKey), NotForThisKey> {
    open_as(&own.into(), purpose, letter).unwrap_or(Err(NotForThisKey))
}

/// The same wherever the key is. The outer error says that whoever has the key
/// could not be asked now. The letter may well be for this person.
pub fn open_as(
    own: &DidSigner,
    purpose: &str,
    letter: &Letter,
) -> anyhow::Result<Result<(Vec<u8>, AnswerKey), NotForThisKey>> {
    let Ok((once, sealed)) = letter.parts() else {
        return Ok(Err(NotForThisKey));
    };
    let once = &once;
    let keys = ask(own, Sealing::Letter { purpose, once })?;
    Ok(keys.and_then(|[words, answer]| Ok((read(&words, &sealed)?, AnswerKey(answer)))))
}

impl Letter {
    /// The key made for it, and its sealed words.
    fn parts(&self) -> Result<([u8; 32], Vec<u8>), NotForThisKey> {
        let bytes = |text: &str| STANDARD.decode(text).map_err(|_| NotForThisKey);
        let once = bytes(&self.key)?.try_into().map_err(|_| NotForThisKey)?;
        Ok((once, bytes(&self.words)?))
    }
}

fn read(words: &Aes256Gcm, sealed: &[u8]) -> Result<Vec<u8>, NotForThisKey> {
    let filled = words
        .decrypt(Nonce::from_slice(&[0; NONCE]), sealed)
        .map(Zeroizing::new)
        .map_err(|_| NotForThisKey)?;
    let (length, rest) = filled.split_first_chunk().ok_or(NotForThisKey)?;
    let length = u32::from_be_bytes(*length) as usize;
    Ok(rest.get(..length).ok_or(NotForThisKey)?.to_vec())
}

impl AnswerKey {
    pub fn seal(&self, words: &[u8]) -> anyhow::Result<String> {
        let mut nonce = [0u8; NONCE];
        getrandom::getrandom(&mut nonce)
            .map_err(|_| anyhow::anyhow!("this computer gave no random bytes"))?;
        let sealed = self
            .0
            .encrypt(Nonce::from_slice(&nonce), Payload::from(words))
            .map_err(|_| anyhow::anyhow!("the answer could not be sealed"))?;
        Ok(STANDARD.encode([&nonce[..], &sealed].concat()))
    }

    pub fn open(&self, sealed: &str) -> Result<Vec<u8>, NotForThisKey> {
        let sealed = STANDARD.decode(sealed).map_err(|_| NotForThisKey)?;
        let (nonce, sealed) = sealed.split_first_chunk::<NONCE>().ok_or(NotForThisKey)?;
        self.0
            .decrypt(Nonce::from_slice(nonce), sealed)
            .map_err(|_| NotForThisKey)
    }
}
