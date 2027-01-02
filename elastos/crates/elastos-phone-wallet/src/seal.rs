//! Keys and envelopes: sealed so that only the two ends can read and change them.

use crate::Refusal;
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305},
    digest, hkdf,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// The kind of envelope for two ends that have the same key.
const SAME_KEY: u8 = 0;
const NONCE: usize = 12;

/// A key of 32 bytes, wiped when it goes and never printed.
pub(crate) struct Key(Zeroizing<[u8; 32]>);

impl Key {
    pub(crate) fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }
    pub(crate) fn new() -> Result<Self, Refusal> {
        let mut bytes = Zeroizing::new([0; 32]);
        SystemRandom::new()
            .fill(bytes.as_mut_slice())
            .map_err(|_| Refusal::NoRandom)?;
        Ok(Self(bytes))
    }
    pub(crate) fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
    pub(crate) fn hex(&self) -> Zeroizing<String> {
        Zeroizing::new(hex::encode(self.0.as_slice()))
    }
    /// The name under which the relay service carries messages of this key.
    pub(crate) fn topic(&self) -> String {
        hex::encode(digest::digest(&digest::SHA256, self.0.as_slice()))
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(..)")
    }
}

impl Serialize for Key {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.hex())
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Borrowed, so that no copy of the text stays behind.
        let text = <&str>::deserialize(deserializer)?;
        let mut bytes = Zeroizing::new([0; 32]);
        hex::decode_to_slice(text, bytes.as_mut_slice())
            .map_err(|_| serde::de::Error::custom("not a key"))?;
        Ok(Self(bytes))
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N], Refusal> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Refusal::NoRandom)?;
    Ok(bytes)
}

pub(crate) fn public_of(private: &Key) -> [u8; 32] {
    PublicKey::from(&StaticSecret::from(*private.bytes())).to_bytes()
}

/// The key that two ends share, each from its own private and the other's public one.
/// `None`: a public key that would give everybody the same secret.
pub(crate) fn agree(private: &Key, public: &[u8; 32]) -> Option<Key> {
    let secret = StaticSecret::from(*private.bytes()).diffie_hellman(&PublicKey::from(*public));
    if !secret.was_contributory() {
        return None;
    }
    struct Length;
    impl hkdf::KeyType for Length {
        fn len(&self) -> usize {
            32
        }
    }
    let mut key = Zeroizing::new([0; 32]);
    hkdf::Salt::new(hkdf::HKDF_SHA256, &[])
        .extract(secret.as_bytes())
        .expand(&[], Length)
        .and_then(|key_material| key_material.fill(key.as_mut_slice()))
        .ok()?;
    Some(Key(key))
}

fn cipher(key: &Key) -> Option<LessSafeKey> {
    UnboundKey::new(&CHACHA20_POLY1305, key.bytes())
        .ok()
        .map(LessSafeKey::new)
}

/// A nonce seals one message. [`seal_new`] draws a new one each time.
pub(crate) fn seal(key: &Key, nonce: [u8; NONCE], words: &[u8]) -> Option<String> {
    let mut sealed = words.to_vec();
    cipher(key)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::empty(),
            &mut sealed,
        )
        .ok()?;
    Some(STANDARD.encode([&[SAME_KEY], nonce.as_slice(), &sealed].concat()))
}

pub(crate) fn seal_new(key: &Key, words: &serde_json::Value) -> Result<String, Refusal> {
    seal(key, random()?, words.to_string().as_bytes()).ok_or(Refusal::TooLarge)
}

pub(crate) fn open(key: &Key, envelope: &str) -> Option<Vec<u8>> {
    let whole = STANDARD.decode(envelope).ok()?;
    let (kind, rest) = whole.split_first()?;
    if *kind != SAME_KEY {
        return None;
    }
    let (nonce, sealed) = rest.split_first_chunk::<NONCE>()?;
    let mut sealed = sealed.to_vec();
    let words = cipher(key)?
        .open_in_place(
            Nonce::assume_unique_for_key(*nonce),
            Aad::empty(),
            &mut sealed,
        )
        .ok()?
        .len();
    sealed.truncate(words);
    Some(sealed)
}
