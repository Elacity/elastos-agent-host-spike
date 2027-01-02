//! What Home holds in the place of a key: text that names the key and carries it
//! sealed under a secret of the running keeper.
//!
//! A token opens only for its own purpose ([`Kind`]), only at the keeper that made
//! it, and only while it lives ([`Life`]): as long as the opened Home it came from,
//! or a short time when a person brought the secret along.

use anyhow::{anyhow, ensure, Context, Result};
use zeroize::Zeroizing;

use crate::auth::{
    b64_url_decode, decrypt_aes256_gcm_bytes_with_aad, encrypt_aes256_gcm_bytes_with_aad,
};

const MARK: &str = "kept";
pub(crate) const STALE: &str = say!("server.home_was_locked_in_the_meantime_try_again");

/// What the secret behind a token is, and so what it can be used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// The key of a person's or an agent's files. The name is its key id.
    Files,
    /// The phrase of a Recovery Kit. The name is the key id of the Kit.
    Phrase,
    /// The signing key of a Profile or an agent. The name is its public name.
    Seed,
    /// The key of the Wallet's store.
    Wallet,
    /// One of the keys in the Wallet, on its way to the person's Kit.
    Coin,
    /// The key that signs the lists of the owner's custody pool.
    Pool,
    /// The key that signs the apps this Home offers.
    Publisher,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Phrase => "phrase",
            Self::Seed => "seed",
            Self::Wallet => "wallet",
            Self::Coin => "coin",
            Self::Pool => "pool",
            Self::Publisher => "publisher",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Life {
    /// As long as this opened Home. Zero is a Home without a passphrase.
    Vault(u64),
    /// Until this second.
    Until(u64),
}

impl Life {
    fn word(self) -> String {
        match self {
            Self::Vault(id) => format!("v{id}"),
            Self::Until(second) => format!("t{second}"),
        }
    }

    fn parse(word: &str) -> Option<Self> {
        let number = word.get(1..)?.parse().ok()?;
        match word.as_bytes().first()? {
            b'v' => Some(Self::Vault(number)),
            b't' => Some(Self::Until(number)),
            _ => None,
        }
    }
}

struct Parts<'a> {
    tag: &'a str,
    kind: &'a str,
    life: Life,
    name: &'a str,
    sealed: &'a str,
}

fn parts(token: &str) -> Option<Parts<'_>> {
    let mut words = token.split('|');
    let (Some(MARK), Some(tag), Some(kind), Some(life), Some(name), Some(sealed), None) = (
        words.next(),
        words.next(),
        words.next(),
        words.next(),
        words.next(),
        words.next(),
        words.next(),
    ) else {
        return None;
    };
    Some(Parts {
        tag,
        kind,
        life: Life::parse(life)?,
        name,
        sealed,
    })
}

pub(crate) fn is_token(text: &str) -> bool {
    parts(text).is_some()
}

pub(crate) fn is_kind(text: &str, kind: Kind) -> bool {
    parts(text).is_some_and(|parts| parts.kind == kind.word())
}

/// Which keeper made this token.
pub(crate) fn tag_of(token: &str) -> Option<&str> {
    parts(token).map(|parts| parts.tag)
}

/// The public name of the key behind a token. The keeper checks it when the token
/// is used.
pub(crate) fn name_of(token: &str) -> Option<&str> {
    parts(token).map(|parts| parts.name)
}

/// A token in the shape of a Kit's phrase: groups of four hex digits. A phrase
/// that Home makes for a person has ten groups; this has many more.
pub(crate) fn as_phrase(token: &str) -> String {
    let mut digits = hex::encode(token);
    while !digits.len().is_multiple_of(4) {
        digits.push_str("20");
    }
    let groups: Vec<&str> = digits
        .as_bytes()
        .chunks(4)
        .map(|group| std::str::from_utf8(group).expect("hex digits"))
        .collect();
    groups.join("-")
}

pub(crate) fn from_phrase(phrase: &str) -> Option<String> {
    let text = String::from_utf8(hex::decode(phrase.replace('-', "")).ok()?).ok()?;
    let token = text.trim_end();
    is_token(token).then(|| token.to_string())
}

/// Makes and opens the tokens of one running keeper.
pub(super) struct Mint {
    tag: String,
    key: Zeroizing<[u8; 32]>,
}

