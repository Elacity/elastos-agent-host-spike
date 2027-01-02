//! The keys of one move, and the seal around each piece.

use aes_gcm::aead::{Aead as _, Payload};
use aes_gcm::{Aes256Gcm, KeyInit as _, Nonce};
use anyhow::{ensure, Context as _, Result};
use hkdf::Hkdf;
use rand::RngCore as _;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::{ParcelId, Secret};

const NONCE_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
/// What a seal adds to a piece.
pub const SEAL_BYTES: usize = NONCE_BYTES + TAG_BYTES;

const PIECES: &str = "elastos.person-parcel.pieces.v1";
const ASKING: &str = "elastos.person-parcel.asking.v1";

/// What a sealed piece is a piece of. The seal holds only for this address, so
/// one piece cannot stand in for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address<'a> {
    /// `list`, `file` or `keys`.
    pub of: &'a str,
    /// The SHA-256 of the whole thing.
    pub digest: &'a str,
    pub index: u64,
}

pub struct ParcelKeys {
    parcel: ParcelId,
    root: Hkdf<Sha256>,
    pieces: Aes256Gcm,
}

impl ParcelKeys {
    pub fn new(parcel: &ParcelId, secret: &Secret) -> Self {
        let root = Hkdf::<Sha256>::new(Some(parcel.as_str().as_bytes()), secret.as_bytes());
        let mut key = Zeroizing::new([0u8; 32]);
        root.expand(PIECES.as_bytes(), key.as_mut_slice())
            .expect("32 bytes are a length that HKDF gives");
        Self {
            parcel: parcel.clone(),
            pieces: Aes256Gcm::new(key.as_slice().into()),
            root,
        }
    }

    /// Shows that `asker` holds the code, without showing the code. It is worth
    /// something only for this asker and this Home: another Home that hears it
    /// cannot use it.
    pub fn proof(&self, asker: &str, home: &str) -> String {
        let mut proof = Zeroizing::new([0u8; 32]);
        let about = joined(&[ASKING, self.parcel.as_str(), asker, home]);
        self.root
            .expand(&about, proof.as_mut_slice())
            .expect("32 bytes are a length that HKDF gives");
        hex::encode(proof.as_slice())
    }

    /// Compares in the same time wherever the first difference is.
    pub fn proves(&self, proof: &str, asker: &str, home: &str) -> bool {
        let expected = self.proof(asker, home);
        proof.len() == expected.len()
            && proof
                .bytes()
                .zip(expected.bytes())
                .fold(0u8, |differs, (a, b)| differs | (a ^ b))
                == 0
    }

    pub fn seal(&self, address: Address<'_>, plain: &[u8]) -> Result<Vec<u8>> {
        let mut nonce = [0u8; NONCE_BYTES];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        let payload = Payload {
            msg: plain,
            aad: &self.about(address),
        };
        let sealed = self
            .pieces
            .encrypt(Nonce::from_slice(&nonce), payload)
            .map_err(|_| anyhow::anyhow!("a piece could not be sealed"))?;
        Ok([nonce.as_slice(), &sealed].concat())
    }

    pub fn open(&self, address: Address<'_>, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        ensure!(sealed.len() >= SEAL_BYTES, "a sealed piece is too short");
        let (nonce, sealed) = sealed.split_at(NONCE_BYTES);
        let payload = Payload {
            msg: sealed,
            aad: &self.about(address),
        };
        self.pieces
            .decrypt(Nonce::from_slice(nonce), payload)
            .map(Zeroizing::new)
            .ok()
            .context("a piece was changed on its way")
    }

    fn about(&self, address: Address<'_>) -> Vec<u8> {
        let index = address.index.to_string();
        joined(&[
            PIECES,
            self.parcel.as_str(),
            address.of,
            address.digest,
            &index,
        ])
    }
}

/// Each part with its length, so that no two lists of parts give the same bytes.
fn joined(parts: &[&str]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for part in parts {
        bytes.extend_from_slice(&(part.len() as u64).to_be_bytes());
        bytes.extend_from_slice(part.as_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest;

    fn at(digest: &str, index: u64) -> Address<'_> {
        Address {
            of: "file",
            digest,
            index,
        }
    }

    #[test]
    fn a_piece_opens_only_with_its_code_and_at_its_own_address() {
        let (parcel, secret) = (ParcelId::fresh(), Secret::fresh());
        let keys = ParcelKeys::new(&parcel, &secret);
        let (one, two) = (digest(b"one"), digest(b"two"));
        let sealed = keys.seal(at(&one, 3), b"a letter").unwrap();
        assert_eq!(sealed.len(), b"a letter".len() + SEAL_BYTES);
        assert!(!sealed.windows(8).any(|part| part == b"a letter"));
        assert_eq!(*keys.open(at(&one, 3), &sealed).unwrap(), b"a letter");

        assert!(keys.open(at(&one, 4), &sealed).is_err());
        assert!(keys.open(at(&two, 3), &sealed).is_err());
        let list = Address {
            of: "list",
            ..at(&one, 3)
        };
        assert!(keys.open(list, &sealed).is_err());
        assert!(ParcelKeys::new(&parcel, &Secret::fresh())
            .open(at(&one, 3), &sealed)
            .is_err());
        assert!(ParcelKeys::new(&ParcelId::fresh(), &secret)
            .open(at(&one, 3), &sealed)
            .is_err());
        for byte in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[byte] ^= 1;
            assert!(keys.open(at(&one, 3), &changed).is_err(), "byte {byte}");
        }
        assert!(keys.open(at(&one, 3), &sealed[..SEAL_BYTES - 1]).is_err());
    }

    #[test]
    fn the_same_piece_is_never_sealed_the_same_way_twice() {
        let keys = ParcelKeys::new(&ParcelId::fresh(), &Secret::fresh());
        let one = digest(b"one");
        assert_ne!(
            keys.seal(at(&one, 0), b"x").unwrap(),
            keys.seal(at(&one, 0), b"x").unwrap()
        );
    }

    #[test]
    fn a_proof_is_worth_nothing_from_another_home() {
        let parcel = ParcelId::fresh();
        let keys = ParcelKeys::new(&parcel, &Secret::fresh());
        let proof = keys.proof("new", "old");
        assert!(keys.proves(&proof, "new", "old"));
        assert!(!keys.proves(&proof, "other", "old"));
        assert!(!keys.proves(&proof, "new", "other"));
        assert!(!keys.proves(&proof[..62], "new", "old"));
        assert!(!keys.proves("", "new", "old"));
        // The parts cannot be shifted from one name into the next.
        assert_ne!(keys.proof("ab", "c"), keys.proof("a", "bc"));
        assert!(!ParcelKeys::new(&parcel, &Secret::fresh()).proves(&proof, "new", "old"));
    }
}
