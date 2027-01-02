//! Something closed with a key, and the two ways to make such a key.

use aes_gcm::aead::{Aead as _, KeyInit as _, Payload};
use aes_gcm::Aes256Gcm;
use anyhow::{anyhow, Result};
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

/// Wiped from memory when it goes.
pub type Key = Zeroizing<[u8; 32]>;

pub fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes
}

/// Slow on purpose, with the numbers that Home uses for its own key.
pub fn key_of_passphrase(passphrase: &str, salt: &[u8]) -> Result<Key> {
    use argon2::{Algorithm, Argon2, Block, Params, Version};
    let mut key = Key::default();
    let params = Params::new(19456, 2, 1, Some(32)).map_err(|e| anyhow!("{e}"))?;
    let mut memory = Zeroizing::new(vec![Block::default(); params.block_count()]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into_with_memory(passphrase.as_bytes(), salt, &mut *key, &mut memory[..])
        .map_err(|e| anyhow!("{e}"))?;
    Ok(key)
}

/// A key for one purpose from a secret that is random already.
pub(crate) fn derive(secret: &[u8], salt: &[u8], purpose: &[u8]) -> Result<Key> {
    let mut key = Key::default();
    hkdf::Hkdf::<Sha256>::new(Some(salt), secret)
        .expand(purpose, &mut *key)
        .map_err(|e| anyhow!("{e}"))?;
    Ok(key)
}

pub(crate) fn cipher(key: &Key) -> Result<Aes256Gcm> {
    Aes256Gcm::new_from_slice(&key[..]).map_err(|_| anyhow!("wrong key length"))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Closed {
    /// Belongs to the way the key is made.
    salt: String,
    nonce: String,
    bytes: String,
}

impl Closed {
    /// `about` says what this is. It has to be the same to open it.
    pub fn close(key: &Key, salt: &[u8], about: &[u8], what: &[u8]) -> Result<Self> {
        let nonce: [u8; 12] = random();
        let bytes = cipher(key)?
            .encrypt(
                &nonce.into(),
                Payload {
                    msg: what,
                    aad: about,
                },
            )
            .map_err(|_| anyhow!("cannot close this"))?;
        Ok(Self {
            salt: hex::encode(salt),
            nonce: hex::encode(nonce),
            bytes: hex::encode(bytes),
        })
    }

    pub fn salt(&self) -> Result<Vec<u8>> {
        Ok(hex::decode(&self.salt)?)
    }

    /// None: this is not the key, or not what `about` says.
    pub fn open(&self, key: &Key, about: &[u8]) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let nonce: [u8; 12] = hex::decode(&self.nonce)?
            .try_into()
            .map_err(|_| anyhow!("the nonce has the wrong length"))?;
        let bytes = hex::decode(&self.bytes)?;
        let opened = cipher(key)?.decrypt(
            &nonce.into(),
            Payload {
                msg: &bytes,
                aad: about,
            },
        );
        Ok(opened.ok().map(Zeroizing::new))
    }
}