impl Mint {
    pub(super) fn new() -> Self {
        Self {
            tag: hex::encode(rand::random::<[u8; 8]>()),
            key: Zeroizing::new(rand::random()),
        }
    }

    pub(super) fn tag(&self) -> &str {
        &self.tag
    }

    fn label(&self, kind: Kind, life: Life, name: &str) -> String {
        format!("{MARK}|{}|{}|{}|{name}", self.tag, kind.word(), life.word())
    }

    pub(super) fn make(&self, kind: Kind, life: Life, name: &str, secret: &[u8]) -> Result<String> {
        ensure!(!name.contains('|'), "a key name holds no bar");
        let label = self.label(kind, life, name);
        let nonce: [u8; 12] = rand::random();
        let sealed = encrypt_aes256_gcm_bytes_with_aad(
            self.key.as_slice(),
            &nonce,
            secret,
            label.as_bytes(),
        )?;
        Ok(format!("{label}|{}.{sealed}", crate::auth::b64_url(&nonce)))
    }

    /// The name and the secret behind a token of this kind that still lives.
    pub(super) fn open(
        &self,
        kind: Kind,
        token: &str,
        lives: impl Fn(Life) -> bool,
    ) -> Result<(String, Life, Zeroizing<Vec<u8>>)> {
        let parts = parts(token).context("this is no key of Home")?;
        ensure!(parts.tag == self.tag, STALE);
        ensure!(parts.kind == kind.word(), "this key is for something else");
        ensure!(lives(parts.life), STALE);
        let (nonce, sealed) = parts
            .sealed
            .split_once('.')
            .context("this is no key of Home")?;
        let secret = decrypt_aes256_gcm_bytes_with_aad(
            self.key.as_slice(),
            &b64_url_decode(nonce)?,
            &b64_url_decode(sealed)?,
            self.label(kind, parts.life, parts.name).as_bytes(),
        )
        .map_err(|_| anyhow!("this is no key of Home"))?;
        Ok((parts.name.to_string(), parts.life, secret))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_opens_for_its_own_purpose_while_it_lives() {
        let mint = Mint::new();
        let life = Life::Vault(7);
        let token = mint
            .make(Kind::Files, life, "pdek:ab", b"the secret")
            .unwrap();
        assert!(is_token(&token) && !token.contains("the secret"));
        assert_eq!(name_of(&token), Some("pdek:ab"));
        assert_eq!(tag_of(&token), Some(mint.tag()));
        let (name, lived, secret) = mint.open(Kind::Files, &token, |now| now == life).unwrap();
        assert_eq!((name.as_str(), lived), ("pdek:ab", life));
        assert_eq!(&secret[..], b"the secret");

        // The Home is closed.
        assert!(mint.open(Kind::Files, &token, |_| false).is_err());
        // For something else, or made up.
        assert!(mint.open(Kind::Seed, &token, |_| true).is_err());
        for (from, to) in [("pdek:ab", "pdek:ac"), ("|v7|", "|v8|"), ("files", "seed")] {
            let changed = token.replace(from, to);
            assert_ne!(changed, token);
            for kind in [Kind::Files, Kind::Seed] {
                assert!(mint.open(kind, &changed, |_| true).is_err(), "{changed}");
            }
        }
        // Another keeper, also one that says it is this one.
        let other = Mint::new();
        assert!(other.open(Kind::Files, &token, |_| true).is_err());
        let claimed = token.replace(mint.tag(), other.tag());
        assert!(other.open(Kind::Files, &claimed, |_| true).is_err());
        assert!(mint.make(Kind::Files, life, "a|b", b"x").is_err());
    }

    #[test]
    fn a_token_travels_as_the_phrase_of_a_kit() {
        let mint = Mint::new();
        for name in ["pdek:a", "pdek:ab", "pdek:abc", "pdek:abcd"] {
            let token = mint
                .make(Kind::Phrase, Life::Until(9), name, b"1234-5678")
                .unwrap();
            let phrase = as_phrase(&token);
            assert!(phrase
                .split('-')
                .all(|group| group.len() == 4 && hex::decode(group).is_ok()));
            assert_eq!(from_phrase(&phrase).as_deref(), Some(token.as_str()));
        }
        // What Home gives a person is never taken for a token.
        let kit = "0123-4567-89ab-cdef-0123-4567-89ab-cdef-0123-4567";
        assert_eq!(from_phrase(kit), None);
        assert_eq!(from_phrase("6b65-7074-7c61"), None);
    }
}
